# russh 0.65.4: upstream fixes and relay compatibility

Source: <https://crates.io/crates/russh/0.65.4>.
Crate archive SHA-256: `569d8c45e20c123af2fc5ecb4803fde0a98572449ba4c24ed97741d7b02fedf7`.
The archive's `.cargo_vcs_info.json` identifies commit
`4977b1afba8802137ac93f3e2c8bf916c35f437c`, directory `russh`, in
<https://github.com/Eugeny/russh>. The old `warp-tech/russh` repository URL in
the published manifest redirects there. `LICENSE.txt` is Apache-2.0, fetched
from that exact commit (Git blob `d645695673349e3947e8e5ae42332d0ac3164cd7`);
the published crate archive omitted the license file itself.

This contains the **actual 0.65.4 release**, not an older implementation renamed
to bypass version-based auditing. All release sources, examples and tests are
retained. The redundant crate-local Cargo.lock is omitted; the application's
root lockfile controls its dependencies. `UPSTREAM-SHA256.json` records original
release files. The normalized release Cargo.toml and Cargo.toml.orig are intact.

Only `src/negotiation.rs` changes behavior. The Microsoft relay's outer SSH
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

The modified file is rustfmt-formatted (including four existing test expressions).
`rustfmt.toml` keeps upstream spaces. SDK tests check the exact outgoing `none`
names against a separately encoded relay fixture, reject a different host-key
name, verify custom channel acceptance and bidirectional data, and exercise
the encrypted inner server with both RSA SHA-2 hashes and all three compression
choices. Packet framing, decompression, agent frame, CryptoVec and message
parsers are the unmodified upstream security fixes.

Maintenance: upstream a narrow none-key interoperability API or adopt its
official equivalent when available, then remove this path patch. Keep the
release version/checksum and source manifest accurate for every refresh;
rerun `cargo audit` without ignores and the protocol tests after any update.
