# Genesis, Rules and Upgrades

![Genesis parameters and rule parameters](images/xepay-rule-changes.png)

The chain is a sequence of blocks, each pointing to the previous one, and the foundation is
block 0. The foundation must never move. XEPAY CHAIN therefore separates two kinds of parameters:
**fatal (genesis) parameters** and **rule parameters**.

| | Fatal (genesis) parameters | Rule parameters |
|---|---|---|
| Effect of a change | different genesis hash: a different network (hard fork), nodes isolate each other for ever | same genesis hash, other validation: the node isolates itself until it runs the majority rules |
| Enters the genesis hash | **yes** | **never** |
| How to change | never after launch (a new genesis = a new network) | soft fork: a `RuleEra` with an activation height |
| Where | `consensus/src/genesis.rs`, `spec.rs`, `pow.rs`, `ed25519/mod.rs`, `transaction.rs` | `consensus/src/rules.rs` (base values of the two reward rules stay in `spec.rs`) |

## 1. Fatal (genesis) parameters

They define block 0 and are the ONLY inputs of the genesis hash. All of them are committed in
`GenesisParams::commitment()` (stored in the genesis header as `coinbase_txid`) or hashed directly in
`Block::calculate_hash()` for block 0, and all of them are read by `consensus_fingerprint_for()`:

| Group | Parameters |
|---|---|
| Header | genesis timestamp, `nbits`, nonce (hashed directly, pinned in `genesis.rs`) |
| Header roots | merkle root, state root, transaction root, receipt root (fields of `Block`, hashed in block 0) |
| Genesis content | `GENESIS_MESSAGE`, `GENESIS_SECRET`, `GENESIS_OUTPUT_SCRIPT` |
| Identity | network name, `HASH_ALGO` |
| Signatures | `SIGNATURE_ALGO` ("Ed25519"), `PUBLIC_KEY_SIZE`, `SECRET_KEY_SIZE`, `SIGNATURE_SIZE` |
| Transaction key encoding | `TX_PUBKEY_FORMAT` plus two probe digests (see below) |
| Supply | `MAX_SUPPLY(_XEPC)`, `INITIAL_REWARD(_XEPC)`, `REWARD_REDUCTION_NUMERATOR/DENOMINATOR`, `UNCLE_REWARD_DIVISOR`, `DECIMALS`, `ALD_PER_XEPC` |
| Work | `POW_LIMIT` |
| Addresses | Bech32 prefix of the network (`BECH32_HRP_MAIN/TEST/REGTEST`) |

**Header roots.** `Block` has `state_root`, `transaction_root` and `receipt_root` next to `merkle_root`.
For block 0 all of them are derived from the genesis parameters (`GenesisParams::roots()`), pinned in
`genesis.rs`, hashed by `calculate_hash()` and checked by `validation::rule_genesis_fingerprint_for`.
For later blocks `transaction_root` and `receipt_root` are hashed from the state root activation height on
(`rules::header_roots_active`), exactly like `state_root`; before it they must be empty.

**Public key encoding.** The transaction public key enters the txid as raw bytes and the signing hash as
lowercase hex. The genesis transactions carry no key, so their txids could never notice a change of this
encoding. `transaction::format_probe` therefore hashes a fixed probe transaction (fixed key, signature and
fields) with the CURRENT encoding code; its txid and signing hash are part of the genesis commitment. Change
how the key is encoded or hashed and the probe changes, the commitment changes, the genesis hash changes.

**Signature logic.** Algorithm label and the three sizes are in the commitment and in
`consensus_fingerprint_for()`. Changing the signature logic means a different genesis hash: nodes that run it
are isolated.

## 2. Rule parameters

`MAX_TX_PER_BLOCK`, `COINBASE_MATURITY`, `MAX_NOTE_LEN`, `MAX_MESSAGE_LEN`, `MIN_MESSAGE_AMOUNT`,
`MAX_INPUTS_PER_TX`, `MAX_OUTPUTS_PER_TX`, `BLOCK_VERSION`, `ZERO_HASH`, `MINER_CONFIRMATION_WINDOW`, `MAX_UNCLES_PER_BLOCK`, `MAX_UNCLE_DEPTH`,
`DIFFICULTY_ADJUST_INTERVAL`, `POW_TARGET_SPACING_SECS`, `MAX_FUTURE_BLOCK_TIME_SECS`, the soft fork
deployments (`softfork_fingerprint`) and `SUBSIDY_HALVING_INTERVAL`.

