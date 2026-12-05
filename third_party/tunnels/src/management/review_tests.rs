// Local regressions for the public management methods (no cloud credentials).
include!("pagination_review_tests.rs");
include!("preflight_review_tests.rs");
async fn list_continuation_case(kind: u8) {
    let page = |id: u16, next: &str| {
        let value = if kind == 2 {
            format!(r#"[{{"portNumber":{id}}}]"#)
        } else {
            format!(r#"[{{"regionName":"local","value":[{{"tunnelId":"t{id}"}}]}}]"#)
        };
        format!(r#"{{"value":{value},"nextLink":{next}}}"#)
    };
    let server = TestServer::start(vec![
        TestResponse::ok(page(1, r#""?skip=1""#)),
        TestResponse::ok(page(2, "null")),
    ])
    .await;
    let client = test_client(&server, Authorization::Tunnel("fixture-only".into()));
    let options = super::TunnelRequestOptions {
        include_ports: true,
        limit: 5,
        labels: vec!["local".into()],
        headers: vec![(
            reqwest::header::HeaderName::from_static("x-fixture"),
            reqwest::header::HeaderValue::from_static("kept"),
        )],
        ..Default::default()
    };
    let count = match kind {
        0 => client.list_all_tunnels(&options).await.unwrap().len(),
        1 => client
            .list_cluster_tunnels("explicit", &options)
            .await
            .unwrap()
            .len(),
        _ => client
            .list_tunnel_ports(&super::TunnelLocator::Name("fixture".into()), &options)
            .await
            .unwrap()
            .len(),
    };
    assert_eq!(count, 2, "list kind {kind} truncated");
    let requests = server.finish().await;
    assert_eq!(requests.len(), 2);
    for (index, request) in requests.iter().enumerate() {
        assert_eq!(
            request.header_values("authorization"),
            ["tunnel fixture-only"]
        );
        assert_eq!(request.header_values("x-fixture"), ["kept"]);
        let url = Url::parse(&format!("http://localhost{}", request.target)).unwrap();
        let pairs: Vec<_> = url.query_pairs().collect();
        for (name, value) in [
            ("includePorts", "true"),
            ("labels", "local"),
            ("api-version", "2023-09-27-preview"),
        ] {
            assert_eq!(
                pairs
                    .iter()
                    .filter(|(key, val)| key == name && val == value)
                    .count(),
                1
            );
        }
        if kind == 0 {
            assert!(pairs
                .iter()
                .any(|(key, val)| key == "global" && val == "true"));
        }
        if index == 1 {
            assert!(pairs.iter().any(|(key, val)| key == "skip" && val == "1"));
            assert!(!pairs.iter().any(|(key, _)| key == "limit"));
        } else {
            assert!(pairs.iter().any(|(key, val)| key == "limit" && val == "5"));
        }
    }
}

#[tokio::test]
async fn review_global_list_follows_continuations() {
    list_continuation_case(0).await;
}
#[tokio::test]
async fn review_cluster_list_follows_continuations() {
    list_continuation_case(1).await;
}
#[tokio::test]
async fn review_port_list_follows_continuations() {
    list_continuation_case(2).await;
}

#[tokio::test]
async fn review_region_errors_are_not_partial_success() {
    for cluster in [false, true] {
        let server = TestServer::start(vec![TestResponse::ok(r#"{"value":[{"value":[{"tunnelId":"ok"}]},{"regionName":"local","clusterId":"c1","error":{"code":"Unavailable","message":"fixture region failure","details":[{"code":"Inner","message":"detail"}]}}]}"#.into())]).await;
        let client = test_client(&server, Authorization::Anonymous);
        let result = if cluster {
            client
                .list_cluster_tunnels("explicit", NO_REQUEST_OPTIONS)
                .await
        } else {
            client.list_all_tunnels(NO_REQUEST_OPTIONS).await
        };
        let error = result.expect_err("regional failure must not be silently flattened");
        let text = error.to_string();
        assert!(
            text.contains("fixture region failure")
                && text.contains("local")
                && text.contains("Unavailable"),
            "{text}"
        );
        assert_eq!(server.finish().await.len(), 1);
    }
}

#[tokio::test]
async fn review_pagination_rejects_untrusted_links_and_cycles() {
    for link in [
        "http://127.0.0.1:1/tunnels",
        "//untrusted.invalid/tunnels",
        "http://user:password@localhost/tunnels",
        "#fragment",
        "?again=1",
    ] {
        let body = serde_json::json!({"value": [], "nextLink": link}).to_string();
        let server =
            TestServer::start(vec![TestResponse::ok(body.clone()), TestResponse::ok(body)]).await;
        let client = test_client(&server, Authorization::Tunnel("fixture-only".into()));
        let result = timeout(
            Duration::from_secs(2),
            client.list_all_tunnels(NO_REQUEST_OPTIONS),
        )
        .await
        .expect("pagination must terminate");
        assert!(result.is_err(), "accepted invalid continuation {link}");
        let requests = server.finish().await;
        assert_eq!(requests.len(), if link == "?again=1" { 2 } else { 1 });
    }
}

#[tokio::test]
async fn review_later_page_preserves_http_failure() {
    let server = TestServer::start(vec![
        TestResponse::ok(r#"{"value":[],"nextLink":"?skip=1"}"#.into()),
        TestResponse::status(503),
    ])
    .await;
    let client = test_client(&server, Authorization::Anonymous);
    let error = client
        .list_all_tunnels(NO_REQUEST_OPTIONS)
        .await
        .unwrap_err();
    let super::HttpError::ResponseError(response) = error else {
        panic!("lost HTTP response")
    };
    assert_eq!(response.status_code, 503);
    assert_eq!(response.request_id.as_deref(), Some("fixture-request"));
    assert_eq!(response.data.as_deref(), Some("{}"));
    assert_eq!(server.finish().await.len(), 2);
}

async fn invalid_input_case(kind: u8) {
    let server = TestServer::start(vec![]).await;
    let client = test_client(&server, Authorization::Anonymous);
    let endpoint: crate::contracts::TunnelEndpoint = serde_json::from_value(
        serde_json::json!({"connectionMode":"TunnelRelay","hostId":"fixture"}),
    )
    .unwrap();
    let locator = super::TunnelLocator::Name("fixture".into());
    let options = super::TunnelRequestOptions {
        authorization: Some(Authorization::Tunnel("invalid\nfixture".into())),
        ..Default::default()
    };
    match kind {
        0 => assert!(client
            .update_tunnel(&Tunnel::default(), NO_REQUEST_OPTIONS)
            .await
            .is_err()),
        1 => assert!(client
            .update_tunnel_endpoints(&locator, &endpoint, NO_REQUEST_OPTIONS)
            .await
            .is_err()),
        2 => assert!(client
            .update_tunnel_relay_endpoints(&locator, &endpoint, NO_REQUEST_OPTIONS)
            .await
            .is_err()),
        _ => {
            let error = client.get_tunnel(&locator, &options).await.unwrap_err();
            assert!(matches!(error, super::HttpError::AuthorizationError(_)));
            assert!(!error.to_string().contains("invalid\nfixture"));
        }
    }
    assert!(server.finish().await.is_empty());
}

#[tokio::test]
async fn review_invalid_locator_returns_error() {
    invalid_input_case(0).await;
}
#[tokio::test]
async fn review_missing_endpoint_id_returns_error() {
    invalid_input_case(1).await;
}
#[tokio::test]
async fn review_missing_relay_endpoint_id_returns_error() {
    invalid_input_case(2).await;
}
#[tokio::test]
async fn review_invalid_token_returns_error() {
    invalid_input_case(3).await;
}
