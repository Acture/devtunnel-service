// R3/R4: actual outgoing requests, local peers and fixture credentials only.
async fn scripted_pages(listener: TcpListener, responses: Vec<String>) -> Vec<RecordedRequest> {
    let mut requests = Vec::new();
    for response in responses {
        let (mut socket, _) = listener.accept().await.unwrap();
        requests.push(read_request(&mut socket).await);
        socket.write_all(response.as_bytes()).await.unwrap();
    }
    requests
}

fn pagination_client(
    address: SocketAddr,
    http: reqwest::ClientBuilder,
) -> super::TunnelManagementClient {
    let mut builder = super::new_tunnel_management("pagination-fixture");
    builder
        .client_builder(http)
        .unwrap()
        .environment(TunnelServiceProperties {
            service_uri: format!("http://localhost:{}/", address.port()),
            service_app_id: String::new(),
            service_internal_app_id: String::new(),
            github_app_client_id: String::new(),
        })
        .authorization(Authorization::Tunnel("fixture-only".into()));
    builder.into()
}

fn redirect_to(location: &str) -> String {
    format!("HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
}

#[tokio::test]
async fn review_default_list_policy_preserves_single_request_redirects() {
    timeout(Duration::from_secs(5), async {
        for pagination in [false, true] {
            let origin = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = origin.local_addr().unwrap();
            let destination = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let target = destination.local_addr().unwrap();
            let origin_task = tokio::spawn(scripted_pages(
                origin,
                vec![redirect_to(&format!("http://{target}/target"))],
            ));
            let mut builder = super::new_tunnel_management("default-policy-fixture");
            builder.environment(TunnelServiceProperties {
                service_uri: format!("http://{address}"),
                service_app_id: String::new(),
                service_internal_app_id: String::new(),
                github_app_client_id: String::new(),
            });
            let original: super::TunnelManagementClient = builder.into();
            let client: super::TunnelManagementClient = original.build().into();
            if pagination {
                assert!(matches!(client.list_all_tunnels(NO_REQUEST_OPTIONS).await,
                    Err(super::HttpError::ConnectionError(error)) if error.is_redirect()));
                assert!(timeout(Duration::from_millis(100), destination.accept())
                    .await
                    .is_err());
            } else {
                let destination_task = tokio::spawn(scripted_pages(
                    destination,
                    vec![TestResponse::ok(r#"{"tunnelId":"redirected"}"#.into()).as_http()],
                ));
                let tunnel = client
                    .get_tunnel(
                        &super::TunnelLocator::Name("fixture".into()),
                        NO_REQUEST_OPTIONS,
                    )
                    .await
                    .unwrap();
                assert_eq!(tunnel.tunnel_id.as_deref(), Some("redirected"));
                assert_eq!(destination_task.await.unwrap().len(), 1);
            }
            assert_eq!(origin_task.await.unwrap().len(), 1);
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn review_redirect_and_reordered_pagination_cycles_terminate() {
    let server = TestServer::start(vec![
        TestResponse::ok(r#"{"value":[],"nextLink":"?cursor=a&cursor=b&limit=2"}"#.into()),
        TestResponse::ok(r#"{"value":[],"nextLink":"?limit=2&cursor=a&cursor=b"}"#.into()),
    ])
    .await;
    let client = test_client(&server, Authorization::Anonymous);
    assert!(matches!(
        client.list_all_tunnels(NO_REQUEST_OPTIONS).await,
        Err(super::HttpError::InvalidContinuation("pagination cycle"))
    ));
    assert_eq!(server.finish().await.len(), 2);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(scripted_pages(
        listener,
        (0..10).map(|_| redirect_to("/loop")).collect(),
    ));
    let client = pagination_client(address, reqwest::Client::builder().no_proxy());
    let result = timeout(
        Duration::from_secs(2),
        client.list_all_tunnels(NO_REQUEST_OPTIONS),
    )
    .await
    .unwrap();
    assert!(matches!(result,Err(super::HttpError::ConnectionError(e)) if e.is_redirect()));
    assert_eq!(server.await.unwrap().len(), 10);
}

#[tokio::test]
async fn review_all_list_uris_preserve_server_parameters() {
    timeout(Duration::from_secs(10), async {
        for kind in 0..3 {
            for absolute in [false, true] {
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let address = listener.local_addr().unwrap();
                let host = if kind == 1 { "explicit.localhost" } else { "localhost" };
                let path = if kind == 2 { "/tunnels/fixture/ports" } else { "/tunnels" };
                let query = "cursor=a&cursor=b&limit=2&api-version=server-version&labels=server&labels=second";
                let next = if absolute { format!("http://{host}:{}/next?{query}", address.port()) } else { format!("?{query}") };
                let value = |n| if kind == 2 { serde_json::json!([{"portNumber":n}]) } else { serde_json::json!([{"value":[{"tunnelId":format!("t{n}")}]}]) };
                let server = tokio::spawn(scripted_pages(listener, vec![
                    TestResponse::ok(serde_json::json!({"value":value(1),"nextLink":next}).to_string()).as_http(),
                    TestResponse::ok(serde_json::json!({"value":value(2)}).to_string()).as_http(),
                ]));
                let client = pagination_client(address, reqwest::Client::builder().no_proxy().resolve("explicit.localhost",address));
                let options = TunnelRequestOptions { limit:5, labels:vec!["initial".into()], include_ports:true, ..Default::default() };
                let ids: Vec<String> = match kind {
                    0 => client.list_all_tunnels(&options).await.unwrap().into_iter().map(|t| t.tunnel_id.unwrap()).collect(),
                    1 => client.list_cluster_tunnels("explicit", &options).await.unwrap().into_iter().map(|t| t.tunnel_id.unwrap()).collect(),
                    _ => client.list_tunnel_ports(&super::TunnelLocator::Name("fixture".into()), &options).await.unwrap().into_iter().map(|p| format!("t{}",p.port_number)).collect(),
                };
                assert_eq!(ids,["t1","t2"]);
                let requests = server.await.unwrap();
                let global = if kind == 0 { "global=true&" } else { "" };
                assert_eq!(requests[0].target, format!("{path}?{global}includePorts=true&labels=initial&api-version=2023-09-27-preview&limit=5"));
                let next_path = if absolute { "/next" } else { path };
                assert_eq!(requests[1].target, format!("{next_path}?{query}&{global}includePorts=true"));
                for request in requests {
                    assert_eq!(request.header_values("authorization"),["tunnel fixture-only"]);
                    assert_eq!(request.host.as_deref(),Some(format!("{host}:{}",address.port()).as_str()));
                }
            }
        }
    }).await.unwrap();
}

#[tokio::test]
async fn review_redirect_chain_preserves_settings_and_relative_base() {
    timeout(Duration::from_secs(10), async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(scripted_pages(
            listener,
            vec![
                TestResponse::ok(r#"{"value":[],"nextLink":"?page=2"}"#.into()).as_http(),
                redirect_to("/redirect/first"),
                redirect_to("/pages/second"),
                TestResponse::ok(r#"{"value":[],"nextLink":"third?cursor=3"}"#.into()).as_http(),
                TestResponse::ok(r#"{"value":[{"value":[{"tunnelId":"complete"}]}]}"#.into())
                    .as_http(),
            ],
        ));
        let mut defaults = reqwest::header::HeaderMap::new();
        defaults.insert("x-client-setting", "preserved".parse().unwrap());
        let client = pagination_client(
            address,
            reqwest::Client::builder()
                .no_proxy()
                .default_headers(defaults),
        );
        let mut secret = reqwest::header::HeaderValue::from_static("fixture-only-custom");
        secret.set_sensitive(true);
        let options = TunnelRequestOptions {
            headers: vec![(
                reqwest::header::HeaderName::from_static("x-fixture-credential"),
                secret,
            )],
            ..Default::default()
        };
        let result = client.list_all_tunnels(&options).await.unwrap();
        assert_eq!(result[0].tunnel_id.as_deref(), Some("complete"));
        let requests = server.await.unwrap();
        assert_eq!(requests.len(), 5);
        assert_eq!(
            requests[4].target,
            "/pages/third?cursor=3&global=true&api-version=2023-09-27-preview"
        );
        for request in requests {
            assert_eq!(request.header_values("x-client-setting"), ["preserved"]);
            assert_eq!(
                request.header_values("x-fixture-credential"),
                ["fixture-only-custom"]
            );
            assert_eq!(
                request.header_values("authorization"),
                ["tunnel fixture-only"]
            );
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn review_redirect_rejects_other_origins_before_contact() {
    timeout(Duration::from_secs(10), async {
        for changed_host in [false, true] {
            let origin = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = origin.local_addr().unwrap();
            let external = TcpListener::bind(if changed_host {
                format!("127.0.0.2:{}", address.port())
            } else {
                "127.0.0.1:0".into()
            })
            .await
            .unwrap();
            let external_address = external.local_addr().unwrap();
            // Both names resolve only to our second loopback receiver.
            let destination = if changed_host {
                format!(
                    "http://other.localhost:{}/rejected",
                    external_address.port()
                )
            } else {
                format!("http://localhost:{}/rejected", external_address.port())
            };
            let server = tokio::spawn(scripted_pages(
                origin,
                vec![
                    TestResponse::ok(r#"{"value":[],"nextLink":"?page=2"}"#.into()).as_http(),
                    redirect_to("/same-origin-step"),
                    redirect_to(&destination),
                ],
            ));
            let client = pagination_client(
                address,
                reqwest::Client::builder()
                    .no_proxy()
                    .resolve("other.localhost", external_address),
            );
            let mut fake = reqwest::header::HeaderValue::from_static("fixture-only-custom");
            fake.set_sensitive(true);
            let options = TunnelRequestOptions {
                headers: vec![(
                    reqwest::header::HeaderName::from_static("x-fixture-credential"),
                    fake,
                )],
                ..Default::default()
            };
            let super::HttpError::ConnectionError(error) =
                client.list_all_tunnels(&options).await.unwrap_err()
            else {
                panic!("expected redirect policy error")
            };
            assert!(error.is_redirect(), "{error}");
            assert_eq!(server.await.unwrap().len(), 3);
            // Check the actual listening socket: zero cross-origin connections,
            // hence neither a request nor any custom header reached that peer.
            assert!(timeout(Duration::from_millis(100), external.accept())
                .await
                .is_err());
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn review_custom_client_boundary_preserves_single_requests() {
    let server = TestServer::start(vec![TestResponse::ok(r#"{"tunnelId":"single"}"#.into())]).await;
    let mut builder = super::new_tunnel_management("fixture");
    builder
        .client(reqwest::Client::builder().no_proxy().build().unwrap())
        .environment(TunnelServiceProperties {
            service_uri: format!("http://localhost:{}", server.address.port()),
            service_app_id: String::new(),
            service_internal_app_id: String::new(),
            github_app_client_id: String::new(),
        });
    let client: super::TunnelManagementClient = builder.into();
    let rebuilt: super::TunnelManagementClient = client.build().into();
    assert!(matches!(
        rebuilt.list_all_tunnels(NO_REQUEST_OPTIONS).await,
        Err(super::HttpError::InvalidArgument(_))
    ));
    assert_eq!(
        client
            .get_tunnel(
                &super::TunnelLocator::Name("fixture".into()),
                NO_REQUEST_OPTIONS
            )
            .await
            .unwrap()
            .tunnel_id
            .as_deref(),
        Some("single")
    );
    assert_eq!(server.finish().await.len(), 1);
}

#[tokio::test]
async fn review_client_builder_preserves_timeout_and_proxy() {
    timeout(Duration::from_secs(10), async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let client = pagination_client(
            address,
            reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_millis(100)),
        );
        let call = client.list_all_tunnels(NO_REQUEST_OPTIONS);
        let peer = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            read_request(&mut socket).await;
            // Keep the response pending until the client enforces its timeout.
            let mut byte = [0];
            assert_eq!(socket.read(&mut byte).await.unwrap(), 0);
        };
        let (result, ()) = tokio::join!(call, peer);
        assert!(matches!(result,Err(super::HttpError::ConnectionError(e)) if e.is_timeout()));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(scripted_pages(
            listener,
            vec![TestResponse::ok(r#"{"value":[]}"#.into()).as_http()],
        ));
        let mut builder = super::new_tunnel_management("proxy-fixture");
        builder
            .client_builder(
                reqwest::Client::builder()
                    .proxy(reqwest::Proxy::all(format!("http://{address}")).unwrap()),
            )
            .unwrap()
            .environment(TunnelServiceProperties {
                service_uri: "http://proxy-fixture.invalid".into(),
                service_app_id: String::new(),
                service_internal_app_id: String::new(),
                github_app_client_id: String::new(),
            });
        let client: super::TunnelManagementClient = builder.into();
        assert!(client
            .list_all_tunnels(NO_REQUEST_OPTIONS)
            .await
            .unwrap()
            .is_empty());
        assert!(server.await.unwrap()[0]
            .target
            .starts_with("http://proxy-fixture.invalid/tunnels?"));
    })
    .await
    .unwrap();
}
