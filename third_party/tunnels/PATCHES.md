# Official Microsoft SDK snapshot

Source: <https://github.com/microsoft/dev-tunnels/tree/bb2a7dbdc56312b01b86be6eb8ce9cda7bb932a2/rs>.
Version: `tunnels 0.1.0`; commit `bb2a7dbdc56312b01b86be6eb8ce9cda7bb932a2`.
License: MIT, copied from that commit's root `LICENSE`. This is not the unrelated
crates.io package named `tunnels`. `Cargo.toml.upstream` is the original manifest.
All `rs/src` files are retained. The root workspace lockfile
is authoritative. `UPSTREAM-SHA256.json` records the original files.

Local changes for OSS-330:

- `Cargo.toml`: use maintained russh 0.65.4 with ring, RSA and compression;
  remove the separate russh-keys and old handler async-trait dependency; use
  rand 0.10 for the current key generator and keep rand 0.8 for upstream HTTP
  retry jitter and tests.
  TLS still uses the official SDK's reqwest/tungstenite vendored OpenSSL features.
  Raise the declared Rust minimum to 1.89, matching russh. Add license/publish
  metadata. Upgrade the optional instrumentation API to opentelemetry 0.32
  without its default features, avoiding the obsolete opentelemetry_api package.
- `relay_tunnel_host.rs`: adapt handlers to mutable references and explicit
  channel acceptance; switch non-secret channel buffers to Vec/Bytes API;
  preserve RSA-2048 generation, canonical `ssh-rsa` endpoint blobs and SHA-256/
  SHA-512 signatures (do not newly offer SHA-1); preserve the outer relay's
  anonymous none-KEX/none-cipher protocol and inner SSH encryption/compression.
  New APIs represent a key's hash separately, so one private key replaces the
  two old hash-specific copies. The empty outer key preference opts into the
  documented, narrowly guarded compatibility patch in `../russh`.
- `relay_tunnel_client.rs`: adapt the same APIs and authentication result;
  keep endpoint bare-key pinning and fail closed for certificates. Preserve
  channel EOF/close behavior and return streams with the current message type.
- `security_tests.rs`: actual SDK entrypoint tests, using in-memory streams,
  for the relay wire protocol, forged channel messages, transport/name-list/
  agent limits, streaming decompression and encrypted RSA forwarding.
  Review follow-up adapts the independent reviewer's local peer probes into
  the root default SDK suite: exactly one unknown-channel failure with its
  recipient/reason, continued rekey/custom-channel data/close, and exact
  1,024/1,025-entry plus 16 KiB name-list boundaries. These exercise the actual
  production configurations and raw packets without cloud relay credentials.
- `http_client.rs`: rename telemetry `record_exception` to `record_error`;
  update three existing test predicates for strict clippy. The optional
  instrumentation feature is compilation-checked too. Current-stable follow-up
  adapts response-error construction/matching and removes the three upstream
  `result_large_err` allowances after shrinking the shared error variant.
- `management/errors.rs`: store `HttpError::ResponseError` as
  `Box<ResponseError>` so HTTP and enclosing tunnel results stay small. URL,
  status, body, request ID, Display and Error::source behavior are unchanged;
  no From conversion is added or removed. This is a source-level public API
  change: direct constructors must box the response; nested value patterns
  must bind and dereference the box. Field access through a bound response
  continues to work. All repository construction and matching sites are adapted.
- `ws.rs`: box the same HTTP response value on proxy rejection and remove the
  prior local large-error allowance. Local HTTP/proxy regressions preserve
  response details, authentication-status classification and source semantics.
- Current-stable follow-up also removes a redundant host-ID format borrow and
  changes `ForwardedPortConnection::send` from `Result<(), ()>` to
  `Result<(), tokio::sync::mpsc::error::SendError<Vec<u8>>>`. It still reports
  queue acceptance, not peer delivery; a closed session queue returns the
  rejected payload. Callers matching `Err(())` must adapt; repository callers
  use `is_err()`/`unwrap()` and retain their behavior. The real encrypted-session
  regression now verifies rejected data, including empty data, after shutdown.
- `contracts/tunnel_port.rs`: remove trailing comment whitespace for rustfmt.
- `rustfmt.toml`: preserve upstream spaces independently of application tabs.

Ready-review follow-up (December 2026):

- `relay_tunnel_host.rs`: remove incoming channel senders on peer EOF/close,
  preserving queued data and the reply half after EOF; close automatic TCP
  forwarding channels when their task exits. Recheck port insertion atomically
  after management completes so concurrent callers cannot replace a receiver;
  failed/cancelled requests publish no local registration. A shutdown signal
  makes dropping a relay handle disconnect its session. Explicit async close
  retains its disconnect error and cancellation semantics.
- The host's initial watch receiver intentionally remains unseen. Tokio 1.53.3
  clones that receiver's seen version; add-before-connect ports already reach
  the production server. A loopback-management/SSH regression records this
  behavior; no speculative initial-snapshot rewrite was applied.
- SDK channel readers and WebSocket readers skip empty payloads by polling
  their source again, register the next wake, and complete zero-capacity reads
  without consuming data. Normal closed channel queues produce EOF; transport
  and write failures remain errors. WebSocket Host uses the full URL authority,
  including non-default ports and IPv6 brackets.
