// Production-path regressions adapted from independent reviewer ctx_39f0f4bfe438.
// All peers and credentials are local fixtures.
#[tokio::test]
async fn review_tcp_errors_and_full_close_release_socket() {
    timeout(DEADLINE, async {
        for mode in 0..3 {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let (client, mut incoming, task) = inner().await;
            let mut channel = client
                .channel_open_direct_tcpip("127.0.0.1", port.into(), "127.0.0.1", 0)
                .await
                .unwrap();
            let connection = incoming.recv().await.unwrap();
            let forwarding = if mode == 0 {
                drop(listener); // both loopback connection attempts fail
                tokio::spawn(forward_connection_to_tcp(port, connection))
            } else {
                let forwarding = tokio::spawn(forward_connection_to_tcp(port, connection));
                let (mut socket, _) = listener.accept().await.unwrap();
                if mode == 1 {
                    // A real reset: close the TCP socket with unread data.
                    channel.data(b"unread-request".as_slice()).await.unwrap();
                    let mut byte = [0];
                    assert_eq!(socket.peek(&mut byte).await.unwrap(), 1);
                    drop(socket);
                } else {
                    channel.close().await.unwrap();
                    let mut bytes = Vec::new();
                    socket.read_to_end(&mut bytes).await.unwrap();
                    assert!(bytes.is_empty());
                }
                forwarding
            };
            let error = timeout(Duration::from_secs(2), forwarding)
                .await
                .unwrap_or_else(|_| panic!("forwarder mode {mode} did not complete"))
                .unwrap()
                .expect_err("transport failure/cancellation was reported as success");
            match mode {
                0 => assert_eq!(error.kind(), io::ErrorKind::ConnectionRefused),
                1 => assert_eq!(error.kind(), io::ErrorKind::ConnectionReset),
                _ => assert_eq!(error.kind(), io::ErrorKind::BrokenPipe),
            }
            if mode != 2 {
                let mut closes = 0;
                while let Some(message) = timeout(Duration::from_secs(2), channel.wait())
                    .await
                    .unwrap_or_else(|_| {
                        panic!("channel mode {mode} did not close after {closes} closes")
                    })
                {
                    if matches!(message, russh::ChannelMsg::Close) {
                        closes += 1;
                    }
                }
                assert_eq!(closes, 1);
            }
            // After locally initiating close, russh removes the established
            // channel and does not deliver its peer's acknowledgement through
            // Channel::wait. The TCP EOF and joined forwarder above prove that
            // path's cleanup; modes 0/1 count automatic closes to exhaustion.
            client
                .disconnect(russh::Disconnect::ByApplication, "done", "en")
                .await
                .unwrap();
            task.await.unwrap().unwrap();
        }
    })
    .await
    .unwrap();
}
async fn reviewer_packet_read<R: AsyncRead + Unpin>(r: &mut R) -> Option<Vec<u8>> {
    let n = r.read_u32().await.ok()? as usize;
    assert!((5..=262200).contains(&n));
    let pad = r.read_u8().await.ok()? as usize;
    let mut b = vec![0; n - 1];
    r.read_exact(&mut b).await.ok()?;
    b.truncate(b.len() - pad);
    Some(b)
}
async fn reviewer_packet_write<W: AsyncWrite + Unpin>(w: &mut W, b: &[u8]) -> io::Result<()> {
    let mut pad = 8 - ((b.len() + 5) % 8);
    if pad < 4 {
        pad += 8;
    }
    w.write_u32((1 + b.len() + pad) as u32).await?;
    w.write_u8(pad as u8).await?;
    w.write_all(b).await?;
    w.write_all(&vec![0; pad]).await?;
    w.flush().await
}
fn reviewer_string(b: &mut Vec<u8>, s: &[u8]) {
    b.extend_from_slice(&(s.len() as u32).to_be_bytes());
    b.extend_from_slice(s);
}

