// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Consensus validation rule constants for XEPAY.
//!
//! Everything in this module is a RULE parameter. Rule parameters never
//! influence the genesis hash (see `consensus::genesis` for the parameters
//! that do): they change through activation heights (`RuleEra`) only.
//! The rule parameters are: `MAX_TX_PER_BLOCK`, `COINBASE_MATURITY`,
//! `MAX_NOTE_LEN`, `MAX_MESSAGE_LEN`, `MIN_MESSAGE_AMOUNT`, `MAX_INPUTS_PER_TX`,
//! `MAX_OUTPUTS_PER_TX`, `BLOCK_VERSION`, `ZERO_HASH`, `MINER_CONFIRMATION_WINDOW`,
//! `MAX_UNCLES_PER_BLOCK`, `MAX_UNCLE_DEPTH`, `DIFFICULTY_ADJUST_INTERVAL`,
//! `POW_TARGET_SPACING_SECS`, `MAX_FUTURE_BLOCK_TIME_SECS`,
//! the soft fork deployments, and `SUBSIDY_HALVING_INTERVAL`.

// The number of blocks a coinbase reward must mature before it can be spent.
pub const COINBASE_MATURITY: u64 = 100;

// The maximum number of transactions allowed in a single block.
pub const MAX_TX_PER_BLOCK: usize = 1_000;

/// Hard ceiling on the transactions of one block that the wire decoder will
/// even start to read (see `p2p::message`). It is NOT a consensus rule: the
/// rule is `max_tx_per_block_at`, which stays far below it. A schedule that
/// asked for more than the ceiling is refused by `validate_schedule_in`, so
/// the decoder can never refuse a block the rules would accept.
pub const MAX_TX_PER_BLOCK_CEILING: usize = 100_000;

// The maximum number of inputs per transaction (unused in the account-based model).
pub const MAX_INPUTS_PER_TX: usize = 1_000;

// The maximum number of outputs per transaction (unused in the account-based model).
pub const MAX_OUTPUTS_PER_TX: usize = 1_000;

// The maximum length of a transaction note, in bytes.
// Increased from 256 to 4096 to accommodate smart contract call data.
pub const MAX_NOTE_LEN: usize = 4096;

// The zero hash used as the `previous_hash` of the genesis block. (The genesis
// block itself uses the frozen literal `genesis::GENESIS_PREVIOUS_HASH`, so a
// change of this rule value can never touch it.)
pub const ZERO_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

// The block version supported by the current consensus rules.
pub const BLOCK_VERSION: u32 = 1;

// ----------------------------------------------------------------------
// Messaging constants
// ----------------------------------------------------------------------

/// Prefix that marks a transaction note as an on-chain message.
pub const MESSAGE_PREFIX: &str = "[MSG]";

/// Maximum length of the actual message body (after prefix), in bytes.
pub const MAX_MESSAGE_LEN: usize = 512;

/// Minimum self-send amount required for a message transaction.
/// This amount is returned to the sender, but forces the sender to
/// pay a real fee for the on-chain space.
pub const MIN_MESSAGE_AMOUNT: u64 = 1;

// Uncle blocks. A block that lost the race for a height (a stale block) can be
// included by a later block of the main chain, and its miner is paid
// `subsidy / UNCLE_REWARD_DIVISOR` (a genesis parameter) out of the including
// block's subsidy. Rule parameters: the most uncles one block may carry and how
// far back an uncle may lie.
pub const MAX_UNCLES_PER_BLOCK: usize = 2;
pub const MAX_UNCLE_DEPTH: u64 = 6;

// Helper function to return the BASE maximum number of transactions per block.
// Height-aware code must use `max_tx_per_block_at`.
pub fn max_tx_per_block() -> usize {
    MAX_TX_PER_BLOCK // Return the constant value.
}