- Management lists follow same-origin continuations while retaining the
  initial request's authentication, headers, filters and API version. URLs with
  changed origins, userinfo, fragments or pagination cycles fail before sending
  the next request. Regional failures return their original region/error data
  rather than a silently partial success. Missing locator/endpoint IDs and
  invalid authorization header values return errors instead of panicking.
  `HttpError` adds `InvalidArgument`, `InvalidContinuation` and boxed
  `RegionError` variants; exhaustive external matches must be updated. Existing
  HTTP status/body/request-ID and reqwest source variants are unchanged, and
  malformed tokens use the existing `AuthorizationError` without echoing them.
- Local regression files exercise real HTTP/IPv4+IPv6 WebSocket handshakes,
  production relay connect/drop/close, encrypted channel EOF and forwarding,
  registration concurrency, reader wakeups and pagination errors. They use
  fixture credentials and loopback/in-memory transports only.

Independent-review follow-up (R1–R5):

- Relay supervisors own cancellable inner session futures and await the actual
  russh tasks on shutdown, including a handler blocked on the bounded incoming
  queue. Explicit close and Drop use the same supervisor; cancelling close does
  not cancel cleanup. The outer client handle stays alive until its SSH task
  ends. Nested errors are logged and supervisor JoinError is returned instead
  of silently succeeding. Explicit close still returns a disconnect enqueue
  error; normal incoming EOF drains queued application bytes.
- Automatic TCP forwarding treats SSH EOF as TCP write-half shutdown and TCP
  EOF as SSH outgoing EOF. Both directions finish before normal full close;
  full channel/session closure cancels outstanding connect/read/write work.
  Connection refusal, reset and session cancellation remain errors internally
  and are logged by the existing background forwarder. No public send/recv
  signature changes. Raw callers can still reply after incoming EOF.
- Continuations retain server-supplied parameters, including ordered duplicate
  values. Only missing list-wide selection/projection options, global routing
  and API version are inherited; the initial page limit is not reapplied.
  Relative links resolve against the final same-origin response URL. Cycle
  canonicalization sorts keys stably without reordering a repeated key's values.
- The default pagination transport rejects cross-origin redirects before a next
  hop is sent, and bounds same-origin redirect chains. The SDK retains its
  original default transport for single-request APIs. `client_builder` preserves the
  caller's TLS/proxy/timeout/default-header settings and explicitly replaces
  only the redirect policy with that policy; both API kinds use clones of this
  same configured client, not a replacement default client. reqwest 0.13.5 stores its policy
  in the private client service; it exposes neither policy inspection/rebuild
  for Client nor a per-request redirect override. Therefore `.client(Client)`
  still uses that exact client for single-request APIs, but the three paginated
  list APIs return `HttpError::InvalidArgument` before their HTTP request.
  This is an intentional behavior compatibility change, not transparent
  compatibility for existing external list consumers. Even an already-built
  no-redirect client cannot be verified through the locked public API.

  Migrate configuration before building the reqwest client:

  ```rust,no_run
  let http = reqwest::Client::builder()
      .timeout(std::time::Duration::from_secs(30));
  // Apply the same TLS roots, proxy and other settings to `http` as before.
  let mut builder = tunnels::management::new_tunnel_management("my-app");
  builder.client_builder(http)?;
  let client: tunnels::management::TunnelManagementClient = builder.into();
  # Ok::<(), reqwest::Error>(())
  ```

  Building from an existing management client preserves this policy capability;
  passing a new opaque Client resets it. Blocked redirects propagate through
  the existing `ConnectionError` variant. The application uses the SDK default
  client and does not call these list APIs; repository custom-client list test
  fixtures use the new builder entrypoint. The compatibility choice remains a
  local candidate for independent review.
- Tests use actual bounded-send arrival, normal/reverse half-close, actual TCP
  errors, outgoing URI assertions, same-origin chains and zero cross-origin
  connections. The four-mode lifecycle test retains its original unprinted
  success assertions. The bounded gate tests record only application stages,
  times, completion state and error categories.
  Historical ConnectionReset diagnostics and their remaining attribution limits
  belong to the implementation report; a green run alone is not a root-cause proof.

7675 independent-review follow-up:

- Once nested sessions are cancelled and joined, outer disconnect enqueue and
  transport drain share a one-second shutdown grace period. A blocked outer
  session is explicitly aborted inside the real russh task and then joined;
  a timed-out wait does not merely discard its Handle or supervisor. Explicit
  close returns `TunnelRelayDisconnected` containing an I/O `TimedOut` error
  after this forced cleanup, and the supervisor logs the forced termination
  even for Drop or a cancelled close. Healthy disconnects retain their normal
  result and drain opportunity. Normal connection inactivity policy is unchanged.
  The bound concerns asynchronous Pending I/O, not arbitrary synchronous code
  that blocks the executor. Tests use an actual HTTP/WS/SSH Pending-write gate,
  the real full client control queue, and original unprinted four-mode success
  assertions. The gate is not TCP send-buffer exhaustion or a diagnosis of the
  historical ConnectionReset.
- All three list entrypoints now check pagination transport capability before
  request construction or invoking the asynchronous AuthorizationProvider. The
  helper retains the same defensive check. Opaque clients return the existing
  InvalidArgument even if the provider would perform I/O, fail, or never resolve;
  tests assert zero provider calls and zero loopback connections. Default and
  client_builder clients still use their configured provider normally. The
  accepted opaque-client compatibility boundary and migration above are unchanged.

Maintenance: diff this directory against the exact official commit above before
refreshing it. Prefer an official SDK release supporting maintained russh when
available; rerun the local protocol tests and the native architecture CI before
removing either adapter. Do not replace the SDK snapshot with a package sharing
its name on crates.io.