#[tokio::test]
async fn review_nested_shutdown_cancels_blocked_real_session() {
    for mode in 0..4 {
        timeout(DEADLINE,async {
        let listener=TcpListener::bind("127.0.0.1:0").await.unwrap();let address=listener.local_addr().unwrap();
        let (give_stream,get_stream)=oneshot::channel();
        let (peer_exit, mut peer_exit_rx) = oneshot::channel();
        let relay=tokio::spawn(async move {
            for turn in 0..2 {
                let (mut http,_)=listener.accept().await.unwrap();read_http(&mut http).await;
                let (status,body)=if turn==0 {(409,"{}".to_owned())} else {(200,serde_json::json!({"id":"fixture-relay","connectionMode":"TunnelRelay","hostId":"fixture","hostRelayUri":format!("ws://{address}/relay")}).to_string())};
                http.write_all(format!("HTTP/1.1 {status} Fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
            }
            let (socket,_)=listener.accept().await.unwrap();
            let websocket=tokio_tungstenite::accept_hdr_async(socket,RelayProtocol).await.unwrap();
            let mut rw=AsyncRWWebSocket::new(super::super::ws::AsyncRWWebSocketOptions {websocket,ping_interval:Duration::from_secs(60),ping_timeout:Duration::from_secs(10)});
            rw.write_all(b"SSH-2.0-reviewer-local\r\n").await.unwrap();rw.flush().await.unwrap();
            let mut id=Vec::new();loop {let b=rw.read_u8().await.unwrap();id.push(b);if b==b'\n'{break;}assert!(id.len()<256);}
            assert_eq!(reviewer_packet_read(&mut rw).await.unwrap()[0],20);
            let mut kex=vec![20];kex.extend_from_slice(&[0;16]);
            for n in [b"none".as_slice(),b"none",b"none",b"none",b"hmac-sha2-256",b"hmac-sha2-256",b"none",b"none",b"",b""] {reviewer_string(&mut kex,n);}
            kex.extend_from_slice(&[0;5]);reviewer_packet_write(&mut rw,&kex).await.unwrap();
            assert_eq!(reviewer_packet_read(&mut rw).await.unwrap(),[21]);reviewer_packet_write(&mut rw,&[21]).await.unwrap();
            let mut open=vec![90];reviewer_string(&mut open,b"client-ssh-session-stream");
            open.extend_from_slice(&7u32.to_be_bytes());open.extend_from_slice(&(1024u32*1024).to_be_bytes());open.extend_from_slice(&32768u32.to_be_bytes());
            reviewer_packet_write(&mut rw,&open).await.unwrap();
            let confirmation=reviewer_packet_read(&mut rw).await.unwrap();assert_eq!(confirmation[0],91);
            let channel=u32::from_be_bytes(confirmation[5..9].try_into().unwrap());
            let (nested,bridge)=duplex(1024*1024);give_stream.send(nested).unwrap();
            let (mut wire_r,mut wire_w)=tokio::io::split(rw);let (mut ssh_r,mut ssh_w)=tokio::io::split(bridge);
            let reader=tokio::spawn(async move {
                loop {
                    let packet = tokio::select! {
                        _ = &mut peer_exit_rx => break,
                        packet = reviewer_packet_read(&mut wire_r) => match packet { Some(packet) => packet, None => break },
                    };
                    match packet[0] {1|97=>break,94=>{let len=u32::from_be_bytes(packet[5..9].try_into().unwrap()) as usize;if ssh_w.write_all(&packet[9..9+len]).await.is_err(){break;}},_=>{}}
                }
                let _=ssh_w.shutdown().await;
            });
            let writer=tokio::spawn(async move {
                let mut bytes=vec![0;32768];
                while let Ok(n)=ssh_r.read(&mut bytes).await {if n==0 {break;}let mut p=vec![94];p.extend_from_slice(&channel.to_be_bytes());reviewer_string(&mut p,&bytes[..n]);if reviewer_packet_write(&mut wire_w,&p).await.is_err(){break;}}
            });
            let _=reader.await; writer.abort();let _=writer.await;
        });
        let mut host=RelayTunnelHost::new(TunnelLocator::Name("fixture".into()),management(address));host.proxy=None;
        let mut incoming=host.add_port_raw(&TunnelPort{port_number:4000,..Default::default()}).await.unwrap();
        let expected=host.host_keypair.public_key().clone();let handle=host.connect("fixture-only").await.unwrap();
        let mut client=russh::client::connect_stream(Arc::new(russh::client::Config::default()),get_stream.await.unwrap(),Peer(expected)).await.unwrap();
        assert!(client.authenticate_none("fixture").await.unwrap().success());
        let channel=client.channel_open_direct_tcpip("127.0.0.1",4000,"127.0.0.1",0).await.unwrap();
        let mut connection=incoming.recv().await.unwrap();
        for _ in 0..12 {channel.data(b"x".as_slice()).await.unwrap();}
        timeout(Duration::from_secs(2), async {
            while !connection.blocked_send.load(std::sync::atomic::Ordering::SeqCst) {
                tokio::task::yield_now().await;
            }
        }).await.expect("11th data callback did not block");
        assert_eq!(connection.receiver.len(), 10);
        match mode {
            0 => drop(handle),
            1 => handle.close().await.unwrap(),
            2 => {
                let mut closing = Box::pin(handle.close());
                assert!(futures_util::poll!(closing.as_mut()).is_pending());
                drop(closing);
            }
            _ => { peer_exit.send(()).unwrap(); handle.await.unwrap(); }
        }
        timeout(Duration::from_secs(2), async {
            while !connection.receiver.is_closed() {
                tokio::task::yield_now().await;
            }
        }).await.expect("actual handler retained its bounded sender");
        assert!(connection.handle.data(connection.channel, b"after-shutdown".as_slice()).await.is_err(), "actual russh task retained its input receiver");
        let mut drained = Vec::new();
        while let Some(bytes) = connection.recv().await { drained.extend(bytes); }
        assert_eq!(drained, vec![b'x'; 10], "already queued bytes still drain after cancellation");
        relay.await.unwrap();
        let _ = client.await; // forced transport cancellation, not graceful inner disconnect
    }).await.unwrap();
    }
}

// Reviewer-only additions in lifecycle_tests, all connections remain local.
#[tokio::test]
async fn review_tcp_half_close_keeps_response_direction() {
    timeout(DEADLINE, async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (client, incoming, task) = inner().await;
        let forwarder = tokio::spawn(forward_port_to_tcp(port, incoming));
        let mut channel = client
            .channel_open_direct_tcpip("127.0.0.1", port.into(), "127.0.0.1", 0)
            .await
            .unwrap();
        let tcp = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            socket.read_to_end(&mut bytes).await.unwrap();
            assert_eq!(bytes, b"request-body");
            socket.write_all(b"reply-after-request-eof").await.unwrap();
            socket.shutdown().await.unwrap();
        });
        channel.data(b"request-body".as_slice()).await.unwrap();
        channel.eof().await.unwrap();
        let mut response = Vec::new();
        while let Some(msg) = channel.wait().await {
            match msg {
                russh::ChannelMsg::Data { data } => response.extend_from_slice(&data),
                russh::ChannelMsg::Close => break,
                _ => {}
            }
        }
        tcp.await.unwrap();
        client
            .disconnect(russh::Disconnect::ByApplication, "done", "en")
            .await
            .unwrap();
        task.await.unwrap().unwrap();
        forwarder.await.unwrap();
        assert_eq!(
            response, b"reply-after-request-eof",
            "peer EOF must half-close local TCP writes and continue reading its response"
        );
    })
    .await
    .unwrap();
}