// ----------------------------------------------------------------------
// Rule schedule: how rule parameters change WITHOUT touching the genesis block
// ----------------------------------------------------------------------
//
// The constants above are the BASE rules: they apply from block 1 and must
// never be edited after launch. A change of a rule parameter is made by adding
// a `RuleEra` to the schedule of the network. The era is valid from its
// `activation_height` on, so older blocks keep being validated with the rules
// they were created under, and the genesis block is never involved.
//
// Process: announce the change, publish a release that contains the new era
// with an activation height far enough in the future, wait until the network
// has upgraded, then the height is reached. Nodes that did not upgrade reject
// the first block that follows the new rules and stay on the old rules (they
// can only follow the majority again after installing the new release).

/// Rule parameters that can change over time (always through an era).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RuleSet {
    /// Maximum number of transactions in a block.
    pub max_tx_per_block: usize,
    /// Blocks a coinbase reward must mature before it can be spent.
    pub coinbase_maturity: u64,
    /// Maximum length of a transaction note in bytes.
    pub max_note_len: usize,
    /// Version of newly created blocks.
    pub block_version: u32,
    /// Maximum length of the body of an on-chain message, in bytes.
    pub max_message_len: usize,
    /// Exact amount of a message transaction (a self-send), in Aldian.
    pub min_message_amount: u64,
    /// Maximum number of inputs per transaction (unused in the account model).
    pub max_inputs_per_tx: usize,
    /// Maximum number of outputs per transaction (unused in the account model).
    pub max_outputs_per_tx: usize,
    /// Blocks in one soft fork signalling window.
    pub miner_confirmation_window: u64,
    /// Blocks per reward era. Era = height / interval. A schedule that changes
    /// this value moves the era counter, so it may only be used for changes
    /// that keep the reward from growing; `MAX_SUPPLY` (a genesis parameter)
    /// stays the hard cap either way.
    pub subsidy_halving_interval: u64,
    /// Maximum number of uncle blocks a block may include (0 switches uncles off).
    pub max_uncles_per_block: usize,
    /// Maximum distance in blocks between an uncle and the block that
    /// includes it (the uncle must be at most this many generations back).
    pub max_uncle_depth: u64,
    /// Blocks between two difficulty adjustments. The window of an adjustment
    /// is this many blocks and the target time of the window is this many
    /// block times. The interval of a window counts from the start of its
    /// segment (genesis, the Xephash activation, or the activation of a
    /// schedule entry), so a change never re-measures the past.
    pub retarget_interval: u64,
    /// Target block time in seconds. It sets the target time of a difficulty
    /// window (`retarget_interval * target_spacing_secs`). A change starts a new
    /// retarget segment at its activation height, so the past is never
    /// re-measured. A node that uses another value than the rest of the network
    /// rejects their blocks at the next adjustment and is cut off from the chain.
    pub target_spacing_secs: u64,
    /// How far a block timestamp may lie ahead of the local clock, in seconds.
    /// A large value lets a miner push timestamps (and so the difficulty
    /// measurement) forward; it is a rule so it can be tightened by schedule.
    pub max_future_block_time_secs: u64,
}

/// The base rules, valid from block 1 until the first era.
pub const BASE_RULES: RuleSet = RuleSet {
    max_tx_per_block: MAX_TX_PER_BLOCK,
    coinbase_maturity: COINBASE_MATURITY,
    max_note_len: MAX_NOTE_LEN,
    block_version: BLOCK_VERSION,
    max_message_len: MAX_MESSAGE_LEN,
    min_message_amount: MIN_MESSAGE_AMOUNT,
    max_inputs_per_tx: MAX_INPUTS_PER_TX,
    max_outputs_per_tx: MAX_OUTPUTS_PER_TX,
    miner_confirmation_window: crate::consensus::spec::MINER_CONFIRMATION_WINDOW,
    subsidy_halving_interval: crate::consensus::spec::SUBSIDY_HALVING_INTERVAL,
    max_uncles_per_block: MAX_UNCLES_PER_BLOCK,
    max_uncle_depth: MAX_UNCLE_DEPTH,
    retarget_interval: crate::consensus::spec::DIFFICULTY_ADJUST_INTERVAL,
    target_spacing_secs: crate::consensus::spec::POW_TARGET_SPACING_SECS,
    max_future_block_time_secs: crate::consensus::spec::MAX_FUTURE_BLOCK_TIME_SECS,
};

