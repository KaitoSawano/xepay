# Difficulty audit

Scope: how the difficulty is computed, checked and recomputed, what happens when mining stops,
and what the code does with timestamps. Everything below is derived from the code (file and
function names are given) and is covered by `tests/src/integration/difficulty_scenarios_test.rs`
(deterministic: no sleep, no real clock for a difficulty result). The numbers for a loss of
hashrate come from `scripts/src/difficulty_sim.py`, a model of the same rule.

The proposal for an emergency rule is NOT here and NOT implemented: see `docs/EDA_PROPOSAL.md`.

## 1. Parameters checked against the source

| Parameter | Value | Where |
| --- | --- | --- |
| Block time | 15 s | `POW_TARGET_SPACING_SECS` (`consensus/src/spec.rs`) |
| Window | 2,400 blocks | `DIFFICULTY_ADJUST_INTERVAL`, `RuleSet::retarget_interval` |
| Target time of a window | 36,000 s (10 h) = window x block time | `nbits_after_view` |
| Change per window | 0.25x .. 4x (fixed point 64/256 .. 1024/256) | `compute_retarget` |
| Easiest target | the proof-of-work limit | `pow_limit_bytes` |
| Future limit of a timestamp | 600 s ahead of the local clock | `MAX_FUTURE_BLOCK_TIME_SECS`, `rule_block_timestamp_monotonic` |
| Restart | the first Xephash block carries the genesis `nbits` | `rules::xephash_start_nbits` |

## 2. How the retarget works in the code

* It runs by block height only. `rules::retarget_after(h)` is true when `h` is the last block of a
  window (`start + k * interval`, `start` = genesis, the Xephash activation or a schedule entry).
  The next block carries the recomputed `nbits`; every other block carries its parent's.
* The window is `[tip - interval, tip]`: exactly 2,400 block intervals (no off-by-one). Windows
  are contiguous, so no span of time is left out of every measurement.
* The measured time is `median_time_past(tip) - median_time_past(tip - interval)`, each over 11
  blocks. A negative span (impossible on a valid chain) counts as "no measurement".
* `compute_retarget`: ratio = `actual * 256 / expected` (integer, floor), clamped to 64..1024,
  `target * ratio / 256` (`scale_target`, saturating at 2^256 - 1), never above the limit, then
  `target_to_nbits` (compact form, sign bit handled). No `unwrap`, no unchecked arithmetic.
* The same function (`nbits_after_view`) serves the active chain (`adjust_difficulty`, O(1) from
  the tip), a competing branch (`branch_nbits_after` in `p2p/src/relay/sync.rs`, a view that follows the
  branch) and the historical check (`expected_nbits_at`, used by `validate_chain`). After a
  restart or a reorg the value is recomputed from the block timestamps alone.
* Header rules (`rule_header_nbits_path`): inside a window `nbits` equals the parent's; right
  after a boundary it must lie inside the clamp range. The full block rule is exact
  (`rule_block_nbits`, E033; side branches E902).

## 3. What happens when mining stops

All three cases follow from one fact: with no block, nothing is recomputed. The difficulty does
not fall by itself.

