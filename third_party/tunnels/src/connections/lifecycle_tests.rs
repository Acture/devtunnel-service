use super::*;
use tokio::{io::duplex, net::TcpListener, time::timeout};

const DEADLINE: Duration = Duration::from_secs(20);

struct RelayProtocol;
impl tokio_tungstenite::tungstenite::handshake::server::Callback for RelayProtocol {
    fn on_request(
        self,
        _: &tokio_tungstenite::tungstenite::handshake::server::Request,
        mut response: tokio_tungstenite::tungstenite::handshake::server::Response,
    ) -> Result<
        tokio_tungstenite::tungstenite::handshake::server::Response,
        tokio_tungstenite::tungstenite::handshake::server::ErrorResponse,
    > {
        response.headers_mut().insert(
            "sec-websocket-protocol",
            "tunnel-relay-host".parse().unwrap(),
        );
        Ok(response)
    }
}

#[tokio::test]
async fn review_empty_message_registers_next_read_waker() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct WakeCount(AtomicUsize);
    impl std::task::Wake for WakeCount {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
        fn wake_by_ref(self: &Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    let count = Arc::new(WakeCount(AtomicUsize::new(0)));
    let waker = std::task::Waker::from(count.clone());
    let mut cx = std::task::Context::from_waker(&waker);
    let (tx, receiver) = mpsc::channel(10);
    tx.send(Vec::new()).await.unwrap();
    let mut reader = ForwardedPortReader {
        receiver,
        readbuf: Default::default(),
    };
    let mut bytes = [0; 8];
    let mut buf = tokio::io::ReadBuf::new(&mut bytes);
    assert!(Pin::new(&mut reader)
        .poll_read(&mut cx, &mut buf)
        .is_pending());
    tx.send(b"later".to_vec()).await.unwrap();
    assert!(
        count.0.load(Ordering::SeqCst) > 0,
        "empty message returned Pending without a registered wake"
    );
    assert!(Pin::new(&mut reader)
        .poll_read(&mut cx, &mut buf)
        .is_ready());
    assert_eq!(buf.filled(), b"later");
}

struct Peer(russh::keys::PublicKey);
impl russh::client::Handler for Peer {
    type Error = russh::Error;
    async fn check_server_key(
        &mut self,
        key: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        Ok(
            matches!(key, russh::keys::PublicKeyOrCertificate::PublicKey { key, .. } if key == &self.0),
        )
    }
}

async fn inner() -> (
    russh::client::Handle<Peer>,
    mpsc::UnboundedReceiver<ForwardedPortConnection>,
    JoinHandle<Result<(), russh::Error>>,
) {
    let key = generate_host_key();
    let expected = key.public_key().clone();
    let config = RelayTunnelHost::make_ssh_server(key).config;
    let mut handler = ServerHandle::new();
    let receiver = handler.take_rx().unwrap();
    let (server_io, client_io) = duplex(1024 * 1024);
    let task = tokio::spawn(async move {
        russh::server::run_stream(config, server_io, handler)
            .await
            .unwrap()
            .await
    });
    let mut client = russh::client::connect_stream(
        Arc::new(russh::client::Config::default()),
        client_io,
        Peer(expected),
    )
    .await
    .unwrap();
    assert!(client.authenticate_none("fixture").await.unwrap().success());
    (client, receiver, task)
}

#[tokio::test]
async fn review_russh_stream_empty_data_is_not_eof() {
    timeout(DEADLINE, async {
        let (client, mut incoming, task) = inner().await;
        let channel = client
            .channel_open_direct_tcpip("127.0.0.1", 4000, "127.0.0.1", 0)
            .await
            .unwrap();
        let mut conn = incoming.recv().await.unwrap();
        conn.send(b"").await.unwrap();
        conn.send(b"after-empty").await.unwrap();
        conn.close().await;
        let mut bytes = Vec::new();
        channel.into_stream().read_to_end(&mut bytes).await.unwrap();
        assert_eq!(bytes, b"after-empty");
        client
            .disconnect(russh::Disconnect::ByApplication, "done", "en")
            .await
            .unwrap();
        task.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn review_peer_eof_drains_data_and_keeps_reply_half_open() {
    timeout(DEADLINE, async {
        let (client, mut incoming, task) = inner().await;
        for _ in 0..16 {
            let mut channel = client.channel_open_direct_tcpip("127.0.0.1", 4000, "127.0.0.1", 0).await.unwrap();
            let mut conn = incoming.recv().await.unwrap();
            channel.data(b"before-eof".as_slice()).await.unwrap();
            channel.eof().await.unwrap();
            assert_eq!(conn.recv().await.unwrap(), b"before-eof");
            assert_eq!(conn.recv().await, None, "EOF must release the incoming sender");
            conn.send(b"after-eof").await.unwrap();
            assert!(matches!(channel.wait().await, Some(russh::ChannelMsg::Data { data }) if data.as_ref() == b"after-eof"));
            conn.close().await;
            while !matches!(channel.wait().await, Some(russh::ChannelMsg::Close) | None) {}
        }
        client.disconnect(russh::Disconnect::ByApplication, "done", "en").await.unwrap();
        task.await.unwrap().unwrap();
    }).await.expect("EOF lifecycle did not complete");
}

#[tokio::test]
async fn review_peer_close_releases_reader_without_ending_session() {
    timeout(DEADLINE, async {
        let (client, mut incoming, task) = inner().await;
        for _ in 0..16 {
            let channel = client
                .channel_open_direct_tcpip("127.0.0.1", 4000, "127.0.0.1", 0)
                .await
                .unwrap();
            let mut reader = incoming.recv().await.unwrap().into_rw();
            channel.data(b"complete".as_slice()).await.unwrap();
            channel.close().await.unwrap();
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes).await.unwrap();
            assert_eq!(bytes, b"complete");
        }
        client
            .disconnect(russh::Disconnect::ByApplication, "done", "en")
            .await
            .unwrap();
        task.await.unwrap().unwrap();
    })
    .await
    .expect("close lifecycle did not complete");
}

#[tokio::test]
async fn review_tcp_forwarder_closes_channel_on_local_eof() {
    timeout(DEADLINE, async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (client, incoming, task) = inner().await;
        let forwarder = tokio::spawn(forward_port_to_tcp(port, incoming));
        let mut channel = client
            .channel_open_direct_tcpip("127.0.0.1", port.into(), "127.0.0.1", 0)
            .await
            .unwrap();
        let (mut socket, _) = listener.accept().await.unwrap();
        socket.write_all(b"last-bytes").await.unwrap();
        socket.shutdown().await.unwrap();
        let mut bytes = Vec::new();
        let mut closes = 0;
        let mut eof = false;
        while let Some(message) = channel.wait().await {
            match message {
                russh::ChannelMsg::Data { data } => bytes.extend_from_slice(&data),
                russh::ChannelMsg::Eof => {
                    assert!(!eof);
                    eof = true;
                    // TCP read EOF leaves the other direction open until SSH EOF.
                    channel.data(b"after-tcp-eof".as_slice()).await.unwrap();
                    channel.eof().await.unwrap();
                }
                russh::ChannelMsg::Close => {
                    closes += 1;
                    break;
                }
                _ => {}
            }
        }
        assert_eq!(bytes, b"last-bytes");
        assert_eq!(closes, 1);
        assert!(eof);
        let mut request = Vec::new();
        socket.read_to_end(&mut request).await.unwrap();
        assert_eq!(request, b"after-tcp-eof");
        client
            .disconnect(russh::Disconnect::ByApplication, "done", "en")
            .await
            .unwrap();
        task.await.unwrap().unwrap();
        forwarder.await.unwrap();
    })
    .await
    .expect("TCP EOF did not close SSH channel");
}

#[tokio::test]
async fn review_forwarded_reader_empty_data_eof_and_zero_capacity() {
    let (tx, receiver) = mpsc::channel(10);
    let mut reader = ForwardedPortReader {
        receiver,
        readbuf: Default::default(),
    };
    // A zero-capacity read must complete even with no incoming data.
    let mut empty = [];
    let mut buf = tokio::io::ReadBuf::new(&mut empty);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(Pin::new(&mut reader)
        .poll_read(&mut cx, &mut buf)
        .is_ready());
    tx.send(Vec::new()).await.unwrap();
    tx.send(Vec::new()).await.unwrap();
    tx.send(b"queued-after-empty".to_vec()).await.unwrap();
    drop(tx);
    let mut bytes = Vec::new();
    timeout(DEADLINE, reader.read_to_end(&mut bytes))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(bytes, b"queued-after-empty");
}

#[tokio::test]
async fn review_forwarded_reader_closed_queue_is_normal_eof() {
    let (tx, receiver) = mpsc::channel(10);
    tx.send(b"last".to_vec()).await.unwrap();
    drop(tx);
    let mut reader = ForwardedPortReader {
        receiver,
        readbuf: Default::default(),
    };
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).await.unwrap();
    assert_eq!(bytes, b"last");
}

#[tokio::test]
async fn review_initial_ports_use_unseen_watch_clone_in_production_server() {
    timeout(DEADLINE, async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mgmt = management(listener.local_addr().unwrap());
        let response = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            read_http(&mut socket).await;
            socket
                .write_all(
                    b"HTTP/1.1 409 Conflict\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                )
                .await
                .unwrap();
        });
        let host = RelayTunnelHost::new(TunnelLocator::Name("fixture".into()), mgmt);
        let mut incoming = host
            .add_port_raw(&TunnelPort {
                port_number: 4000,
                ..Default::default()
            })
            .await
            .unwrap();
        response.await.unwrap();
        let expected = host.host_keypair.public_key().clone();
        let mut server = RelayTunnelHost::make_ssh_server(host.host_keypair.clone());
        // The actual host retains this original receiver and clones it twice.
        let connect_ports = host.ports_rx.clone();
        assert!(connect_ports.has_changed().unwrap());
        let (server_io, client_io) = duplex(1024 * 1024);
        let task = server.run_stream(server_io, connect_ports.clone());
        let mut client = russh::client::connect_stream(
            Arc::new(russh::client::Config::default()),
            client_io,
            Peer(expected),
        )
        .await
        .unwrap();
        assert!(client.authenticate_none("fixture").await.unwrap().success());
        let channel = client
            .channel_open_direct_tcpip("127.0.0.1", 4000, "127.0.0.1", 0)
            .await
            .unwrap();
        channel.data(b"initial-port".as_slice()).await.unwrap();
        let mut conn = incoming.recv().await.unwrap();
        assert_eq!(conn.recv().await.unwrap(), b"initial-port");
        conn.close().await;
        client
            .disconnect(russh::Disconnect::ByApplication, "done", "en")
            .await
            .unwrap();
        task.await.unwrap().unwrap();
    })
    .await
    .expect("pre-registered port was not available");
}

