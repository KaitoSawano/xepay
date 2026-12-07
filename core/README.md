# xepay-core

Ed25519 account/consensus core of XEPAY CHAIN: auto key-rotation (`next_auth_hash`),
commit-reveal mempool, deterministic binary codec, PoW block validation, and a
wallet that can recover its key index. Prepared for a Falcon-512 hard fork
(see `../docs/FALCON_HARDFORK.md`).

## Layout

| File | Content |
|---|---|
| `src/util.rs` | `xephash`, `ct_eq_32`, `secure_zero`, hex, Merkle tree |
| `src/params.rs` | `ConsensusParams` (chain id, reward, limits, Falcon activation height) |
| `src/error.rs` | `ConsensusError`, `BlockError`, `WalletError` (manual `Display` / `Error`) |
| `src/codec.rs` | big-endian `Writer` / `Reader`, `u16` length prefixes, trailing-byte check |
| `src/types.rs` | `AccountState`, `TxCore`, `TxWitness`, `Transaction`, address helpers |
| `src/scheme.rs` | algorithm registry: strict verify, KDF, key derivation, signing |
| `src/state.rs` | `State` and the atomic `Overlay` |
| `src/consensus.rs` | `validate_and_apply_tx`, `validate_and_apply_block` |
| `src/block.rs` | `BlockHeader`, `Block`, Merkle roots, PoW check, test miner |
| `src/mempool.rs` | `CommitTx`, `MempoolCommitPool` |
| `src/wallet.rs` | `Wallet`, `sync_key_index`, `create_transaction` |
| `src/tests.rs` | unit tests |

## Build and test

```
cargo test -p xepay-core
cargo tree -p xepay-core -e normal     # only ed25519-dalek and its own dependencies
cargo clippy -p xepay-core             # enforces no unwrap / expect / indexing / panic
```

The workspace `Cargo.lock` pins `ed25519-dalek`; build with `--locked` to keep it unchanged.

## Decisions you should know about

1. **Xephash has two roles.** `xephash(bytes)` (addresses, digests, Merkle,
   KDF, commitments) is your SHA3-256 from `xepay-crypto`. Block proof of work
   uses the memory-hard `xepay_crypto::xephash::Engine` exactly like `src/pow.rs`:
   `engine.verify(height, seal_hash, nonce_pow).result <= difficulty_target`,
   where `seal_hash = xephash(header without nonce)`.
2. **`xepay-crypto` got a `full` feature** (on by default, so the node is
   unchanged). `xepay-core` turns it off, which removes `aes-gcm`, `pbkdf2`,
   `sha2`, `base64` and `hex` from its dependency tree.
3. **Amounts are `u128`**, the existing node uses `u64` and `String` addresses.
   This core is standalone; the node (`blockchain.rs`, `validation.rs`, `rpc.rs`,
   `p2p`, storage) is not rewired to it yet.
4. **Not included:** difficulty retargeting (the caller passes `expected_target`),
   persistence, P2P messages for `CommitTx`.
5. **Commit-reveal delay is mempool policy** (measured in blocks seen by the
   pool). Making it binding for all nodes would need commitments in blocks.
6. A transaction with `amount = 0` is rejected; a new account is created on its
   first incoming payment with `active_auth_hash = address[1..33]`.

## Status

* `cargo test -p xepay-core` runs 37 unit tests (`src/tests.rs`); they passed in the
  maintainer's last full run of `cargo test`, `cargo clippy` and `cargo fmt`.
* `xepay-core` is deliberately NOT a dependency of the `xepay` node crate yet, so
  a compile problem in the core cannot break the working node.
* Node migration (String addresses -> `[u8; 33]`, `u64` -> `u128`,
  `active_auth_hash` inside the RLP account, state root, genesis and the
  existing integration tests) should be done in stages, each one compiled and
  tested, after the core passes its tests.
