# `wallet/`

The wallet: keys, addresses, encryption and `wallet.dat`.

`wallet.rs` is the entry point. Keys are encrypted with AES-256-GCM and a PBKDF2 key (`encrypt.rs`).

Wallet commands are served by `rpc/src/handlers/wallet.rs`.

## Files

| File | What it holds |
|---|---|
| `accounts.rs` | The addresses of a wallet |
| `encrypt.rs` | Encrypting and decrypting the keys of a wallet (AES-256-GCM, PBKDF2 key). |
| `entry.rs` | One key of the wallet. |
| `file.rs` | Reading and writing `wallet.dat` (an encrypted wallet is one sealed AES-256-GCM file). |
| `wallet.rs` | Wallet management for XEPAY. |

Tests: `tests/src/integration/` (Rust, run with `cargo test --features skip-pow --release --test integration`), and the unit tests inside the files.
