// Copyright (c) Microsoft Corporation.
// Licensed under the MIT license.

use std::{
    collections::HashMap,
    env, io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    pin::Pin,
    sync::Arc,
    task::Poll,
    time::Duration,
};

use crate::{
    contracts::{TunnelConnectionMode, TunnelEndpoint, TunnelPort},
    management::{
        Authorization, HttpError, TunnelLocator, TunnelManagementClient, TunnelRequestOptions,
        NO_REQUEST_OPTIONS,
    },
};
use futures_util::{stream::FuturesUnordered, StreamExt};
use russh::keys::{ssh_key::private::RsaKeypair, PrivateKey};
use russh::server::Server as ServerTrait;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use uuid::Uuid;

use super::{
    errors::TunnelError,
    ws::{build_websocket_request, connect_directly, connect_via_proxy, AsyncRWWebSocket},
};

/// Mapping of port numbers to senders to which new port connections should be
/// sent. Shared by the host relay to each connected session.
type PortMap = HashMap<u32, mpsc::UnboundedSender<ForwardedPortConnection>>;

// WebSocket writes can arrive here as a single large frame. If we hand that
// whole buffer to russh and report it fully written, russh may queue data until
// the SSH channel window is exhausted before the caller gets another chance to
// poll and drain the other side. 32 KiB matches the SSH channel max packet size
// used by the relay, so each accepted write maps to at most one SSH packet.
// Reporting bounded chunks preserves normal AsyncWrite backpressure and lets
// large responses continue making progress.
const CHANNEL_WRITE_CHUNK_SIZE: usize = 32 * 1024;

// Shutdown-only budget for disconnect enqueue and transport drain together.
// An unresponsive transport is cancelled after this window, then joined.
const RELAY_SHUTDOWN_GRACE: Duration = Duration::from_secs(1);

/// The RelayTunnelHost can host connections via the tunneling service. After
/// creating it, you will generally want to run `connect()` to create a new
/// a new connection.
///
/// Note that, while ports can be added and remove dynamically from running
/// tunnels via the appropriate methods on the RelayTunnelHost, no ports will be
/// hosted until those methods are called.
pub struct RelayTunnelHost {
    pub proxy: Option<String>,
    locator: TunnelLocator,
    host_id: Uuid,
    ports_tx: watch::Sender<PortMap>,
    ports_rx: watch::Receiver<PortMap>,
    mgmt: TunnelManagementClient,
    host_keypair: PrivateKey,
    #[cfg(test)]
    shutdown_probe: Option<Arc<lifecycle_tests::OuterWriteProbe>>,
}

/// Hello friend. You're probably here because you want to change how tunnel
/// connections work! Here's how it works.
///
/// ## Overall Communication
///
/// Tunneling communicates via SSH over websockets. Data is sent fairly opaquely in
/// binary websocket messages. We use Tungstenite for the websocket, and then
/// wrap it into an AsyncRead/AsyncWrite type that we can give to the websocket
/// library, russh.
///
/// We then connect over SSH. Today, Tunneling doesn't require additional auth in
/// the SSH connection, and also has a somewhat non-standard "none" value for
/// its key exchange. This prevents many off-the-shelf SSH implementations from
/// working. Once a client connects to the other end of the tunnel, it'll
/// open a new Channel from the server (of type "client-ssh-session-stream").
///
/// The stream of data over this channel is actually an SSH client connection.
/// So, for each client, we create an SSH server instance, and do some more
/// work to make that channel AsyncRead/AsyncWrite as well. (Note that this
/// client actually does do a key exchange and it data is encrypted.) Once
/// established, the host (this program) requests the client to forward the
/// ports that it via `tcpip-forward` requests. Clients then open
/// `forwarded-tcpip` channels for each new connection.
///
/// ```text
///        ┌───────────┐     ┌───────┐      ┌───────┐
///        │Host (this)│     │Service│      │Client │
///        └─────┬─────┘     └───┬───┘      └───┬───┘
///              │ Connect as    │              │
///              ├─SSH client────▶              │
///              │               │  Connect to  │
///              │               ◀──service ws──┤
///              │   Create new  │              │
///              ◀───SSH tunnel──┤              │
///              │               │              │
///              │    SSH server handshake.     │
///              ├────(Service just proxies ────▶
///              │      traffic through)        │
///              │               │              │
///              ├────tcpip-forward for ports───▶
///              │               │              │
///              │               │              ◀───asked to
///              │               │              │   connect
///              ◀────create forwarded-tcpip ───┤
///      make    │            channel           │
/// local tcp ◀──┤               │              │
/// connection   │               │              │
///              ◀ ─ ─ ─ ─forward traffic─ ─ ─ ─▶
///              │               │              │
///              │               │              │
///              ▼               ▼              ▼
/// ```
///
/// ## How this Package Works
///
/// The RelayTunnelHost allows the consumer to `connect()` to a tunnel. It's legal
/// to call this in parallel (though not generally useful...) The host keeps
/// a map of the forwarded ports in a tokio watch channel, which allows
/// connected channels to update them in realtime. Each port also has a channel
/// on which incoming connections can be received.
///
/// When the client creates a new channel for a client, that's sent back on
/// a channel, where it's wrapepd in the "AsyncRWChannel" to provide
/// AsyncRead/Write traits, and then spawned in its own Tokio task.
///
/// It watches the ports list, and when new forwarded channels are made, it
/// wraps those in a ForwardedPortConnection struct, and sends those to the
/// channel on the port record.
///
/// Ports are handled by a client calling `add_port()` or `add_port_raw()`,
/// which either forward to a local TCP connection or return the
/// ForwardedPortConnection directly, respectively.
#[allow(dead_code)]
impl RelayTunnelHost {
    pub fn new(locator: TunnelLocator, mgmt: TunnelManagementClient) -> Self {
        let host_id = Uuid::new_v4();
        let (ports_tx, ports_rx) = watch::channel(HashMap::new());
        RelayTunnelHost {
            proxy: env::var("HTTPS_PROXY").or(env::var("https_proxy")).ok(),
            host_id,
            locator,
            ports_tx,
            ports_rx,
            mgmt,
            host_keypair: generate_host_key(),
            #[cfg(test)]
            shutdown_probe: None,
        }
    }

