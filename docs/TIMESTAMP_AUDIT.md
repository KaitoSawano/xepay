# Timestamp protection: audit and proposal

This file has two parts. Part 1 is what the code does and the one change that was made (node
policy, NO consensus change). Part 2 is what would need a consensus change (median time past,
a 7,200 s limit). Part 2 is a PROPOSAL: nothing in it is implemented or activated.

## 1. What the code does today

| Question | Answer (code) |
| --- | --- |
| Lower bound of a block timestamp | Not earlier than the PARENT (`rule_block_timestamp_monotonic`, E032). The same test runs in `validate_block`, `validate_header_only`, `validate_block_structural` (side branches) and `validate_chain`. |
| Median time past (11 blocks) as a block rule | NOT a rule. `blockchain::median_time_past` exists, but only for the soft-fork state and only over the ACTIVE chain. The difficulty measure has its own branch-aware median (`nbits_after_view`); it measures, it does not validate. |
| Future limit | 600 s ahead of the local clock (`MAX_FUTURE_BLOCK_TIME_SECS`, a scheduled rule parameter `max_future_block_time_secs`), E050. |
| Timestamp of a mined block | `max(local clock, parent timestamp)` (`Block::with_min_timestamp`, finding D-1 of `docs/DIFFICULTY_AUDIT.md`). |
| A block that is too far ahead | Before this change: rejected like a forgery. The peer that relayed it was punished (`punish`: discouraged and disconnected), the same for a header. Nothing kept the block, so it was only fetched again if somebody announced it again. |

### Findings

