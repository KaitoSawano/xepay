# Reorganization depth limit (prepared, NOT active)

Code: `chain/src/blockchain.rs`, module `checkpoint` (`MAX_REORG_DEPTH_*`, `reorg_depth_ok_in`,
`validate_max_reorg_depth`, `reorg_allowed`). Tests: `tests/src/integration/reorg_depth_test.rs`.

## Why

The chain is chosen by total work. A miner who gets more work than the honest network for a while can
rewrite as much history as that work covers (a 51% attack), including blocks that exchanges and shops
have long accepted. Checkpoints protect only what is behind the last checkpoint, and the mainnet table
has none yet (`CHECKPOINTS.md`). A depth limit refuses any reorganization that would take more than a
fixed number of blocks off the tip, whatever its work. Old, established chains rely on checkpoints and
on the sheer cost of the work; a young chain with a small hashrate has neither, so a limit is the
cheaper defence.

## The rule as a formula

```text
depth(f, tip) = tip - f                                      # blocks taken off the active chain (f = fork point)
allowed(f, tip) = ( f >= locked(tip) )                        # checkpoints, see CHECKPOINTS.md
                  and ( D is None  or  depth(f, tip) <= D )   # the depth limit; D = None today
```

Example with `D = 2,400`: at tip 100,000 a branch forking at 97,600 (depth 2,400) may still win on work; one forking
at 97,599 (depth 2,401) is refused, however much work it has.
The limit does not look at the work of the branch: it refuses by depth alone.


## Today

`MAX_REORG_DEPTH_MAIN`, `_TEST` and `_REGTEST` are all `None`: **no limit, the running rule**. The code path
exists (`checkpoint::reorg_allowed` checks it next to the checkpoints, at both places that perform a
reorganization), so turning it on is a one-line change per network plus the steps below.

## What a limit means

With a limit `D`, a node refuses a branch whose fork point is more than `D` blocks below its own tip, even if
the branch has more work. This is a **rule change** and, unlike most, a divergent one: two nodes can hold
different tips and disagree about whether a branch is too deep. If the network is ever really split for more
than `D` blocks (a long outage of most miners, a consensus bug), the two halves will not rejoin by themselves;
an operator has to step in (restart from a snapshot, or a release that raises the limit). That is the price
of the protection, and the reason the limit is large.

Choosing `D`:

* never below `MIN_REORG_DEPTH_LIMIT` = 1,000 blocks (about 4 hours at 15 s). `validate_max_reorg_depth`
  refuses a smaller value, and `rules::validate_schedule` calls it, so a release cannot carry one;
* at least the confirmations that exchanges ask for, and larger than any honest fork seen in practice,
  including a slow period after a large hashrate drop (`DIFFICULTY_AUDIT.md`, `ASERT_DIFFICULTY.md`);
* recommended: one retarget window, 2,400 blocks (10 hours).

## To turn it on (all of it, in this order)

1. Choose `D` and write it to the network constants. This needs your approval (`AGENTS.md`, rule 4).
2. Describe it in `docs/SOFT_FORK_ANNOUNCEMENT.md` and `docs/CONSENSUS.md` and `docs/GENESIS_AND_RULES.md`.
3. Release it **before** it matters: all nodes must run it. Nodes without it keep following the heavier
   branch, so a node that is not upgraded can end up on the other side after an attack.
4. Add `getinfo`/`getchaintips` output for the limit and the depth of a refused branch, and an operator
   override (`-allowdeepreorg`) for the recovery case above.

Until step 1 nothing changes. The test `reorg_depth_test.rs` checks the arithmetic at every boundary and
that every network constant is `None`.