    /// Creates a connection and returns a handle to the tunnel relay. When
    /// created, the tunnel will forward all ports currently on the tunnel.
    /// The returned handle is a future that completes when the tunnel closes.
    /// For example:
    ///
    /// ```ignore
    /// let handle = relay.connect("host_token").await?;
    ///
    /// tokio::spawn(async move || {
    ///     loop {
    ///       tokio::select! {
    ///         port = add_port.recv() => handle.add_port(port).await?;
    ///         handle => break,
    ///       }
    ///     }
    /// });
    /// ```
    ///
    /// The handle may be dropped in order to disconnect from the relay, and
    /// will be closed if connection to the relay fails. Consumers should
    /// reconnect if this happens, and they can reconnect using the same
    /// RelayTunnelHost.
    pub async fn connect(&mut self, host_token: &str) -> Result<RelayHandle, TunnelError> {
        let (cnx, endpoint) = self.create_websocket(host_token).await?;
        let cnx = AsyncRWWebSocket::new(super::ws::AsyncRWWebSocketOptions {
            websocket: cnx,
            ping_interval: Duration::from_secs(60),
            ping_timeout: Duration::from_secs(10),
        });

        #[cfg(test)]
        let cnx = lifecycle_tests::OuterWriteGate(cnx, self.shutdown_probe.clone());

        let (client_session, mut rx) = RelayTunnelHost::make_ssh_client(cnx)
            .await
            .map_err(TunnelError::TunnelRelayDisconnected)?;
        let client_session = Arc::new(client_session);
        let (shutdown, mut shutdown_rx) = oneshot::channel();

        log::debug!("established host relay primary session");

        let mut channels = HashMap::new();
        let ports_rx = self.ports_rx.clone();
        let host_keypair = self.host_keypair.clone();
        let join = tokio::spawn(async move {
            let mut server = RelayTunnelHost::make_ssh_server(host_keypair.clone());
            let mut sessions = tokio::task::JoinSet::new();
            let requested = loop {
                tokio::select! {
                    _ = &mut shutdown_rx => break true,
                    result = sessions.join_next(), if !sessions.is_empty() => {
                        log_session_result(result);
                    },
                    op = rx.recv() => match op {
                        Some(ChannelOp::Open(id)) => {
                            let (rw, sender) = AsyncRWChannel::new(id, client_session.clone());
                            let (cancel, cancelled) = oneshot::channel();
                            let session = server.serve_stream(rw, ports_rx.clone(), cancelled);
                            sessions.spawn(session);
                            channels.insert(id, (sender, cancel));
                            log::info!("Opened new client on channel {}", id);
                        },
                        Some(ChannelOp::Close(id)) => {
                            channels.remove(&id);
                        },
                        Some(ChannelOp::Data(id, data)) => {
                            if let Some((ch, _)) = channels.get(&id) {
                                if ch.send(data).is_err() { // rx was dropped
                                    channels.remove(&id);
                                }
                            }
                        },
                        None => break false,
                    },
                }
            };

            // Clearing each owner sends cancellation even when the inner
            // handler is blocked on a consumer's full incoming queue.
            channels.clear();
            while let Some(result) = sessions.join_next().await {
                log_session_result(Some(result));
            }
            // All AsyncRWChannel owners have now ended. Wait for the actual
            // outer SSH task as well, rather than merely queuing disconnect.
            let session = match Arc::try_unwrap(client_session) {
                Ok(session) => session,
                Err(_) => unreachable!("nested session retained after join"),
            };
            shutdown_outer_session(session, requested).await
        });

        Ok(RelayHandle {
            endpoint,
            join,
            shutdown: Some(shutdown),
        })
    }

    /// Unregisters relay from the tunnel's list of hosts.
    pub async fn unregister(&self) -> Result<bool, TunnelError> {
        self.mgmt
            .delete_tunnel_endpoints(
                &self.locator,
                &format!("{}-relay", self.host_id),
                NO_REQUEST_OPTIONS,
            )
            .await
            .map_err(|e| TunnelError::HttpError {
                error: e,
                reason: "could not unregister relay",
            })
    }

    /// Adds a new port to the relay and returns a receiver for connections
    /// that are made to that port. This is a "low level" type that you can use
    /// if you want to deal with forwarding manually, but the `add_port` method
    /// is appropriate and simpler for most use cases.
    ///
    /// Calling this method multiple times with the same port will result in
    /// an error. Dropping the receiver **will not** remove the port, you must
    /// call `remove_port()` to do that.
    pub async fn add_port_raw(
        &self,
        port_to_add: &TunnelPort,
    ) -> Result<mpsc::UnboundedReceiver<ForwardedPortConnection>, TunnelError> {
        let n = port_to_add.port_number as u32;
        if self.ports_tx.borrow().get(&n).is_some() {
            return Err(TunnelError::PortAlreadyExists(n));
        }

        let tunnel_port = self
            .mgmt
            .create_tunnel_port(&self.locator, port_to_add, NO_REQUEST_OPTIONS)
            .await;

        match tunnel_port {
            // created the port:
            Ok(_) => {}
            // the port's already registered, nothing we need to do:
            Err(HttpError::ResponseError(e)) if e.status_code == 409 => {}
            Err(e) => {
                return Err(TunnelError::HttpError {
                    error: e,
                    reason: "failed to add port to tunnel",
                })
            }
        }

        let (tx, rx) = mpsc::unbounded_channel();
        let inserted = self.ports_tx.send_if_modified(|v| {
            if let std::collections::hash_map::Entry::Vacant(entry) = v.entry(n) {
                entry.insert(tx);
                true
            } else {
                false
            }
        });
        if !inserted {
            return Err(TunnelError::PortAlreadyExists(n));
        }

        Ok(rx)
    }

