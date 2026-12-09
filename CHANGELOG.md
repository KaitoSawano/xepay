# Changelog

All notable changes to XEPAY CHAIN are listed here.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).
The full release notes are in `docs/release-history/`.

## [Unreleased]

### Added
- Project metadata files: `rust-toolchain.toml`, `tombi.toml`, `deny.toml`, `.cargo/`, `.config/nextest.toml`, `.gitattributes`, `.editorconfig`, `.typos.toml`, `Dockerfile`, `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, issue and pull request templates, `CODEOWNERS` and Dependabot configuration.
- Logo set under `contrib/` (SVG, PNG and XPM) and `assets/` branding notes.

### Fixed
- Removed three `unwrap()` calls that a bad clock or an unusual call order could turn into a panic (`now_millis`, message transaction validation, `testmempoolaccept`).

### Changed
- Default data directory follows the operating system: `~/.xepay` on Linux and other Unix, `~/Library/Application Support/Xepay` on macOS, `%APPDATA%\Xepay` on Windows (an existing `~/.xepay` keeps being used on macOS and Windows). `-datadir` and `XEPC_DATADIR` still override it.
- `nix` is now a Unix-only dependency; the node has a portable shutdown handler (Ctrl+C) and a Windows background mode (`-daemon`) so it can be built on Windows. Not yet built or tested on Windows.
- Documentation updated to match the current code, including the pinned genesis values in `docs/GENESIS_AND_RULES.md` (section 8).
- The project and whitepaper name is now "XEPAY CHAIN"; the coin symbol stays XEPC.

## [0.1.0]

See `docs/release-history/release-v0.1.0.md` for the details.

### Added
- Ed25519 signatures with automatic key rotation (each transaction commits to the hash of the next public key).
- Dynamic fee market: the minimum relay fee per byte follows mempool fullness (50%, 75% and 90% thresholds).
- Compact transactions: `public_key` and `signature` are stored as raw bytes (about 300 bytes for a transfer).
- Strict state verification: `submitblock` recomputes the `state_root` and rejects blocks with a wrong or empty root.
- Future time limit: blocks more than 10 minutes ahead of the local clock are rejected.
- P2P protocol version 2.

### Fixed
- Self-transfers (`from == to`) are rejected at the block and state levels.
- `getblocktemplate` no longer changes the state database.
- `rollback_to` checks that the target root exists before switching.
- Blocks with an empty or invalid `state_root` are rejected before the Proof-of-Work check.
- `Block::new` returns a `Result` instead of panicking on malformed peer data.

### Changed
- Hashing of transactions and blocks uses null-byte separators on raw bytes instead of pipe-formatted strings.
- All genesis blocks (mainnet, testnet, regtest) were re-mined with a new message and secret. **Breaking:** this is a new chain; old data directories are not compatible.

### Removed
- HD wallet and the old signature and `hdwallet` modules. The legacy `wallet.dat` keeps working.

[Unreleased]: https://github.com/xepay-project/xepay/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/xepay-project/xepay/releases/tag/v0.1.0
