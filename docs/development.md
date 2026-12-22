# Development

## Where things are
| Folder | What |
|---|---|
| `crates/common` | Shared by all programs: the API's types (`api`), TLS settings (`tls`), signatures and proofs (`sign`), a small HTTP server and client (`http`) |
| `crates/fleet-server` | The control server: the API (`api`), the state file (`store`), the CA (`ca`), admin commands (`admin`) |
| `crates/fleet-node` | The gateway on a model PC: who may pass (`gateway`), keeping users apart (`isolate`), the engine (`engine`; `engines` for several), the owner's priority (`owner`) |
| `crates/spr` | The user's program. `ui/` is the menu, `sandbox/` has one file per system, `run` starts an agent, `session` and `vault` keep chats, `noca` lends a model to NOCA |
| `tests` | The real programs together, with stand-ins for the engine, the agent and the download sites |
| `infra`, `examples` | For people running the server side |
| `scripts` | The pinned compilers, and the release build |

Unit tests are next to the code. Anything both sides of a connection must agree on is in `crates/common`.

## Build and test
With any recent Rust and a C compiler:
```
cargo test --workspace         # the end-to-end tests need bubblewrap on Linux
cargo run -p spr
```
`sh scripts/release.sh` does what the release does: format, lints, tests, every system's programs, all from Linux, into `dist/pack`. It fetches the
exact compilers into `target/toolchain`. `sh scripts/build.sh` runs it in Docker.

The menu's pages are compared with the text files in `crates/spr/src/ui/screens`. After a wanted change: `UPDATE_SCREENS=1 cargo test -p spr`, then look at the difference.

Set `SPR_HOME` to a temporary folder to try `spr` without touching your own setup.

## Releasing
Push a tag such as `v1.2.3`. GitHub Actions builds it and publishes the downloads, which `install.sh` then finds. Without Actions:
`sh scripts/build.sh v1.2.3`, then `gh release create v1.2.3 dist/pack/* --notes-file docs/release-notes.md`.

To update the compilers, change the two versions and the sums as described in `scripts/toolchain.sh`, `rust-version` in `Cargo.toml` and `RUST` in
`.github/workflows/test.yml`.

## Rules
- Post-quantum or nothing: no classical-only key exchange, certificate or signature, not even as a fallback.
- The server side records nothing about users, also not in error messages.
- No telemetry, and no connection the user did not ask for.
- Every refusal has a test. A new dependency needs a reason.