    /// Adds a new port to the tunnel and forwards TCP/IP connections made
    /// over that port to the local machine. Calling this method multiple times
    /// with the same port will result in an error.
    pub async fn add_port(&self, port_to_add: &TunnelPort) -> Result<(), TunnelError> {
        let rx = self.add_port_raw(port_to_add).await?;
        tokio::spawn(forward_port_to_tcp(port_to_add.port_number, rx));
        Ok(())
    }

    /// Removes a port from the tunnel connection. Any channel returned from
    /// `add_port_raw`, and any connections made within `add_port`, will close
    /// shortly after this is called.
    pub async fn remove_port(&self, port_number: u16) -> Result<(), TunnelError> {
        self.mgmt
            .delete_tunnel_port(&self.locator, port_number, NO_REQUEST_OPTIONS)
            .await
            .map_err(|e| TunnelError::HttpError {
                error: e,
                reason: "failed to remove port from tunnel",
            })?;

        self.ports_tx.send_modify(|v| {
            v.remove(&(port_number as u32));
        });

        Ok(())
    }

    fn make_ssh_server(keypair: PrivateKey) -> Server {
        let c = russh::server::Config {
            inactivity_timeout: None,
            auth_rejection_time: std::time::Duration::from_secs(5),
            keys: vec![keypair],
            window_size: 1024 * 1024,
            preferred: russh::Preferred {
                // The previous SDK offered the RSA key only with SHA-2.
                key: std::borrow::Cow::Borrowed(&[
                    russh::keys::Algorithm::Rsa {
                        hash: Some(russh::keys::HashAlg::Sha512),
                    },
                    russh::keys::Algorithm::Rsa {
                        hash: Some(russh::keys::HashAlg::Sha256),
                    },
                ]),
                ..russh::Preferred::COMPRESSED
            },
            limits: russh::Limits {
                rekey_read_limit: usize::MAX,
                rekey_time_limit: Duration::MAX,
                rekey_write_limit: usize::MAX,
            },
            ..Default::default()
        };

        let config = Arc::new(c);
        Server { config }
    }

    fn host_public_keys_for_endpoint(&self) -> Vec<String> {
        encode_host_public_keys(&self.host_keypair)
    }

    async fn make_ssh_client(
        rw: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    ) -> Result<
        (
            russh::client::Handle<Client>,
            mpsc::UnboundedReceiver<ChannelOp>,
        ),
        russh::Error,
    > {
        let config = russh::client::Config {
            anonymous: true,
            window_size: 1024 * 1024 * 5,
            preferred: russh::Preferred {
                kex: std::borrow::Cow::Borrowed(&[russh::kex::NONE]),
                key: std::borrow::Cow::Borrowed(&[]),
                cipher: std::borrow::Cow::Borrowed(&[russh::cipher::NONE]),
                mac: russh::Preferred::DEFAULT.mac,
                compression: std::borrow::Cow::Borrowed(&[russh::compression::NONE]),
                ..russh::Preferred::DEFAULT
            },
            limits: russh::Limits {
                rekey_read_limit: 1024 * 1024 * 8,
                rekey_time_limit: std::time::Duration::from_secs(60),
                rekey_write_limit: 1024 * 1024 * 8,
            },
            ..Default::default()
        };

        let config = Arc::new(config);
        let (client, rx) = Client::new();
        let session = russh::client::connect_stream(config, rw, client).await?;

        Ok((session, rx))
    }

    async fn create_websocket(
        &self,
        host_token: &str,
    ) -> Result<(WebSocketStream<MaybeTlsStream<TcpStream>>, TunnelEndpoint), TunnelError> {
        let endpoint = self
            .mgmt
            .update_tunnel_relay_endpoints(
                &self.locator,
                &TunnelEndpoint {
                    id: Some(format!("{}-relay", self.host_id)),
                    connection_mode: TunnelConnectionMode::TunnelRelay,
                    host_id: self.host_id.to_string(),
                    host_public_keys: self.host_public_keys_for_endpoint(),
                    port_uri_format: None,
                    port_ssh_command_format: None,
                    ssh_gateway_public_key: None,
                    tunnel_ssh_command: None,
                    tunnel_uri: None,
                    local_network_tunnel_endpoint: Default::default(),
                    tunnel_relay_tunnel_endpoint: Default::default(),
                },
                &TunnelRequestOptions {
                    authorization: Some(Authorization::Tunnel(host_token.to_string())),
                    ..TunnelRequestOptions::default()
                },
            )
            .await
            .map_err(|e| TunnelError::HttpError {
                error: e,
                reason: "failed to update tunnel endpoint for hosting",
            })?;

        let url = endpoint
            .tunnel_relay_tunnel_endpoint
            .host_relay_uri
            .as_deref()
            .ok_or(TunnelError::MissingHostEndpoint)?;

        let req = build_websocket_request(
            url,
            &[
                ("Sec-WebSocket-Protocol", "tunnel-relay-host"),
                ("Authorization", &format!("tunnel {}", host_token)),
                ("User-Agent", self.mgmt.user_agent.to_str().unwrap()),
            ],
        )?;

        let cnx = if let Some(proxy) = &self.proxy {
            log::debug!("connecting via http_proxy on {}", proxy);
            connect_via_proxy(req, proxy).await?
        } else {
            connect_directly(req).await?
        };

        Ok((cnx, endpoint))
    }
}