async fn read_http(socket: &mut TcpStream) {
    let mut bytes = Vec::new();
    let mut buffer = [0; 4096];
    let header_end = loop {
        let n = socket.read(&mut buffer).await.unwrap();
        assert_ne!(n, 0);
        bytes.extend_from_slice(&buffer[..n]);
        if let Some(end) = bytes.windows(4).position(|v| v == b"\r\n\r\n") {
            break end + 4;
        }
    };
    let length: usize = std::str::from_utf8(&bytes[..header_end])
        .unwrap()
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .map(|(_, value)| value.trim().parse().unwrap())
        .unwrap_or(0);
    while bytes.len() < header_end + length {
        let n = socket.read(&mut buffer).await.unwrap();
        assert_ne!(n, 0);
        bytes.extend_from_slice(&buffer[..n]);
    }
}

fn management(address: SocketAddr) -> TunnelManagementClient {
    let mut builder = crate::management::new_tunnel_management("local-regression");
    builder
        .client(reqwest::Client::builder().no_proxy().build().unwrap())
        .environment(crate::contracts::TunnelServiceProperties {
            service_uri: format!("http://{address}"),
            service_app_id: String::new(),
            service_internal_app_id: String::new(),
            github_app_client_id: String::new(),
        });
    builder.into()
}