/// A rule change that takes effect at `activation_height`.
#[derive(Clone, Copy, Debug)]
pub struct RuleEra {
    /// First block that must follow `rules` (never 0: block 0 is the genesis).
    pub activation_height: u64,
    /// The complete rule set from that height on.
    pub rules: RuleSet,
}

/// Mainnet schedule (empty: the base rules apply).
pub const MAIN_RULE_SCHEDULE: &[RuleEra] = &[];
/// Testnet schedule.
pub const TEST_RULE_SCHEDULE: &[RuleEra] = &[];
/// Regtest schedule.
pub const REGTEST_RULE_SCHEDULE: &[RuleEra] = &[];

/// Schedule of `network`.
pub fn rule_schedule_for(network: crate::consensus::spec::Network) -> &'static [RuleEra] {
    use crate::consensus::spec::Network;
    match network {
        Network::Main => MAIN_RULE_SCHEDULE,
        Network::Test => TEST_RULE_SCHEDULE,
        Network::Regtest => REGTEST_RULE_SCHEDULE,
    }
}

/// Schedule of the running network.
pub fn rule_schedule() -> &'static [RuleEra] {
    rule_schedule_for(crate::consensus::spec::current_network())
}

/// Rule set that applies at `height` according to `schedule`.
pub fn rules_in(schedule: &[RuleEra], height: u64) -> RuleSet {
    let mut current = BASE_RULES; // before the first era
    for era in schedule {
        if era.activation_height <= height {
            current = era.rules; // the last era that has activated wins
        } else {
            break; // the schedule is sorted, later eras are not active yet
        }
    }
    current
}

/// Rule set that applies at `height` on the running network.
pub fn rules_at(height: u64) -> RuleSet {
    rules_in(rule_schedule(), height)
}

/// The newest rules (what a new transaction or block must follow now).
pub fn rules_latest() -> RuleSet {
    rules_at(u64::MAX)
}

/// The reward segment that contains `height`: `(start, interval)`. The first
/// segment starts at block 0 with the base era length; every schedule entry
/// that has activated starts a new segment with ITS era length. A reward era
/// never gets re-measured from block 0 when the era length changes, so a
/// soft fork cannot make past reductions disappear (which would raise the
/// reward and break the supply cap).
pub fn reward_segment_in(schedule: &[RuleEra], height: u64) -> (u64, u64) {
    let mut start: u64 = 0;
    let mut interval = BASE_RULES.subsidy_halving_interval;
    for era in schedule {
        if era.activation_height > height {
            break;
        }
        start = era.activation_height;
        interval = era.rules.subsidy_halving_interval;
    }
    (start, interval.max(1))
}

/// Number of reward reductions that have happened at `height` according to
/// `schedule` (the era number). Reductions fall on `start + k * interval` inside
/// a segment (k >= 1); a boundary between two segments is a reduction only when
/// the old segment ends exactly on one.
pub fn reward_reductions_in(schedule: &[RuleEra], height: u64) -> u64 {
    let mut steps: u64 = 0;
    let mut start: u64 = 0;
    let mut interval = BASE_RULES.subsidy_halving_interval.max(1);
    for era in schedule {
        if era.activation_height > height {
            break;
        }
        steps = steps.saturating_add(era.activation_height.saturating_sub(start) / interval);
        start = era.activation_height;
        interval = era.rules.subsidy_halving_interval.max(1);
    }
    steps.saturating_add(height.saturating_sub(start) / interval)
}

/// Reward reductions at `height` on the running network.
pub fn reward_reductions_at(height: u64) -> u64 {
    reward_reductions_in(rule_schedule(), height)
}

/// Maximum transactions per block at `height`.
pub fn max_tx_per_block_at(height: u64) -> usize {
    rules_at(height).max_tx_per_block
}

/// Coinbase maturity at `height`.
pub fn coinbase_maturity_at(height: u64) -> u64 {
    rules_at(height).coinbase_maturity
}