/// Encodes the host's public key(s) for advertisement in a TunnelEndpoint.
///
/// We use the canonical SSH wire-format encoding of the public key (for RSA,
/// this is the canonical "ssh-rsa" wire blob, independent of the negotiated
/// RSA signature hash (SHA-256 or SHA-512).
fn encode_host_public_keys(keypair: &PrivateKey) -> Vec<String> {
    vec![keypair
        .public_key()
        .to_openssh()
        .expect("encode host public key")
        .split_whitespace()
        .nth(1)
        .expect("public key base64")
        .to_owned()]
}

fn generate_host_key() -> PrivateKey {
    RsaKeypair::random(&mut rand10::rng(), 2048)
        .expect("expected to generate rsa keypair")
        .into()
}

/// Type returned in a channel from `add_forwarded_port_raw`, implementing
/// `AsyncRead` and `AsyncWrite`.
pub struct ForwardedPortConnection {
    port: u32,
    channel: russh::ChannelId,
    handle: russh::server::Handle,
    receiver: mpsc::Receiver<Vec<u8>>,
    closed: oneshot::Receiver<()>,
    #[cfg(test)]
    blocked_send: Arc<std::sync::atomic::AtomicBool>,
}

impl ForwardedPortConnection {
    /// Queues data for the session. Success does not imply delivery to the peer.
    /// If the session queue is closed, returns the data that could not be queued.
    pub async fn send(&mut self, d: &[u8]) -> Result<(), mpsc::error::SendError<Vec<u8>>> {
        self.handle
            .data(self.channel, d.to_vec())
            .await
            .map_err(|data| mpsc::error::SendError(data.to_vec()))
    }

    /// Receives data from the connection, returning None when it's closed.
    pub async fn recv(&mut self) -> Option<Vec<u8>> {
        self.receiver.recv().await
    }

    /// Closes the forwarded connection.
    pub async fn close(self) {
        self.handle.close(self.channel).await.ok();
    }

    /// Returns an AsyncRead/AsyncWrite implementation for the connection.
    pub fn into_rw(self) -> ForwardedPortRW {
        let (w, r) = self.into_split();
        ForwardedPortRW(r, w)
    }

    /// Returns a split AsyncRead/AsyncWrite half for the connection.
    pub fn into_split(self) -> (ForwardedPortWriter, ForwardedPortReader) {
        (
            ForwardedPortWriter {
                channel: self.channel,
                handle: self.handle,
                is_write_fut_valid: false,
                write_len: 0,
                write_fut: tokio_util::sync::ReusableBoxFuture::new(make_server_write_fut(None)),
            },
            ForwardedPortReader {
                receiver: self.receiver,
                readbuf: super::io::ReadBuffer::default(),
            },
        )
    }
}

/// AsyncWrite implementation that can be obtained from the ForwardedPortConnection.
pub struct ForwardedPortWriter {
    channel: russh::ChannelId,
    handle: russh::server::Handle,
    is_write_fut_valid: bool,
    write_len: usize,
    write_fut: tokio_util::sync::ReusableBoxFuture<'static, Result<(), Vec<u8>>>,
}

/// Makes a future that writes to the russh handle. This general approach was
/// taken from https://docs.rs/tokio-util/0.7.3/tokio_util/sync/struct.PollSender.html
/// This is just like make_client_write_fut, but for clients (they don't share a trait...)
async fn make_server_write_fut(
    data: Option<(russh::server::Handle, russh::ChannelId, Vec<u8>)>,
) -> Result<(), Vec<u8>> {
    match data {
        Some((client, id, data)) => client.data(id, data).await.map_err(|data| data.to_vec()),
        None => unreachable!("this future should not be pollable in this state"),
    }
}

impl AsyncWrite for ForwardedPortWriter {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> Poll<Result<usize, io::Error>> {
        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }

        if !self.is_write_fut_valid {
            let handle = self.handle.clone();
            let id = self.channel;
            let write_len = buf.len().min(CHANNEL_WRITE_CHUNK_SIZE);
            self.write_len = write_len;
            self.write_fut.set(make_server_write_fut(Some((
                handle,
                id,
                buf[..write_len].to_vec(),
            ))));
            self.is_write_fut_valid = true;
        }

        let write_len = self.write_len;
        self.poll_flush(cx).map(|r| r.map(|_| write_len))
    }

    fn poll_flush(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> Poll<Result<(), io::Error>> {
        if !self.is_write_fut_valid {
            return Poll::Ready(Ok(()));
        }

        match self.write_fut.poll(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Ok(_)) => {
                self.is_write_fut_valid = false;
                Poll::Ready(Ok(()))
            }
            Poll::Ready(Err(_)) => {
                self.is_write_fut_valid = false;
                Poll::Ready(Err(io::Error::other("EOF")))
            }
        }
    }

    fn poll_shutdown(
        self: Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> Poll<Result<(), io::Error>> {
        Poll::Ready(Ok(()))
    }
}

/// AsyncRead implementation that can be obtained from the ForwardedPortConnection.
pub struct ForwardedPortReader {
    receiver: mpsc::Receiver<Vec<u8>>,
    readbuf: super::io::ReadBuffer,
}

