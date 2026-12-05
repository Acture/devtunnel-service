//! Loopback-only management integration tests. Never forwards connections.
//! Canned protocol responses are independent of the SDK serialization code.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use openssl::asn1::Asn1Time;
use openssl::hash::MessageDigest;
use openssl::pkey::PKey;
use openssl::rsa::Rsa;
use openssl::ssl::{SslAcceptor, SslMethod};
use openssl::x509::extension::{BasicConstraints, SubjectAlternativeName};
use openssl::x509::{X509, X509NameBuilder};
use serde_json::{Value, json};
use tunnels::contracts::TunnelServiceProperties;
use tunnels::management::Authorization;

use super::{Api, Relay, Service};
use crate::credentials::{Cli, Secret};
use crate::host::{self, Action};

const TOKEN: &str = "fictional.parity.token";

#[derive(Clone, Debug)]
struct Response {
	status: u16,
	body: String,
}

impl Response {
	fn json(status: u16, body: Value) -> Self {
		Self {
			status,
			body: body.to_string(),
		}
	}
}

#[derive(Clone, Debug)]
struct Request {
	method: String,
	target: String,
	headers: Vec<(String, String)>,
	body: Vec<u8>,
	response: Response,
}

impl Request {
	fn header(&self, key: &str) -> &str {
		&self.headers.iter().find(|(name, _)| name == key).unwrap().1
	}
}

struct FakeManagement {
	address: SocketAddr,
	tls: bool,
	certificate: Vec<u8>,
	requests: Arc<Mutex<Vec<Request>>>,
	stop: Arc<AtomicBool>,
	worker: Option<thread::JoinHandle<()>>,
}

trait Stream: Read + Write {}
impl<T: Read + Write> Stream for T {}