They never enter the genesis hash, nor `consensus_fingerprint_for()`. They are covered by the separate
`rules_fingerprint_for()` (informational). Block version, previous hash, chainwork and the date string of block 0
are frozen genesis constants, so even a change of the rule `BLOCK_VERSION` cannot touch block 0.

Every rule parameter is a field of `rules::RuleSet`. The base values apply from block 1. A change is made with a
`rules::RuleEra { activation_height, rules }` in the schedule of the network (`MAIN_RULE_SCHEDULE`, ...); the era is
valid from that height, older blocks keep their rules, and an era can never activate at height 0. Feature
switches use an activation constant (`STATE_ROOT_ACTIVATION_*`, `XEPHASH_ACTIVATION_*`), never below height 1.
`validate_schedule_in` refuses unusable values, for example an era length of 0.

Where a call site has no height (transaction creation, mempool checks, RPC) it uses the `*_latest()` accessor,
like the note length always did. Reward and message amount in block processing use the exact height.

Reward note: `SUBSIDY_HALVING_INTERVAL` selects the era with `era = height / interval`. There is no limit on the number of eras: the integer reward reaches 0 by itself. A schedule
that changes the interval moves the era counter, so use it only for changes that do not let the reward grow.
`MAX_SUPPLY`, a fatal parameter, stays the hard cap (`rule_total_supply`).

A rule that is coded but waits for an activation height is `consensus/src/asert.rs` (ASERT difficulty, setting
`MAIN_ASERT`/`TEST_ASERT`, both `None`): it changes nothing until a release sets one (`docs/ASERT_DIFFICULTY.md`).

### How a rule is found for a height (formulas)

```text
rules_at(h)   = BASE_RULES                                  if no era of the schedule has activation_height <= h
              = era.rules of the LAST era with activation_height <= h       otherwise
                (the schedule is sorted by activation_height; every era holds a complete rule set)

reward_reductions(h):                                       # the number of reward steps up to height h
    steps = 0 ; start = 0 ; L = BASE interval (5,200,000)
    for each era with activation_height <= h:
        steps += floor( (era.activation_height - start) / L )          # the segment that ended at this era
        start  = era.activation_height ;  L = era.rules.subsidy_halving_interval
    steps += floor( (h - start) / L )
subsidy(h)    = 15 * 10^8 ALD, multiplied by 9/10 and rounded down, `reward_reductions(h)` times
```

With an empty schedule (today) this is `floor(h / 5,200,000)`. A new era length counts only from its own
activation height, so the reductions already made are never measured again; that is why a change of the
interval cannot move the past.

**Fingerprints.** `consensus_fingerprint_for(network)` hashes only the fatal parameters, so it never changes
in a soft fork; `rules_in_force_fingerprint_for(network, h)` also hashes the eras that are active at `h` (and the
two feature activation heights). The first one separates networks, the second one separates rule sets (see
`P2P_NETWORK.md`, handshake).

## 3. The hard rules

1. Change a fatal parameter (including the signature logic) -> the genesis hash changes -> hard fork, the
   nodes are isolated for ever.
2. Change a rule parameter WITHOUT an activation height -> the genesis hash stays, the validation differs ->
   the node is isolated until it follows the majority.
3. Change a rule parameter through a soft fork (activation height) -> old nodes must install the new release
   before the height.
4. Testnet and regtest do not need a new genesis when a rule parameter changes.
5. Checkpoints: if the genesis changes, old checkpoints point to hashes that do not exist (section 5).

## 4. How a rule change is rolled out

See `docs/SOFT_FORK_ANNOUNCEMENT.md` for the short announcement template. In steps:

1. **Proposal:** describe the change, the reason and the exact new value publicly.
2. **Implementation:** add a `RuleEra` (or an activation constant) with an activation height far in the future
   (weeks). Never edit the base constants.
3. **Release:** publish the release with notes and checksums. Ask exchanges, pools and node operators to upgrade.
4. **Monitoring:** watch the share of upgraded nodes (`getpeerinfo` user agent) and miners.
5. **Activation:** at the activation height the new rules apply. Nodes that did not upgrade reject the first block
   that follows the new rules and stay behind. Their operators install the new release and resync; they never
   need a new genesis.
6. **Soft fork rule of thumb:** make the rule stricter (smaller block, longer maturity): blocks of upgraded miners
   are still valid for old nodes. Looser rules need every node to upgrade.
