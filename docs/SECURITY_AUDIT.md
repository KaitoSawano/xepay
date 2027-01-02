# XEPAY CHAIN Security Audit Notes (fake blocks and node crashes)

Manual audits (no compilation by the auditor). Run `cargo test` before every release. The last section lists what was reviewed and what was not.

## Fixed in the code

| # | File | Problem | Impact | Fix |
|---|------|---------|--------|-----|
| 1 | `p2p/src/relay/sync.rs` `handle_reorg` | Blocks on the reorg path of the RPC `submitblock` were not checked for PoW, hash, merkle root, reward, nbits and chainwork | A fake block with a large `chainwork` could rewind the chain | Call `validate_block_structural` before the rollback |
| 2 | `chain/src/blockchain.rs` `add_transaction` | RBF removed the old transaction BEFORE the replacement was validated | Anyone could remove another account's pending transaction with a fake (unsigned) transaction that pays a higher fee | The old transaction is restored when validation fails |
| 3 | `chain/src/blockchain.rs` `add_transaction` | COINBASE/GENESIS transactions passed `validate_transaction` | Polluted mempool | Reject special transactions; reject an old nonce earlier (saves CPU) |
| 4 | `chain/src/validation.rs` overlay | The recipient balance used `balance_of` (including immature coinbase) | A block passed validation and then failed on apply | Use `mature_balance_at` |
| 5 | `chain/src/validation.rs` | `output_script` is part of the txid but was not signed | txid malleability, data bloat | New rule E013: it must be empty |
| 6 | `chain/src/validation.rs` header | The header `nbits` was not limited by `pow_limit` | Cheap fake headers | Added the limit check |
| 7 | `p2p/src/wire/message.rs` | Strings from the network had no limit (up to 32 MB); headers could carry transactions | Memory/CPU waste | Limit of 1024 bytes; headers that carry transactions are rejected |
| 8 | `p2p/src/network.rs` | A `getheaders` locator of up to 5000 entries, each scanning the whole chain | CPU DoS | At most 101 locator entries |
| 9 | `p2p/src/relay/sync.rs` | Side-chain blocks did not check the `state_root` format | Consistency | Added `rule_block_state_root_format` |

## Also fixed (the chain was not launched yet, so changing them was safe)

- `Block::compute_work` now computes 256-bit work: `2^256 / (target + 1)` (it used to return 1). Fork choice uses the most cumulative work. The genesis block keeps `chainwork = 1` (a frozen value), so the genesis hash is unaffected. The test `security_hardening_test.rs` was adjusted.
- `submitblock` no longer clears the whole mempool; it removes only the stale transactions.
- `is_txid_in_chain` (a scan of the whole chain per transaction) was removed from `add_transaction`; an already used nonce already rejects such a transaction.
- Bech32 addresses must be 20 bytes.

## Correction of a finding

A Median-Time-Past rule does NOT need to be added: the rule `timestamp >= parent timestamp` is already stricter, and the retarget uses the median time past.

## Audit of double spending, coins from nothing and balances that do not decrease

Manual audit (no compilation), money paths only: `validation.rs`, `storage/src/accounts/state.rs`, `blockchain.rs` (`stage_block`, `connect_block`, mempool), `p2p/src/relay/sync.rs` (reorg), `pow.rs`, `block.rs`, `ed25519/*`.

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
| 10 | `chain/src/blockchain.rs` `circulating_supply`, `mine_pending`; `chain/src/validation.rs` `validate_block` | The supply was computed from `reward` (subsidy + fees), but fees only move from the sender to the miner | The supply reported by the RPC was inflated; close to the 780 million limit a valid block could be rejected (E041) | Compute from `subsidy` only |
| 11 | `chain/src/validation.rs` `validate_block_transactions` | Special transactions (`COINBASE`/`GENESIS`) were skipped (`continue`) although `stage_block` rejects them | A block passed validation and then failed on apply; on the reorg path this triggered a full state rebuild | Reject at once with E026, like `validate_tx_for_block` |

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

## Follow-up review of coin creation and crash paths (manual, no compilation)

This round was a read-only review of the code paths that create money or can stop a node. Nothing was compiled or run.

### Money creation: checked and found safe

| Check | Result |
|---|---|
| Total money conservation | `connect_block` compares the change of balances plus immature rewards of all touched accounts (`pending_supply_delta`) with `calculate_reward(block.index)`. It uses the height, not the `subsidy` field of the block, so a block that lies about its reward, its fees or its uncles is refused before anything is written |
| Reward fields | `rule_block_subsidy` and `rule_block_reward` check `subsidy`, `reward = subsidy - uncle rewards + fees`; a wrong `total_fees` also breaks the conservation check above |
| Account transition | `apply_tx_to_account` uses `checked_add`, `checked_sub` and a nonce check; self-transfers are only allowed for message transactions and net to minus the fee |
| Uncles | The uncle reward comes out of the same subsidy; the count is limited by the rules and ancestry is checked on every connect path |
| Duplicate transactions in a block | Rejected (E025), which also closes the duplicated-last-leaf Merkle ambiguity |
| Mempool accounting | Running per-sender nonce and a `u128` spending budget; no overflow |

No way to create coins from nothing was found.

### Crash paths: hardening done (no consensus change)

| File | Problem | Fix |
|---|---|---|
| `node/src/utils.rs` `now_millis` | `unwrap()` on the system clock; a clock set before 1970 would panic | Returns 0 instead |
| `chain/src/validation.rs` message transactions | `extract_message()` was called twice, the second time with `unwrap()` | One `match`, no `unwrap()` |
| `rpc/src/rpc.rs` `testmempoolaccept` | `is_none()` check followed by `unwrap()` | One `match`, no `unwrap()` |

The other `unwrap()`, `expect()` and slice sites outside the tests were read one by one (P2P decoding, block index records, header responses, reorganization, RPC height lookups). Each one is guarded by a length or bounds check earlier on the same path, or only runs at start-up on local configuration.

### Open points (not changed)