impl AsyncRead for ForwardedPortReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        if let Some((v, s)) = self.readbuf.take_data() {
            return self.readbuf.put_data(buf, v, s);
        }

        loop {
            match self.receiver.poll_recv(cx) {
                Poll::Ready(Some(msg)) if msg.is_empty() => continue,
                Poll::Ready(Some(msg)) => return self.readbuf.put_data(buf, msg, 0),
                Poll::Ready(None) => return Poll::Ready(Ok(())),
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

pub struct ForwardedPortRW(ForwardedPortReader, ForwardedPortWriter);

impl AsyncRead for ForwardedPortRW {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, buf)
    }
}

impl AsyncWrite for ForwardedPortRW {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> Poll<Result<usize, io::Error>> {
        Pin::new(&mut self.1).poll_write(cx, buf)
    }
    fn poll_flush(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> Poll<Result<(), io::Error>> {
        Pin::new(&mut self.1).poll_flush(cx)
    }
    fn poll_shutdown(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> Poll<Result<(), io::Error>> {
        Pin::new(&mut self.1).poll_shutdown(cx)
    }
}

#[derive(Clone)]
struct Server {
    config: Arc<russh::server::Config>,
}

async fn shutdown_outer_session(
    mut session: russh::client::Handle<Client>,
    requested: bool,
) -> Result<(), russh::Error> {
    let graceful = async {
        let result = if requested {
            session
                .disconnect(russh::Disconnect::ByApplication, "going away", "en")
                .await
        } else {
            Ok(())
        };
        if let Err(error) = (&mut session).await {
            log::debug!("primary session ended: {error}");
        }
        result
    };
    match tokio::time::timeout(RELAY_SHUTDOWN_GRACE, graceful).await {
        Ok(result) => result,
        Err(_) => {
            log::warn!("relay shutdown exceeded grace period; cancelling actual primary session");
            session.abort();
            // Abort cancels inside the real task, including a Pending write.
            // Joining here waits for that task's transport/handler to drop.
            let _ = (&mut session).await;
            Err(russh::Error::IO(io::Error::new(
                io::ErrorKind::TimedOut,
                "relay graceful shutdown timed out; primary session cancelled",
            )))
        }
    }
}

fn log_session_result(result: Option<Result<Result<(), russh::Error>, tokio::task::JoinError>>) {
    match result {
        Some(Ok(Err(error))) => log::debug!("nested session ended: {error}"),
        Some(Err(error)) => log::error!("nested session task failed: {error}"),
        _ => {}
    }
}

// Own the cancellation of the actual russh task even if its SDK supervisor is
// dropped. Normal completion and explicit cancellation both await that task.
struct OwnedServerSession(russh::server::RunningSession<ServerHandle>);
impl Drop for OwnedServerSession {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Server {
    #[cfg(test)]
    pub fn run_stream(
        &mut self,
        rw: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
        ports: watch::Receiver<PortMap>,
    ) -> JoinHandle<Result<(), russh::Error>> {
        let (keepalive, cancelled) = oneshot::channel();
        let task = self.serve_stream(rw, ports, cancelled);
        tokio::spawn(async move {
            let _keepalive = keepalive;
            task.await
        })
    }

    fn serve_stream(
        &mut self,
        rw: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
        mut ports: watch::Receiver<PortMap>,
        mut cancelled: oneshot::Receiver<()>,
    ) -> impl std::future::Future<Output = Result<(), russh::Error>> + Send + 'static {
        let mut server_session = self.new_client(None);
        let mut server_connection_rx = server_session.take_rx().expect("expected to have tx");
        let authed_tx = server_session.take_authed().expect("expected to have tx");

        let config = self.config.clone();
        async move {
            log::debug!("starting to serve host relay client session");
            let session = match tokio::select! {
                _ = &mut cancelled => return Ok(()),
                result = russh::server::run_stream(config, rw, server_session) => result,
            } {
                Ok(s) => s,
                Err(e) => {
                    log::error!("error handshaking session: {}", e);
                    return Err(e);
                }
            };

            let mut session = OwnedServerSession(session);
            let handle = session.0.handle();
            let serving = async move {
                if authed_tx.await.is_err() {
                    log::debug!("connection closed before auth");
                    return Ok::<(), russh::Error>(()); // session closed
                }

                log::debug!("host relay client session successfully authed");
                let mut known_ports: PortMap = HashMap::new();

                loop {
                    tokio::select! {
                        cnx = server_connection_rx.recv() => match cnx {
                            Some(cnx) => {
                                if let Some(p) = known_ports.get(&cnx.port) {
                                    p.send(cnx).ok(); // ignore error, could have dropped in the meantime
                                } else {
                                    log::debug!("rejecting connection to unknown port {}", cnx.port);
                                    cnx.close().await;
                                }
                            },
                            None => {
                                log::debug!("no more connections on host relay client session, ending");
                                return Ok(());
                            },
                        },
                        changed = ports.changed() => {
                            if changed.is_err() { return Ok(()); }
                            let new_ports = ports.borrow().clone();
                            for port in new_ports.keys() {
                                if !known_ports.contains_key(port) {
                                    handle.forward_tcpip("127.0.0.1".to_string(), *port).await.ok();
                                }
                            }
                            for port in known_ports.keys() {
                                if !new_ports.contains_key(port) {
                                    handle.cancel_forward_tcpip("127.0.0.1".to_string(), *port).await.ok();
                                }
                            }

                            known_ports = new_ports;
                        },
                    }
                }
            };
            tokio::select! {
                result = &mut session.0 => return result,
                _ = &mut cancelled => {},
                result = serving => result?,
            }
            session.0.abort();
            (&mut session.0).await
        }
    }
}

/// Connects connections that are sent to the receiver to TCP services locally.
/// Runs until the receiver is closed (usually via `delete_port()`).
async fn forward_port_to_tcp(port: u16, mut rx: mpsc::UnboundedReceiver<ForwardedPortConnection>) {
    let mut connections = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            result = connections.join_next(), if !connections.is_empty() => {
                match result {
                    Some(Err(error)) => log::error!("forwarding task failed: {error}"),
                    Some(Ok(Err(error))) => log::debug!("forwarding port {port} ended: {error}"),
                    _ => {}
                }
            }
            connection = rx.recv() => match connection {
                Some(connection) => { connections.spawn(forward_connection_to_tcp(port, connection)); }
                None => break,
            }
        }
    }
    // Port removal stops accepting connections; existing connections retain
    // their lifetime until the peer closes or their owning SSH session ends.
    while let Some(result) = connections.join_next().await {
        match result {
            Err(error) => log::error!("forwarding task failed: {error}"),
            Ok(Err(error)) => log::debug!("forwarding port {port} ended: {error}"),
            Ok(Ok(())) => {}
        }
    }
}