| Case | What the code does |
| --- | --- |
| A. 10 hours without blocks | The next block is mined at the old difficulty (its parent's `nbits`). The 10 h enter the measured time of the window that contains them: if the rest of the window ran on schedule the window took 20 h and the NEXT window is eased 2.0x. |
| B. 24 hours | Same; the window took 34 h, the next window is eased 870/256 = 3.40x. |
| C. Several days | The next window is eased by the maximum, 4.0x, however long the stop was (3, 5, 30 or 365 days give the same result). If the hashrate that comes back is lower than 1/4, more windows follow. |

Two consequences are properties of the rule, not defects of the code:

1. The first block after a pause is mined at the old difficulty. If the hashrate that returns is
   much smaller, that block takes long.
2. If the hashrate falls permanently by a large factor, the chain slows until a window is
   completed, and each window eases by 4x at most (table below).

Loss of hashrate right after a retarget (`python3 scripts/src/difficulty_sim.py`):

| Hashrate left | Windows needed | First window | Until blocks are back on schedule |
| --- | --- | --- | --- |
| 50 % | 1 | 20 h | 20 h |
| 25 % | 1 | 40 h | 40 h |
| 10 % | 2 | 4.2 days | 5.2 days |
| 5 % | 2 | 8.3 days | 10.4 days |
| 1 % | 4 | 41.7 days | 55.3 days |
| 0.1 % | 5 | 416.7 days | 555 days |

The table follows from a closed form. Let `f` be the share of the hashrate that is left (0 < f <= 1), `E_k` the total
easing of the target after `k` windows (`E_0 = 1`), `W = 2,400` blocks and `T = 15` s:

```text
block time in window k+1   = T / (f * E_k)                           # the difficulty of the last window was eased E_k times
duration of window k+1     = W * T / (f * E_k)  =  36,000 s / (f * E_k)
ratio of that window       = duration / 36,000  =  1 / (f * E_k)
E_(k+1)                    = E_k * min( 1 / (f * E_k),  4 )          # clamp: at most 4x per window
back on schedule            when  f * E_k >= 0.8                       # block time within 25 % of 15 s
time until then            = sum of the durations of windows 1 .. k
```

Example, `f = 0.1`: window 1 takes 36,000 / 0.1 = 360,000 s = 100 h, `E_1 = 4`; window 2 takes 36,000 / 0.4 =
90,000 s = 25 h, `E_2 = 16`, and `f * E_2 = 1.6 >= 0.8`: 2 windows and 125 h = 5.2 days, as in the table.
While the ratio is above 4 the chain eases by the maximum, so the number of windows grows with
`log_4(1 / f)`: a hashrate 4 times lower needs one window, 16 times lower two, 64 times lower three.

## 4. Timestamps

* A block must not be earlier than its parent (E032) and not more than 600 s ahead of the local
  clock (E050). There is no other lower bound. The same rules apply in `validate_header_only`,
  `validate_block` and the side-branch path.
* Manipulation: a miner can move a timestamp by at most the 600 s future allowance. The measure
  uses the median of 11 timestamps at both ends, so up to 5 late blocks at the end of a window
  change nothing and 6 are needed to move the median (tested both ways). Moving the whole window
  by 600 s changes the span by 1.7 %.
* The future limit depends on the local clock. A node with a wrong clock refuses blocks that
  others accept (a node whose clock is slow) or accepts none of the late ones. This is an
  operational risk, not a consensus rule that can be removed.
* A timestamp that is far in the past is valid when it is not earlier than the parent's.

## 5. Findings

Only items that are real defects of the implementation are called bugs.

| ID | Severity | Kind | Where | Cause | Impact | Fix | Test |
| --- | --- | --- | --- | --- | --- | --- | --- |
| D-1 | Medium | Implementation bug | `Block::new_for` (`chain/src/types/block.rs`), called by `Blockchain::mine_pending`, the `generatetoaddress` RPC and `cmd/src/xepay-miner.rs` | The timestamp of a mined block was the local clock alone. A block must not be earlier than its parent (E032) and the parent may be up to 600 s ahead of the local clock. | When the parent is stamped ahead of the miner's clock (a miner whose clock runs fast, a clock that was stepped back, a parent stamped at the allowed limit), the block of every honest miner was refused by every node until the clock caught up: up to 10 minutes without a new block, and a deliberate +600 s stamp could cause it on purpose. | `Block::with_min_timestamp(parent_timestamp)`: the timestamp, `mined_at`, `coinbase_txid` and the hash are refreshed when the clock is behind; all three builders call it. `getblocktemplate` returns `previous_timestamp` (ms) and the miner uses it. | `a_block_built_on_a_parent_stamped_ahead_of_our_clock_is_still_valid`, `the_timestamp_floor_leaves_a_later_timestamp_alone` |
| D-2 | Low | Hardening, no consensus change | `rule_header_nbits_path` (`chain/src/validation.rs`) | At a boundary a header was accepted when its target lay in `[0.1875x, 4.0625x]` of the parent's, wider than the exact clamp of the block rule (`0.25x .. 4x`). | A header chain could use a target up to 1.6 % easier (or 25 % harder) than any valid block, so such a branch was refused only later, at the block. No valid block was ever refused or accepted wrongly. | The range is now exactly that of `compute_retarget` (`retarget_bounds`): its hardest and easiest result. Every valid block lies inside it because the rule is monotone in the measured time. | `a_header_after_a_boundary_may_use_the_whole_clamp_range_and_nothing_else` (`0x1d040000` and `0x1d003333` were accepted before, are refused now) |
| I-1 | Info | Rounding | `compute_retarget` | The fixed point ratio is floored (`/256`), so the change is quantised: at most 1/256 = 0.39 % toward "harder" per window. | None that matters; the same rule on every node. | None (changing it is a consensus change). | covered by the exact ratio tests |
| I-2 | Info | Design property | whole retarget | Height-based window; the difficulty cannot fall without blocks; at most 4x per window (section 3). | A large permanent loss of hashrate gives a slow chain for days to weeks. | None in the running rules. Options: `docs/EDA_PROPOSAL.md`. | `a_long_slow_stretch_eases_by_exactly_4x_per_window_and_never_more` |
| I-3 | Info | Operational | `rule_block_timestamp_monotonic` | Depends on the local clock (E050). | A node with a wrong clock disagrees with the network about future blocks. | Keep the clocks of nodes and miners synchronised. | `a_timestamp_far_in_the_future_is_refused_and_a_near_one_is_accepted` |

Checked and found correct: the window boundaries and the 2,400-interval span, the use of the
median time past, the clamp at both ends, the proof-of-work limit, saturating arithmetic for
extreme timestamps (`u128::MAX`, zero, going backwards), `scale_target` and `target_to_nbits`
(including the sign bit), the branch view for a fork before, inside and at a boundary, the
recomputation after a restart or reorg, and that the genesis block and every historical hash are
untouched (nothing in `consensus/src/genesis.rs` or `consensus/src/spec.rs` changed).

## 5b. A rule that answers the slow recovery (not active)

`docs/ASERT_DIFFICULTY.md` describes a per-block rule that is implemented and inactive; the model puts the recovery
from an 80 % loss at about 4 hours instead of about 50.

## 6. Compatibility

* D-1 changes only the block a miner builds. The validation rules are unchanged, so old and new
  nodes accept the same blocks; an old miner keeps working and a new miner on an old node works
  because a missing `previous_timestamp` in the template means "no floor".
* D-2 can only refuse a header that no valid block can follow. It is a stricter pre-check of an
  existing rule, not a new rule, so no valid chain is refused and no activation height is needed.
