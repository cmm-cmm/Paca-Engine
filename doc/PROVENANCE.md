# Provenance and dependency policy

## Code taken from Hamster Wheel

None so far. Every file in `crates/` was written for Paca Engine in G1
(December 2026). When a module is taken from Hamster Wheel, add a row here:
source repository, path, commit SHA, local changes, and the test that covers it,
and keep the original copyright and MIT notice.

| Paca path | Source (repo, path, SHA) | Local changes | Test |
| --- | --- | --- | --- |
| — | — | — | — |

## Dependency policy

- Foundational, audited crates for runtime, protocol and parsing: Tokio,
  Hyper, `http`, `http-body`. No hand-written cryptography.
- Axum, Tower and Caddy are not dependencies of `paca-core` or `paca-sdk`;
  CI fails if one appears in `cargo tree -p paca-sdk -e normal`. They are used
  only by the separate comparison workspace in `benchmarks/servers`.
- Licenses of the normal dependency tree (checked 2026-12-20): MIT, Apache-2.0
  OR MIT, Unlicense OR MIT, BSL-1.0 option (ryu), Unicode-3.0 (unicode-ident),
  and **matchit 0.8: MIT AND BSD-3-Clause** (part derived from httprouter).
  BSD-3-Clause allows this use but its notice must ship with binary releases;
  the G0/G5 license audit decides whether to keep matchit or write the router.
- With the optional `tls` feature (checked 2026-12-20): rustls (Apache-2.0 OR
  ISC OR MIT), tokio-rustls, rustls-webpki (ISC; a direct dependency since the SNI work, to match a certificate to the requested name), untrusted (ISC), subtle
  (BSD-3-Clause), aws-lc-rs (ISC AND (Apache-2.0 OR ISC)) and aws-lc-sys
  (ISC, Apache-2.0, MIT, BSD-3-Clause, OpenSSL-derived notices). Binary
  releases with TLS must ship these notices; the release audit lists them.

- With the optional `ws` feature (checked 2026-12-20): tokio-tungstenite
  (MIT), tungstenite (MIT OR Apache-2.0), sha1, digest, rand, getrandom,
  thiserror, futures-sink and their helpers (MIT OR Apache-2.0),
  data-encoding (MIT). Off by default.