/// Maximum note length at `height`.
pub fn max_note_len_at(height: u64) -> usize {
    rules_at(height).max_note_len
}

/// Maximum note length of the newest rules.
pub fn max_note_len_latest() -> usize {
    rules_latest().max_note_len
}

/// Maximum message body length at `height`.
pub fn max_message_len_at(height: u64) -> usize {
    rules_at(height).max_message_len
}

/// Maximum message body length of the newest rules.
pub fn max_message_len_latest() -> usize {
    rules_latest().max_message_len
}

/// Exact message transaction amount at `height`.
pub fn min_message_amount_at(height: u64) -> u64 {
    rules_at(height).min_message_amount
}

/// Exact message transaction amount of the newest rules.
pub fn min_message_amount_latest() -> u64 {
    rules_latest().min_message_amount
}

/// Maximum inputs per transaction at `height`.
pub fn max_inputs_per_tx_at(height: u64) -> usize {
    rules_at(height).max_inputs_per_tx
}

/// Maximum outputs per transaction at `height`.
pub fn max_outputs_per_tx_at(height: u64) -> usize {
    rules_at(height).max_outputs_per_tx
}

/// Soft fork signalling window at `height`.
pub fn miner_confirmation_window_at(height: u64) -> u64 {
    rules_at(height).miner_confirmation_window
}

/// Blocks per reward era at `height`.
pub fn subsidy_halving_interval_at(height: u64) -> u64 {
    rules_at(height).subsidy_halving_interval
}

/// Maximum uncles a block at `height` may include.
pub fn max_uncles_per_block_at(height: u64) -> usize {
    if uncles_active(height) {
        rules_at(height).max_uncles_per_block
    } else {
        0
    }
}

/// Maximum uncle distance for a block at `height`.
pub fn max_uncle_depth_at(height: u64) -> u64 {
    rules_at(height).max_uncle_depth
}

/// Uncles are carried in the header-hash layout (the `uncles_hash`), so they
/// are available from the state root activation height on, never at genesis.
pub fn uncles_active(height: u64) -> bool {
    height != 0 && state_root_active(height)
}

/// Version a block at `height` must carry. The genesis block has its own frozen
/// version (`genesis::GENESIS_BLOCK_VERSION`).
pub fn block_version_at(height: u64) -> u32 {
    if height == 0 {
        crate::consensus::genesis::GENESIS_BLOCK_VERSION
    } else {
        rules_at(height).block_version
    }
}

/// Check a schedule: activation heights above 0 and strictly increasing,
/// every rule value usable.
pub fn validate_schedule_in(schedule: &[RuleEra]) -> Result<(), String> {
    let mut previous: Option<u64> = None;
    for era in schedule {
        if era.activation_height == 0 {
            return Err("a rule era cannot activate at height 0 (the genesis block)".to_string());
        }
        if let Some(p) = previous {
            if era.activation_height <= p {
                return Err(format!(
                    "rule era at {} is not above the previous era at {}",
                    era.activation_height, p
                ));
            }
        }
        let r = era.rules;
        // A zero era length would divide by zero in the reward formula.
        if r.max_tx_per_block == 0
            || r.max_tx_per_block > MAX_TX_PER_BLOCK_CEILING
            || r.max_note_len == 0
            || r.block_version == 0
            || r.max_message_len == 0
            || r.min_message_amount == 0
            || r.miner_confirmation_window == 0
            || r.subsidy_halving_interval == 0
            || (r.max_uncles_per_block > 0 && r.max_uncle_depth == 0)
            // Every uncle takes 1/divisor of the subsidy out of the block's reward:
            // more uncles than the divisor would take more than the subsidy.
            || r.max_uncles_per_block as u64 > crate::consensus::spec::UNCLE_REWARD_DIVISOR
            || r.retarget_interval == 0
            || r.target_spacing_secs == 0
            || r.max_future_block_time_secs == 0
        {
            return Err(format!(
                "rule era at {} has an unusable value",
                era.activation_height
            ));
        }
        previous = Some(era.activation_height);
    }
    Ok(())
}