impl FakeManagement {
	fn new(tls: bool, responses: Vec<Response>) -> Self {
		let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
		listener.set_nonblocking(true).unwrap();
		let address = listener.local_addr().unwrap();
		let key = PKey::from_rsa(Rsa::generate(2048).unwrap()).unwrap();
		let mut name = X509NameBuilder::new().unwrap();
		name.append_entry_by_text("CN", "cp.localhost").unwrap();
		let name = name.build();
		let mut certificate = X509::builder().unwrap();
		certificate.set_version(2).unwrap();
		certificate.set_subject_name(&name).unwrap();
		certificate.set_issuer_name(&name).unwrap();
		certificate.set_pubkey(&key).unwrap();
		certificate
			.set_not_before(&Asn1Time::days_from_now(0).unwrap())
			.unwrap();
		certificate
			.set_not_after(&Asn1Time::days_from_now(1).unwrap())
			.unwrap();
		certificate
			.append_extension(BasicConstraints::new().critical().ca().build().unwrap())
			.unwrap();
		let san = SubjectAlternativeName::new()
			.dns("cp.localhost")
			.build(&certificate.x509v3_context(None, None))
			.unwrap();
		certificate.append_extension(san).unwrap();
		certificate.sign(&key, MessageDigest::sha256()).unwrap();
		let certificate = certificate.build();
		let pem = certificate.to_pem().unwrap();
		let mut acceptor = SslAcceptor::mozilla_intermediate(SslMethod::tls()).unwrap();
		acceptor.set_private_key(&key).unwrap();
		acceptor.set_certificate(&certificate).unwrap();
		let acceptor = acceptor.build();
		let requests = Arc::new(Mutex::new(Vec::new()));
		let stop = Arc::new(AtomicBool::new(false));
		let log = requests.clone();
		let stopping = stop.clone();
		let worker = thread::spawn(move || {
			let mut responses: VecDeque<_> = responses.into();
			while !stopping.load(Ordering::SeqCst) {
				let (tcp, peer) = match listener.accept() {
					Ok(pair) => pair,
					Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
						thread::sleep(Duration::from_millis(5));
						continue;
					}
					Err(error) => panic!("accept: {error}"),
				};
				assert!(peer.ip().is_loopback());
				tcp.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
				tcp.set_write_timeout(Some(Duration::from_secs(2))).unwrap();
				let mut stream: Box<dyn Stream> = if tls {
					Box::new(acceptor.accept(tcp).unwrap())
				} else {
					Box::new(tcp)
				};
				let mut bytes = Vec::new();
				while !bytes.ends_with(b"\r\n\r\n") {
					let mut byte = [0];
					stream.read_exact(&mut byte).unwrap();
					bytes.push(byte[0]);
					assert!(bytes.len() < 65536, "bounded request headers");
				}
				let text = String::from_utf8(bytes).unwrap();
				let mut lines = text.lines();
				let mut first = lines.next().unwrap().split_whitespace();
				let method = first.next().unwrap().to_owned();
				let target = first.next().unwrap().to_owned();
				let headers: Vec<_> = lines
					.filter_map(|line| line.split_once(':'))
					.map(|(k, v)| (k.to_ascii_lowercase(), v.trim().to_owned()))
					.collect();
				let length: usize = headers
					.iter()
					.find(|(k, _)| k == "content-length")
					.map_or(0, |(_, v)| v.parse().unwrap());
				assert!(length < 65536, "bounded request body");
				let mut body = vec![0; length];
				stream.read_exact(&mut body).unwrap();
				let response = responses
					.pop_front()
					.expect("unexpected management request");
				log.lock().unwrap().push(Request {
					method,
					target,
					headers,
					body,
					response: response.clone(),
				});
				write!(stream, "HTTP/1.1 {} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\nX-MS-Request-Id: parity-request\r\n\r\n{}",
					response.status, response.body.len(), response.body).unwrap();
				stream.flush().unwrap();
			}
		});
		Self {
			address,
			tls,
			certificate: pem,
			requests,
			stop,
			worker: Some(worker),
		}
	}

	fn service(&self, id: &str, token: &Secret) -> crate::error::Result<Service> {
		let mut service = Service::new(id, token)?;
		let client = reqwest::Client::builder()
			.no_proxy()
			.redirect(reqwest::redirect::Policy::none())
			.resolve("cp.localhost", self.address)
			.add_root_certificate(reqwest::Certificate::from_pem(&self.certificate).unwrap())
			.timeout(Duration::from_secs(3))
			.build()
			.unwrap();
		let mut builder = tunnels::management::new_tunnel_management(&format!(
			"{}/{}",
			crate::PROGRAM,
			crate::VERSION
		));
		builder
			.client(client)
			.authorization_provider(service.auth.clone())
			.environment(TunnelServiceProperties {
				service_uri: format!(
					"{}://cp.localhost:{}/",
					if self.tls { "https" } else { "http" },
					self.address.port()
				),
				service_app_id: "fictional".into(),
				service_internal_app_id: "fictional".into(),
				github_app_client_id: "fictional".into(),
			});
		service.mgmt = builder.into();
		Ok(service)
	}

	fn requests(&self) -> Vec<Request> {
		self.requests.lock().unwrap().clone()
	}

	fn assert_reads(&self, count: usize) {
		let requests = self.requests();
		assert_eq!(requests.len(), count, "{requests:#?}");
		for request in requests {
			assert_eq!(request.method, "GET");
			assert_eq!(
				request.target,
				"/tunnels/sample?includePorts=true&includeAccessControl=true&api-version=2023-09-27-preview"
			);
			assert_eq!(request.header("authorization"), format!("tunnel {TOKEN}"));
			assert!(
				request
					.header("user-agent")
					.starts_with("devtunnel-service/0.2.0 ")
			);
			assert!(request.body.is_empty());
			println!("MANAGEMENT {request:?}");
		}
	}
}

impl Drop for FakeManagement {
	fn drop(&mut self) {
		self.stop.store(true, Ordering::SeqCst);
		let result = self.worker.take().unwrap().join();
		if !thread::panicking() {
			result.unwrap();
		}
	}
}

struct Fixture(PathBuf);

impl Fixture {
	fn new() -> Self {
		static NEXT: AtomicUsize = AtomicUsize::new(0);
		let path = std::env::temp_dir().join(format!(
			"devtunnel-management-{}-{}",
			std::process::id(),
			NEXT.fetch_add(1, Ordering::Relaxed)
		));
		std::fs::create_dir(&path).unwrap();
		let binary = path.join("devtunnel");
		std::fs::write(&binary, include_str!("../packaging/fake-devtunnel")).unwrap();
		std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
		std::fs::write(path.join("config.json"), json!({"tunnel_id": "sample.usw2", "binary": binary, "ports": [4000], "allow_anonymous": false}).to_string()).unwrap();
		Self(path)
	}
	fn calls(&self) -> String {
		std::fs::read_to_string(self.0.join("devtunnel.log")).unwrap_or_default()
	}
	async fn run(
		&self,
		action: Action,
		server: &FakeManagement,
	) -> (crate::error::Result<()>, String) {
		let _signals = host::SIGNAL_TEST_LOCK.lock().await;
		let mut output = Vec::new();
		let result = host::run_with_service(
			action,
			&self.0.join("config.json"),
			|id, token| server.service(id, token),
			&mut output,
		)
		.await;
		(result, String::from_utf8(output).unwrap())
	}
}