async fn forward_connection_to_tcp(
    port: u16,
    mut connection: ForwardedPortConnection,
) -> io::Result<()> {
    let handle = connection.handle.clone();
    let channel = connection.channel;
    let copying = async {
        let ipv4 = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
        let ipv6 = SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), port);
        let mut attempts = FuturesUnordered::new();
        attempts.push(TcpStream::connect(ipv4));
        attempts.push(TcpStream::connect(ipv6));
        let stream = loop {
            match attempts.next().await.expect("two connection attempts") {
                Ok(stream) => break stream,
                Err(error) if attempts.is_empty() => return Err(error),
                Err(_) => {}
            }
        };
        // Cancel the losing connection attempt before copying application data.
        drop(attempts);
        let (mut read, mut write) = stream.into_split();
        let to_tcp = async {
            while let Some(data) = connection.receiver.recv().await {
                write.write_all(&data).await?;
            }
            // SSH EOF closes only TCP's write direction. The service can still
            // produce its response after observing that EOF.
            write.shutdown().await
        };
        let to_ssh = async {
            let mut bytes = vec![0; 64 * 1024];
            loop {
                let n = read.read(&mut bytes).await?;
                if n == 0 {
                    return handle.eof(channel).await.map_err(|_| {
                        io::Error::new(io::ErrorKind::BrokenPipe, "SSH session closed before EOF")
                    });
                }
                handle
                    .data(channel, bytes[..n].to_vec())
                    .await
                    .map_err(|_| {
                        io::Error::new(io::ErrorKind::BrokenPipe, "SSH session closed during data")
                    })?;
            }
        };
        tokio::try_join!(to_tcp, to_ssh)?;
        Ok::<(), io::Error>(())
    };
    let result = tokio::select! {
        result = copying => result,
        // Full channel/session closure cancels connection attempts, reads and
        // blocked writes. EOF alone deliberately leaves this signal alive.
        _ = &mut connection.closed => Err(io::Error::new(io::ErrorKind::BrokenPipe, "SSH channel or session closed")),
    };
    connection.close().await;
    result
}
impl ServerTrait for Server {
    type Handler = ServerHandle;
    fn new_client(&mut self, _: Option<std::net::SocketAddr>) -> ServerHandle {
        ServerHandle::new()
    }
}

struct ServerHandle {
    authed_tx: Option<oneshot::Sender<()>>,
    authed_rx: Option<oneshot::Receiver<()>>,
    cnx_tx: mpsc::UnboundedSender<ForwardedPortConnection>,
    cnx_rx: Option<mpsc::UnboundedReceiver<ForwardedPortConnection>>,
    channel_senders: HashMap<russh::ChannelId, mpsc::Sender<Vec<u8>>>,
    channel_closers: HashMap<russh::ChannelId, oneshot::Sender<()>>,
    #[cfg(test)]
    blocked_sends: HashMap<russh::ChannelId, Arc<std::sync::atomic::AtomicBool>>,
}

impl ServerHandle {
    pub fn new() -> Self {
        let (authed_tx, authed_rx) = oneshot::channel();
        let (cnx_tx, cnx_rx) = mpsc::unbounded_channel();
        Self {
            authed_rx: Some(authed_rx),
            authed_tx: Some(authed_tx),
            cnx_rx: Some(cnx_rx),
            cnx_tx,
            channel_senders: HashMap::new(),
            channel_closers: HashMap::new(),
            #[cfg(test)]
            blocked_sends: HashMap::new(),
        }
    }

    /// Takes the receiver from a newly-created handle.
    pub fn take_rx(&mut self) -> Option<mpsc::UnboundedReceiver<ForwardedPortConnection>> {
        self.cnx_rx.take()
    }

    /// Takes the receiver from a newly-created handle.
    pub fn take_authed(&mut self) -> Option<oneshot::Receiver<()>> {
        self.authed_rx.take()
    }
}

impl russh::server::Handler for ServerHandle {
    type Error = russh::Error;

    async fn channel_eof(
        &mut self,
        channel: russh::ChannelId,
        _session: &mut russh::server::Session,
    ) -> Result<(), Self::Error> {
        // Drop only the incoming sender: buffered data drains before EOF and
        // the caller may still send a response on the other half.
        self.channel_senders.remove(&channel);
        Ok(())
    }

    async fn channel_close(
        &mut self,
        channel: russh::ChannelId,
        _session: &mut russh::server::Session,
    ) -> Result<(), Self::Error> {
        self.channel_senders.remove(&channel);
        self.channel_closers.remove(&channel);
        Ok(())
    }

