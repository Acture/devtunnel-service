# russh 0.65.4: upstream fixes and relay compatibility

Source: <https://crates.io/crates/russh/0.65.4>.
Crate archive SHA-256: `569d8c45e20c123af2fc5ecb4803fde0a98572449ba4c24ed97741d7b02fedf7`.
The archive's `.cargo_vcs_info.json` identifies commit
`4977b1afba8802137ac93f3e2c8bf916c35f437c`, directory `russh`, in
<https://github.com/Eugeny/russh>. The old `warp-tech/russh` repository URL in
the published manifest redirects there. `LICENSE.txt` is Apache-2.0, fetched
from that exact commit (Git blob `d645695673349e3947e8e5ae42332d0ac3164cd7`);
the published crate archive omitted the license file itself.
Original license SHA-256: `cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30`.

This contains the **actual 0.65.4 release**, not an older implementation renamed
to bypass version-based auditing. All release sources, examples and tests are
retained. The redundant crate-local Cargo.lock is omitted; the application's
root lockfile controls its dependencies. `UPSTREAM-SHA256.json` records original
release files, not the locally patched files; it is unchanged by local fixes.
The normalized release Cargo.toml and Cargo.toml.orig are intact.

Seven source files change behavior. In `src/negotiation.rs`, the Microsoft relay's outer SSH
session runs inside authenticated TLS WebSocket transport and explicitly uses
`kex=none`, `cipher=none`, `host-key=none`. Current ssh-key's Algorithm type cannot
represent that last name. The compatibility extension treats **empty key and
certificate preferences, exactly one KEX `none`, and exactly one cipher `none`**
as an explicit opt-in. It advertises and requires the literal `none` host-key
name in that mode. Internally an Ed25519 enum value is a placeholder only:
upstream NoneKex skips the host-key/signature exchange, so no Ed25519 signature
is created or trusted. All ordinary key/certificate negotiation stays on the
upstream path. Never enable this mode outside an authenticated encrypted
transport. The SDK inner server cannot opt in: it has RSA SHA-2 keys and
ordinary KEX/cipher preferences.

`src/client/encrypted.rs` rejects an unsupported server channel through
`reply.reject(UnknownChannelType)`, consuming the reply handle. Previously it
wrote a failure directly and then the unconsumed handle's Drop queued a second
`AdministrativelyProhibited` failure for the same recipient. The default Drop
rejection and supported custom-channel acceptance remain intact.

`src/helpers.rs` checks `len() >= MAX_NAME_LIST_ENTRIES` before pushing a name.
This enforces the declared 1,024-entry limit, correcting upstream's one-entry
off-by-one. The 16 KiB byte limit and other parser protections are unchanged;
this is not the old unbounded-allocation vulnerability recurring.

The negotiation file is rustfmt-formatted (including four existing test expressions).
`rustfmt.toml` keeps upstream spaces. SDK tests check the exact outgoing `none`
names against a separately encoded relay fixture, reject a different host-key
name, verify custom channel acceptance and bidirectional data, and exercise
the encrypted inner server with both RSA SHA-2 hashes and all three compression
choices. The root default SDK suite also inspects a single unknown-channel wire
rejection, then completes rekey and custom-channel data/close on that connection,
and verifies 1,024 names reach algorithm selection while 1,025 fail decoding.
Packet framing, decompression, agent frame and CryptoVec retain upstream fixes.
The excluded russh crate's own tests are not part of the root default test gate.

Ready-review follow-up: `src/channels/io/rx.rs` skips empty ordinary/extended
data and other non-data messages by continuing to poll the Tokio receiver,
instead of returning a false EOF. Zero-capacity reads complete immediately.
The receiver supplies cooperative scheduling and the pending-read wakeup.
`src/keys/format/pkcs8.rs` passes the decrypted `SecretDocument` to the existing
explicit-curve SEC1 fallback. This fixes encrypted envelopes containing the
already-supported explicit SEC1 document; it does not add support for other
explicit PKCS#8 algorithm-parameter formats. Reader unit regressions and
P-256/P-521 encrypted SEC1 cases (including wrong passwords) accompany these
changes. Upstream source manifests, versions and licenses remain unchanged.

Independent-review follow-up: `src/server/mod.rs` adds the explicit
`RunningSession::abort()` cancellation operation. Its signal is selected inside
the actual spawned session task, so cancellation drops a blocked handler and
its transport; awaiting RunningSession then waits for that cleanup. This is an
additive public API. Cancellation can discard data not yet delivered to the
application; ordinary EOF/drain and dropping RunningSession without requesting
abort keep their existing behavior. The SDK uses this operation when the outer
relay channel/session is gone, rather than aborting an await-wrapper and leaving
the real session running. No runtime crate or dependency is replaced.

The outer-session follow-up adds `client::Handle::abort()` in
`src/client/mod.rs`. Its oneshot is selected inside the actual client task,
outside `Session::run`, so it also cancels blocked transport writes, shutdown
or handler callbacks. The caller must await Handle after abort to wait for the
transport and task to finish. Explicit cancellation returns an Interrupted I/O
error, skips graceful disconnect callbacks and may discard queued data;
repeated abort calls are harmless. Without explicit abort, dropping Handle or
cancelling connection setup retains upstream behavior. No global inactivity
timeout is changed. Real-session tests distinguish Drop-only from explicit
abort while a write is confirmed Pending.

The initial local import appended one LF to `LICENSE.txt`; review follow-up
restores the exact 11,358-byte origin file identified above, without changing
Apache text. Three README whitespace findings are original upstream bytes and
are retained. The former fourth finding (LICENSE EOF) was local, not upstream.
Original release hashes remain in `UPSTREAM-SHA256.json`; local adapter diffs
and final source/artifact hashes accompany the implementation handoff report.

Maintenance: upstream a narrow none-key interoperability API or adopt its
official equivalent when available, then remove this path patch. Keep the
release version/checksum and source manifest accurate for every refresh;
rerun `cargo audit` without ignores and the protocol tests after any update.
