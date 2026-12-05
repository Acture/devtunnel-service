# OSS-330 lockfile changes

Compared with inherited OSS-329 `c58f8d50d2915d5e9aea67bdb355362fbaa3b8b6`. Unlisted packages retain their locked versions. The complete lockfile retains registry checksums; local source provenance is in `third_party/*/PATCHES.md`. OSS-56 must resolve this graph explicitly rather than overwrite it with its earlier lockfile.

| Crate | Before | After | Reason / immediate parent |
| --- | --- | --- | --- |
| aead | 0.5.2 | 0.6.1 | SSH/SDK dependency graph; required by aes-gcm, ssh-cipher |
| aes | 0.8.4 | 0.9.4 | SSH/SDK dependency graph; required by aes-gcm, pkcs5, russh, ssh-cipher |
| aes-gcm | 0.10.3 | 0.11.1 | SSH/SDK dependency graph; required by pkcs5, ssh-cipher |
| aho-corasick | — | 1.1.5 | SSH/SDK dependency graph; required by regex, regex-automata |
| argon2 | — | 0.6.0 | SSH/SDK dependency graph; required by ssh-key |
| async-trait | 0.1.92 | — | SSH/SDK dependency graph; obsolete dependency removed |
| base16ct | — | 1.0.0 | SSH/SDK dependency graph; required by elliptic-curve, p521, pageant, sec1, serdect |
| bcrypt-pbkdf | 0.9.0 | 0.11.0 | SSH/SDK dependency graph; required by ssh-key |
| bit-vec | 0.6.3 | — | SSH/SDK dependency graph; obsolete dependency removed |
| blake2 | — | 0.11.0 | SSH/SDK dependency graph; required by argon2 |
| block-buffer | 0.9.0, 0.10.4 | 0.10.4, 0.12.1 | SSH/SDK dependency graph; required by cipher, digest |
| block-padding | 0.3.3 | 0.4.2 | SSH/SDK dependency graph; required by inout, russh |
| blowfish | 0.9.1 | 0.10.0 | SSH/SDK dependency graph; required by bcrypt-pbkdf |
| cbc | 0.1.2 | 0.2.1 | SSH/SDK dependency graph; required by pkcs5, russh |
| chacha20 | 0.9.1, 0.10.2 | 0.10.2 | SSH/SDK dependency graph; required by rand, ssh-cipher |
| chrono | — | 0.4.45 | SSH/SDK dependency graph; required by russh-util |
| cipher | 0.4.4 | 0.5.2 | SSH/SDK dependency graph; required by aes, aes-gcm, blowfish, cbc, chacha20, ctr, des, russh, salsa20, ssh-cipher |
| cmov | — | 0.5.4 | SSH/SDK dependency graph; required by ctutils |
| const-oid | — | 0.10.3 | SSH/SDK dependency graph; required by der, digest, rsa |
| cpubits | — | 0.1.1 | SSH/SDK dependency graph; required by aes, crypto-bigint, polyval |
| crypto-bigint | — | 0.7.11 | SSH/SDK dependency graph; required by crypto-primes, elliptic-curve, primefield, rfc6979, rsa, russh, ssh-encoding |
| crypto-common | 0.1.7 | 0.1.7, 0.2.2 | SSH/SDK dependency graph; required by aead, cipher, digest, elliptic-curve, kem, primefield, rsa, universal-hash |
| crypto-primes | — | 0.7.2 | SSH/SDK dependency graph; required by rsa |
| ctr | 0.9.2 | 0.10.1 | SSH/SDK dependency graph; required by aes-gcm, russh |
| ctutils | — | 0.4.8 | SSH/SDK dependency graph; required by aes-gcm, crypto-bigint, digest, hybrid-array, module-lattice, phc, sec1, ssh-cipher, ssh-encoding, ssh-key, universal-hash |
| curve25519-dalek | 3.2.0 | 5.1.0 | SSH/SDK dependency graph; required by ed25519-dalek, russh |
| curve25519-dalek-derive | — | 0.1.1 | SSH/SDK dependency graph; required by curve25519-dalek |
| delegate | — | 0.13.5 | SSH/SDK dependency graph; required by pageant, russh |
| der | — | 0.8.3 | SSH/SDK dependency graph; required by ecdsa, pkcs1, pkcs5, pkcs8, russh, sec1, spki |
| des | — | 0.9.0 | SSH/SDK dependency graph; required by ssh-cipher |
| digest | 0.9.0, 0.10.7 | 0.10.7, 0.11.3 | SSH/SDK dependency graph; required by blake2, curve25519-dalek, ecdsa, elliptic-curve, hmac, pbkdf2, rsa, russh, sha1, sha2, sha3, shake, signature, ssh-encoding |
| dirs | 4.0.0 | — | SSH/SDK dependency graph; obsolete dependency removed |
| dirs-sys | 0.3.7 | — | SSH/SDK dependency graph; obsolete dependency removed |
| ecdsa | — | 0.17.0 | SSH/SDK dependency graph; required by p256, p384, p521, russh |
| ed25519 | 1.5.3 | 3.0.0 | SSH/SDK dependency graph; required by ed25519-dalek |
| ed25519-dalek | 1.0.1 | 3.0.0 | SSH/SDK dependency graph; required by russh, ssh-key |
| elliptic-curve | — | 0.14.3 | SSH/SDK dependency graph; required by ecdsa, p256, p384, p521, primeorder, russh |
| enum_dispatch | — | 0.3.13 | SSH/SDK dependency graph; required by russh |
| ff | — | 0.14.0 | SSH/SDK dependency graph; required by elliptic-curve, group, primefield, wnaf |
| fiat-crypto | — | 0.3.0 | SSH/SDK dependency graph; required by curve25519-dalek, p384 |
| form_urlencoded | 1.2.2 | 1.2.3 | url 2.5.9 dependency requirement |
| getrandom | 0.1.16, 0.2.17, 0.3.4, 0.4.3 | 0.2.17, 0.3.4, 0.4.3 | SSH/SDK dependency graph; required by crypto-bigint, crypto-common, jobserver, quinn-proto, rand, rand_core, ring, russh, tempfile, uuid |
| ghash | 0.5.1 | 0.6.0 | SSH/SDK dependency graph; required by aes-gcm, russh |
| group | — | 0.14.0 | SSH/SDK dependency graph; required by elliptic-curve, wnaf |
| hex | — | 0.4.3 | SSH/SDK dependency graph; required by ssh-key |
| hex-literal | 0.3.4 | 1.1.0 | SSH/SDK dependency graph; required by russh |
| hkdf | — | 0.13.0 | SSH/SDK dependency graph; required by elliptic-curve |
| hmac | 0.12.1 | 0.13.0 | SSH/SDK dependency graph; required by hkdf, pbkdf2, rfc6979, rsa, russh, ssh-key |
| hybrid-array | — | 0.4.15 | SSH/SDK dependency graph; required by block-buffer, block-padding, crypto-bigint, crypto-common, elliptic-curve, inout, ml-kem, module-lattice, sec1, wnaf |
| iana-time-zone | — | 0.1.65 | SSH/SDK dependency graph; required by chrono |
| iana-time-zone-haiku | — | 0.1.2 | SSH/SDK dependency graph; required by iana-time-zone |
| inout | 0.1.4 | 0.2.6 | SSH/SDK dependency graph; required by aead, cipher, russh |
| keccak | — | 0.2.2 | SSH/SDK dependency graph; required by russh, sha3, shake |
| kem | — | 0.3.0 | SSH/SDK dependency graph; required by ml-kem |
| libredox | 0.1.25 | — | SSH/SDK dependency graph; obsolete dependency removed |
| lock_api | — | 0.4.14 | SSH/SDK dependency graph; required by parking_lot |
| md5 | 0.7.0 | 0.8.1 | SSH/SDK dependency graph; required by russh |
| ml-kem | — | 0.3.4 | SSH/SDK dependency graph; required by russh |
| module-lattice | — | 0.2.4 | SSH/SDK dependency graph; required by ml-kem, russh |
| num-bigint | 0.4.8 | 0.5.1 | SSH/SDK dependency graph; required by russh |
| opaque-debug | 0.3.1 | — | SSH/SDK dependency graph; obsolete dependency removed |
| opentelemetry | — | 0.32.0 | maintained optional SDK instrumentation API; avoid obsolete opentelemetry_api |
| p256 | — | 0.14.0 | SSH/SDK dependency graph; required by russh, ssh-key |
| p384 | — | 0.14.0 | SSH/SDK dependency graph; required by russh, ssh-key |
| p521 | — | 0.14.0 | SSH/SDK dependency graph; required by russh, ssh-key |
| pageant | — | 0.2.5 | SSH/SDK dependency graph; required by russh |
| parking_lot | — | 0.12.5 | SSH/SDK dependency graph; required by tokio |
| parking_lot_core | — | 0.9.12 | SSH/SDK dependency graph; required by parking_lot |
| password-hash | 0.4.2 | 0.6.1 | SSH/SDK dependency graph; required by argon2 |
| pbkdf2 | 0.11.0 | 0.13.0 | SSH/SDK dependency graph; required by bcrypt-pbkdf, pkcs5, russh, scrypt |
| pem-rfc7468 | — | 1.0.0 | SSH/SDK dependency graph; required by der, elliptic-curve, ssh-encoding |
| phc | — | 0.6.1 | SSH/SDK dependency graph; required by password-hash |
| pin-project-lite | 0.2.17 | 0.2.19 | replace yanked 0.2.17 |
| pkcs1 | — | 0.8.0 | SSH/SDK dependency graph; required by rsa, russh |
| pkcs5 | — | 0.8.1 | SSH/SDK dependency graph; required by pkcs8, russh |
| pkcs8 | — | 0.11.0 | SSH/SDK dependency graph; required by ed25519, elliptic-curve, ml-kem, rsa, russh |
| poly1305 | 0.8.0 | 0.9.1 | SSH/SDK dependency graph; required by ssh-cipher |
| polyval | 0.6.2 | 0.7.3 | SSH/SDK dependency graph; required by ghash, russh |
| primefield | — | 0.14.0 | SSH/SDK dependency graph; required by p256, p384, p521, primeorder, wnaf |
| primeorder | — | 0.14.0 | SSH/SDK dependency graph; required by p256, p384, p521 |
| rand | 0.7.3, 0.8.8, 0.9.5, 0.10.3 | 0.8.8, 0.9.5, 0.10.3 | SSH/SDK dependency graph; required by num-bigint, pageant, quinn-proto, russh, tungstenite, tunnels |
| rand_chacha | 0.2.2, 0.3.1, 0.9.0 | 0.3.1, 0.9.0 | SSH/SDK dependency graph; required by rand |
| rand_core | 0.5.1, 0.6.4, 0.9.5, 0.10.1 | 0.6.4, 0.9.5, 0.10.1 | SSH/SDK dependency graph; required by chacha20, crypto-bigint, crypto-common, crypto-primes, curve25519-dalek, ed25519-dalek, elliptic-curve, ff, getrandom, group, kem, ml-kem, num-bigint, pkcs5, pkcs8, primefield, rand, rand_chacha, rand_pcg, rsa, russh, signature, ssh-key |
| rand_hc | 0.2.0 | — | SSH/SDK dependency graph; obsolete dependency removed |
| redox_syscall | — | 0.5.18 | SSH/SDK dependency graph; required by parking_lot_core |
| redox_users | 0.4.6 | — | SSH/SDK dependency graph; obsolete dependency removed |
| regex | — | 1.13.2 | SSH/SDK dependency graph; required by tunnels |
| regex-automata | — | 0.4.19 | SSH/SDK dependency graph; required by regex |
| regex-syntax | — | 0.8.12 | SSH/SDK dependency graph; required by regex, regex-automata |
| rfc6979 | — | 0.6.0 | SSH/SDK dependency graph; required by ecdsa |
| rsa | — | 0.10.0 | SSH/SDK dependency graph; required by russh, ssh-key |
| russh | 0.37.1 | 0.65.4 (local) | maintained SSH release plus explicit none-key compatibility |
| russh-cryptovec | 0.7.3 | 0.62.0 | SSH/SDK dependency graph; required by russh |
| russh-keys | 0.37.1 | — | SSH/SDK dependency graph; obsolete dependency removed |
| russh-util | — | 0.52.0 | SSH/SDK dependency graph; required by russh |
| rustix | 1.1.5 | 1.1.6 | xattr unsoundness 0486 |
| rustls | 0.23.45 | 0.23.46 | TLS advisories 0346–0349 |
| rustls-webpki | 0.103.15 | 0.103.16 | certificate advisory 0382 |
| salsa20 | — | 0.11.0 | SSH/SDK dependency graph; required by russh, scrypt |
| scrypt | — | 0.12.0 | SSH/SDK dependency graph; required by pkcs5, russh |
| sec1 | — | 0.8.1 | SSH/SDK dependency graph; required by elliptic-curve, russh, ssh-key |
| serdect | — | 0.4.3 | SSH/SDK dependency graph; required by crypto-bigint, primeorder |
| sha1 | 0.10.7 | 0.10.7, 0.11.0 | SSH/SDK dependency graph; required by russh, ssh-key, tungstenite |
| sha2 | 0.9.9, 0.10.9 | 0.11.3 | SSH/SDK dependency graph; required by bcrypt-pbkdf, ed25519-dalek, p256, p384, p521, pageant, pkcs5, rsa, russh, scrypt, ssh-key |
| sha3 | — | 0.12.0 | SSH/SDK dependency graph; required by ml-kem, russh |
| shake | — | 0.1.0 | SSH/SDK dependency graph; required by ml-kem |
| signature | 1.6.4 | 3.0.0 | SSH/SDK dependency graph; required by ecdsa, ed25519, ed25519-dalek, rsa, russh, ssh-key |
| spki | — | 0.8.1 | SSH/SDK dependency graph; required by ecdsa, pkcs1, pkcs5, pkcs8, rsa, russh |
| sponge-cursor | — | 0.1.0 | SSH/SDK dependency graph; required by sha3, shake |
| ssh-cipher | — | 0.3.0 | SSH/SDK dependency graph; required by ssh-key |
| ssh-encoding | — | 0.3.0 | SSH/SDK dependency graph; required by russh, russh-cryptovec, ssh-cipher, ssh-key |
| ssh-key | — | 0.7.0-rc.12 | SSH/SDK dependency graph; required by russh |
| tokio | 1.53.2 | 1.53.3 | AsyncFd unsoundness 0386 |
| tokio-stream | 0.1.19 | — | SSH/SDK dependency graph; obsolete dependency removed |
| tunnels | 0.1.0 | 0.1.0 (local) | official pinned SDK snapshot with adapter |
| universal-hash | 0.5.1 | 0.6.1 | SSH/SDK dependency graph; required by poly1305, polyval, russh |
| url | 2.5.8 | 2.5.9 | origin recursion advisory 0592 |
| wasi | 0.9.0+wasi-snapshot-preview1, 0.11.1+wasi-snapshot-preview1 | 0.11.1+wasi-snapshot-preview1 | SSH/SDK dependency graph; required by getrandom, mio |
| webpki-root-certs | 1.0.9 | 1.0.10 | trust roots advisory 0383 |
| windows | — | 0.62.2 | SSH/SDK dependency graph; required by pageant |
| windows-collections | — | 0.3.2 | SSH/SDK dependency graph; required by windows |
| windows-core | — | 0.62.2 | SSH/SDK dependency graph; required by iana-time-zone, windows, windows-collections, windows-future, windows-numerics |
| windows-future | — | 0.3.2 | SSH/SDK dependency graph; required by windows |
| windows-implement | — | 0.60.2 | SSH/SDK dependency graph; required by windows-core |
| windows-interface | — | 0.59.3 | SSH/SDK dependency graph; required by windows-core |
| windows-numerics | — | 0.3.1 | SSH/SDK dependency graph; required by windows |
| windows-threading | — | 0.2.1 | SSH/SDK dependency graph; required by windows-future |
| wnaf | — | 0.14.1 | SSH/SDK dependency graph; required by primeorder |
| yasna | 0.5.2 | — | SSH/SDK dependency graph; obsolete dependency removed |
| zeroize_derive | 1.5.0 | — | SSH/SDK dependency graph; obsolete dependency removed |