    async fn auth_succeeded(
        &mut self,
        _session: &mut russh::server::Session,
    ) -> Result<(), Self::Error> {
        if let Some(tx) = self.authed_tx.take() {
            tx.send(()).ok();
        }
        Ok(())
    }

    /// Connecting clients will use "none" auth on their channels.
    async fn auth_none(&mut self, _: &str) -> Result<russh::server::Auth, Self::Error> {
        Ok(russh::server::Auth::Accept)
    }

    async fn channel_open_forwarded_tcpip(
        &mut self,
        channel: russh::Channel<russh::server::Msg>,
        _host_to_connect: &str,
        port_to_connect: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: russh::server::ChannelOpenHandle,
        session: &mut russh::server::Session,
    ) -> Result<(), Self::Error> {
        let (sender, receiver) = mpsc::channel(10);
        let (close, closed) = oneshot::channel();
        #[cfg(test)]
        let blocked_send = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let txd = self.cnx_tx.send(ForwardedPortConnection {
            port: port_to_connect,
            channel: channel.id(),
            handle: session.handle(),
            receiver,
            closed,
            #[cfg(test)]
            blocked_send: blocked_send.clone(),
        });
        if txd.is_ok() {
            self.channel_senders.insert(channel.id(), sender);
            self.channel_closers.insert(channel.id(), close);
            #[cfg(test)]
            self.blocked_sends.insert(channel.id(), blocked_send);
        }

        reply.accept().await;
        Ok(())
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: russh::Channel<russh::server::Msg>,
        _host_to_connect: &str,
        port_to_connect: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: russh::server::ChannelOpenHandle,
        session: &mut russh::server::Session,
    ) -> Result<(), Self::Error> {
        let (sender, receiver) = mpsc::channel(10);
        let (close, closed) = oneshot::channel();
        #[cfg(test)]
        let blocked_send = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let txd = self.cnx_tx.send(ForwardedPortConnection {
            port: port_to_connect,
            channel: channel.id(),
            handle: session.handle(),
            receiver,
            closed,
            #[cfg(test)]
            blocked_send: blocked_send.clone(),
        });
        if txd.is_ok() {
            self.channel_senders.insert(channel.id(), sender);
            self.channel_closers.insert(channel.id(), close);
            #[cfg(test)]
            self.blocked_sends.insert(channel.id(), blocked_send);
        }

        reply.accept().await;
        Ok(())
    }

    async fn data(
        &mut self,
        channel: russh::ChannelId,
        data: &[u8],
        _session: &mut russh::server::Session,
    ) -> Result<(), Self::Error> {
        let data_vec = data.to_vec();
        if let Some(sender) = self.channel_senders.get(&channel) {
            #[cfg(test)]
            self.blocked_sends[&channel]
                .store(sender.capacity() == 0, std::sync::atomic::Ordering::SeqCst);
            if sender.send(data_vec).await.is_err() {
                self.channel_senders.remove(&channel);
            }
            #[cfg(test)]
            self.blocked_sends[&channel].store(false, std::sync::atomic::Ordering::SeqCst);
        }
        Ok(())
    }
}

/// Type sent from the Handler back to the processing queue. This can be a
/// channel starting or stopping, or data on a channel.
#[derive(Debug)]
enum ChannelOp {
    Open(russh::ChannelId),
    Close(russh::ChannelId),
    Data(russh::ChannelId, Vec<u8>),
}

/// The Client implements the russh handler for the main SSH session on which
/// connections will come in via channels.
struct Client {
    sender: mpsc::UnboundedSender<ChannelOp>,
}

impl Client {
    pub fn new() -> (Self, mpsc::UnboundedReceiver<ChannelOp>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Client { sender: tx }, rx)
    }
}

impl russh::client::Handler for Client {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        _server_public_key: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }

    async fn should_accept_unknown_server_channel(
        &mut self,
        _channel: russh::ChannelId,
        channel_type: &str,
    ) -> bool {
        channel_type == "client-ssh-session-stream"
    }

    async fn server_channel_open_unknown(
        &mut self,
        channel: russh::Channel<russh::client::Msg>,
        reply: russh::client::ChannelOpenHandle,
        _session: &mut russh::client::Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        self.sender.send(ChannelOp::Open(channel.id())).ok();
        Ok(())
    }

    async fn channel_close(
        &mut self,
        channel: russh::ChannelId,
        _session: &mut russh::client::Session,
    ) -> Result<(), Self::Error> {
        self.sender.send(ChannelOp::Close(channel)).ok();
        Ok(())
    }

    async fn data(
        &mut self,
        channel: russh::ChannelId,
        data: &[u8],
        _session: &mut russh::client::Session,
    ) -> Result<(), Self::Error> {
        self.sender
            .send(ChannelOp::Data(channel, data.to_vec()))
            .ok();
        Ok(())
    }
}

/// AsyncRead/AsyncWrite for converting SSH Channels into AsyncRead/AsyncWrite.
struct AsyncRWChannel {
    id: russh::ChannelId,
    session: Arc<russh::client::Handle<Client>>,
    incoming: mpsc::UnboundedReceiver<Vec<u8>>,

    readbuf: super::io::ReadBuffer,

    is_write_fut_valid: bool,
    write_len: usize,
    write_fut: tokio_util::sync::ReusableBoxFuture<'static, Result<(), Vec<u8>>>,
}

impl AsyncRWChannel {
    pub fn new(
        id: russh::ChannelId,
        session: Arc<russh::client::Handle<Client>>,
    ) -> (Self, mpsc::UnboundedSender<Vec<u8>>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (
            AsyncRWChannel {
                id,
                session,
                incoming: rx,
                readbuf: super::io::ReadBuffer::default(),
                is_write_fut_valid: false,
                write_len: 0,
                write_fut: tokio_util::sync::ReusableBoxFuture::new(make_client_write_fut(None)),
            },
            tx,
        )
    }
}

