# Emergency difficulty adjustment: evaluation (not implemented)

Status: PROPOSAL. Nothing in this document is in the running rules. No emergency rule is
active, none is coded and none will be activated without an explicit decision. The audit that
leads here is `docs/DIFFICULTY_AUDIT.md`.

## 1. The problem to solve

The retarget is by block height (2,400 blocks, at most 4x easier per window). If the hashrate falls
by a factor `f` far above 4 and stays low, the chain needs several long windows to recover
(10 % left: 5.2 days; 1 %: 55 days; see the table in the audit). This is a design property, not a
bug. The question is whether the risk justifies a consensus change.

## 2. Options

### A. Shorter or sliding height-based window

Retarget more often (for example every 240 or 600 blocks) or every block over a sliding window.

* Rules: the interval is already a scheduled rule (`RuleSet::retarget_interval`); a new value
  starts a new retarget segment at its activation height, so the past is not re-measured.
* Effect (`python3 scripts/src/difficulty_sim.py --interval 600 --interval 240`): the same four-fold
  easing per window, but each window is shorter. At 1 % hashrate left: 55 days (2,400), 13.8
  days (600), 5.5 days (240).
* Manipulation: a shorter window is noisier and lets a large miner move the difficulty faster in
  both directions; the median-time-past protection stays.
* Needs: only a rule-schedule entry. It is a hard fork (old nodes compute another `nbits`).
* Does not help when NO block is found, because a window must still end with a block.

### B. Time-based emergency rule

The target of a block grows when its parent is old: for example, for every 12 hours the timestamp of
the new block is later than the parent's, the target doubles (up to the proof-of-work limit).

* Rules: the `nbits` of a block would depend on ITS OWN timestamp, not only on its ancestors.
  `nbits_after_view` would need the candidate timestamp, `rule_block_nbits`, the header path and
  the side-branch path would change with it, and the template RPC must tell miners which `nbits`
  applies to which timestamp.
* Manipulation: the timestamp is chosen by the miner within `[parent, local clock + 600 s]`. A
  miner can only claim a gap that really passed, but a miner who withholds a block (selfish
  mining) can wait, then mine at the easier target. The easing must therefore start late
  (many block times) and be capped.
* Needs: new consensus rules, an activation height far enough ahead for every node and miner to
  upgrade, the unchanged genesis and history, and tests for every path that computes `nbits`.
* Hard fork risk: highest. Every node must agree on the clock tolerance and the exact formula.

### C. Deterministic alternative: bounded easing from the parent's timestamp

Keep the retarget by height, and add one more input that every node has: the timestamp of the
parent, compared with the median time past of the parent. A block whose parent is more than `K`
block times later than the median of its 11 predecessors gets a target eased by a fixed factor
(for example 2x per `K`, at most 4x in total), recomputed from the chain alone.

* Rules: like B but without the candidate's own timestamp, so the next `nbits` is known as soon as
  the parent is connected (a miner can prepare the template; `adjust_difficulty` stays O(1)).
* Manipulation: the parent's timestamp is already a consensus value, with the same limits as
  today; the bounded factor limits what withholding gains.
* Needs: new rule, activation height, tests as for B.

### The options as formulas (illustrations of the proposal; none of this is coded)

`W` = blocks per window, `T` = 15 s, `f` = share of the hashrate that is left, `E_k` = total easing after `k` windows.

```text
A   duration of window k+1 = W * T / (f * E_k)            # with a 4x clamp per window, as today
    time to recover        ~ proportional to W              # 2,400 -> 55.3 days,  600 -> 13.8 days,  240 -> 5.5 days  (f = 1 %)
B   target(block) = min( target(parent) * 2^floor( (block.timestamp - parent.timestamp) / 12 h ),  pow_limit )
                                                          # depends on the block's OWN timestamp
C   gap    = parent.timestamp - MTP(parent)               # MTP over 11 blocks, known when the parent is connected
    target(block) = min( target_by_window * 2^min( floor(gap / K), 2 ),  pow_limit )         # 2x per K, at most 4x in all
```

`K` and the factors are the "for example" numbers of the text above; nothing fixes them.

## 3. Comparison

| | A: shorter window | B: time-based | C: from the parent |
| --- | --- | --- | --- |
| Helps when no block is found | No | Yes, from the first block | Only from the block after the first one found |
| Candidate timestamp in `nbits` | No | Yes | No |
| Manipulation surface | small | larger (withholding) | small, bounded |
| Hard fork | yes, one parameter | yes, new formula | yes, new formula |
| Changes needed in the code | rule schedule only | many paths | few paths |
| Old and new nodes | split at activation | split at activation | split at activation |

## Update: option D (ASERT) is coded but not active

A per-block schedule rule (option D) is implemented in `consensus/src/asert.rs` with tests and a reference model,
and left inactive (no activation height). See `docs/ASERT_DIFFICULTY.md`. The rest of this document is unchanged.

## 4. What every option needs before it can be activated

1. A decision to change the consensus rules (a hard fork, since old nodes would refuse blocks with
   the new `nbits`).
2. An activation height far enough ahead, announced as for any rule change
   (`docs/SOFT_FORK_ANNOUNCEMENT.md`, `docs/GENESIS_AND_RULES.md`), with the rule in the schedule so
   blocks below it keep the old rule and history is never re-measured.
3. The same formula in every path that computes `nbits`: `nbits_after_view`, `rule_header_nbits_path`,
   `rule_block_nbits`, the side-branch check and `validate_chain`.
4. Deterministic tests for each path, for the activation height (the block before, at and after it),
   for a reorg across it and for a restart.
5. A rollout in which miners upgrade first (a new miner on old rules must keep working).

## 5. Recommendation

Do not activate anything now. The rule is correct as specified, and the risk it leaves is a
slow chain after a large, permanent loss of hashrate (days to weeks, see the table in the audit),
which a coordinated return of miners also answers. If a
rule is wanted, option C is the smallest change that also reacts to a long stop (the first block found after the stop is still mined at the old difficulty); option A is the
cheapest and is only a partial answer. Decide on the activation height and the numbers
together; nothing here fixes them.
