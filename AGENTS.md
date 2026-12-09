# AGENTS.md

Instructions for AI coding agents (and a quick orientation for human contributors) working on XEPAY CHAIN. Read this file first; `CONTRIBUTING.md` and `docs/` have the details.

## What this project is

XEPAY CHAIN (coin symbol XEPC, smallest unit Aldian, ALD) is a Proof-of-Work blockchain written in Rust.

- Account-based (not UTXO), Ed25519 signatures with automatic key rotation, SHA3-256 hashing.
- Proof of work: Xephash (SHA3-256 based). Block time 15 seconds, difficulty retarget every 2,400 blocks.
- Version is `0.1.0` on purpose. Do not change it unless the maintainer asks.

## Layout

| Path | Contents |
|---|---|
| `src/` | The `xepay` crate: node library, `xepay` command line tool (`src/xepay.rs`), RPC, wallet, P2P, storage, validation |
| `src/bin/` | `xepayd` (node), `xepay-miner`, `xepay-genesis` |
| `src/consensus/` | Network constants, rule schedule (soft-fork activation heights), pinned genesis |
| `src/tests/` | Integration and regression tests |
| `crypto/` | `xepay-crypto`: hashing, Xephash, wallet encryption |
| `core/` | `xepay-core`: stand-alone primitives with almost no dependencies |
| `docs/` | Specification, consensus rules, security notes, wallet and RPC documentation |
| `contrib/`, `assets/` | Helper scripts and branding files |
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

- Block and transaction validation: `src/validation.rs`
- Applying blocks to the state (money conservation check): `src/blockchain.rs` (`connect_block`), `src/storage/state.rs`
- Rule schedule and constants: `src/consensus/`
- P2P message parsing and sync: `src/p2p/`
- RPC methods: `src/rpc.rs`
- Wallet and encryption: `src/wallet.rs`, `crypto/src/encryption.rs`
- Security notes and past audits: `docs/SECURITY.md`, `docs/SECURITY_AUDIT.md`, and the root `SECURITY.md` for reporting

## Delivery

When you finish a task, say briefly what changed, which files were touched, what was not tested, and suggest the commit title and description. Do not paste long diffs into the reply.