impl Drop for Fixture {
	fn drop(&mut self) {
		let _ = std::fs::remove_dir_all(&self.0);
	}
}

fn private() -> Value {
	json!({"accessControl": {"entries": []}, "ports": [{"portNumber": 4000, "accessControl": {"entries": []}}]})
}

#[tokio::test]
async fn doctor_and_renew_use_real_sdk_and_packaging_cli_over_http_and_https() {
	for tls in [false, true] {
		let fixture = Fixture::new();
		let server = FakeManagement::new(tls, vec![Response::json(200, private()); 2]);
		let (result, output) = fixture.run(Action::Doctor, &server).await;
		result.unwrap();
		assert_eq!(
			output,
			"{\"status\": \"ready\", \"tunnel_id\": \"sample.usw2\", \"ports\": [4000], \"anonymous_access\": false}\n"
		);
		let (result, output) = fixture.run(Action::Renew, &server).await;
		result.unwrap();
		assert_eq!(
			output,
			"Tunnel lease renewed; host connection not restarted.\n"
		);
		assert_eq!(
			fixture.calls(),
			"token sample.usw2 --scopes host --json\ntoken sample.usw2 --scopes host --json\nupdate sample.usw2 --expiration 30d\n"
		);
		server.assert_reads(2);
	}
}

#[tokio::test]
async fn management_failure_matrix_blocks_host_and_renew_before_mutations() {
	let mut cases = vec![
		(
			Response::json(401, json!({"secret": "do-not-print"})),
			"RuntimeError",
			"HTTP 401",
		),
		(Response::json(403, json!({})), "RuntimeError", "HTTP 403"),
		(Response::json(404, json!({})), "RuntimeError", "HTTP 404"),
		(Response::json(429, json!({})), "RuntimeError", "HTTP 429"),
		(Response::json(503, json!({})), "RuntimeError", "HTTP 503"),
		(
			Response {
				status: 200,
				body: "{".into(),
			},
			"ValueError",
			"Unrecognized tunnel schema",
		),
		(
			Response::json(200, json!({"ports": []})),
			"ValueError",
			"access-control evidence",
		),
	];
	for (field, value, message) in [
		("ports", json!([]), "Missing remote port inventory"),
		("ports", json!([{"portNumber": 22}]), "Remote ports differ"),
		(
			"ports",
			json!([{"portNumber": 4000}]),
			"Missing access-control evidence for port 4000",
		),
		(
			"ports",
			json!([{"portNumber": "4000"}]),
			"Unrecognized tunnel schema",
		),
		(
			"ports",
			json!([{"portNumber": true}]),
			"Unrecognized tunnel schema",
		),
		("ports", json!([null]), "Unrecognized tunnel schema"),
		(
			"ports",
			json!([{"portNumber": 4000}, {"portNumber": 4000}]),
			"Remote ports differ",
		),
		(
			"ports",
			json!([{"portNumber": 4000, "accessControl": {"entries": [{"type": "Anonymous", "subjects": [], "scopes": ["connect"]}]}}]),
			"Anonymous tunnel access",
		),
		(
			"accessControl",
			json!({"entries": [{"type": "Anonymous", "subjects": [], "scopes": ["connect"]}]}),
			"Anonymous tunnel access",
		),
		(
			"accessControl",
			json!({"entries": [{"type": "Unknown", "subjects": [], "scopes": []}]}),
			"Unrecognized tunnel schema",
		),
	] {
		let mut body = private();
		body[field] = value;
		cases.push((Response::json(200, body), "ValueError", message));
	}
	for (response, prefix, message) in cases {
		let server = FakeManagement::new(true, vec![response; 3]);
		for action in [Action::Doctor, Action::Renew, Action::Host] {
			let fixture = Fixture::new();
			let (result, output) = fixture.run(action, &server).await;
			let error = result.unwrap_err();
			assert_eq!(error.name(), prefix);
			assert!(error.to_string().contains(message), "{error}");
			assert!(!error.to_string().contains("do-not-print"));
			assert_eq!(error.to_string().lines().count(), 1);
			assert!(output.is_empty());
			assert_eq!(fixture.calls(), "token sample.usw2 --scopes host --json\n");
			println!("ACTION {action:?}: {error}");
		}
		server.assert_reads(3);
	}
}

