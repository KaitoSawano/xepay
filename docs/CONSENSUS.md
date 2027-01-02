# XEPAY CHAIN Consensus Rules

All nodes must apply exactly these rules. The numbers are listed in
`SPECIFICATION.md`; the algorithms are in `XEPHASH.md` and `CHECKPOINTS.md`.
A change of a rule parameter is a soft fork with an activation height; a change of a genesis parameter is a new network (see `GENESIS_AND_RULES.md`).

![Forks, uncles and reorganizations](images/xepay-consensus-fork.png)

## Block validity

A block is valid only if all of the following hold:

1. The version is 1 and the index is the parent index plus one; `previous_hash` is the parent hash.
2. The header hash is recomputed and equal to `hash`. From the state root activation the hash covers the header only (merkle root, state root, transaction root and receipt root), so headers can be verified without their transactions.
3. The proof of work is valid: header hash at most the target before the Xephash activation, Xephash at most the target from it.
4. `nbits` equals the difficulty required at this height (see below), and `chainwork` is the parent chainwork plus the work of this block.
5. The timestamp is not earlier than the parent's and at most 10 minutes in the future (`max_future_block_time_secs`, 600 s, a rule parameter).
6. The block has at most 1,000 transactions; the merkle root matches the transaction ids; every transaction id matches its content.
7. Every transaction has a valid Ed25519 signature (strict verification) from the key whose hash is the sender's active auth hash (for a new account: the hash its address was made from), the exact next nonce of the sender, a `next_auth_hash` of 20 bytes that is not zero and not equal to the active one, an amount above zero, and a mature balance of at least amount plus fee. Money fields are checked against overflow.
8. The subsidy equals the schedule for the height, `reward = subsidy + total fees`, and the supply never exceeds 780,000,000 XEPC.
9. Applying the block changes the total money of the touched accounts by exactly the subsidy (a block cannot create coins by any other path).
10. From the state root activation the declared `state_root` equals the root computed after applying the block (see below), and `transaction_root` and `receipt_root` equal the roots computed from the block. Before it the three fields must be empty.
11. The block does not violate a checkpoint (see `CHECKPOINTS.md`).
12. Uncles (from the state root activation): at most 2 per block, each 1 to 6 blocks back, each a bare header that meets its own proof of work and difficulty, is a child of an ancestor of the block, is not on the chain itself and was not included before. The uncle reward comes out of the including block's subsidy (see `SPECIFICATION.md`, section 6b).

## Difficulty

* The difficulty is retargeted every 2,400 blocks (10 hours at 15 s; `DIFFICULTY_ADJUST_INTERVAL`, a rule parameter) from the measured time of the window (median time past at both ends). The change is limited to 0.25x .. 4x per window and the target never exceeds the proof-of-work limit. Regtest never retargets.

**Timestamps of mined blocks.** A block must not be earlier than its parent (E032) and not more than 600 s ahead of the local clock (E050). The parent may itself be ahead of a miner's clock, so every block builder stamps `max(local clock, parent timestamp)` (`Block::with_min_timestamp`).