/// Makes a future that writes to the russh handle. This general approach was
/// taken from https://docs.rs/tokio-util/0.7.3/tokio_util/sync/struct.PollSender.html
/// This is just like make_server_write_fut, but for clients (they don't share a trait...)
async fn make_client_write_fut(
    data: Option<(
        Arc<russh::client::Handle<Client>>,
        russh::ChannelId,
        Vec<u8>,
    )>,
) -> Result<(), Vec<u8>> {
    match data {
        Some((client, id, data)) => client.data(id, data).await.map_err(|data| data.to_vec()),
        None => unreachable!("this future should not be pollable in this state"),
    }
}

impl AsyncWrite for AsyncRWChannel {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> Poll<Result<usize, io::Error>> {
        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }

        if !self.is_write_fut_valid {
            let session = self.session.clone();
            let id = self.id;
            let write_len = buf.len().min(CHANNEL_WRITE_CHUNK_SIZE);
            self.write_len = write_len;
            self.write_fut.set(make_client_write_fut(Some((
                session,
                id,
                buf[..write_len].to_vec(),
            ))));
            self.is_write_fut_valid = true;
        }

        let write_len = self.write_len;
        self.poll_flush(cx).map(|r| r.map(|_| write_len))
    }

    fn poll_flush(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> Poll<Result<(), io::Error>> {
        if !self.is_write_fut_valid {
            return Poll::Ready(Ok(()));
        }

        match self.write_fut.poll(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Ok(_)) => {
                self.is_write_fut_valid = false;
                Poll::Ready(Ok(()))
            }
            Poll::Ready(Err(_)) => {
                self.is_write_fut_valid = false;
                Poll::Ready(Err(io::Error::other("EOF")))
            }
        }
    }

    fn poll_shutdown(
        self: Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> Poll<Result<(), io::Error>> {
        Poll::Ready(Ok(()))
    }
}

impl AsyncRead for AsyncRWChannel {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        if let Some((v, s)) = self.readbuf.take_data() {
            return self.readbuf.put_data(buf, v, s);
        }

        loop {
            match self.incoming.poll_recv(cx) {
                Poll::Ready(Some(msg)) if msg.is_empty() => continue,
                Poll::Ready(Some(msg)) => return self.readbuf.put_data(buf, msg, 0),
                Poll::Ready(None) => return Poll::Ready(Ok(())),
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

pub struct RelayHandle {
    endpoint: TunnelEndpoint,
    shutdown: Option<oneshot::Sender<()>>,
    join: JoinHandle<Result<(), russh::Error>>,
}

impl RelayHandle {
    /// Gets the endpoint this relay is connected to.
    pub fn endpoint(&self) -> &TunnelEndpoint {
        &self.endpoint
    }

    /// Closes the tunnel and waits for its SSH tasks to end. After cancelling
    /// nested sessions, disconnect enqueue and outer transport drain share a
    /// one-second grace period. A blocked outer task is cancelled and joined,
    /// returning a TimedOut I/O error rather than graceful success.
    pub async fn close(mut self) -> Result<(), TunnelError> {
        self.request_shutdown();
        match (&mut self.join).await {
            Ok(result) => result.map_err(TunnelError::TunnelRelayDisconnected),
            Err(error) => Err(TunnelError::TunnelRelayDisconnected(russh::Error::IO(
                io::Error::other(error),
            ))),
        }
    }

    fn request_shutdown(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
    }
}

impl Drop for RelayHandle {
    fn drop(&mut self) {
        self.request_shutdown();
    }
}

impl std::future::Future for RelayHandle {
    type Output = Result<(), TunnelError>;
    fn poll(mut self: Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> Poll<Self::Output> {
        match std::future::Future::poll(Pin::new(&mut self.join), cx) {
            Poll::Ready(r) => Poll::Ready(match r {
                Ok(Ok(_)) => Ok(()),
                Ok(Err(e)) => Err(TunnelError::TunnelRelayDisconnected(e)),
                Err(error) => Err(TunnelError::TunnelRelayDisconnected(russh::Error::IO(
                    io::Error::other(error),
                ))),
            }),
            Poll::Pending => Poll::Pending,
        }
    }
}

#[cfg(test)]
#[path = "security_tests.rs"]
mod security_tests;

#[cfg(test)]
#[path = "lifecycle_tests.rs"]
mod lifecycle_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression test for an interop bug where the host advertised RSA
    /// public keys using `KeyPair::public_key_base64()` (which encodes the
    /// hash-variant name like "rsa-sha2-256") while the client compared
    /// against `PublicKey::public_key_base64()` (which always encodes the
    /// canonical SSH wire name "ssh-rsa"). The two never matched and all
    /// connections failed with "Unknown server key".
    #[test]
    fn encodes_rsa_public_key_in_canonical_ssh_wire_form() {
        // Generation retains the SDK's RSA-2048 key type; the signature hash
        // is now selected separately during negotiation.
        let keypair = generate_host_key();

        let advertised = encode_host_public_keys(&keypair);
        assert_eq!(advertised.len(), 1, "expected exactly one host public key");

        // The advertised key must equal the base64 encoding of the
        // corresponding `PublicKey` — this is what `RelayTunnelClient`
        // computes from the server's host key during SSH key exchange.
        let parsed =
            russh::keys::PublicKey::from_openssh(&format!("ssh-rsa {}", advertised[0])).unwrap();
        assert_eq!(&parsed, keypair.public_key());
    }
}