#[tokio::test]
async fn sdk_host_registers_only_validated_ports_and_unregisters_on_shutdown() {
	let fixture = Fixture::new();
	let server = FakeManagement::new(
		true,
		vec![
			Response::json(200, private()),
			Response::json(409, json!({"title": "port already exists"})),
			Response::json(503, json!({"title": "relay deliberately unavailable"})),
			Response {
				status: 204,
				body: String::new(),
			},
		],
	);
	let config = crate::config::Config::load(&fixture.0.join("config.json")).unwrap();
	let credentials = Cli::new(&config.binary, &config.tunnel_id);
	let service = server
		.service(&config.tunnel_id, &Secret::new(TOKEN).unwrap())
		.unwrap();
	let mut relay = service.relay();
	let shutdown = async {
		tokio::time::timeout(Duration::from_secs(5), async {
			while server.requests().len() < 3 {
				tokio::time::sleep(Duration::from_millis(10)).await;
			}
			// Give the local response time to arrive before requesting shutdown;
			// backoff timing itself is covered by host's virtual-clock unit tests.
			tokio::time::sleep(Duration::from_millis(50)).await;
		})
		.await
		.unwrap();
	};
	host::host(&config, &credentials, &service, &mut relay, shutdown)
		.await
		.unwrap();
	let requests = server.requests();
	assert_eq!(
		requests
			.iter()
			.map(|r| r.method.as_str())
			.collect::<Vec<_>>(),
		["GET", "PUT", "PUT", "DELETE"]
	);
	assert_eq!(
		requests[1].target,
		"/tunnels/sample/ports/4000?api-version=2023-09-27-preview"
	);
	assert_eq!(
		serde_json::from_slice::<Value>(&requests[1].body).unwrap(),
		json!({"portNumber": 4000, "isDefault": false})
	);
	assert_eq!(requests[1].header("content-type"), "application/json");
	let endpoint: Value = serde_json::from_slice(&requests[2].body).unwrap();
	assert_eq!(endpoint["connectionMode"], "TunnelRelay");
	assert!(!endpoint["hostId"].as_str().unwrap().is_empty());
	assert!(requests[2].target.starts_with("/tunnels/sample/endpoints/"));
	let endpoint_path = format!(
		"/tunnels/sample/endpoints/{}-relay",
		endpoint["hostId"].as_str().unwrap()
	);
	assert_eq!(
		requests[2].target,
		format!("{endpoint_path}?connectionMode=TunnelRelay&api-version=2023-09-27-preview")
	);
	assert_eq!(
		requests[3].target,
		format!("{endpoint_path}?api-version=2023-09-27-preview")
	);
	assert!(requests[3].body.is_empty());
	for request in &requests {
		assert_eq!(request.header("authorization"), format!("tunnel {TOKEN}"));
		assert!(matches!(request.response.status, 200 | 409 | 503 | 204));
		println!("HOST MANAGEMENT {request:?}");
	}
	assert_eq!(
		fixture.calls(),
		"token sample.usw2 --scopes host --json\ntoken sample.usw2 --scopes host --json\n"
	);
}

#[tokio::test]
async fn sdk_auth_rotation_and_failed_port_registration_are_observable() {
	let server = FakeManagement::new(
		false,
		vec![
			Response::json(200, private()),
			Response::json(503, json!({"title": "unavailable"})),
			Response::json(404, json!({})),
		],
	);
	let service = server
		.service("sample.usw2", &Secret::new(TOKEN).unwrap())
		.unwrap();
	let auth = Authorization::Tunnel("fictional.rotated.token".into());
	service.tunnel(&auth).await.unwrap();
	let mut relay = service.relay();
	let error = relay.add_port(4000, &auth).await.unwrap_err();
	assert!(
		error
			.to_string()
			.starts_with("RuntimeError: Cannot forward port 4000:")
	);
	assert!(relay.ports.is_empty());
	relay.unregister(&auth).await.unwrap(); // idempotent 404
	let requests = server.requests();
	assert_eq!(requests.len(), 3);
	for request in requests {
		assert_eq!(
			request.header("authorization"),
			"tunnel fictional.rotated.token"
		);
		println!("ROTATED MANAGEMENT {request:?}");
	}
}