**Early blocks.** A block more than 600 s ahead of the local clock is not valid YET. A node keeps one that is at most 7,200 s past the limit and has valid work, and processes it again when its clock allows it (node policy, not a rule: it changes no block's validity). See `docs/TIMESTAMP_AUDIT.md`, which also lists what a median-time-past rule or another limit would need (a consensus change, not implemented).

**When mining stops.** The retarget is by block height only: the difficulty of the next block is the parent's `nbits`, except when the parent is the last block of a window (then it is recomputed from the window). With no blocks nothing is recomputed, so the difficulty does NOT fall by itself after 10 hours without a block: it falls only when the next window is completed. The first block found after a long pause is mined at the old difficulty, and the pause counts in the measured time of the window that contains it (the median time past at both ends), so the next retarget eases the difficulty by at most 4x. The window runs from block `h - 2400` to block `h`, so it spans exactly 2,400 block intervals (no off-by-one). After a restart or a reorganization every node recomputes the same value from the block timestamps alone (`Blockchain::nbits_after_view`, also for a competing branch). Consequence, as for every retarget that works by block height: if the hashrate falls by much more than 4x, the chain can slow down to a crawl until a window is finished. The audit with the scenarios (10 h, 24 h, several days, branches, restart) is in `docs/DIFFICULTY_AUDIT.md`; an emergency rule based on time would be a consensus change (evaluated in `docs/EDA_PROPOSAL.md`, not implemented); it needs its own activation height, deterministic rules and coordinated upgrade, and it is NOT part of the running rules.
* **ASERT (implemented, NOT active).** `consensus/src/asert.rs` holds a per-block difficulty rule that would replace the window rule from an activation height. `MAIN_ASERT` and `TEST_ASERT` are `None`, so the rules above are the running ones. Design, model and activation steps: `docs/ASERT_DIFFICULTY.md`.
* At the Xephash activation the difficulty restarts at the genesis `nbits` of the network and the windows are counted from the activation block.
* `nbits` is recomputed from the chain, so it is correct after a restart or a reorg.

## Formulas and algorithms

The text above says what is checked; this section gives the same rules as equations and pseudocode,
with the names of the constants in `consensus/src/spec.rs` and `rules.rs`. `H` = SHA3-256, `||` =
concatenation, `/` on integers rounds down, `height(b)` = `b.index`.

### Money

```text
1 XEPC = 10^8 ALD          MAX_SUPPLY = 780,000,000 * 10^8 ALD
reward(era) = floor( ... floor( floor(15 * 10^8 * 9 / 10) * 9 / 10 ) ... )      # era times
era(h)      = number of reward reductions up to height h  =  floor(h / 5,200,000)   with the base rules
subsidy(h)  = reward(era(h))                       # the coinbase of the block at height h
```

The total that the schedule pays is `sum_{e=0..184} 5,200,000 * reward(e)` = 779,999,957.88 XEPC,
which is below `MAX_SUPPLY`; the reward is 0 from era 185 on. Every block must satisfy

```text
block.subsidy  == subsidy(height)
block.reward   == block.subsidy - U + block.total_fees        # U = uncle rewards, below
block.total_fees == sum of tx.fee over the block's transactions           (checked, no overflow)
supply(h)      == sum of subsidy(i) for i <= h    <=   MAX_SUPPLY
```

A coinbase reward credited at height `h` can be spent from the height `h + COINBASE_MATURITY`
(100): `mature_balance(a, now) = balance(a) + sum of { amount : (h, amount) in immature(a), now >= h + 100 }`.

**Uncle rewards.** For `k <= 2` uncles in a block with subsidy `s`: each uncle miner gets
`floor(s / 32)`, so `U = k * floor(s / 32)` and the including miner gets `s - U + fees`. An uncle is
valid when `1 <= height(block) - height(uncle) <= 6` and it meets the other conditions of rule 12.
The block creates `s` coins, exactly, whatever `k` is.

### Proof of work, target and work

```text
target(nbits)  : exponent e = nbits >> 24,  mantissa m = nbits & 0x007fffff
                 bit 23 set (0x00800000)  ->  target 0      (never satisfiable)
                 e <= 3                   ->  target = m >> (8 * (3 - e))
                 3 < e <= 32              ->  target = m * 256^(e - 3)
                 e > 32                   ->  target 0
valid PoW      :  result(block) <= target(nbits)          # result = header hash, or Xephash from the activation
work(nbits)    =  floor( 2^256 / (target + 1) )           # saturates at 2^128 - 1; target = 2^256 - 1 gives 1
chainwork(b)   =  chainwork(parent(b)) + work(b.nbits)     # checked: an overflow of the 128 bits is E051
difficulty     =  target(0x1d00ffff) / target(nbits)      # the figure shown by the RPC; not used by consensus
```

### Retarget (window rule)

`segment_start` is the block where the current segment begins: genesis, the Xephash activation
(`60,000` on mainnet, where the difficulty also restarts at the genesis `nbits`), or the activation
of a schedule entry. `I` = `retarget_interval` (2,400), `T` = `POW_TARGET_SPACING_SECS` (15).

```text
after the block at height t is connected:
    if network is regtest, or t == 0:           nbits(t+1) = nbits(t)       # never retargets
    if t + 1 == XEPHASH_ACTIVATION:             nbits(t+1) = genesis nbits of the network
    if not ( t > segment_start  and  (t - segment_start) mod I == 0 ):
                                                nbits(t+1) = nbits(t)
    else:
        first  = MTP(t - I)          last = MTP(t)                  # median time past, 11 blocks
        actual = max(last - first, 0)                               # seconds
        expected = I * T                                            # 36,000 s
        ratio  = clamp( floor(actual * 256 / expected),  64,  1024 )   # 0.25x .. 4x, 256 = on schedule
        target' = min( floor(target(nbits(t)) * ratio / 256),  pow_limit )
        nbits(t+1) = compact(target')                              # actual == 0 keeps nbits(t)

MTP(x) = median of the timestamps (in whole seconds) of the blocks x-10 .. x
```

With `ratio < 256` (blocks too fast) the target falls and mining gets harder; with `ratio > 256` it
rises. The largest step is 4x in either direction. Each window measures `I` block intervals: from
`MTP(t - I)` to `MTP(t)`. On mainnet the retargets before the Xephash activation fall at the heights
2,400, 4,800, ..., 57,600; the restart is at 60,000, and the next retarget is at 62,400.

### Time

```text
timestamp(b) >= timestamp(parent(b))                      # E032
timestamp(b) <= local_clock + max_future_block_time (600 s)   # E050, judged with the clock of the node
builder stamp  = max(local_clock, timestamp(parent))       # Block::with_min_timestamp
```

### Hashes and roots

```text
txid           = H( from||0 || to||0 || be8(amount) || be8(fee) || be8(nonce) || note||0
                    || public_key || signature || next_auth_hash || output_script )
merkle_root    = "empty" hashed once if there is no transaction, else the fold below over the txids
fold(L)        : while |L| > 1:  if |L| is odd, repeat the last element;
                                 L = [ H(L[0]||L[1]), H(L[2]||L[3]), ... ]      # 32-byte leaves
transaction_root = fold( [ H("XEPAY_TX_ROOT|" || txid_i) ] )        # empty: H("XEPAY_TX_ROOT|empty")
receipt_root     = fold( [ H("XEPAY_RECEIPT_ROOT|" i "|" txid_i "|1|" fee_i) ] )
                                                                    # empty: H("XEPAY_RECEIPT_ROOT|empty")
uncles_hash      = H( "XEPAY_UNCLES|" || be8(k) || (hash(u_1)||0) || ... || (hash(u_k)||0) )
block hash       = H( header fields in the order of Block::calculate_hash )      # from the state root activation
                                                                                # the header only, not the bodies
```

The header hash covers `nversion`, `index`, `timestamp`, `mined_at`, `mined_for`, `previous_hash`,
`merkle_root`, `nonce`, `nbits`, `reward`, `subsidy`, `total_fees`, `coinbase_txid`, `blockchain_size`,
`genesis_output_script`, `miner_pubkey`, `miner_signature`, `chainwork` and, from the activation,
`state_root`, `transaction_root`, `receipt_root` and `uncles_hash`. Numbers are big-endian, text is
followed by a 0 byte. `seal_hash` (the Xephash input) is the same hash with `nonce = 0`, hashed once
more with the tag `XEPSEAL1`.

### Fork choice and reorganization

```text
on a valid block b whose parent is known:
    if b extends the active tip:                        connect b
    else:  store b as a side-branch block
           if chainwork(b) >  chainwork(active tip):     # strictly more work; on a tie the first seen stays
                reorganize(b)
reorganize(b):
    find the fork point f = last common ancestor of b and the active chain
    disconnect the active blocks above f, newest first, with their undo data   # state, nonces, auth hashes
    connect the blocks of the branch from f+1 up to b, each one fully validated
    if anything fails: restore the old chain (a failure that cannot be undone stops the node)
    put the transactions of the abandoned blocks back into the mempool when they are still valid
```

Undo data is kept for the last 1,000 blocks (`UNDO_RETENTION`); a deeper reorganization replays the
chain from genesis (correct, but slow).

## Fees

Fees are paid to the miner. The relay minimum is 1 ALD per byte (higher when the mempool is full); the wallet default is 0.01 XEPC and rises when the mempool holds more than one block. These are relay and wallet policies, not consensus rules.

## State root

From `STATE_ROOT_ACTIVATION_*` every header carries `state_root`: the root of a hexary Merkle Patricia Trie over all accounts (key = SHA3-256 of the address, leaf value = SHA3-256 of the RLP encoded account, nodes RLP-encoded and referenced by SHA3-256, no inlining of small nodes). A block is accepted only if the root computed after applying it equals the declared one. The block is applied to an in-memory batch first; accounts, undo data and the tip marker are then committed in one synced write of the storage engine (fjall or redb, `docs/STORAGE_ENGINES.md`), so a crash leaves either the old or the new state. On start the node replays, rolls back or rebuilds the state as needed. A state without a tip marker is not trusted: it is kept only when its root equals the root committed by the tip block, otherwise the chain is replayed. A block index that is not one continuous chain is first repaired from the block files (`storage/src/blocks/repair.rs`, `docs/CRASH_RECOVERY.md`); if it is still not one, the start is refused.

## Auto key-rotation

Every transaction carries its own 32-byte Ed25519 public key and the 20-byte hash of the key that must sign the sender's NEXT transaction (`next_auth_hash`). The signature covers `next_auth_hash`, the chain, the algorithm id (`0x01`) and a domain separator (`XEPAY_TX_V1`). The account stores the announced hash (`auth_hash`, part of the state root and undone with the block on a reorg); an empty `auth_hash` means "key number 0", whose hash is part of the address. A wallet signs the transaction with nonce `n` with key number `n`, so a key is single-use. The former public key registry is disabled (`pubkey_registry_active` is always false).

## Proof of work

See `XEPHASH.md`. The block id (`hash`) is the SHA3-256 hash of the full header; Xephash is computed from the header hash without the nonce (`seal_hash`) and the nonce.

## Activation (hard fork)

State root (with the transaction and receipt roots and uncles) and Xephash activate at heights set in `consensus/src/rules.rs` (see `SPECIFICATION.md`, section 8). Blocks below the activation keep the old rules, so the existing chain stays valid. Every node must upgrade before the activation height.

**Order of the block rules.** `validate_block` runs the cheap rules first (transaction count, timestamp, checkpoint, `nbits`, chainwork), then the rules that walk the transactions (merkle, roots, reward), and the proof of work last, before the signature checks. This is an order of evaluation, not a rule change: a block is valid only when every rule passes, so the set of valid blocks is the same. It only decides which error a block with several defects reports.

The transaction rules that can change through a rule era (note length, message amount and length, the self-send exception for messages) are judged by the rules of the height of the block that carries the transaction, never by the newest rules. A new mempool transaction is judged by the rules of the next block.

## Genesis

Each network has its own genesis block and it is immutable. Its hash depends on genesis
parameters only: timestamp, nbits, nonce, message, secret, output script, network name, hash and
signature algorithm (with the key and signature sizes and the key encoding probe), the supply
economics (maximum supply, initial reward, reduction ratio, uncle reward divisor, decimals, units
per coin), the proof-of-work limit, the Bech32 prefix and the four header roots. Rule parameters
(including the era length) never enter the genesis block. See `GENESIS_AND_RULES.md`.
