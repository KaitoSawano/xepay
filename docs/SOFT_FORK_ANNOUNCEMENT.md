# Soft fork announcement (template and checklist)

Use this page to announce a change of a **rule parameter**. A rule change never changes the genesis hash, so no
new network, no new wallet and no resync from zero are needed. A change of a **fatal (genesis) parameter** is not
a soft fork: it is a new network and is out of scope here (see `docs/GENESIS_AND_RULES.md`).

## What can be changed with a soft fork

`MAX_TX_PER_BLOCK`, `COINBASE_MATURITY`, `MAX_NOTE_LEN`, `MAX_MESSAGE_LEN`, `MIN_MESSAGE_AMOUNT`,
`MAX_INPUTS_PER_TX`, `MAX_OUTPUTS_PER_TX`, `BLOCK_VERSION`, `MINER_CONFIRMATION_WINDOW`, `SUBSIDY_HALVING_INTERVAL`,
`MAX_UNCLES_PER_BLOCK`, `MAX_UNCLE_DEPTH`, `DIFFICULTY_ADJUST_INTERVAL`, `POW_TARGET_SPACING_SECS`, `MAX_FUTURE_BLOCK_TIME_SECS` and the soft fork deployments.
`UNCLE_REWARD_DIVISOR` is NOT on this list: it shapes the emission and is a genesis parameter.

## Announcement template

> **XEPAY CHAIN soft fork: `<parameter>` changes from `<old>` to `<new>`**
>
> * **What:** `<one sentence>`.
> * **Why:** `<reason>`.
> * **When:** from block `<activation_height>` (about `<date>`, 15 second blocks).
> * **Release:** `xepay vX.Y.Z`, checksums `<link>`.
> * **Genesis:** unchanged. Your wallet, your data directory and your address stay valid.
> * **Who must act:**
>   * Node operators and exchanges: install the release BEFORE block `<activation_height>`.
>   * Miners and pools: install the release BEFORE block `<activation_height>`. Blocks that break the new rule are
>     rejected by upgraded nodes.
>   * Wallet users: nothing to do.
> * **If you do not upgrade:** your node keeps the same genesis but validates by the old rule. After the activation
>   height it rejects the first block that follows the new rule and stays behind the network. Install the release and
>   restart; it follows the majority again without a new genesis.

## Checklist

1. Publish the proposal, wait for feedback.
2. Add a `RuleEra` with the new `RuleSet` to the schedule of the network in `consensus/src/rules.rs`. Never edit the
   base constants. Pick an activation height at least several weeks ahead.
3. Run the tests. `genesis_immutability_test` proves that the genesis hash and the consensus fingerprint did not move.
4. Release with notes and checksums; announce with the template above.
5. Watch the share of upgraded nodes and miners until the activation height.
6. After the activation, add a checkpoint at a deep block.
7. Testnet and regtest need no new genesis; use them to rehearse the activation first.

## Reminders

* Make the rule stricter whenever possible: blocks of upgraded miners stay valid for old nodes.
* A looser rule needs every node to upgrade before the height.
* Changing a rule without an activation height splits the node from the majority at the first block that differs.
* The handshake announces the rules in force at the sender's height (`docs/P2P_NETWORK.md`). Before the activation
  height an upgraded and a non-upgraded node still connect. From the activation height on, an upgraded node refuses a
  peer that announces the old rules, so a node that did not upgrade loses its upgraded peers (also when the new rule was
  stricter and it could have followed). Older releases that send no marker are accepted.
* `SUBSIDY_HALVING_INTERVAL` moves the era counter: use it only for changes that do not let the reward grow.
  `MAX_SUPPLY` (a genesis parameter) stays the hard cap.
