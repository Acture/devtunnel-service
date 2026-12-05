// Regression adapted from independent reviewer ctx_ca08b1ba5682's actual
// HTTP/WS/SSH write gate. This models Pending transport writes, not TCP buffer
// exhaustion, and records no protocol contents. Each connection owns its gate.
#[derive(Default)]
pub(super) struct OuterWriteProbe {
    enabled: std::sync::atomic::AtomicBool,
    dropped: std::sync::atomic::AtomicBool,
    waker: futures_util::task::AtomicWaker,
    reached: tokio::sync::Notify,
    finished: tokio::sync::Notify,
}
impl OuterWriteProbe {
    fn arm(&self) {
        self.enabled
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
    fn release(&self) {
        self.enabled
            .store(false, std::sync::atomic::Ordering::SeqCst);
        self.waker.wake();
    }
    fn is_dropped(&self) -> bool {
        self.dropped.load(std::sync::atomic::Ordering::SeqCst)
    }
}
pub(super) struct OuterWriteGate<S>(pub(super) S, pub(super) Option<Arc<OuterWriteProbe>>);
impl<S> Drop for OuterWriteGate<S> {
    fn drop(&mut self) {
        if let Some(probe) = &self.1 {
            probe
                .dropped
                .store(true, std::sync::atomic::Ordering::SeqCst);
            probe.finished.notify_one();
        }
    }
}
impl<S: AsyncRead + Unpin> AsyncRead for OuterWriteGate<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, buf)
    }
}
impl<S: AsyncWrite + Unpin> AsyncWrite for OuterWriteGate<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if let Some(probe) = &self.1 {
            probe.waker.register(cx.waker());
            if probe.enabled.load(std::sync::atomic::Ordering::SeqCst) {
                probe.reached.notify_one();
                return Poll::Pending;
            }
        }
        Pin::new(&mut self.0).poll_write(cx, buf)
    }
    fn poll_flush(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }
    fn poll_shutdown(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

fn outer_peer_config() -> Arc<russh::server::Config> {
    Arc::new(russh::server::Config {
        preferred: russh::Preferred {
            kex: std::borrow::Cow::Borrowed(&[russh::kex::NONE]),
            key: std::borrow::Cow::Borrowed(&[]),
            cipher: std::borrow::Cow::Borrowed(&[russh::cipher::NONE]),
            ..Default::default()
        },
        ..Default::default()
    })
}

type OuterPeerTask = (JoinHandle<Result<(), russh::Error>>, oneshot::Sender<()>);

fn spawn_outer_peer<S, F>(stream: F) -> OuterPeerTask
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    F: std::future::Future<Output = S> + Send + 'static,
{
    let (cancel, mut cancelled) = oneshot::channel();
    let task = tokio::spawn(async move {
        let handshake = async {
            russh::server::run_stream(outer_peer_config(), stream.await, ServerHandle::new()).await
        };
        let mut session = tokio::select! {
            session = handshake => session?,
            _ = &mut cancelled => return Ok(()),
        };
        tokio::select! {
            result = &mut session => return result,
            _ = &mut cancelled => {},
        }
        session.abort();
        session.await
    });
    (task, cancel)
}

async fn finish_outer_peer((mut peer, cancel): OuterPeerTask) -> bool {
    match timeout(DEADLINE, &mut peer).await {
        Ok(result) => result.is_ok(),
        Err(_) => {
            let _ = cancel.send(());
            // Cleanup cancels and joins the real server session, not just the
            // wrapper waiting for it. Only assert after this bounded cleanup.
            timeout(DEADLINE, peer)
                .await
                .expect("peer cancellation did not finish")
                .unwrap()
                .unwrap();
            false
        }
    }
}

#[tokio::test]
async fn review_outer_shutdown_cancels_pending_transport() {
    for mode in 0..3 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mgmt = management(address);
        let peer = spawn_outer_peer(async move {
            let (mut http, _) = listener.accept().await.unwrap();
            read_http(&mut http).await;
            let body = serde_json::json!({"id":"fixture-relay","connectionMode":"TunnelRelay","hostId":"fixture","hostRelayUri":format!("ws://{address}/relay")}).to_string();
            http.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).as_bytes()).await.unwrap();
            drop(http);
            let (socket, _) = listener.accept().await.unwrap();
            let websocket = tokio_tungstenite::accept_hdr_async(socket, RelayProtocol)
                .await
                .unwrap();
            AsyncRWWebSocket::new(super::super::ws::AsyncRWWebSocketOptions {
                websocket,
                ping_interval: Duration::from_secs(60),
                ping_timeout: Duration::from_secs(10),
            })
        });
        let mut host = RelayTunnelHost::new(TunnelLocator::Name("fixture".into()), mgmt);
        host.proxy = None;
        let probe = Arc::new(OuterWriteProbe::default());
        host.shutdown_probe = Some(probe.clone());
        let connected = timeout(DEADLINE, host.connect("fixture-only")).await;
        let handle = match connected {
            Ok(Ok(handle)) => handle,
            _ => {
                probe.release();
                finish_outer_peer(peer).await;
                panic!("loopback connect failed");
            }
        };
        let start = std::time::Instant::now();
        probe.arm();
        let mut closing = None;
        match mode {
            0 => drop(handle),
            1 => {
                let mut future = Box::pin(handle.close());
                let _ = futures_util::poll!(future.as_mut());
                closing = Some(future);
            }
            _ => {
                let mut future = Box::pin(handle.close());
                let _ = futures_util::poll!(future.as_mut());
                drop(future);
            }
        }
        let reached = timeout(DEADLINE, probe.reached.notified()).await.is_ok();
        eprintln!(
            "outer mode={mode} stage=write-pending reached={reached} elapsed={:?}",
            start.elapsed()
        );
        let mut completed = true;
        let mut timed_out_error = true;
        if let Some(future) = closing.as_mut() {
            match timeout(
                RELAY_SHUTDOWN_GRACE + Duration::from_secs(2),
                future.as_mut(),
            )
            .await
            {
                Ok(result) => {
                    timed_out_error = matches!(result, Err(TunnelError::TunnelRelayDisconnected(russh::Error::IO(ref e))) if e.kind() == io::ErrorKind::TimedOut)
                }
                Err(_) => completed = false,
            }
        } else {
            completed = timeout(
                RELAY_SHUTDOWN_GRACE + Duration::from_secs(2),
                probe.finished.notified(),
            )
            .await
            .is_ok();
        }
        let dropped_without_release = probe.is_dropped();
        // Release only for bounded failure cleanup. Assertions below use the
        // state captured before release, so release cannot make the test pass.
        probe.release();
        if !completed {
            if let Some(future) = closing.as_mut() {
                let _ = timeout(DEADLINE, future.as_mut()).await;
            }
        }
        let peer_ended = finish_outer_peer(peer).await;
        eprintln!("outer mode={mode} stage=joined completed={completed} dropped={dropped_without_release} elapsed={:?}", start.elapsed());
        assert!(reached && completed && dropped_without_release && peer_ended);
        assert!(
            timed_out_error,
            "forced cancellation must not report graceful success"
        );
    }
}

