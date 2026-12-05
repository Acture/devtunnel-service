// R4 follow-up: adapt ctx_ca08b1ba5682's loopback authorization-I/O probe,
// including providers which fail or never resolve. No token is involved.
struct PreflightProvider {
    calls: Arc<std::sync::atomic::AtomicUsize>,
    address: SocketAddr,
    behavior: u8,
}
impl super::AuthorizationProvider for PreflightProvider {
    fn get_authorization(
        &self,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<Authorization, super::HttpError>> + Send + '_>,
    > {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Box::pin(async move {
            match self.behavior {
                0 => {
                    drop(TcpStream::connect(self.address).await.unwrap());
                    Ok(Authorization::Anonymous)
                }
                1 => Err(super::HttpError::AuthorizationError(
                    "local provider error".into(),
                )),
                _ => std::future::pending().await,
            }
        })
    }
}

async fn preflight_list(
    client: &super::TunnelManagementClient,
    kind: u8,
) -> super::HttpResult<usize> {
    match kind {
        0 => client
            .list_all_tunnels(NO_REQUEST_OPTIONS)
            .await
            .map(|v| v.len()),
        1 => client
            .list_cluster_tunnels("127", NO_REQUEST_OPTIONS)
            .await
            .map(|v| v.len()),
        _ => client
            .list_tunnel_ports(
                &super::TunnelLocator::Name("fixture".into()),
                NO_REQUEST_OPTIONS,
            )
            .await
            .map(|v| v.len()),
    }
}

#[tokio::test]
async fn review_opaque_preflight_precedes_all_authorization_side_effects() {
    for behavior in 0..3 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let received = observed.clone();
        let (stop, mut stopped) = tokio::sync::oneshot::channel();
        let receiver = tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    accepted = listener.accept() => { drop(accepted.unwrap()); received.fetch_add(1, std::sync::atomic::Ordering::SeqCst); },
                    _ = &mut stopped => break,
                }
            }
        });
        let mut builder = super::new_tunnel_management("preflight-local");
        builder
            .client(reqwest::Client::builder().no_proxy().build().unwrap())
            .authorization_provider(PreflightProvider {
                calls: calls.clone(),
                address,
                behavior,
            });
        let client = builder.into();
        let mut rejected = Vec::new();
        for kind in 0..3 {
            // A hung provider must not mask the capability error.
            rejected.push(matches!(
                timeout(Duration::from_millis(200), preflight_list(&client, kind)).await,
                Ok(Err(super::HttpError::InvalidArgument(_)))
            ));
        }
        stop.send(()).unwrap();
        receiver.await.unwrap();
        assert!(rejected.into_iter().all(|value| value));
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(observed.load(std::sync::atomic::Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn review_supported_pagination_still_uses_authorization_provider() {
    for controlled_builder in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let auth_peer = tokio::spawn(async move {
            for _ in 0..3 {
                drop(listener.accept().await.unwrap());
            }
        });
        let server = TestServer::start(
            (0..3)
                .map(|_| TestResponse::ok("{\"value\":[]}".into()))
                .collect(),
        )
        .await;
        let mut builder = super::new_tunnel_management("preflight-supported");
        if controlled_builder {
            builder
                .client_builder(reqwest::Client::builder().no_proxy())
                .unwrap();
        }
        builder
            .environment(TunnelServiceProperties {
                service_uri: format!("http://127.0.0.1:{}/", server.address.port()),
                service_app_id: String::new(),
                service_internal_app_id: String::new(),
                github_app_client_id: String::new(),
            })
            .authorization_provider(PreflightProvider {
                calls: calls.clone(),
                address,
                behavior: 0,
            });
        let client = builder.into();
        for kind in 0..3 {
            assert_eq!(
                timeout(Duration::from_secs(5), preflight_list(&client, kind))
                    .await
                    .unwrap()
                    .unwrap(),
                0
            );
        }
        auth_peer.await.unwrap();
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);
        assert_eq!(server.finish().await.len(), 3);
    }
}