- The state database and the trie use `Mutex::lock().unwrap()`. If some thread ever panics while holding a lock, later accesses panic too (the node stops working until restarted). This is a fail-stop choice; recovering from a poisoned lock could expose a half-updated trie.
- Difficulty only changes every 2,400 blocks (by block height, not by time). A sudden loss of most of the hashrate slows the chain until the next retarget. A per-block algorithm would be a consensus change and needs its own activation height and announcement.
- Memory limits are generous (mempool 300 MB, read buffers 512 MB in total, 100 orphan blocks); lower them on small machines if needed.

## Wallet encryption review (manual, no compilation)

| Finding | Status |
|---|---|
| **The passphrase was written to `wallet.dat` in plaintext.** `Wallet.cached_password` was serialized by serde, and `encryptwallet` and every later save wrote it next to the ciphertext, so the encryption protected nothing for anyone who could read the file or a backup | **Bug, fixed:** the field is `#[serde(skip)]`; `save_to` writes an already encrypted wallet as it is, with no password needed. Tests `wallet_file_never_contains_the_passphrase` and `wallet_file_of_an_older_version_is_cleaned_on_save` |
| Key derivation fell back to an EMPTY salt when the stored salt was not valid hex | **Fixed:** the wallet uses `try_derive_key`, which refuses a salt that is not hex or shorter than 16 bytes. Test `key_derivation_rejects_a_broken_salt` |
| `walletpassphrase` kept the wallet unlocked for ever and there was no `walletlock` | **Fixed:** optional timeout (1 to 86400 seconds) and a new `walletlock` RPC / CLI command |
| `encryptwallet` accepted an empty password | **Fixed:** rejected |
| Key derivation: PBKDF2-HMAC-SHA256, 600,000 iterations, random 16-byte salt; AES-256-GCM with a fresh random nonce per entry on every save | Safe. The iteration count follows the current OWASP recommendation for PBKDF2-HMAC-SHA256, and GCM authenticates the ciphertext |
| Wallet files are written atomically with mode 0600 on Unix | Safe on Unix. On Windows no ACL is set, the file inherits the permissions of the folder (`%APPDATA%`, which is per user) |

**If you used an older build and encrypted a wallet with it:** the passphrase of that wallet is stored in the file and in every backup of it. Create a new wallet with the fixed build, encrypt it with a NEW passphrase, move the funds, and treat the old file and its copies as exposed. Changing only the passphrase of the old wallet is not enough, because the keys themselves were in the same file.

Not done (would need a new dependency, so a change of `Cargo.lock`): zeroing the passphrase and the keys in memory after use (the `zeroize` crate), and a memory-hard KDF such as Argon2id.

## Review for crashes and remote exploits (manual, no compilation)

Read-only review followed by fixes. Nothing was compiled or run by the reviewer; the Python checks in `tests/src/repo/` only read the source text. Run `cargo test` before relying on any of this.

### Fixed (no consensus change)

| # | File | Problem | Impact | Fix |
|---|------|---------|--------|-----|
| 12 | `rpc/src/rpc.rs` `backupwallet` | The backup was a plain file copy, which truncates the destination | `backupwallet` naming `wallet.dat` itself (or a path or symlink that leads to it) emptied the wallet; any other existing file was overwritten | The destination is created with `create_new` (mode 0600 on Unix), an existing file is an error, a partial file is removed on failure |
| 13 | `p2p/src/network.rs` `flush_write` | Writes used `write_all(..).await`, which waits until the peer has taken all the data. All connections are served by one task | A peer that finished the handshake, asked for many blocks and never read them froze the whole node | Non-blocking `try_write`, the rest stays queued (limit 16 MiB), a peer that takes no data for 60 s is disconnected |
| 14 | `p2p/src/network.rs` `process_one` | An idle connection was polled for 100 ms | About 115 idle sockets made one pass of the main loop last about 11 s, delaying every honest peer | The poll is 2 ms (`IDLE_READ_POLL`) |
| 15 | `rpc/src/rpc.rs` parameters | The `xepay` client sends every argument as a string, but the fee of `sendtoaddress` / `sendmessage` and the heights of `getmessages` were read as JSON numbers only | A custom fee or height range was silently ignored | Numbers and strings of digits are accepted; any other value is an error |
| 16 | `Cargo.toml`, `crypto/Cargo.toml` | `pbkdf2` 0.13 does not match `sha2` 0.10 (`digest` 0.11 against 0.10); `bincode` 3.0.0 is a `compile_error!` stub | The project did not build | `pbkdf2` 0.12 and `bincode` 1.3 (same output, same on-disk format). `Cargo.lock` must be regenerated |

| 17 | `cmd/src/xepayd.rs` | The RPC server runs on its own blocking thread. A panic in it ended only that thread (the result was never looked at until shutdown) | The node went on as a half-dead process: P2P up, RPC gone, no way to stop it except with a signal. (A panic needs a bug in a handler plus an authenticated call; none is known.) | Fail-stop: the RPC thread catches the panic and ends the process (exit code 1), like the P2P task already does, so a supervisor restarts the node from its saved state |

| 18 | `p2p/src/network.rs` (`build_headers_response`), `chain/src/types/block.rs` (`header_only`) | A `headers` reply cleared only the transactions of each block. Blocks with uncles (mainnet, from height 50,000) kept them, and the decoder refuses a header that carries uncles | A new node could not sync headers past such a block: the honest reply was rejected and its sender punished. Each header also copied the whole block first | `header_only()` builds the header field by field with empty transactions and uncles; the reply uses it |
| 19 | `p2p/src/network.rs` (`getdata`) | Up to 50,000 requested blocks were cloned into one list before any was queued; each lookup scanned the chain | Memory spike (every requested block in memory at once, before the 16 MiB write limit could act) and CPU while the chain lock was held | At most 1,000 items per message (more is punished), duplicates skipped, each answer queued at once, stop when the write buffer is full, O(1) lookup |
| 20 | `p2p/src/network.rs` (`inv`), `sync.rs`, `rpc.rs` | Every announced hash scanned the whole chain (and the mempool) under the chain lock | A peer could announce 50,000 hashes per message and keep the node busy | At most 1,000 items per `inv`, and `Blockchain::block_by_hash` / `has_block_hash` use a hash index instead of a scan (checked against the chain on every hit) |
| 21 | `p2p/src/relay/inv.rs`, `network.rs` (`notfound`) | The sets of known block and transaction hashes had no limit, and `notfound` put up to 50,000 attacker-chosen hashes in them. The cache is shared by all peers, so a peer could also hide a real block or transaction from the announcements of the others | Memory growth without bound; delayed relay | Both sets are bounded (100,000 / 200,000, oldest forgotten first); `notfound` only releases a block that was asked from that peer and writes nothing into the cache |
| 22 | `rpc/src/rpc.rs`, `wallet/src/accounts.rs` | `getnewaddress` and the bech32 address call used `expect()` on key generation. Since #17 a panic in the RPC thread stops the node | A failing random number source would stop the node instead of returning an error | `Wallet::try_add_new_address`; both calls return an RPC error |
| 23 | `p2p/src/network.rs`, `rpc/src/rpc.rs`, `cmd/src/xepayd.rs` | The peer registry was locked with `unwrap()` (a poisoned lock panics every later user); the async runtime was built with `unwrap()` | A panic elsewhere could cascade; a failing runtime start gave a panic message | `lock_registry` tolerates poisoning (the data is plain); the runtime error is printed and the process exits with code 1 |

