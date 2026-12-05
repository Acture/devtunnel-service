//! Local protocol regressions for the SDK's actual SSH configurations.
use super::*;
use std::borrow::Cow;
use tokio::io::{duplex, DuplexStream};
use tokio::time::timeout;

const DEADLINE: Duration = Duration::from_secs(20);
// Upstream accepts a 256 KiB channel payload plus SSH framing/padding.
const PACKET_LIMIT: usize = 256 * 1024 + 33;

async fn async_channel_read_case(include_empty: bool) {
    timeout(DEADLINE, async {
        let (client_io, mut relay) = duplex(1024 * 1024);
        let connect = tokio::spawn(RelayTunnelHost::make_ssh_client(client_io));
        relay.write_all(b"SSH-2.0-relay-fixture\r\n").await.unwrap();
        read_id(&mut relay).await;
        assert_eq!(read_packet(&mut relay).await[0], 20);
        send_packet(&mut relay, &relay_kex(b"none")).await;
        assert_eq!(read_packet(&mut relay).await, [21]);
        send_packet(&mut relay, &[21]).await;
        let (client, mut events) = connect.await.unwrap().unwrap();
        let client = Arc::new(client);
        let mut open = vec![90];
        string(&mut open, b"client-ssh-session-stream");
        open.extend_from_slice(&7u32.to_be_bytes());
        open.extend_from_slice(&(1024 * 1024u32).to_be_bytes());
        open.extend_from_slice(&32768u32.to_be_bytes());
        send_packet(&mut relay, &open).await;
        let confirmation = read_packet(&mut relay).await;
        assert_eq!(confirmation[0], 91);
        let local = u32::from_be_bytes(confirmation[5..9].try_into().unwrap());
        let ChannelOp::Open(id) = events.recv().await.unwrap() else {
            panic!("expected channel open")
        };
        let (mut stream, sender) = AsyncRWChannel::new(id, client.clone());
        let payloads: &[&[u8]] = if include_empty {
            &[b"", b"after-empty"]
        } else {
            &[b"after-empty"]
        };
        for payload in payloads {
            let mut packet = vec![94];
            packet.extend_from_slice(&local.to_be_bytes());
            string(&mut packet, payload);
            send_packet(&mut relay, &packet).await;
            let ChannelOp::Data(_, data) = events.recv().await.unwrap() else {
                panic!("expected data")
            };
            sender.send(data).unwrap();
        }
        let mut close = vec![97];
        close.extend_from_slice(&local.to_be_bytes());
        send_packet(&mut relay, &close).await;
        assert!(matches!(events.recv().await, Some(ChannelOp::Close(_))));
        drop(sender);
        let mut bytes = Vec::new();
        stream.read_to_end(&mut bytes).await.unwrap();
        assert_eq!(bytes, b"after-empty");
        assert_eq!(read_packet(&mut relay).await[0], 97);
        client
            .disconnect(russh::Disconnect::ByApplication, "done", "en")
            .await
            .unwrap();
    })
    .await
    .expect("AsyncRWChannel failed to finish");
}

#[tokio::test]
async fn review_async_channel_empty_data_continues() {
    async_channel_read_case(true).await;
}

#[tokio::test]
async fn review_async_channel_close_is_normal_eof() {
    async_channel_read_case(false).await;
}

async fn read_id(stream: &mut DuplexStream) {
    let mut id = Vec::new();
    loop {
        let byte = stream.read_u8().await.unwrap();
        id.push(byte);
        assert!(id.len() < 256);
        if byte == b'\n' {
            break;
        }
    }
    assert!(id.starts_with(b"SSH-2.0-"));
}

async fn send_packet(stream: &mut DuplexStream, payload: &[u8]) {
    let mut padding = 8 - ((payload.len() + 5) % 8);
    if padding < 4 {
        padding += 8;
    }
    stream
        .write_u32((1 + payload.len() + padding) as u32)
        .await
        .unwrap();
    stream.write_u8(padding as u8).await.unwrap();
    stream.write_all(payload).await.unwrap();
    stream.write_all(&vec![0; padding]).await.unwrap();
}

async fn read_packet(stream: &mut DuplexStream) -> Vec<u8> {
    let len = stream.read_u32().await.unwrap() as usize;
    assert!((5..=PACKET_LIMIT).contains(&len));
    let pad = stream.read_u8().await.unwrap() as usize;
    let mut body = vec![0; len - 1];
    stream.read_exact(&mut body).await.unwrap();
    body.truncate(body.len() - pad);
    body
}

fn string(packet: &mut Vec<u8>, bytes: &[u8]) {
    packet.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    packet.extend_from_slice(bytes);
}

fn take_string(packet: &mut &[u8]) -> Vec<u8> {
    let len = u32::from_be_bytes(packet[..4].try_into().unwrap()) as usize;
    let value = packet[4..4 + len].to_vec();
    *packet = &packet[4 + len..];
    value
}