| ID | Severity | Kind | Where | Finding | Action |
| --- | --- | --- | --- | --- | --- |
| T-1 | Medium | Node policy defect | `process_block` (`p2p/src/relay/sync.rs`), `handle_block` and the header path (`p2p/src/network.rs`) | A block or header that is only a little ahead of the local clock (a miner whose clock runs fast, or this node's clock behind) was treated as misbehavior: the honest peer was disconnected and discouraged, and the block was lost. A clock difference between nodes is normal, not an attack. | Fixed (below). |
| T-2 | Info | Rule analysis | E032 | "Not earlier than the parent" already implies "not below the median time past": on a valid chain the timestamps never go back, so the median of the last 11 is never above the parent's. They differ in ONE case only: a candidate equal to its parent while at least 6 of the last 11 blocks carry that same millisecond. A strict "greater than the median" would refuse it, the present rule accepts it. | Recorded in a test; no change. |
| T-3 | Info | Code hygiene | `median_time_past(chain)` | It reads the active chain only. It must not be used to validate a side branch or during a reorg. A median rule needs a branch view like `nbits_after_view`. | Part 2. |
| T-4 | Info | Operational | E050 | The future limit depends on the local clock; two nodes can disagree for a few minutes. This cannot be removed from a rule of this kind. | Keep the clocks synchronised. |

### The rules as formulas

```text
E032   timestamp(b) >= timestamp(parent(b))
E050   timestamp(b) <= now + limit                    # limit = max_future_block_time_secs = 600 s, now = local clock
stamp of a mined block = max( now, timestamp(parent) )

future_verdict(ts, now, limit):                      # node policy, changes no block's validity
    Current   if  ts <= now + limit
    Wait      if  now + limit < ts <= now + limit + 7,200 s      # kept in the pool of at most 32 blocks
    TooFar    otherwise                                          # E050, the peer is punished
MTP(x) = median of the timestamps of the blocks x-10 .. x       # 11 blocks; used by the difficulty window only
```

### The change (policy, not consensus)

* `future_verdict(timestamp, now, limit)`: `Current` (inside the consensus limit), `Wait` (up to
  `FUTURE_BLOCK_WAIT_SECS` = 7,200 s past it), `TooFar` (beyond that).
* A block in the `Wait` band is kept in a bounded pool (`MAX_FUTURE_BLOCKS` = 32, oldest dropped,
  no duplicates) and `process_block` returns `BlockOutcome::Deferred`. It is NOT stored as invalid
  and the peer is NOT punished. It is kept only when its proof of work is valid, and, when it
  extends the active tip, only when it carries the difficulty the tip calls for, so junk cannot
  fill the pool.
* Every 500 ms the network task asks the pool for the blocks the clock now allows
  (`take_due_future_blocks`) and runs them through `process_block` again. Every rule is applied
  in full at that moment, so a block that was early and is also wrong is still refused.
* A header in the `Wait` band with valid work is dropped without punishment (the peer keeps its
  connection). A block or header beyond the band is an ordinary rejection (E050), as before.
* The consensus limit is unchanged (600 s). 7,200 s is only how long a node is willing to wait
  for a block that is already too early; it changes no block's validity.

Compatibility: old and new nodes accept exactly the same blocks. A new node keeps an early
block and processes it later instead of dropping it. No activation height is needed. The
genesis block, its hash and every historical hash are untouched (see the test
`genesis_and_block_hashes_are_the_same_before_and_after_a_replay` and
`tests/src/integration/genesis_immutability_test.rs`).

What is tested without moving the clock: the verdict at every boundary (to the millisecond), the
pool (waiting, not due one millisecond early, due at the exact time, bounded, no duplicates),
a deferred block is not stored anywhere else, junk is refused, far blocks stay E050, and clock
differences of minutes and hours between nodes. What is NOT tested: the tick that feeds the
returned blocks back into `process_block` (`process_due_future_blocks` in `p2p/src/network.rs`;
there is no network harness), and a block that actually becomes valid because real time passed.

## 2. Proposal (needs your decision; nothing here is active)

### 2.1 A 7,200 s consensus limit: NOT recommended

The base rule is 600 s. 7,200 s would be a loosening, so old nodes would refuse blocks that new
nodes accept (a hard fork), and it is a poor fit for a 15 s block time:

* 600 s is 40 blocks; 7,200 s is 480 blocks. A rule written for a 10 minute block time (2 hours =
  12 blocks) does not scale by copying the number.
* The retarget window is 36,000 s. A miner may stamp a block up to the limit ahead of real
  time, so the window measure can be pushed by 1.7 % at 600 s and by 20 % at 7,200 s.

If a change is wanted, tightening is the safe direction (a soft fork for the rule, since every
block valid under the stricter limit is valid under the old one), and `max_future_block_time_secs`
is already a scheduled parameter for that purpose.

### 2.2 Median time past as a block rule

* Strict "greater than the median of the 11 previous blocks of THIS branch" would differ from the
  present rule only in the case of T-2. It is a stricter rule, so a soft fork, but it must be
  activated by height (`RuleEra`, new field in `RuleSet`) and checked against the real chain before
  activation: any existing block that equals its parent under a median that equals it would make the
  rule refuse history. That scan has not been done.
* It needs a branch view (`ts_at`) in `validate_block`, `validate_header_only`, the side-branch
  check, `validate_chain` and the reorg path, never `median_time_past(chain)` (T-3). Headers are
  validated with their parent only, so a header pre-check can only repeat the parent test.
* Replacing E032 by the median rule (timestamps that may go backwards) would LOOSEN the
  rule: timestamps could go backwards, and the retarget's assumption "the median at the end of the
  window is not below the one at its start" would no longer hold. Not recommended.

### 2.3 What a consensus change would need

1. Your explicit decision, and the exact parameter (strict median yes/no; limit in seconds).
2. An activation height in the rule schedule, announced as for any rule change
   (`docs/GENESIS_AND_RULES.md`, `docs/SOFT_FORK_ANNOUNCEMENT.md`); blocks below it keep today's
   rule.
3. A scan of the existing chain for blocks that the new rule would refuse.
4. Tests at the block before, at and after the activation height, on a side branch, across a reorg
   and after a restart; the genesis hash and all historical hashes checked unchanged.
5. A rollout in which nodes upgrade before the height.
