# AGENTS.md

Instructions for AI coding agents (and a quick orientation for human contributors) working on XEPAY CHAIN. Read this file first; `CONTRIBUTING.md` and `docs/` have the details.

## What this project is

XEPAY CHAIN (coin symbol XEPC, smallest unit Aldian, ALD) is a Proof-of-Work blockchain written in Rust.

- Account-based (not UTXO), Ed25519 signatures with automatic key rotation, SHA3-256 hashing.
- Proof of work: Xephash (SHA3-256 based). Block time 15 seconds, difficulty retarget every 2,400 blocks.
- Current version is `0.3.0` (`Cargo.toml` of the three crates, `Cargo.lock`, `VERSION` in `version/version.rs`, `USER_AGENT` in `p2p/src/wire/message.rs`). Change it only when the maintainer asks, and then change all of those places and add a file in `docs/release-history/`.
- Closed release notes: `docs/release-history/release-v0.1.0.md`, `release-v0.1.1.md` and `release-v0.2.0.md` are closed. Do not edit them, not even to add a line; changes of the next release (0.3.0-rc1) go into that version's own note. `tests/src/repo/test_release_freeze.py` pins their SHA-256.

## Layout

| Path | Contents |
|---|---|
| `chain/`, `keys/`, `node/`, `rpc/`, `wallet/`, `storage/`, `p2p/`, `version/` | One folder per domain (see `docs/ARCHITECTURE.md`, "Source layout"). `lib.rs` re-exports the old flat paths such as `xepay::block` |
| `cmd/` | `xepay` (CLI), `xepayd` (node), `xepay-miner`, `xepay-genesis` |
| `consensus/` | Network constants, rule schedule (soft-fork activation heights), pinned genesis |
| `tests/src/integration/` | Integration and regression tests |
| `crypto/` | `xepay-crypto`: hashing, Xephash, wallet encryption, Ed25519 (`crypto/src/ed25519/`), Base58, Bech32. It must not depend on the node |
| `core/` | `xepay-core`: stand-alone primitives with almost no dependencies |
| `docs/` | Specification, consensus rules, security notes, wallet and RPC documentation |
| `contrib/`, `assets/` | Helper scripts, config example, systemd unit, branding files |
| `tests/src/repo/` | Python (standard library only) checks of the files in the root: versions, ports, Docker, systemd, packaging, documents, security regressions |
| `test-vectors/` | Known-answer files (hashes, keys, addresses, networks, signed transactions) written by `generate.py` (pure Python, own Ed25519). `tests/src/integration/vectors_test.rs` and `tests/src/repo/test_vectors.py` read them; `make vectors-check` tells if they are up to date |
| `scripts/` | `bump-version.py` (change the version in every place), `release.sh` (reproducible release archives and `.sha256` files) |
| `clients/python/` | `xepay_rpc.py`, an RPC client for scripts (standard library only), with examples |
| `man/`, `contrib/completions/` | Manual pages and bash, zsh and fish completions. A new `xepay` command or option must be added here too; `tests/src/repo/test_man.py` compares them with the source |
| `fuzz/` | `cargo-fuzz` targets (P2P messages and frames, transaction and block JSON, addresses). Own `[workspace]` and `Cargo.lock` |
| `benches/` | Criterion benchmarks (hashing, signatures, Xephash, encoding). Own `[workspace]` and `Cargo.lock` |
| `packaging/` | `.deb`, `.rpm`, Homebrew, Scoop and winget packaging of the release archives |
| `docker/` | Alpine Dockerfile, health check, testnet and regtest compose files |
| `.cargo/`, `.config/` | Cargo aliases, audit and profiling config, nextest config |

## Commands

The maintainers run these. Do not run them yourself unless you are asked to (see the rules below).

```
cargo fmt-check        # formatting (alias in .cargo/config.toml)
cargo lint             # clippy, warnings are errors
cargo check-all
cargo test-all         # unit and integration tests
cargo test-doc
cargo build-release
make repo-check        # Python checks of the root files (tests/src/repo/); safe to run, builds nothing
make ci                # everything CI runs
```

Tests that share global state use `serial_test`. Under `cargo nextest` they run in a single-thread group (`.config/nextest.toml`).

## Rules

1. **Language:** all code, comments, commit messages and documentation are in English. Do not mention other coins by name.
2. **Do not run `cargo build/test/clippy/fmt/deny/audit`, fuzzers or benchmarks** unless the maintainer asks. The maintainer runs them and shares the logs. Say honestly what you did not run.
3. **No commits or pushes** unless the maintainer explicitly asks. Suggest the commands (title and description) instead.
4. **Genesis and consensus are frozen.** Never change the genesis blocks, the pinned genesis constants or any consensus rule as a side effect. A rule change is a soft fork with an activation height and needs `docs/SOFT_FORK_ANNOUNCEMENT.md` and updates to `docs/CONSENSUS.md` and `docs/GENESIS_AND_RULES.md`. Ask first.
5. **Never weaken validation** and never delete or disable a test to make something pass. Fix the cause.
6. **No big refactors.** Keep changes small and focused; do not mix a refactor with a behavior change.
7. **Money and heights use checked arithmetic** (`checked_*`). No `unwrap()` or `expect()` on data that comes from the network, from RPC, or from a file. Return an error.
8. **Secrets:** never log, print or store private keys, seeds or passphrases. The wallet passphrase lives in memory only (`#[serde(skip)]`) and must never be serialized.
9. **Keep the license header** at the top of every source file, and keep existing comments unless they are wrong.
10. **Documentation follows the code.** When behavior changes, update the matching file in `docs/` in the same change.
11. **Dependencies:** do not add or upgrade crates casually; `Cargo.lock` is checked with `--locked` and `deny.toml` limits licenses and sources.
12. Add or update tests for every behavior change (they may be prepared without being run).

## Where to look first

- Block and transaction validation: `chain/src/validation.rs`
- Applying blocks to the state (money conservation check): `chain/src/blockchain.rs` (`connect_block`), `storage/src/accounts/state.rs`
- Rule schedule and constants: `consensus/`
- P2P message parsing and sync: `p2p/`
- RPC methods: `rpc/src/rpc.rs`
- Wallet and encryption: `wallet/` (`encrypt.rs`, `file.rs`), `crypto/src/encryption.rs`
- Security notes and past audits: `docs/SECURITY.md`, `docs/SECURITY_AUDIT.md`, and the root `SECURITY.md` for reporting

## Delivery

When you finish a task, say briefly what changed, which files were touched, what was not tested, and suggest the commit title and description. Do not paste long diffs into the reply.

## Where a new RPC command goes

A new command is a method `m_<name>` in the file of its topic under `rpc/src/handlers/` (or a new file there, declared in `rpc/src/handlers/mod.rs`), plus one line in `dispatch()` in `rpc/src/rpc.rs`. Do not add commands to `rpc/src/rpc.rs`; `tests/src/repo/test_rpc_layout.py` keeps the files small.