fn relay_kex(host_key: &[u8]) -> Vec<u8> {
    let mut packet = vec![20];
    packet.extend_from_slice(&[0; 16]);
    for name in [
        b"none".as_slice(),
        host_key,
        b"none",
        b"none",
        b"hmac-sha2-256",
        b"hmac-sha2-256",
        b"none",
        b"none",
        b"",
        b"",
    ] {
        string(&mut packet, name);
    }
    packet.extend_from_slice(&[0; 5]);
    packet
}

#[tokio::test]
async fn sdk_relay_rejects_unknown_channel_once_then_rekeys_and_forwards() {
    timeout(DEADLINE, async {
        let (client_io, mut relay) = duplex(1024 * 1024);
        let connect = tokio::spawn(RelayTunnelHost::make_ssh_client(client_io));
        relay.write_all(b"SSH-2.0-relay-fixture\r\n").await.unwrap();
        read_id(&mut relay).await;
        let sent_kex = read_packet(&mut relay).await;
        assert_eq!(sent_kex[0], 20);
        let mut names = &sent_kex[17..];
        assert_eq!(take_string(&mut names), b"none");
        assert_eq!(take_string(&mut names), b"none");
        assert_eq!(take_string(&mut names), b"none");
        send_packet(&mut relay, &relay_kex(b"none")).await;
        assert_eq!(read_packet(&mut relay).await, [21]);
        send_packet(&mut relay, &[21]).await;
        let (client, mut events) = connect.await.unwrap().unwrap();

        // Exercise the production SDK handler's false branch and inspect the
        // wire response, including the peer's recipient ID and failure reason.
        let mut unknown = vec![90];
        string(&mut unknown, b"unsupported-local-channel");
        unknown.extend_from_slice(&7u32.to_be_bytes());
        unknown.extend_from_slice(&(1024 * 1024u32).to_be_bytes());
        unknown.extend_from_slice(&32768u32.to_be_bytes());
        send_packet(&mut relay, &unknown).await;
        let rejection = read_packet(&mut relay).await;
        assert_eq!(rejection[0], 92);
        assert_eq!(&rejection[1..5], &7u32.to_be_bytes());
        assert_eq!(&rejection[5..9], &3u32.to_be_bytes());
        let mut detail = &rejection[9..];
        assert_eq!(take_string(&mut detail), b"Unknown channel type");
        assert_eq!(take_string(&mut detail), b"en");
        assert!(detail.is_empty());
        assert!(matches!(
            events.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));

        // A real rekey provides a response barrier: a second open failure must
        // not appear before KEXINIT/NEWKEYS. Continue on this same connection.
        send_packet(&mut relay, &relay_kex(b"none")).await;
        let rekey = read_packet(&mut relay).await;
        assert_eq!(rekey[0], 20, "duplicate channel rejection: {rekey:?}");
        let mut names = &rekey[17..];
        assert_eq!(take_string(&mut names), b"none");
        assert_eq!(take_string(&mut names), b"none");
        assert_eq!(read_packet(&mut relay).await, [21]);
        send_packet(&mut relay, &[21]).await;

        // A peer must not inject callbacks for an unopened channel.
        let mut data = vec![94];
        data.extend_from_slice(&99u32.to_be_bytes());
        string(&mut data, b"unsolicited");
        send_packet(&mut relay, &data).await;

        let mut open = vec![90];
        string(&mut open, b"client-ssh-session-stream");
        open.extend_from_slice(&7u32.to_be_bytes());
        open.extend_from_slice(&(1024 * 1024u32).to_be_bytes());
        open.extend_from_slice(&32768u32.to_be_bytes());
        send_packet(&mut relay, &open).await;
        let confirmation = read_packet(&mut relay).await;
        assert_eq!(confirmation[0], 91);
        assert_eq!(&confirmation[1..5], &7u32.to_be_bytes());
        let local = u32::from_be_bytes(confirmation[5..9].try_into().unwrap());
        let ChannelOp::Open(id) = events.recv().await.unwrap() else {
            panic!("unexpected event")
        };
        data = vec![94];
        data.extend_from_slice(&local.to_be_bytes());
        string(&mut data, b"relay-to-host");
        send_packet(&mut relay, &data).await;
        let ChannelOp::Data(received_id, bytes) = events.recv().await.unwrap() else {
            panic!("expected data")
        };
        assert_eq!(received_id, id);
        assert_eq!(bytes, b"relay-to-host");
        client.data(id, b"host-to-relay".to_vec()).await.unwrap();
        let response = read_packet(&mut relay).await;
        assert_eq!(response[0], 94);
        assert_eq!(&response[1..5], &7u32.to_be_bytes());
        assert_eq!(take_string(&mut &response[5..]), b"host-to-relay");
        let mut close = vec![97];
        close.extend_from_slice(&local.to_be_bytes());
        send_packet(&mut relay, &close).await;
        assert!(matches!(events.recv().await, Some(ChannelOp::Close(closed)) if closed == id));
        let closed = read_packet(&mut relay).await;
        assert_eq!(closed[0], 97);
        assert_eq!(&closed[1..], &7u32.to_be_bytes());
        client
            .disconnect(russh::Disconnect::ByApplication, "done", "en")
            .await
            .unwrap();
    })
    .await
    .expect("relay protocol timed out");
}