#[tokio::test]
async fn review_concurrent_port_registration_does_not_replace_receiver() {
    timeout(DEADLINE, async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mgmt = management(listener.local_addr().unwrap());
        let responses = tokio::spawn(async move {
            let (mut first, _) = listener.accept().await.unwrap();
            read_http(&mut first).await;
            let (mut second, _) = listener.accept().await.unwrap();
            read_http(&mut second).await;
            for socket in [&mut first, &mut second] {
                socket.write_all(b"HTTP/1.1 409 Conflict\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").await.unwrap();
            }
        });
        let host = RelayTunnelHost::new(TunnelLocator::Name("fixture".into()), mgmt);
        let port = TunnelPort { port_number: 4000, ..Default::default() };
        let (a, b) = tokio::join!(host.add_port_raw(&port), host.add_port_raw(&port));
        responses.await.unwrap();
        assert_eq!(usize::from(a.is_ok()) + usize::from(b.is_ok()), 1);
        let (receiver, error) = match (a, b) { (Ok(rx), Err(e)) | (Err(e), Ok(rx)) => (rx, e), _ => panic!("registration did not have one winner") };
        assert!(matches!(error, TunnelError::PortAlreadyExists(4000)));
        assert!(!receiver.is_closed());
        assert!(host.ports_rx.clone().has_changed().unwrap());
    }).await.unwrap();
}