/// Check the schedules of all networks (called at node start).
pub fn validate_schedule() -> Result<(), String> {
    validate_schedule_in(MAIN_RULE_SCHEDULE)?;
    validate_schedule_in(TEST_RULE_SCHEDULE)?;
    validate_schedule_in(REGTEST_RULE_SCHEDULE)
}

/// Text form of the base rules and of `schedule` (informational fingerprint
/// only; it never enters the genesis block).
pub fn schedule_fingerprint_in(schedule: &[RuleEra]) -> String {
    let text = |r: &RuleSet| {
        format!(
            "{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}",
            r.max_tx_per_block,
            r.coinbase_maturity,
            r.max_note_len,
            r.block_version,
            r.max_message_len,
            r.min_message_amount,
            r.max_inputs_per_tx,
            r.max_outputs_per_tx,
            r.miner_confirmation_window,
            r.subsidy_halving_interval,
            r.max_uncles_per_block,
            r.max_uncle_depth,
            r.retarget_interval,
            r.target_spacing_secs,
            r.max_future_block_time_secs
        )
    };
    let mut parts: Vec<String> = vec![format!("base:{}", text(&BASE_RULES))];
    for era in schedule {
        parts.push(format!("{}:{}", era.activation_height, text(&era.rules)));
    }
    parts.join(",")
}

/// Text form of the base rules and the schedule of `network`.
pub fn schedule_fingerprint_for(network: crate::consensus::spec::Network) -> String {
    schedule_fingerprint_in(rule_schedule_for(network))
}

// ----------------------------------------------------------------------
// State root (Merkle-trie) activation
// ----------------------------------------------------------------------

/// Height from which block headers commit to the post-block state root.
/// Blocks below this height keep the legacy hash layout, so the existing
/// chain and the genesis hashes stay valid.
///
/// [IMPORTANT] The mainnet value MUST be set above the current tip plus a
/// safety margin before release, and every node must upgrade before it.
pub const STATE_ROOT_ACTIVATION_MAIN: u64 = 50_000;
pub const STATE_ROOT_ACTIVATION_TEST: u64 = 1;
pub const STATE_ROOT_ACTIVATION_REGTEST: u64 = 1;

pub fn state_root_activation_height() -> u64 {
    use crate::consensus::spec::{self, Network};
    // Never 0: an activation must not change how the genesis block is hashed.
    match spec::current_network() {
        Network::Main => STATE_ROOT_ACTIVATION_MAIN,
        Network::Test => STATE_ROOT_ACTIVATION_TEST,
        Network::Regtest => STATE_ROOT_ACTIVATION_REGTEST,
    }
    .max(1)
}

/// True when a block at `height` must carry a valid `state_root`.
pub fn state_root_active(height: u64) -> bool {
    height >= state_root_activation_height()
}

/// True when the header of a block at `height` also carries (and hashes) the
/// transaction root and the receipt root. The genesis block always carries all
/// three roots; other blocks from the state root activation height on.
pub fn header_roots_active(height: u64) -> bool {
    height == 0 || state_root_active(height)
}

/// Always false: with Ed25519 auto key-rotation every transaction carries its
/// own (32 byte) public key, because the key changes after each transaction and
/// can therefore not be looked up in a registry. The registry code paths stay
/// in place but are never taken.
pub fn pubkey_registry_active(_height: u64) -> bool {
    false
}

// ----------------------------------------------------------------------
// Xephash (memory-hard proof of work) activation
// ----------------------------------------------------------------------

/// First height whose proof of work is Xephash instead of the plain header
/// hash. [IMPORTANT] Set the mainnet value above the current tip plus a
/// safety margin before release; every node must upgrade before it.
pub const XEPHASH_ACTIVATION_MAIN: u64 = 60_000;
pub const XEPHASH_ACTIVATION_TEST: u64 = 100;
pub const XEPHASH_ACTIVATION_REGTEST: u64 = 100;