async fn direct_outer_client(
    probe: Arc<OuterWriteProbe>,
) -> (russh::client::Handle<Client>, OuterPeerTask) {
    let (client, server) = duplex(8192);
    let peer = spawn_outer_peer(async move { server });
    match timeout(
        DEADLINE,
        RelayTunnelHost::make_ssh_client(OuterWriteGate(client, Some(probe.clone()))),
    )
    .await
    {
        Ok(Ok((client, _))) => (client, peer),
        _ => {
            probe.release();
            finish_outer_peer(peer).await;
            panic!("direct outer handshake failed");
        }
    }
}

#[tokio::test]
async fn review_outer_shutdown_cancels_blocked_disconnect_enqueue() {
    let probe = Arc::new(OuterWriteProbe::default());
    let (client, peer) = direct_outer_client(probe.clone()).await;
    probe.arm();
    client.send_keepalive(false).await.unwrap();
    let reached = timeout(DEADLINE, probe.reached.notified()).await.is_ok();
    // The actual client control queue has capacity ten. No consumer can drain
    // it while the transport is stuck in the notified Pending write.
    let mut filled = false;
    for _ in 0..=10 {
        let next = client.send_keepalive(false);
        tokio::pin!(next);
        match futures_util::poll!(next) {
            Poll::Pending => {
                filled = true;
                break;
            }
            Poll::Ready(Ok(())) => {}
            Poll::Ready(Err(_)) => break,
        }
    }
    let enqueue_pending = {
        let future = client.disconnect(russh::Disconnect::ByApplication, "fixture done", "en");
        tokio::pin!(future);
        futures_util::poll!(future).is_pending()
    };
    let mut closing = Box::pin(shutdown_outer_session(client, true));
    let result = timeout(
        RELAY_SHUTDOWN_GRACE + Duration::from_secs(2),
        closing.as_mut(),
    )
    .await;
    let completed = result.is_ok();
    let forced =
        matches!(result, Ok(Err(russh::Error::IO(ref e))) if e.kind() == io::ErrorKind::TimedOut);
    let dropped_without_release = probe.is_dropped();
    probe.release();
    if !completed {
        let _ = timeout(DEADLINE, closing.as_mut()).await;
    }
    let peer_ended = finish_outer_peer(peer).await;
    assert!(
        reached && filled && enqueue_pending && forced && dropped_without_release && peer_ended
    );
}

#[tokio::test]
async fn review_client_abort_and_drop_preserve_distinct_lifetimes() {
    for abort in [false, true] {
        let probe = Arc::new(OuterWriteProbe::default());
        let (mut client, peer) = direct_outer_client(probe.clone()).await;
        probe.arm();
        client.send_keepalive(false).await.unwrap();
        let reached = timeout(DEADLINE, probe.reached.notified()).await.is_ok();
        let correct;
        if abort {
            client.abort();
            client.abort(); // idempotent; cancellation is not a disconnect send
            let result = timeout(DEADLINE, &mut client).await;
            correct = matches!(result, Ok(Err(russh::Error::IO(ref e))) if e.kind() == io::ErrorKind::Interrupted)
                && probe.is_dropped();
            probe.release();
            if result.is_err() {
                let _ = timeout(DEADLINE, &mut client).await;
            }
        } else {
            drop(client);
            // Bounded negative observation after confirmed Pending arrival;
            // not a delay used to guess handshake or queue state.
            correct = timeout(Duration::from_millis(50), probe.finished.notified())
                .await
                .is_err()
                && !probe.is_dropped();
            probe.release();
        }
        let peer_ended = finish_outer_peer(peer).await;
        assert!(reached && correct && peer_ended && probe.is_dropped());
    }
}