#[tokio::test]
async fn review_cancelled_and_failed_registration_leave_port_available() {
    timeout(DEADLINE, async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mgmt = management(listener.local_addr().unwrap());
        let (started, waiting) = oneshot::channel();
        let responses = tokio::spawn(async move {
            let (mut held, _) = listener.accept().await.unwrap();
            read_http(&mut held).await;
            started.send(()).unwrap();
            for status in [503, 409] {
                let (mut socket, _) = listener.accept().await.unwrap();
                read_http(&mut socket).await;
                socket.write_all(format!("HTTP/1.1 {status} Fixture\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}").as_bytes()).await.unwrap();
            }
            drop(held);
        });
        let host = RelayTunnelHost::new(TunnelLocator::Name("fixture".into()), mgmt);
        let port = TunnelPort { port_number: 4000, ..Default::default() };
        let mut registering = Box::pin(host.add_port_raw(&port));
        tokio::select! {
            result = &mut registering => panic!("request unexpectedly completed: {}", result.is_ok()),
            result = waiting => result.unwrap(),
        }
        drop(registering);
        assert!(host.ports_rx.borrow().is_empty());
        let failed = host.add_port_raw(&port).await;
        assert!(matches!(failed, Err(TunnelError::HttpError { error: HttpError::ResponseError(error), .. }) if error.status_code == 503 && error.data.as_deref() == Some("{}")));
        assert!(host.ports_rx.borrow().is_empty());
        let receiver = host.add_port_raw(&port).await.unwrap();
        assert!(!receiver.is_closed());
        responses.await.unwrap();
    }).await.unwrap();
}

#[derive(Clone)]
struct LifecyclePhases {
    start: std::time::Instant,
    events: Arc<std::sync::Mutex<Vec<(&'static str, Duration)>>>,
}
impl LifecyclePhases {
    fn new() -> Self {
        Self {
            start: std::time::Instant::now(),
            events: Default::default(),
        }
    }
    fn record(&self, phase: &'static str) {
        self.events
            .lock()
            .unwrap()
            .push((phase, self.start.elapsed()));
    }
}

#[tokio::test]
async fn review_relay_drop_and_explicit_close_disconnect_production_connect() {
    for mode in 0..4 {
        timeout(DEADLINE, async {
            let phases = LifecyclePhases::new();
            phases.record("case-start");
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let mgmt = management(address);
            let peer_phases = phases.clone();
            let relay = tokio::spawn(async move {
                let (mut http, _) = listener.accept().await.unwrap();
                read_http(&mut http).await;
                let body = serde_json::json!({"id":"fixture-relay","connectionMode":"TunnelRelay","hostId":"fixture","hostRelayUri":format!("ws://{address}/relay")}).to_string();
                http.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).as_bytes()).await.unwrap();
                drop(http);
                let (socket, _) = listener.accept().await.unwrap();
                let websocket = tokio_tungstenite::accept_hdr_async(socket, RelayProtocol).await.unwrap();
                peer_phases.record("websocket-accepted");
                let rw = AsyncRWWebSocket::new(super::super::ws::AsyncRWWebSocketOptions { websocket, ping_interval: Duration::from_secs(60), ping_timeout: Duration::from_secs(10) });
                let config = russh::server::Config {
                    preferred: russh::Preferred {
                        kex: std::borrow::Cow::Borrowed(&[russh::kex::NONE]),
                        key: std::borrow::Cow::Borrowed(&[]),
                        cipher: std::borrow::Cow::Borrowed(&[russh::cipher::NONE]),
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let session = russh::server::run_stream(Arc::new(config), rw, ServerHandle::new()).await.unwrap();
                peer_phases.record("server-session-spawned");
                if mode == 3 {
                    session.handle().disconnect(russh::Disconnect::ByApplication, "peer done".into(), "en".into()).await.unwrap();
                }
                let result = session.await;
                peer_phases.record("server-session-ended");
                result
            });
            let mut host = RelayTunnelHost::new(TunnelLocator::Name("fixture".into()), mgmt);
            host.proxy = None;
            let handle = host.connect("fixture-only").await.unwrap();
            phases.record("host-connect-returned");
            phases.record("teardown-requested");
            match mode {
                0 => drop(handle),
                1 => handle.close().await.unwrap(),
                2 => {
                    let mut closing = Box::pin(handle.close());
                    assert!(futures_util::poll!(closing.as_mut()).is_pending());
                    drop(closing);
                }
                _ => handle.await.unwrap(),
            }
            phases.record("host-teardown-returned");
            let already_finished = relay.is_finished();
            let result = relay.await.unwrap();
            phases.record("peer-join-returned");
            let category = match &result {
                Ok(()) => "ok",
                Err(russh::Error::IO(e)) if e.kind() == io::ErrorKind::ConnectionReset => "connection-reset",
                Err(russh::Error::IO(_)) => "other-io-error",
                Err(russh::Error::Disconnect) => "disconnect",
                Err(_) => "other-error",
            };
            eprintln!("lifecycle mode={mode}, peer_done_at_host_return={already_finished}, outcome={category}, stages={:?}", phases.events.lock().unwrap());
            assert!(result.is_ok(), "relay teardown mode={mode}: {category}");
        }).await.expect("relay remained connected after handle teardown");
    }
}

include!("shutdown_review_tests.rs");
