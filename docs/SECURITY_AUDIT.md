# XEPAY CHAIN Security Audit Notes (fake blocks and node crashes)

Manual audit (no compilation by the auditor). Run `cargo test` before every release.

## Fixed in the code

| # | File | Problem | Impact | Fix |
|---|------|---------|--------|-----|
| 1 | `src/p2p/sync.rs` `handle_reorg` | Blocks on the reorg path of the RPC `submitblock` were not checked for PoW, hash, merkle root, reward, nbits and chainwork | A fake block with a large `chainwork` could rewind the chain | Call `validate_block_structural` before the rollback |
| 2 | `src/blockchain.rs` `add_transaction` | RBF removed the old transaction BEFORE the replacement was validated | Anyone could remove another account's pending transaction with a fake (unsigned) transaction that pays a higher fee | The old transaction is restored when validation fails |
| 3 | `src/blockchain.rs` `add_transaction` | COINBASE/GENESIS transactions passed `validate_transaction` | Polluted mempool | Reject special transactions; reject an old nonce earlier (saves CPU) |
| 4 | `src/validation.rs` overlay | The recipient balance used `balance_of` (including immature coinbase) | A block passed validation and then failed on apply | Use `mature_balance_at` |
| 5 | `src/validation.rs` | `output_script` is part of the txid but was not signed | txid malleability, data bloat | New rule E013: it must be empty |
| 6 | `src/validation.rs` header | The header `nbits` was not limited by `pow_limit` | Cheap fake headers | Added the limit check |
| 7 | `src/p2p/message.rs` | Strings from the network had no limit (up to 32 MB); headers could carry transactions | Memory/CPU waste | Limit of 1024 bytes; headers that carry transactions are rejected |
| 8 | `src/p2p/network.rs` | A `getheaders` locator of up to 5000 entries, each scanning the whole chain | CPU DoS | At most 101 locator entries |
| 9 | `src/p2p/sync.rs` | Side-chain blocks did not check the `state_root` format | Consistency | Added `rule_block_state_root_format` |

## Also fixed (the chain was not launched yet, so changing them was safe)

- `Block::compute_work` now computes 256-bit work: `2^256 / (target + 1)` (it used to return 1). Fork choice uses the most cumulative work. The genesis block keeps `chainwork = 1` (a frozen value), so the genesis hash is unaffected. The test `security_hardening_test.rs` was adjusted.
- `submitblock` no longer clears the whole mempool; it removes only the stale transactions.
- `is_txid_in_chain` (a scan of the whole chain per transaction) was removed from `add_transaction`; an already used nonce already rejects such a transaction.
- Bech32 addresses must be 20 bytes.

## Correction of a finding

A Median-Time-Past rule does NOT need to be added: the rule `timestamp >= parent timestamp` is already stricter, and the retarget uses the median time past.

## Audit of double spending, coins from nothing and balances that do not decrease

Manual audit (no compilation), money paths only: `validation.rs`, `storage/state.rs`, `blockchain.rs` (`stage_block`, `connect_block`, mempool), `p2p/sync.rs` (reorg), `pow.rs`, `block.rs`, `ed25519/*`.

### Checked and found safe

| Risk | Why it is safe |
|------|----------------|
| Double spend (the same transaction twice / replay) | The nonce must equal the account nonce exactly (`apply_tx_to_account`), a duplicate txid inside one block is rejected (E025), the signature contains the chain id |
| Balance does not decrease after a transaction | `apply_tx_to_account` always subtracts `amount + fee` with `checked_sub`; a self-send only returns `amount`, the fee is still subtracted |
| Coins from nothing | `connect_block` checks `pending_supply_delta == subsidy` before the commit; reward, subsidy, total fees, merkle root and txid are checked again in validation |
| Overflow / underflow | All additions of balances, fees, nonces and rewards use `checked_*` |
| Spending an immature coinbase | Validation and apply use the same maturity rule (`block.index`) |
| A transaction without a signature passes | `COINBASE` / `GENESIS` are no longer special outside the genesis block; the `from` address must equal the hash of the public key exactly |

### Fixed in the code

| # | File | Problem | Impact | Fix |
|---|------|---------|--------|-----|
| 10 | `src/blockchain.rs` `circulating_supply`, `mine_pending`; `src/validation.rs` `validate_block` | The supply was computed from `reward` (subsidy + fees), but fees only move from the sender to the miner | The supply reported by the RPC was inflated; close to the 780 million limit a valid block could be rejected (E041) | Compute from `subsidy` only |
| 11 | `src/validation.rs` `validate_block_transactions` | Special transactions (`COINBASE`/`GENESIS`) were skipped (`continue`) although `stage_block` rejects them | A block passed validation and then failed on apply; on the reorg path this triggered a full state rebuild | Reject at once with E026, like `validate_tx_for_block` |

Note: both fixes leave the validation result of an existing chain unchanged (the supply is far below the limit and normal blocks carry no special transactions), so they do not split consensus.

## Audit of Ed25519, the wallet and the uncle / retarget features (manual, no compilation)

| Finding | Status |
|---|---|
| Signatures are verified with `verify_strict` (rejects S >= L and small-order points); key and signature lengths are checked | Safe |
| Key rotation: a key that was used is never valid again (`rule_auth_hash_with`); `next_auth_hash` must differ and must not be zero | Safe |
| The signature digest binds the chain id (network magic), the algorithm, the public key and the next key hash | Safe |
| **Wallet encryption used the SAME AES-GCM nonce for all entries and all saves** | **Bug, fixed:** a fresh random 96-bit nonce per entry on every save (`wallet.rs`), test `wallet_encryption_never_reuses_a_nonce` |
| **The reward era was computed as `height / interval` with the interval from the rule schedule: a soft fork that changed the era length would recompute the past and raise the reward (the supply cap could leak)** | **Bug, fixed:** the era is counted per schedule segment (`reward_reductions_in`), test `changing_the_era_length_keeps_past_reductions` |
| Uncles: the reward is taken from the subsidy, ancestry is checked in `connect_block` on every path (mining, sync, reorg, reindex), a duplicate uncle is rejected (E079) | Safe |
| An old `Cargo.lock` still contained the `ml-dsa` package and not `ed25519-dalek`, so a `--locked` build failed | Fixed: the current `Cargo.lock` contains `ed25519-dalek` and no `ml-dsa` |
| **A node that listens on `0.0.0.0:<port>` refused ALL outgoing connections to other peers on the same port (the self-connection check was too wide), so a node on the default port could never connect to a seed** | **Bug, fixed** in `attempt_connect` and `try_feeler`: only a loopback or unspecified address on the node's own port is refused |