| 24 | `p2p/src/network.rs` (`drain_read_buffer`) | Every complete frame was removed from the read buffer with its own `drain`, which moves the rest of the buffer (up to 4 MiB) each time | A peer sending a burst of tiny valid messages (a `ping` is 32 bytes, so about 130,000 per read pass) made the work grow with the square of the burst and froze the one task that serves all peers | All complete frames of a pass are cut out first and removed with one `drain`; a connection that was closed by an earlier message of the batch gets no more |
| 25 | `p2p/src/network.rs` (`handle_message`) | Messages other than `version` / `verack` were decoded and acted on before the handshake was complete | An unknown connection could make the node parse up to 32 MiB of JSON per message, or fetch blocks and headers, without ever saying hello | Before the handshake only `version` and `verack` are read; other commands are dropped before decoding (the handshake timeout closes the connection) |
| 26 | `p2p/src/network.rs` (`handle_headers`) | Every header of a `headers` message was checked again, including the proof of work (about 1 ms each), also when it was already on our chain or in the header tree. There is no rate limit on incoming `headers` | A peer could send the same 2,000 valid headers again and again (2 s of work each time) | A header that is already held is not checked again; the stored copy is the parent of the next header, never the copy that was sent. The parent of the first header is found by height |
| 27 | `p2p/src/network.rs` (`getaddr`) | Every `getaddr` was answered with the list of all connected peers | A flood of `getaddr` made the node build and encode the list thousands of times | Answered once per connection |
| 28 | `p2p/src/relay/sync.rs` | After every connected block the whole active chain was copied into a set of strings to look for orphans, also when the orphan pool was empty; the parent of a side-branch block was found by a scan; blocks that were rejected or already known stayed in `blocks_received` | CPU and memory per block growing with the chain; a slow leak per bad block | Nothing is done for an empty pool, the hash index is used, and the set is cleaned |
| 29 | `chain/src/validation.rs` (`validate_block`), `p2p/src/relay/sync.rs` (`validate_block_structural`) | The order of the rules was wrong for cost: the Xephash verification (about 1 ms) and the merkle / root passes over all transactions ran BEFORE the constant-time rules (transaction count, timestamp, checkpoint, `nbits`, chainwork). A block that extends the tip is processed without being asked for, so a forged block with a wrong `nbits` cost a Xephash verification and a pass over its transactions | A peer (or many) could make a node verify proofs of work and hash transactions for blocks that a constant-time check would have refused | `validate_block` runs transaction count, timestamp, checkpoint, `nbits` and chainwork first, then state root format, merkle and roots, the other stateless rules, and the proof of work last, before the signature checks. `validate_block_structural` moves the count, timestamp, checkpoint and chainwork before the merkle root. The set of rules is the same (20 rules, none added or dropped): the same blocks are valid, only a block with several defects can report a different first error |
| 30 | `chain/src/validation.rs` (`validate_header_only`) | The proof of work of a header (Xephash, about 1 ms) was verified before the timestamp and the chainwork | A header with a bad timestamp or chainwork cost a Xephash verification | Timestamp and chainwork are checked before the proof of work. Same rules, other order |
| 31 | `storage/src/mod.rs` (`save_chain`) | A block store that could not be opened, or a `write_block` that failed, only printed a warning and `save_chain` returned `Ok(())` | The caller (the `submitblock` / `generatetoaddress` RPC, the shutdown save) was told that the chain was saved when it was not | `save_chain` returns the error (open and every write). The RPC callers already pass it on; the shutdown save logs it |
| 32, 36 | `storage/src/mod.rs` (`recover_state`) | Without a state tip marker the state was accepted when it held enough accounts and the tip block miner had the tip reward, and the root of the local database was written as the new tip | A state with a wrong balance, but the right accounts, was trusted and its own root became the truth | A state without a marker is accepted only when its root equals the root that the validated tip block commits to. Otherwise the chain is replayed (each declared root is verified). The behind-the-tip case also compares the marker root with the root of the block it names. `state_matches_chain_tip` was removed |
| 33 | `rpc/src/rpc.rs` (`getsupplyinfo`), `chain/src/blockchain.rs` | The estimate of the remaining blocks started every era from the initial reward and used the genesis era length, so it did not drop with the eras already passed and ignored rule eras | A wrong `remaining_blocks_estimate` and `current_era` after a schedule change | `Blockchain::rewarded_blocks_after_in(schedule, height)` follows `reward_reductions_in` segment by segment; `current_era` is `reward_reductions_at`. The coin issue is not touched |
| 34, 37 | `p2p/src/relay/sync.rs` (`process_block`, `drain_orphans`) | The result of `save_block_only`, `set_block_status` and `save_side_chain_block` was dropped with `let _ =` | A block that was applied but not stored (a full disk), or a side-branch block that a later reorganization needs, was silently missing | A failed write raises a chain fault and `process_block` returns the error; `handle_block` stops the node (`halt_node`). The next start finds the state one block ahead of the block store and rolls it back with the undo data. The reorganization itself was already atomic (journal) |
| 35 | `storage/src/mod.rs` (`load_chain`) | A gap, a duplicate height or a broken link in the block store only printed a warning unless `XEPAY_STRICT_CHAIN` was set; the state recovery then indexes the chain by height | A damaged block store was loaded, with an index that is not the height | The start is refused with a clear message (back up the wallet, remove the block data, resync). `recover_state` also uses `get()` instead of an index |
| 38 | `chain/src/validation.rs` | `rule_self_send` and `rule_message_format` used the NEWEST rules (`*_latest`) for the transactions of every block | After a rule era that changes the message amount or length, old blocks would be judged by the new rules: a consensus split | `rule_self_send_at` / `rule_message_format_at` (and `_in` with an explicit schedule) use the rules of the height: the block height in blocks, the next height for a new mempool transaction. The `_latest` forms stay only for building new transactions. No change today: the shipped schedules are empty |
| 39 | `chain/src/validation.rs` (`validate_chain`, used by `verifychain` and `is_valid`) | The verification of the stored chain never called `rule_block_total_fees`, and `expected_block_reward` takes the DECLARED `total_fees`, so a block that declared fees none of its transactions paid, with the matching reward and a valid proof of work, verified | A forged block in the stored chain was reported as valid by `verifychain` (the live path `validate_block` already refused it) | `validate_chain` recomputes the fees of every block from its transactions (`rule_block_total_fees`, E047) and checks the state root format, both before the proof of work. Test: the tip is re-sealed with forged fees: it verified before the change, it is E047 now |
| 40 | `core/src/params.rs` (`xepay-core`) | Informational, not a bug of the running chain: the stand-alone core halves the reward by a binary shift, has no supply cap and `u128` amounts, which is not the Mainnet policy (10% per 5,200,000 blocks, 780,000,000 XEPC) | None today: the node does not depend on the crate and the crate has no Mainnet parameter set. It would follow another chain if someone wired it in | Nothing is merged. The status is written in `core/README.md` and `core/src/params.rs`, and `tests/src/repo/test_layout.py` fails if the node depends on it or a Mainnet parameter set is added. The migration conditions are listed in `core/README.md` |
| 41 | `chain/src/types/block.rs` (`Block::new_for`), `chain/src/blockchain.rs` (`mine_pending`), `rpc/src/rpc.rs` (`generatetoaddress`, `getblocktemplate`), `cmd/src/xepay-miner.rs` | A mined block was stamped with the local clock alone, but a block must not be earlier than its parent (E032) and the parent may be up to 600 s ahead of that clock | When the parent was stamped ahead of the miner's clock every honest miner's block was refused by every node: up to 10 minutes without a block, and a +600 s stamp could cause it on purpose | `Block::with_min_timestamp(parent_timestamp)` in all three builders (it refreshes `mined_at`, `coinbase_txid` and the hash); `getblocktemplate` returns `previous_timestamp`. Test: a block on a parent 5 minutes ahead is E032 without the floor and valid with it |
| 42 | `chain/src/validation.rs` (`rule_header_nbits_path`) | At a retarget boundary a header was accepted with a target in `0.1875x .. 4.0625x` of the parent's, wider than the exact clamp (`0.25x .. 4x`) | A header chain could use a slightly easier target than any valid block; refused later at the block. No valid block was affected | The range is exactly the hardest and easiest result of `compute_retarget` (`retarget_bounds`). Test: `0x1d040000` and `0x1d003333` were accepted, are refused; every value the retarget can produce is accepted. Details: `docs/DIFFICULTY_AUDIT.md` |
| 43 | `p2p/src/relay/sync.rs` (`process_block`), `p2p/src/network.rs` (`handle_block`, header path) | A block or header that was only a little ahead of the local clock (E050) was handled like a forgery: the honest peer was disconnected and discouraged and the block was lost | Clock differences between nodes made honest peers drop each other and delayed blocks | Node policy, no consensus change: the block waits in a bounded pool (`BlockOutcome::Deferred`) and is processed again, in full, when the clock allows it; a header in that band is dropped without punishment. Only blocks with valid work are kept. The 600 s consensus limit is unchanged. Details and the (not implemented) MTP / 7,200 s proposal: `docs/TIMESTAMP_AUDIT.md` |