7. **Checkpoints:** after the activation, add a checkpoint at a deep block so nobody can rewrite it.

## 5. Checkpoints and genesis

Checkpoints are hard-coded block hashes (`blockchain::checkpoint`). Block hashes depend on the genesis, so a
checkpoint table is only valid for the genesis it was created with. If a fatal parameter changes, every block hash
changes, and the old checkpoints point to hashes that do not exist:

* `checkpoint::verify` / `verify_in` return `false` for a wrong hash (never a panic);
* `validation::rule_block_checkpoint` (and `rule_block_checkpoint_in` for an explicit table) REJECT the block
  with error `E038`;
* `locked_height` and `reorg_allowed` are plain arithmetic: they accept every input, including `u64::MAX`;
* a stored chain that contradicts the table makes `verify_chain` return `Err`; the node then stops at start with
  a clear message (a controlled exit, not a panic);
* a node with a stale table and a new genesis simply never accepts the checkpointed block: it is isolated, not
  crashed. Malformed tables are refused at start (`checkpoint::self_check`).

## 6. Tools

* `xepay-genesis` mines the genesis of a network and prints the constants to pin (hash, merkle root, nonce and the
  derived roots). Only for a deliberate new network.
* `contrib/genesis_check.py` re-implements the genesis in Python, independently of the node code, and mines the
  current genesis: run `python3 contrib/genesis_check.py` and compare its output with `consensus/src/genesis.rs`.
* `getblockchaininfo` shows both `consensus_fingerprint` (fatal parameters) and `rules_fingerprint` (rules).

## 7. Tests that guard this

`tests/src/integration/genesis_immutability_test.rs`:

* the genesis constants (hash, merkle root, nonce, state, transaction and receipt root) reproduce without mining;
* changing each fatal parameter changes the commitment and the genesis hash (nonce, roots, key sizes, signature
  algorithm, key encoding probes, proof-of-work limit, Bech32 prefix, ...);
* `GenesisParams` has no rule field (compile-time destructuring); neither `genesis.rs`, the genesis builders of
  `block.rs` nor `consensus_fingerprint_for` name a rule parameter (source lint);
* a schedule that changes every rule parameter, one at a time and all together, changes only the rules
  fingerprint: the genesis commitment, the consensus fingerprint and the genesis hash do not move;
* the transaction public key changes the txid and the signing hash, and the probes equal the commitment values;
* the genesis validation checks the header roots; later blocks carry and hash the roots from the activation height;
* a modified genesis gives a different chain, and checkpoints of the old chain never crash: `verify` is `false`,
  `rule_block_checkpoint_in` rejects, `locked_height` / `reorg_allowed` never panic.

## 8. Current pinned values

Source: `consensus/src/genesis.rs`. All three networks share the message, the secret and the roots below; the
timestamp, the nonce and the hash differ per network.

| Item | Value |
|---|---|
| Message (`GENESIS_MESSAGE`) | `ID Today 01/Dec/2026 Aldianokto, Chaos in the Treasury, Order in the Code` |
| Secret (`GENESIS_SECRET`) | `Freedom Beyond Banks` |
| Merkle root | `a43c792c05d0a07a850db3a354206ca6be1e334372894dc85536ab8275399b55` |
| Transaction root | `7ab2ef8602d385b00412510deea12fe6f5bba0b877c513dc7c3b7ae715ff77db` |
| Receipt root | `b62d7b7cd100b75d066fa5f35339b344132d14fc68fc06f50205f0ffd44aa228` |
| State root | `9b23e71999d11b93327b23ba0bc419187b54462197f1be9407c9f17db1132f36` |

| Network | Timestamp (ms) | `nbits` | Nonce | Hash |
|---|---|---|---|---|
| Mainnet | 1796119200000 | `0x1e0ffff0` | 258602 | `00000edc753d3dbe1764cc0143ad36fcb4f3046cd24604083a6e23dded8ecf21` |
| Testnet | 1796122800000 | `0x1e0ffff0` | 2657851 | `0000026168bb01dfa54b79bb7c6c6757418d78c62d3cf6be590947220a64771a` |
| Regtest | 1796126400000 | `0x207fffff` | 2 | `606d7e49bcfa22e98e500ead599ab2f7bee547268def307e07a573f1db0f778a` |

The message, the secret and the roots changed together: the transaction root and the receipt root are hashed
from the transaction ids, which contain the message and the secret. A change of the message therefore means a
new nonce, a new hash and new roots on every network (a new network, see section 1).
