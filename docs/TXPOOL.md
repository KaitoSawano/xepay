# Transaction pool

Code: `chain/src/txpool.rs` (queue), `chain/src/blockchain.rs` (mempool, replace-by-fee).
Tests: `tests/src/integration/txpool_test.rs`.

## Two lists

* **Pending** (`Blockchain.mempool`): transactions that can go into the next block. A pending
  transaction has the next expected nonce of its sender (the confirmed nonce plus the pending
  transactions of that sender). Miners only take from this list.
* **Queued** (`Blockchain.queued`): transactions that are valid but arrive too early, because the
  nonce is ahead of the next expected one (a gap). They wait here until the gap is filled.

A transaction with a nonce *behind* the expected one is an old or replaced transaction and is
rejected as before (error E022).

## What happens to a transaction

1. `add_transaction_or_queue` tries the normal pending path first.
2. If the only problem is a nonce gap, `queue_transaction` checks it without state
   (`validation::validate_transaction_stateless`: format, signature, amounts), checks the minimum
   fee, and stores it in the queue.
3. Every time a transaction becomes pending, or a block is connected, `promote_queued` moves the
   queued transactions of that sender whose turn has come into the pending list, in nonce order. The node
   announces the promoted txids to its peers.
4. `refresh_queue` (called after each block) drops queued transactions that are now stale (the
   nonce was confirmed) or older than `QUEUED_TX_LIFETIME_SECS`.

## Formulas

Notation: `size(tx)` = `tx_size_bytes`, the sum of 32 + the lengths of `from`, `to`, `public_key`,
`signature`, `next_auth_hash` and `note`, plus 24 (three 8-byte numbers); `/` is integer division (rounded
down). `MAX_BYTES` = 300 MiB, `MAX_TXS` = `MAX_TX_PER_BLOCK * 20` = 20,000.

```text
fee_rate(tx)   = floor( tx.fee / max(size(tx), 1) )                       # ALD per byte

fullness       = max( mempool_bytes,  floor( mempool_count * MAX_BYTES / MAX_TXS ) )
min_fee_rate   = 1    if fullness <  MAX_BYTES / 2          # relay floor (policy)
               = 2    if fullness <  MAX_BYTES * 3 / 4
               = 5    if fullness <  MAX_BYTES * 9 / 10
               = 10   otherwise
admit(tx)     requires   fee_rate(tx) >= min_fee_rate

next_block_rate = 0                                   if |pending| < MAX_TX_PER_BLOCK
                = m + max(floor(m / 10), 1)           otherwise, m = the MAX_TX_PER_BLOCK-th
                                                      highest fee_rate in the pending list
suggested_fee(size) = max( next_block_rate * size,  1,000,000 )      # in ALD     # 0.01 XEPC default

replace(old, new)  requires   fee_rate(new) >= fee_rate(old) + max(floor(fee_rate(old) * 10 / 100), 1)
```

The minimum fee rate, the suggested fee and the replacement bump are relay and wallet policy: two
nodes may differ, and none of it is a consensus rule. What the consensus requires of a fee is only
`amount + fee <= MAX_SUPPLY` and a sufficient mature balance (see `CONSENSUS.md`).

**Spending limit of a sender.** A new pending transaction must be covered together with the ones that
are already pending for the same sender (this is what stops an overdraft through many small
transactions):

```text
pending_spend(a) = sum over pending tx of a of ( tx.amount + tx.fee )          # summed in 128 bits
admit(tx)        requires   mature_balance(a) >= pending_spend(a) + tx.amount + tx.fee
```

**Promotion (pseudocode).** `Blockchain::promote_queued`:

```text
repeat at most |queued| times:
    for each sender a that has a queued entry:
        next(a) = smallest m >= nonce(a) that no pending tx of a uses
    pick the first queued entry q with q.nonce == next(q.from)
    if none: stop
    remove q from the queue
    if add_transaction_checked(q) succeeds: announce q.txid   else: drop q
```

**Eviction when the pool is full (`make_room_for`).** The victim is the transaction with the lowest
`fee_rate` among the LAST transaction of every other sender (an earlier nonce cannot go without
invalidating the later ones, and the sender of the new transaction is never evicted). The whole plan
is made first; the pool is changed only if every needed eviction is possible and the newcomer pays at
least the replacement bump more than each victim.

**What the queue can and cannot check.** The key of a later nonce cannot be tied to the address until the
earlier transactions are known, so the queue checks format, signature, amounts and fee only. A
transaction from a random key, for any sender address, passes those checks and waits up to 3
hours, or until its turn comes and it fails `add_transaction_checked`. The limits above (16 per sender,
1,024 in all) bound the damage; it never reaches the pending list or a block. See
`docs/SECURITY_AUDIT.md`, open points.

## Limits

| Constant | Value | Meaning |
|---|---|---|
| `MAX_PENDING_TXS_PER_SENDER` | 25 | pending transactions of one address (the per-account quota of the mempool: a 26th is refused) |
| `MEMPOOL_MAX_TXS` | 20 blocks' worth (`MAX_TX_PER_BLOCK * 20`) | pending transactions in total |
| `MAX_MEMPOOL_SIZE_BYTES` | 300 MiB | size of the pending list |
| `MAX_QUEUED_TXS_PER_SENDER` | 16 | queued transactions of one address |
| `MAX_QUEUED_TXS` | 1024 | queued transactions in total |
| `MAX_NONCE_GAP` | 64 | how far ahead of the expected nonce a queued nonce may be |
| `QUEUED_TX_LIFETIME_SECS` | 3 hours | a queued transaction is dropped after this |
| `RBF_MIN_FEE_BUMP_PERCENT` | 10 | a replacement must pay a fee rate at least this much higher |

When the pending list is full, a new transaction gets in only if it pays a higher fee rate than the
cheapest one, which is then evicted (`make_room_for`). So one address cannot fill the pool: it is
held to its quota, and to push others out it has to pay more per byte than they do.

A queued transaction with the same sender and nonce as another queued one replaces it only with a
higher fee rate (the same percentage rule as replace-by-fee in the pending list).

The queue lives in memory only. It is lost at restart, and it is never part of a block or of
consensus. Nothing in this file changes validation of blocks.

## RPC and CLI

* `txpoolstatus`: counts (pending, queued) and the limits (`max_pending`, `max_pending_per_sender`,
  `max_queued`, `max_queued_per_sender`, `max_nonce_gap`).
* `txpoolcontent [address]`: the transactions of both lists, grouped by sender; the optional
  address filters it.

`xepay txpoolstatus`, `xepay txpoolcontent [address]`. See `docs/RPC_API.md`.