`tests/src/repo/test_security.py` (`SourceGuardTests`) fails if the old patterns return (a copy in `backupwallet`, `write_all` in the P2P layer, an idle poll above 5 ms, a mismatched `pbkdf2` / `sha2` pair, `bincode` 3, an RPC thread without the fail-stop, a `headers` reply that keeps bodies, unbounded hash sets, uncapped `inv` / `getdata` / `notfound`, a chain scan by hash, an `expect()` in `getnewaddress`, a proof of work or merkle root checked before the constant-time block rules, a dropped block-store error, a `_latest` rule in block validation, an unmarked state accepted by its own root).

### Read and found safe

Framing and message decoding limits, the HTTP layer of the RPC server (limits, timeouts, constant-time login, loopback only), `submitblock`, arithmetic in validation and state (`checked_*`), the `unwrap()` / `expect()` sites in p2p, validation, blockchain, block and transaction, the bounds of the orphan, side-chain and mempool pools, the all-or-nothing reorganization (`switch_branch` and the journal), wallet encryption, `verify_strict`, the wallet nonce and atomic wallet write, and the random number source for nonces and salts.

### Second pass for crashes (no new remote crash found)

Read in full: `handshake.rs`, `block_store.rs`, the P2P message decoder (every length is checked before it is used; counts are capped before any allocation), `trie.rs`, `connect_block` and the block candidate builder, the uncle ancestry rule, bech32 and merkle code, the retarget code. Every `unwrap()`, `expect()`, slice, division and subtraction in the non-test code of `storage/`, `storage.rs`, `wallet.rs`, `p2p/src/relay/sync.rs`, `p2p/src/wire/message.rs`, `blockchain.rs`, `validation.rs`, `block.rs`, `transaction.rs`, `pow.rs`, `base58.rs` and `bech32.rs` was listed and each risky one checked against its guard. The chain lives behind a tokio `RwLock` (no lock poisoning); the only `std` mutex shared with the network task is the peer registry, which is held for a few plain statements.

