# Contributing to XEPAY CHAIN

Thank you for your interest in XEPAY CHAIN. This page explains how to build the project, what a good change looks like, and which changes need extra care.

## Before you start

- Read `README.md` and `docs/GETTING_STARTED.md`.
- For security problems, do **not** open a public issue. Follow `docs/SECURITY.md`.
- For a larger change, open an issue first so the approach can be discussed before you write the code.

## Building and checking

You need a recent stable Rust toolchain (`rust-toolchain.toml` selects it, and the minimum supported version is in `Cargo.toml`).

The `Makefile` and the aliases in `.cargo/config.toml` run the same commands as the CI workflow:

| Task | Makefile | Cargo alias |
|---|---|---|
| Format check | `make fmt-check` | `cargo fmt-check` |
| Lints (warnings are errors) | `make clippy` | `cargo lint` |
| Type check | `make check` | `cargo check-all` |
| Tests | `make test` | `cargo test-all` and `cargo test-doc` |
| Release build | `make build` | `cargo build-release` |
| Everything CI runs | `make ci` | |

If you use `cargo nextest`, the configuration in `.config/nextest.toml` runs the `xepay` package tests one at a time, because many of them share global state.

Please run the checks above before you open a pull request.

## Code and documentation rules

- Code, comments, commit messages and documentation are written in **English**.
- Keep every source file's license header (see any existing `.rs` file).
- Follow `rustfmt.toml` and `clippy.toml`. Do not add `#[allow(...)]` to hide a warning unless you explain why in a comment.
- Use checked arithmetic (`checked_*`) for money and heights. Never use `unwrap()` or `expect()` on data that comes from the network or from a file.
- Do not weaken a validation check to make a test pass. Fix the cause instead.
- Do not delete or disable a test to make a build pass. If a test is wrong, fix it and explain the fix in the pull request.
- Add or update tests for every behavior change, and update the documents in `docs/` when the behavior they describe changes.
- Keep the version at the value in `Cargo.toml` unless a maintainer asks for a release.
- Keep changes small and focused. Avoid mixing a refactor with a behavior change.

## Changes that need extra care

These areas decide whether nodes agree with each other. A mistake can split the network.

1. **Genesis blocks and pinned genesis constants.** Do not change them in a normal pull request. A change to a genesis (fatal) parameter creates a new network. See `docs/GENESIS_AND_RULES.md`.
2. **Consensus rules** (`src/consensus/`). A change of a rule parameter is a soft fork with an activation height. Follow `docs/SOFT_FORK_ANNOUNCEMENT.md` and update `docs/CONSENSUS.md` and `docs/GENESIS_AND_RULES.md` in the same pull request.
3. **Cryptography** (`crypto/`, `core/`). Explain the change and its security reasoning in the pull request.
4. **Wire formats** (P2P messages, block and transaction encoding). Document the change in `docs/P2P_NETWORK.md` or `docs/SPECIFICATION.md`.

Maintainers may ask for extra review or extra tests for these areas (see `.github/CODEOWNERS`).

## Commit messages

Use a short imperative title (about 70 characters or less) and, when useful, a body that explains *why* the change is made. Examples:

```
Reject self-transfers at the block level

Add the missing from == to check in block validation so a block with such a transaction is refused, not only the mempool.
```

## Pull requests

1. Fork the repository and create a branch from `main`.
2. Make your change and run the checks listed above.
3. Fill in the pull request template. Say what you ran and what you did not run.
4. Be ready to answer review comments; small follow-up commits are fine.

## License

By contributing, you agree that your contribution is licensed under the Apache License 2.0, the same license as the project (see `LICENSE`).