/// Activation height of the current network. It is never below the state
/// root activation, because the seal hash needs the header-only layout.
pub fn xephash_activation_height() -> u64 {
    use crate::consensus::spec::{self, Network};
    let own = match spec::current_network() {
        Network::Main => XEPHASH_ACTIVATION_MAIN,
        Network::Test => XEPHASH_ACTIVATION_TEST,
        Network::Regtest => XEPHASH_ACTIVATION_REGTEST,
    };
    own.max(state_root_activation_height()).max(1)
}

/// True when a block at `height` must satisfy Xephash.
pub fn xephash_active(height: u64) -> bool {
    height >= xephash_activation_height()
}

/// Difficulty of the first Xephash block. The memory-hard function has a
/// different hash rate than the old hash, so the difficulty restarts here
/// (then retargets normally). [TUNE] before release for the expected hashrate.
pub fn xephash_start_nbits() -> u32 {
    crate::consensus::spec::current_network().genesis_nbits()
}

/// True when the difficulty is recomputed right AFTER the block at `height`
/// is connected (so block `height + 1` may carry a new `nbits`).
/// Before the Xephash activation the legacy schedule applies; from it, the
/// difficulty restarts and is retargeted every `RETARGET_INTERVAL_BLOCKS`.
pub fn retarget_after(height: u64) -> bool {
    use crate::consensus::spec::{self, Network};
    if spec::current_network() == Network::Regtest || height == 0 {
        return false; // regtest never retargets
    }
    retarget_after_in(rule_schedule(), xephash_activation_height(), height)
}

/// The retarget segment that contains `height`: `(start, interval)`. A segment
/// starts at block 0, at the Xephash activation (the difficulty restarts there)
/// or at the activation of a schedule entry, whichever of these is the latest
/// one at or below `height`; its interval is the `retarget_interval` of the
/// rules in force there. Adjustments fall on `start + k * interval` (k >= 1).
pub fn retarget_segment_in(
    schedule: &[RuleEra],
    xephash_activation: u64,
    height: u64,
) -> (u64, u64) {
    let mut start: u64 = if height >= xephash_activation {
        xephash_activation
    } else {
        0
    };
    let mut interval = BASE_RULES.retarget_interval;
    for era in schedule {
        if era.activation_height > height {
            break;
        }
        // An entry that activated before the segment anchor (for example before
        // the Xephash restart) only sets the interval, it cannot move the start back.
        interval = era.rules.retarget_interval;
        if era.activation_height > start {
            start = era.activation_height;
        }
    }
    (start, interval.max(1))
}

/// `retarget_after` for an explicit schedule and Xephash activation height.
pub fn retarget_after_in(schedule: &[RuleEra], xephash_activation: u64, height: u64) -> bool {
    let (start, interval) = retarget_segment_in(schedule, xephash_activation, height);
    height > start && (height - start) % interval == 0
}

/// Largest allowed timestamp lead over the local clock (seconds) at `height`.
pub fn max_future_block_time_at(height: u64) -> u64 {
    rules_in(rule_schedule(), height).max_future_block_time_secs
}

/// Target block time in seconds in force at `height`.
pub fn target_spacing_in(schedule: &[RuleEra], height: u64) -> u64 {
    rules_in(schedule, height).target_spacing_secs
}

/// Target block time in seconds in force at `height` on the running network.
pub fn target_spacing_at(height: u64) -> u64 {
    target_spacing_in(rule_schedule(), height)
}

/// Blocks per difficulty adjustment in force at `height` (what `getblockchaininfo` shows).
pub fn retarget_interval_at(height: u64) -> u64 {
    retarget_segment_in(rule_schedule(), xephash_activation_height(), height).1
}

/// True when block `height + 1` may legitimately have a different `nbits`
/// than block `height` (a retarget, or the Xephash difficulty restart).
pub fn nbits_may_change_after(height: u64) -> bool {
    use crate::consensus::spec::{self, Network};
    retarget_after(height)
        || (spec::current_network() != Network::Regtest
            && height.saturating_add(1) == xephash_activation_height())
}

/// Number of blocks for which undo data is kept in the state database.
pub const UNDO_RETENTION: u64 = 1_000;