#[tokio::test]
async fn sdk_relay_rejects_other_host_key_names() {
    timeout(DEADLINE, async {
        let (io, mut peer) = duplex(8192);
        let connect = tokio::spawn(RelayTunnelHost::make_ssh_client(io));
        peer.write_all(b"SSH-2.0-relay-fixture\r\n").await.unwrap();
        read_id(&mut peer).await;
        read_packet(&mut peer).await;
        send_packet(&mut peer, &relay_kex(b"ssh-ed25519")).await;
        assert!(connect.await.unwrap().is_err());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn sdk_server_rejects_oversized_transport_before_body_read() {
    for length in [(PACKET_LIMIT + 1) as u32, u32::MAX] {
        timeout(DEADLINE, async {
            let (io, mut peer) = duplex(8192);
            let server = RelayTunnelHost::make_ssh_server(generate_host_key());
            let task = tokio::spawn(async move {
                russh::server::run_stream(server.config, io, ServerHandle::new()).await?.await
            });
            peer.write_all(b"SSH-2.0-bounds-fixture\r\n").await.unwrap();
            read_id(&mut peer).await;
            // Keep the stream open and never send a body. Rejection must be
            // based on the length, not EOF or an attempt to allocate/read it.
            peer.write_all(&length.to_be_bytes()).await.unwrap();
            peer.write_all(&[0; 4]).await.unwrap();
            assert!(matches!(task.await.unwrap(), Err(russh::Error::PacketSize(n)) if n == length as usize));
        }).await.expect("oversized frame waited for body");
    }
}

#[test]
fn compression_limit_and_streaming_round_trip() {
    use russh::compression::{Compress, Compression, Decompress};
    for compression in [Compression::Zlib, Compression::ZlibOpenSSH] {
        let mut compressor = Compress::None;
        let mut decompressor = Decompress::None;
        compression.init_compress(&mut compressor);
        compression.init_decompress(&mut decompressor);
        for length in [0, 32768, PACKET_LIMIT] {
            let payload = vec![b'a'; length];
            let mut compressed = Vec::new();
            let encoded = compressor.compress(&payload, &mut compressed).unwrap();
            let mut decoded = Vec::new();
            assert_eq!(
                decompressor.decompress(encoded, &mut decoded).unwrap(),
                payload
            );
        }
        let payload = vec![b'a'; PACKET_LIMIT + 1];
        let mut compressed = Vec::new();
        let encoded = compressor.compress(&payload, &mut compressed).unwrap();
        assert!(encoded.len() < 4096);
        let mut decoded = Vec::new();
        assert!(matches!(
            decompressor.decompress(encoded, &mut decoded),
            Err(russh::Error::PacketSize(_))
        ));
        assert!(decoded.len() <= PACKET_LIMIT + 1);
    }
}

#[tokio::test]
async fn sdk_server_kex_name_list_boundaries() {
    for (names, accepted_entries) in [
        (vec![b'x'; 16 * 1024], Some(1)),
        (vec![b'x'; 16 * 1024 + 1], None),
        (vec!["x"; 1024].join(",").into_bytes(), Some(1024)),
        (vec!["x"; 1025].join(",").into_bytes(), None),
        (vec!["x"; 1026].join(",").into_bytes(), None),
    ] {
        timeout(DEADLINE, async {
            let (io, mut peer) = duplex(64 * 1024);
            let config = RelayTunnelHost::make_ssh_server(generate_host_key()).config;
            let task = tokio::spawn(async move {
                russh::server::run_stream(config, io, ServerHandle::new())
                    .await?
                    .await
            });
            peer.write_all(b"SSH-2.0-namelist-fixture\r\n")
                .await
                .unwrap();
            read_id(&mut peer).await;
            let mut kex = vec![20];
            kex.extend_from_slice(&[0; 16]);
            string(&mut kex, &names);
            // A complete bounded transport packet. Valid lists reach algorithm
            // selection ("x" is unsupported); oversized lists fail decoding.
            for _ in 0..9 {
                string(&mut kex, b"");
            }
            kex.extend_from_slice(&[0; 5]);
            send_packet(&mut peer, &kex).await;
            match task.await.unwrap() {
                Err(russh::Error::NoCommonAlgo { theirs, .. }) => {
                    assert_eq!(
                        accepted_entries,
                        Some(theirs.len()),
                        "{} bytes reached algorithm selection",
                        names.len()
                    );
                }
                Err(russh::Error::SshEncoding(_)) => {
                    assert_eq!(
                        accepted_entries,
                        None,
                        "{} bytes rejected by bounded decoder",
                        names.len()
                    );
                }
                _ => panic!("unexpected KEX result for {} bytes", names.len()),
            }
        })
        .await
        .expect("name-list rejection timed out");
    }
}

#[tokio::test]
async fn agent_response_length_is_rejected_without_body() {
    timeout(DEADLINE, async {
        let (io, mut peer) = duplex(64);
        let task = tokio::spawn(async move {
            russh::keys::agent::client::AgentClient::connect(io)
                .request_identities()
                .await
        });
        let len = peer.read_u32().await.unwrap();
        let mut request = vec![0; len as usize];
        peer.read_exact(&mut request).await.unwrap();
        peer.write_u32(256 * 1024 + 1).await.unwrap();
        assert!(matches!(
            task.await.unwrap(),
            Err(russh::keys::Error::AgentProtocolError)
        ));
    })
    .await
    .expect("agent waited for oversized body");
}

struct ExpectedHost(PublicKey);
use russh::keys::PublicKey;
impl russh::client::Handler for ExpectedHost {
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

#[tokio::test]
async fn sdk_inner_ssh_rsa_compression_and_forwarding_round_trip() {
    for compression in [
        russh::compression::NONE,
        russh::compression::ZLIB,
        russh::compression::ZLIB_LEGACY,
    ] {
        for hash in [russh::keys::HashAlg::Sha256, russh::keys::HashAlg::Sha512] {
            timeout(DEADLINE, async {
                let key = generate_host_key();
                let expected = key.public_key().clone();
                let config = RelayTunnelHost::make_ssh_server(key).config;
                // The no-key relay extension must never affect the inner server.
                assert!(!config.preferred.key.is_empty());
                assert!(!config.preferred.kex.contains(&russh::kex::NONE));
                assert!(!config
                    .preferred
                    .key
                    .contains(&russh::keys::Algorithm::Rsa { hash: None }));
                let mut handler = ServerHandle::new();
                let mut forwarded = handler.take_rx().unwrap();
                let (server_io, client_io) = duplex(1024 * 1024);
                let server = tokio::spawn(async move {
                    russh::server::run_stream(config, server_io, handler)
                        .await
                        .unwrap()
                        .await
                });
                let client_config = russh::client::Config {
                    preferred: russh::Preferred {
                        key: Cow::Owned(vec![russh::keys::Algorithm::Rsa { hash: Some(hash) }]),
                        compression: Cow::Owned(vec![compression]),
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut client = russh::client::connect_stream(
                    Arc::new(client_config),
                    client_io,
                    ExpectedHost(expected),
                )
                .await
                .unwrap();
                assert!(client.authenticate_none("tunnel").await.unwrap().success());
                let channel = client
                    .channel_open_direct_tcpip("127.0.0.1", 4000, "127.0.0.1", 0)
                    .await
                    .unwrap();
                let mut connection = forwarded.recv().await.unwrap();
                assert_eq!(connection.port, 4000);
                let mut stream = channel.into_stream();
                let payload = vec![b'x'; 128 * 1024];
                stream.write_all(&payload).await.unwrap();
                let mut received = Vec::new();
                while received.len() < payload.len() {
                    received.extend_from_slice(&connection.recv().await.unwrap());
                }
                assert_eq!(received, payload);
                connection.send(b"reply").await.unwrap();
                let mut reply = [0; 5];
                stream.read_exact(&mut reply).await.unwrap();
                assert_eq!(&reply, b"reply");
                // Keep one real connection alive past session shutdown so the
                // queue failure is observable, rather than only testing a mock.
                // Other combinations retain the explicit channel-close path.
                let test_closed_send =
                    compression == russh::compression::NONE && hash == russh::keys::HashAlg::Sha256;
                let mut closed_connection = if test_closed_send {
                    Some(connection)
                } else {
                    connection.close().await;
                    None
                };
                client
                    .disconnect(russh::Disconnect::ByApplication, "done", "en")
                    .await
                    .unwrap();
                let _ = server.await.unwrap();
                if let Some(connection) = &mut closed_connection {
                    for payload in [b"unsent-after-shutdown".as_slice(), b""] {
                        let error = connection.send(payload).await.unwrap_err();
                        assert_eq!(error.0, payload);
                        assert_eq!(error.to_string(), "channel closed");
                    }
                }
            })
            .await
            .expect("inner SSH round trip timed out");
        }
    }
}
