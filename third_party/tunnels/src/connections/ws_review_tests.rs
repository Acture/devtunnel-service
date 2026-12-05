struct CheckHost(String);

impl tokio_tungstenite::tungstenite::handshake::server::Callback for CheckHost {
    fn on_request(
        self,
        request: &tokio_tungstenite::tungstenite::handshake::server::Request,
        response: tokio_tungstenite::tungstenite::handshake::server::Response,
    ) -> Result<
        tokio_tungstenite::tungstenite::handshake::server::Response,
        tokio_tungstenite::tungstenite::handshake::server::ErrorResponse,
    > {
        assert_eq!(request.headers()["host"], self.0);
        Ok(response)
    }
}

#[tokio::test]
async fn review_websocket_handshake_uses_full_authority() {
    for address in ["127.0.0.1:0", "[::1]:0"] {
        let listener = tokio::net::TcpListener::bind(address).await.unwrap();
        let address = listener.local_addr().unwrap();
        let expected = address.to_string();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            tokio_tungstenite::accept_hdr_async(socket, CheckHost(expected))
                .await
                .unwrap()
        });
        let request =
            super::build_websocket_request(&format!("ws://{address}/fixture"), &[]).unwrap();
        let connection = super::connect_directly(request).await;
        server.await.unwrap();
        connection.unwrap();
    }
}

#[tokio::test]
async fn review_websocket_empty_frames_continue_to_data_and_close() {
    use futures_util::SinkExt;
    use std::pin::Pin;
    use tokio::io::{AsyncRead, AsyncReadExt};
    let (client_io, server_io) = tokio::io::duplex(4096);
    let mut server = tokio_tungstenite::WebSocketStream::from_raw_socket(
        server_io,
        tokio_tungstenite::tungstenite::protocol::Role::Server,
        None,
    )
    .await;
    let websocket = tokio_tungstenite::WebSocketStream::from_raw_socket(
        client_io,
        tokio_tungstenite::tungstenite::protocol::Role::Client,
        None,
    )
    .await;
    let mut reader = super::AsyncRWWebSocket::new(super::AsyncRWWebSocketOptions {
        websocket,
        ping_interval: std::time::Duration::from_secs(60),
        ping_timeout: std::time::Duration::from_secs(10),
    });
    let mut empty = [];
    let mut buf = tokio::io::ReadBuf::new(&mut empty);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(Pin::new(&mut reader)
        .poll_read(&mut cx, &mut buf)
        .is_ready());
    for message in [
        tokio_tungstenite::tungstenite::Message::Binary(Vec::new().into()),
        tokio_tungstenite::tungstenite::Message::Text("".into()),
        tokio_tungstenite::tungstenite::Message::Binary(b"after-empty".to_vec().into()),
        tokio_tungstenite::tungstenite::Message::Close(None),
    ] {
        server.send(message).await.unwrap();
    }
    let mut bytes = Vec::new();
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        reader.read_to_end(&mut bytes),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(bytes, b"after-empty");
}