Remaining design facts (not bugs): a panic in the P2P task stops the whole process (fail-stop by design, the state is recovered from disk at the next start), and the whole active chain is kept in memory.

### Not read in depth, and open points

- Read in the third pass and found fine: `rollback_block`, `commit_block`, `register_pubkey`, `reorg_journal.rs` (a damaged journal stops the start with a clear error) and `wallet.rs`. The fourth pass read `handle_headers`, `handle_block`, the transaction handler, the frame reader, the command handler and the RPC parameter checks (they check the number of parameters before indexing). The fifth pass re-read `validate_block`, `validate_block_structural`, `submitblock` and `generatetoaddress`: the order of the block rules was a finding (#29); `generatetoaddress` builds the block on a throw-away batch and drops it when the tip changed (no finding).
- `walletpassphrase` starts a sleeping thread per call (authenticated callers only). Repeated calls with a long timeout hold one thread each.
- Lookups by hash use `Blockchain::block_by_hash`. Scans of the mempool (`mempool.iter().any(..)`) remain; they are bounded by the mempool size limit and by the 1,000-item cap per message.
- Not done, because it needs a new dependency: zeroing keys and the passphrase in memory, a memory-hard key derivation function (Argon2id).

## Strict audit, round 1 (manual, no compilation): block validation, reorganization, P2P decoding, mempool, RPC

### Fixed (no activation height needed: the rules already existed)

| # | File | Problem | Impact | Fix |
|---|------|---------|--------|-----|
| 1 | `p2p/src/relay/sync.rs` `validate_block_structural` | The transaction root (E065) and receipt root (E066) were checked only for blocks that extend the tip | A block with wrong roots was refused on the tip path but could win a reorganization (possible split between nodes) | The side-branch path runs `rule_block_roots` too; test `side_branch_roots_test` |
| 2 | `p2p/src/relay/admission.rs` `cheap_checks` | The orphan and clock pools checked hash, difficulty and work only; from the state-root height the hash covers only the header | A foreign body under a real header (real work) could take the place of the real block in the pool | Merkle root, transaction root, receipt root and every txid are checked before the work check; test in `pool_admission_test` |
| 3 | `p2p/src/network.rs` | Queued transactions released by a new block were never announced to peers | They stayed local (the docs said they were announced) | `Blockchain::promoted_unannounced`, drained after each block; tests in `txpool_test` |
| 4 | `chain/src/txpool.rs` `promote_queued` | One mempool scan per queued entry (up to 1,024 x 20,000) for every accepted transaction, under the chain lock | CPU waste with a full queue | One scan per round, same result |
| 5 | `p2p/src/network.rs` | Text of a peer `reject` message was logged raw | Control characters could forge log lines | Logged with `{:?}` |
| 6 | `rpc/src/rpc.rs` `select_source_address` | `sendtoaddress` with an explicit `from` and too little mature balance silently spent from another address | Surprising spend | It returns an error |

### Read and found safe

`validate_block` and `validate_block_transactions` (nonce, balance, overflow and self-send logic), `validate_header_only` and the header difficulty path, `rollback_inner`, `restore_chain`, `switch_branch` and `apply_new_branch`, the P2P message decoder (counts and lengths are checked before use), the transaction handler (rate limit, rejection), mempool admission, RBF and eviction, and the RPC server (head and body limits, timeouts, constant-time login, login before the body is read).

### Round 2: storage, recovery, block building, secrets in `Debug` and P2P load

| # | File | Problem | Impact | Fix |
|---|------|---------|--------|-----|
| 7 | `storage/src/mod.rs` `load_chain` | Transactions loaded from the saved mempool had no arrival time | They never expired (`MEMPOOL_EXPIRY_SECS`) | They get the time of the start (`mempool_stamps`, unit test) |
| 8 | `storage/src/blocks/block_store.rs` `append_to_file` | A record cut off by a failed write (disk full) stayed in the file | The next blocks were appended behind it; `repair_index` stops a file at its first damaged record and would lose them | The file is cut back to the start of the record |
| 9 | `storage/src/blocks/block_store.rs` `write_block` | A failed index read counted as "block not stored" | A second record and a changed status for a block that is stored | The read error is returned |
| 10 | `chain/src/blockchain.rs` `build_candidate_inner` | Every candidate transaction was checked with a scan of the whole chain (`is_txid_in_chain`) | A block template cost O(candidates x chain) under the chain lock | Removed; the exact nonce rule (E022) already refuses a transaction that is in the chain; block validation is unchanged; test in `txpool_test` |
| 11 | `KeyPair`, `Wallet`, `WalletEntry` | `#[derive(Debug)]` would print secret keys and the passphrase | Leak through a `{:?}` or a failed `assert_eq!` (nothing printed them) | Manual `Debug` that hides them; unit tests |
| 12 | `p2p/src/network.rs` `inv`, `getdata` | One linear scan of the mempool per txid of a message; `getdata` had no rate limit | One peer could keep the single network loop busy (1,000 x 20,000 comparisons per message) | One pass per message; `getdata` counts with `inv` |
| 13 | `p2p/src/session/handshake.rs` | A second `version` message was accepted | The peer's data changed, an extra `verack` per copy, the handshake timer refreshed (an inbound slot could be held) | A second `version` is refused; unit test |
| 14 | `rpc/src/rpc.rs` `RpcServer::new` | The "loopback only" check was `starts_with("127.0.0.1")` or `starts_with("localhost")` | A bind address like `localhost.example.com:7554` or `127.0.0.1.example.com:7554` passed the check (and `[::1]:7554` was refused) | `is_loopback_rpc_addr` parses the address: loopback IP, or exactly `localhost`; test in `rpc_hardening_test` |
| 15 | `p2p/src/network.rs` `BroadcastBlock` | Queued transactions released by a locally made block (`submitblock`, `generatetoaddress`, miner) were announced only after the next block from a peer | A node that mines or submits blocks itself kept released transactions from its peers; the noted list stayed until then | `announce_promoted_transactions` after the block announcement (`try_write`, never waits for an RPC thread) |
| 16 | `rpc/src/handlers/wallet.rs` `getcreatewallet`, `getcreatewalletbech32`, `importprivkey` | `Wallet::load_default().unwrap_or_else(` empty wallet `)`: any read error gave an empty wallet, which the following save wrote over `wallet.dat` | A damaged or briefly unreadable wallet file was replaced by a wallet with one key; the old keys were lost (only a backup helps) | A missing file gives a new wallet; a file that exists and cannot be read is an error and stays as it is (`load_wallet_for_change`); source test |
| 17 | `rpc/src/handlers/wallet.rs` (the five calls that save the wallet) | Load, change and save without a lock, one thread per RPC connection | Two calls at the same moment: the second save drops the key that the first call had just returned | One process-wide lock (`wallet_write_guard`) around the five calls; source test |
| 18 | `p2p/src/discovery/addr_book.rs` `is_acceptable_peer_addr` | An IPv6 address that stands for an IPv4 address (`::ffff:a.b.c.d`) was checked as IPv6 | `[::ffff:127.0.0.1]:7555` or a LAN address in an `addr` message or a DNS answer entered the address book; a dual-stack socket dials the IPv4 address | The mapped address gets the IPv4 rules; test cases added in `wire_hardening_test` |

Read and found safe: `AddrBook`, anchors, DNS seed code, `addnode` parsing and NAT-PMP (answers are length, opcode and sender checked), the RPC wallet handlers other than the two fixes above (`walletpassphrase` timer generation, `dumpprivkey`, `backupwallet`), the block download state (`PeerSyncState`, `SyncState` in-flight, orphan, future and side pools: all bounded by count and bytes), the read loop and frame parsing (`drain_read_buffer`, `max_payload_for`, the 2 ms poll), `handle_block`, the RPC handlers `sendtoaddress`, `sendmessage`, `getmessages`, `submitblock`, `generatetoaddress`, `getmempoolinfo`, `getsupplyinfo`, `block_store.rs` (magic, size and hash checks on read), `undo.rs`, `reorg_journal.rs` (journal phases, idempotent recovery), `repair.rs`, `load_chain`, `recover_state` (tip marker cases, rebuild marker), `rebuild_state_upto`, the snapshot decoder and `load_into`, `connect_block` (supply check, state root check), the retarget view code, wallet encryption and file code, the miner binary and the stratum server, `state.rs` (batch, commit, rollback, supply delta), `trie.rs`, `addr_index.rs`, the ban list and peer scoring, the shutdown path of `xepayd`.

### Open points

- `getrawtransaction`, `decoderawtransaction` and `getmessages` scan the whole active chain under the read lock (no transaction index). The RPC is local and authenticated, so this is a cost, not an exposure; an index would be a feature.
- The set `blocks_received` keeps the hash of an orphan until it connects; an orphan that is evicted leaves its hash behind. It is bounded by the download window (1,024 hashes).
- Not compiled and not fuzzed by the auditor; run the tests and the fuzz targets.
- The cut-back of a failed record (#8) has no test: a full disk cannot be simulated portably.
- `repair_index` chooses the heaviest branch in the files. If the whole index was lost, a branch that was refused earlier (and was marked invalid only in the index) is a candidate again; it needs more work than the real chain, so this is not practical to exploit.

## Strict audit, round 3: consensus, money, reorganization, DoS (manual, no compilation)

Focus: coins (overflow, underflow, inflation), reorganization, crashes and load attacks. Two read-only
reviews were made by separate readers that were given the code but not the earlier conclusions: one of the
reorganization machinery, one of the money and validation rules. Their findings were checked against the
code before anything was changed. No consensus rule was changed.

### Fixed

| # | File | Problem | Impact | Fix |
|---|------|---------|--------|-----|
| 19 | `p2p/src/relay/sync.rs` `drain_orphans` | An orphan that joined a side branch was stored without comparing the chainwork of the branch with the active chain (only `process_block_inner` did) | Blocks of a heavier branch that arrived tip first and parents later did not make the node switch until one more block of that branch arrived; nodes with the same blocks could disagree on the best chain | After storing the block the same check as in Path 4 runs, and `reorganize` is called |
| 20 | `p2p/src/relay/sync.rs` `reorganize` | A branch that was heavier but invalid on the state it would extend was forgotten after the failure | The same branch could be sent again and again; each time a journal write, a rollback, a validation and a restore under the chain write lock | The tip of a refused branch (`SwitchError::Rejected`) is remembered for 10 minutes (`rejected_tips`, 256 entries) and answered as a duplicate, without punishing |
| 21 | `p2p/src/relay/sync.rs` `process_block_inner` Path 2 | The block window of `docs/P2P_NETWORK.md` (3,424 blocks) was applied to orphans only. A block whose parent is an old block of the active chain was verified and stored | Checking its work builds the Xephash cache of an old epoch (the node keeps the cache of the current epoch only): CPU for the attacker's price of a junk block; valid blocks at old, low difficulty fill the block store with forks that cannot win | A block outside the window is not verified, not stored and not punished (`BlockOutcome::Orphan`) |
| 22 | `p2p/src/network.rs` `getdata` | Up to 1,000 blocks per message and 100 messages per second were answered; only the write buffer limited the work | A peer that reads fast made the single network loop copy and encode up to 100,000 blocks per second | A budget of 4,000 blocks per second per connection (`MAX_BLOCKS_SERVED_PER_SECOND`); beyond it the peer gets 20 points and no more blocks in that message |
| 23 | `p2p/src/network.rs` `handle_headers` | A header on an old block of the active chain was checked (proof of work) whatever its height | Junk headers at old heights make the node build the Xephash cache of an old epoch per message (about 20 messages per second per connection; 50 points per bad header, then a new connection) | When the parent is a block of the active chain, the header must be inside the 3,424-block window of the tip; otherwise the message is dropped, not punished |
| 24 | `p2p/src/network.rs` `getheaders` | Up to 20 requests per second, each answered with up to 2,000 headers (cap 6 MiB), cloned and encoded inside the network loop | One peer could cost the node about 100 MB per second of copying and encoding | A budget of 6,000 headers per second per connection (`MAX_HEADERS_SERVED_PER_SECOND`); beyond it the peer gets 20 points and no answer |
| 25 | `p2p/src/discovery/addr_book.rs` `evict_oldest`, `p2p/src/network.rs` `addr` | A full book evicted the entry with the oldest `last_seen`; `addr` messages were not limited | One peer replaced all 1,024 entries, good ones included, in one message; the next outbound connections (after a drop or restart) could be to its addresses only (eclipse) | An address that was tried and has no failure is evicted last; at most 1,000 addresses per connection; test `new_addresses_do_not_push_out_an_address_that_was_reached` |
| 26 | `p2p/src/network.rs` `Message::Tx` | Limit of 50 transactions a second per connection only | 115 inbound peers send 5,750 a second; each takes the chain write lock and scans the mempool before the signature check, so blocks and RPC wait | One budget of 150 per second for all peers (`MAX_PEER_TX_PER_SECOND_TOTAL`); the rest is dropped, not punished |
| 27 | `chain/src/blockchain.rs` `evict_expired_transactions` | One `retain` over the mempool per expired transaction | 20,000 transactions sent in one burst expire together: 400 million comparisons under the write lock | One pass; log lines bounded; test `expired_transactions_leave_together_and_the_rest_stays` |
| 28 | `chain/src/blockchain.rs` `requeue_after_reorg` | Every transaction of every abandoned block was admitted again | A reorganization of 1,000 blocks gives up to 1,000,000 admissions, each with signature check and scans, under the write lock | At most `MEMPOOL_MAX_TXS` transactions of the abandoned blocks are tried |
| 29 | `p2p/src/network.rs` `attempt_connect` | `TcpStream::connect(addr).await` with no time limit, called from the single network loop for outbound, block-relay, feeler and anchor connections | An address that never answers (filtered port, or planted in the address book by an `addr` message) stops the loop for about 127 s per attempt: no blocks, no peers; repeated every 2 s while an outbound slot is free | `CONNECT_TIMEOUT` of 3 s around the connect; source test `test_an_outbound_connection_attempt_has_a_time_limit` |
| 30 | `p2p/src/relay/sync.rs` `reorganize` | Only the heaviest block of the side pool was tried | If its parents were evicted from the bounded pool the branch had a gap: "no common ancestor", and a complete heavier-than-active branch was never adopted | Side blocks are tried from the heaviest down (16 at most); the first that reaches the active chain wins; blocks with no more work than the active chain are skipped |
| 31 | `rpc/src/handlers/transactions.rs` `m_sendtoaddress`, `m_sendmessage` | The nonce, the signature and the mempool insert each took their own lock | Two parallel sends from one address (an exchange paying out in parallel) got the same nonce: the second failed, or with a fee 10% higher it replaced the first, whose txid was already reported as accepted | One write lock for the three steps; source test `test_sending_picks_the_nonce_under_the_same_write_lock_that_adds_the_transaction` |
| 32 | `p2p/src/network.rs` `Message::Pong`, `p2p/src/session/peer.rs`, `peer_manager.rs` `tick` | A pong with a wrong nonce added 1 point to the peer's own counter; at 100 the peer was set to `Banned` in place and nothing closed the connection or removed it | Connect, shake hands, send 100 unasked pongs: the socket stays open for good, outside the 115-slot limit and hidden from `getpeerinfo`; every such zombie costs a 2 ms read poll per loop pass and a file descriptor | An unasked pong is punished through the normal score (10, then discourage and disconnect); `tick` removes any `Banned` peer |
| 33 | `p2p/src/network.rs` `queue_message` | When the write buffer limit was hit the buffers were cleared and the connection kept | A peer that never reads fills the buffer again and again: the write-stall timer (60 s) never sees a non-empty buffer; a half-sent frame was thrown away, so the stream was out of step | `close_requested` is set and the connection is closed in the next pass; buffers are not cleared |
| 34 | `p2p/src/session/peer.rs`, `peer_manager.rs` | The handshake limit counted from the last received byte; a new ping was sent every 30 s, which restarted the 60 s ping timer | One byte every 29 s keeps a peer in the handshake for good; a peer that never answers pings and sends any byte is never dropped for it | The handshake limit counts from `connected_at`; an unanswered ping is not repeated, so the ping timeout can fire |
| 35 | `p2p/src/network.rs` `handle_block`, `relay/sync.rs` `received_block` | A block answered as `Orphan` but not kept (too far from the tip, pool full) stayed in `blocks_received` | A peer announces made-up hashes and answers each request with a junk block carrying that hash: the set grows by up to 1,600 entries a second | The hash is released unless the orphan pool holds it; the set is bounded (20,000, then cleared; the header sync asks again) |
| 36 | `p2p/src/network.rs` `inv`, `getdata` | Every message that names a transaction builds a set of the whole mempool (up to 20,000 entries) | Made-up transaction ids at 100 messages a second from each of 115 peers keep the single loop busy | At most 200 mempool passes a second for all peers; over the budget an `inv` is treated as "not in the mempool" and a `getdata` for a transaction gets `notfound` |
| 37 | `storage/src/accounts/state.rs` `balance_of`, `mature_balance_at`, `immature_balance_of`, `nonce_of` | A failed state read was returned as 0 | A transient read error refuses a valid block (E021/E022) or builds a transaction with nonce 0, with no trace | The failure is recorded with `note_fault` like the other readers: the state is then untrusted and nothing is written |
| 38 | `p2p/src/session/handshake.rs` `handle_version`, `consensus/src/mod.rs` | The handshake compared only the magic and the protocol version, so a node on other genesis parameters or other rules connected fine and desynchronized at the first block that was judged differently | A modified build or a node that missed a scheduled rule change stays connected, downloads headers and punishes peers that are right | The user agent carries `[net=…,rules=…]` (genesis fingerprint, fingerprint of the rules in force at the announced height); a mismatch is refused at the handshake; a peer without the marker (older release) is accepted; no new wire field, `PROTOCOL_VERSION` stays 2 |
| 39 | `wallet/src/file.rs`, `crypto/src/encryption.rs`, `rpc/src/handlers/wallet.rs` | An encrypted `wallet.dat` was readable JSON: only the keys were encrypted, addresses, public keys and labels were plain text | Anyone with a copy of the file (a backup, a stolen disk) learns every address of the owner and can follow their balances | An encrypted wallet is written as one sealed file (marker, random salt and nonce, AES-256-GCM of the whole wallet; new salt and nonce on every save). The node keeps the passphrase in memory only while unlocked (`walletpassphrase` / `walletlock` / timeout). A locked wallet is never overwritten by a readable file. Files of the older format still load and are sealed at the next unlock |
| 40 | `node/src/seal.rs`, `node/src/datadir.rs`, `storage/src/kv/mod.rs`, `storage/src/blocks/*`, `p2p/src/discovery/anchors.rs`, `p2p/src/session/banman.rs`, `cmd/src/xepayd.rs` | The data directory was readable: block files and database values held readable strings (block hashes, addresses), and the mempool, ban list, anchors, undo files, journal and state snapshot were plain | Anyone with a copy of the folder, or a tool that scans files, could read the node's data | AES-256-GCM with a random key in `data.key` (no passphrase: the node starts alone). Small files are sealed with a marker (old plain files still read); block records and database values are sealed when the folder held no chain data at the first start (a folder with old chain data stays plain until it is synced again); keys of the databases stay readable. A key file that cannot be read stops the start. Not sealed: config, log, cookie, pid, shared snapshots |

### Read and found correct

Money: `calculate_reward` and the halving boundaries (the sum stays under `MAX_SUPPLY`), E041, the conservation
check in `connect_block` (the change in total money equals the subsidy exactly), validation against apply
(maturity, self-send, overlay), uncle rewards, nonce and auth-hash rotation, the txid layout (no malleability),
checked arithmetic in the mempool and the overlay. Reorganization: `switch_branch` (all or nothing, journal first),
`rollback_inner`, `restore_chain`, `StateDB` commit and rollback, the undo records, `rule_block_chainwork`
(`checked_add`), the checkpoint helpers. No path was found that applies or reverts money twice.

### Open points (not changed)

- `switch_branch`, `rollback_to_height` and the restore path clone the whole active chain (`chain.chain.clone()`) on every
  reorganization, under the write lock. Correct, but O(chain) in time and memory for a one-block reorganization. Only the
  blocks above the fork point are needed for the common case; the full copy is the safety net for the rebuild fallback.
  A change in this code needs a compiler and the reorganization tests, so it is left for a later release.
- `requeue_after_reorg` re-admits the transactions of abandoned blocks through the normal admission: a sender with more than 25
  of them (`MAX_PENDING_TXS_PER_SENDER`), or a transaction under the current minimum fee, is dropped. They are valid but not
  kept. `queued` and the list for the relay are refreshed only after the next connected block.
- A reorganization deeper than `UNDO_RETENTION` (1,000 blocks) replays the chain from genesis under the write lock. Correct and slow;
  `reorg_depth_ok` is `None` on all networks (`docs/REORG_DEPTH_LIMIT.md`).
- Header fields (`mined_at`, `miner_pubkey`, `miner_signature`, `blockchain_size`, `genesis_output_script`) have no length limit in
  consensus; a miner can pad a block up to the frame limit (32 MiB) at the price of the work. A limit is a soft fork.
- The soft-fork state (`is_softfork_active`) is read from the live tip, not from the height of the block that is checked. The only
  deployment is `NEVER_ACTIVE`; before one is ever enabled it must be made height-aware.
- `Blockchain::apply_transaction` and `apply_and_execute_transaction` use the tip height for maturity (blocks use the block height).
  No caller outside the tests; do not use them for new code.
- E050 (a block too far ahead of the clock) uses the local clock, also when the chain is checked at start. A clock set far back
  can make a node refuse its own newest blocks until the clock is right.
- `Blockchain::circulating_supply` still adds up the subsidy of every block (O(chain)); it is the plain sum that the whole-chain
  check (`rule_total_supply`) and the tests use. The checks that run for every block (`validate_block`, the block template, the
  `getblocktemplate` supply test) use `circulating_supply_fast`, which keeps a running total (`SupplyIndex`, remembers chain length,
  tip hash and tip subsidy): one block on top of the last answer costs one addition, anything else (a reorganization, another tip)
  adds the chain up again. Before this, the work of a download grew with the square of the chain length (two million blocks: about
  2 x 10^12 additions). The number is the same, saturation included; `tests/src/integration/supply_cache_test.rs` compares both
  after appends, truncation, a replaced tip, a longer branch and a saturated total. A block is never changed in place on a live
  node (its hash commits to the subsidy); only tests do that, and they use the plain sum.
- The queue of transactions with a later nonce (`queue_transaction`) can check only what does not depend on the missing
  transactions. The key of a later nonce cannot be tied to the address until the earlier ones are known, so a transaction with a
  valid format and signature from a random key, for any sender address, is queued. Up to `MAX_QUEUED_TXS_PER_SENDER` (16) per sender and
  `MAX_QUEUED_TXS` (1,024) in all, for 3 hours each, can be taken by such entries; a real sender then gets "the transaction queue is
  full" for a later nonce. The entries are dropped when their turn comes (the key does not match). It costs nothing to fill, and nothing
  else is affected (the mempool and the blocks are not); a balance check would not help, because the balances of other addresses are public.
- `pow.rs` and the Xephash engine were read: `nbits_to_target` cannot index out of range, a zero target is never met, `epoch_seed` is bounded by `MAX_EPOCH` (1,000,000), the engine keeps two epoch caches and builds a missing one outside its lock. A node that verifies headers or blocks of many different epochs would build a cache each time; #21 and #23 keep that to the current epoch. `asert.rs` is not active (`MAIN_ASERT` and `TEST_ASERT` are `None`) and was not read in depth.
- Not compiled and not fuzzed by the auditor. Fixes 19 to 24, 26, 28, 29, 30, 31 and 32 to 37 have no Rust test (25 and 27 have one; 29 has a source test in Python) for the paths in `sync.rs` and `network.rs`
  (they need a running chain or the async loop); `the_tip_of_a_refused_branch_is_remembered_and_the_memory_is_bounded` covers
  the memory of #20.
