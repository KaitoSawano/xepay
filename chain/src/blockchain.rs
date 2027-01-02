// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

use std::collections::BTreeMap;

use crate::block::Block;
use crate::consensus::{self, genesis, pow as cpow, rules, spec};
use crate::pow;
use crate::storage::{Account, StateDB};
use crate::transaction::Transaction;
use crate::validation;

pub const LEGACY_PREFIX_MAIN: u8 = 0x4b; // HARD FORK: "X" prefix
pub const LEGACY_PREFIX_TEST: u8 = 0x6f;
pub const LEGACY_PREFIX_REGTEST: u8 = 0x6f;

pub const BECH32_HRP_MAIN: &str = "xepay";
pub const BECH32_HRP_TEST: &str = "xtes";
pub const BECH32_HRP_REGTEST: &str = "xreg";

pub fn legacy_prefix_byte() -> u8 {
    match spec::current_network() {
        spec::Network::Main => LEGACY_PREFIX_MAIN,
        spec::Network::Test => LEGACY_PREFIX_TEST,
        spec::Network::Regtest => LEGACY_PREFIX_REGTEST,
    }
}

pub fn bech32_hrp() -> &'static str {
    match spec::current_network() {
        spec::Network::Main => BECH32_HRP_MAIN,
        spec::Network::Test => BECH32_HRP_TEST,
        spec::Network::Regtest => BECH32_HRP_REGTEST,
    }
}

pub fn legacy_prefix_byte_for(network: spec::Network) -> u8 {
    match network {
        spec::Network::Main => LEGACY_PREFIX_MAIN,
        spec::Network::Test => LEGACY_PREFIX_TEST,
        spec::Network::Regtest => LEGACY_PREFIX_REGTEST,
    }
}

pub fn bech32_hrp_for(network: spec::Network) -> &'static str {
    match network {
        spec::Network::Main => BECH32_HRP_MAIN,
        spec::Network::Test => BECH32_HRP_TEST,
        spec::Network::Regtest => BECH32_HRP_REGTEST,
    }
}

#[derive(Debug, Clone, Copy)]
pub struct SoftForkDeployment {
    pub bit: u8,
    pub start_time: i64,
    pub timeout: i64,
    pub min_activation_height: u64,
    pub period: u32,
    pub threshold: u32,
}

pub const NEVER_ACTIVE: i64 = -2;
pub const ALWAYS_ACTIVE: i64 = -1;
pub const NO_TIMEOUT: i64 = i64::MAX;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoftForkState {
    Defined,
    Started,
    LockedIn,
    Active,
    Failed,
}

pub const SOFT_FORK_DEPLOYMENTS: &[(&str, SoftForkDeployment)] = &[(
    "disable_legacy_addresses",
    SoftForkDeployment {
        bit: 0,
        start_time: NEVER_ACTIVE,
        timeout: NO_TIMEOUT,
        min_activation_height: 0,
        period: 2016,
        threshold: 1916,
    },
)];

pub fn get_softfork_deployment(name: &str) -> Option<&'static SoftForkDeployment> {
    SOFT_FORK_DEPLOYMENTS
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, d)| d)
}

/// Block timestamp (milliseconds, `u128`) as whole seconds in an `i64`.
/// The conversion is checked: a value that does not fit saturates instead of
/// wrapping to a negative number. Timestamps of accepted blocks are bounded by
/// the future-time rule, so saturation can only be reached by input that is
/// refused anyway.
pub fn timestamp_secs(ms: u128) -> i64 {
    i64::try_from(ms / 1000).unwrap_or(i64::MAX)
}

pub fn median_time_past(chain: &Blockchain) -> i64 {
    let mut timestamps: Vec<i64> = chain
        .chain
        .iter()
        .rev()
        .take(11)
        .map(|b| timestamp_secs(b.timestamp))
        .collect();
    if timestamps.is_empty() {
        return 0;
    }
    timestamps.sort();
    timestamps[timestamps.len() / 2]
}

pub fn count_signals(chain: &Blockchain, bit: u8, period: u32) -> u32 {
    let start = chain.chain.len().saturating_sub(period as usize);
    let mut count = 0;
    for block in &chain.chain[start..] {
        if (block.nversion & (1u32 << bit)) != 0 {
            count += 1;
        }
    }
    count
}

pub fn get_softfork_state(name: &str, chain: &Blockchain) -> SoftForkState {
    let deployment = match get_softfork_deployment(name) {
        Some(d) => d,
        None => return SoftForkState::Defined,
    };

    let height = chain.height();
    let mtp = median_time_past(chain);

    if deployment.start_time == NEVER_ACTIVE {
        return SoftForkState::Defined;
    }

    if deployment.start_time == ALWAYS_ACTIVE {
        if height >= deployment.min_activation_height {
            return SoftForkState::Active;
        } else {
            return SoftForkState::LockedIn;
        }
    }

    if mtp < deployment.start_time {
        return SoftForkState::Defined;
    }

    if mtp >= deployment.timeout {
        return SoftForkState::Failed;
    }

    let signals = count_signals(chain, deployment.bit, deployment.period);

    if signals >= deployment.threshold {
        if height >= deployment.min_activation_height {
            return SoftForkState::Active;
        } else {
            return SoftForkState::LockedIn;
        }
    }

    SoftForkState::Started
}

pub fn is_softfork_active(name: &str, chain: &Blockchain) -> bool {
    get_softfork_state(name, chain) == SoftForkState::Active
}

pub const MAX_MEMPOOL_SIZE_BYTES: usize = 300 * 1024 * 1024;
pub const MIN_RELAY_FEE_PER_BYTE: u64 = 1;

/// Default wallet fee: 0.01 XEPC (1 XEPC = 100_000_000 ald). It is the
/// floor of the suggested fee; under congestion the suggestion rises above
/// it, like a classic fee market.
pub const DEFAULT_FEE_ALD: u64 = 1_000_000;
/// Typical size of a signed transfer (Ed25519 key + signature + next auth hash + fields).
pub const TYPICAL_TX_SIZE_BYTES: u64 = 300;
/// The mempool holds a backlog of up to 20 blocks worth of transactions.
/// Beyond that a new transaction has to outbid the cheapest one.
pub const MEMPOOL_MAX_TXS: usize = rules::MAX_TX_PER_BLOCK * 20;
pub const MEMPOOL_EXPIRY_SECS: u64 = 336 * 3600;
pub const RBF_MIN_FEE_BUMP_PERCENT: u64 = 10;
/// SECURITY FIX (mempool flooding): the most unconfirmed transactions one
/// sender may keep in the mempool at the same time. Without a cap a single
/// account could chain an unlimited number of transactions and fill the
/// mempool of every peer with them.
pub const MAX_PENDING_TXS_PER_SENDER: usize = 25;

/// Hard-coded checkpoints (height -> block hash), one list per network.
///
/// What they do:
/// * a block (or header) at a checkpoint height with a different hash is
///   rejected (`rule_block_checkpoint`, header validation);
/// * the chain can never be reorganized below the highest checkpoint that
///   is already part of the active chain (`reorg_allowed`);
/// * peers cannot feed a node a fake long history that conflicts with them.
///
/// How to add one: on a synced node run `xepay getcheckpoint` and paste the
/// printed line into the list of the right network. Use a block that is deep
/// enough (hundreds of blocks) that it can never be reorganized.
pub mod checkpoint {
    use crate::consensus::spec::{self, Network};

    /// One trusted (height, hash) pair.
    pub struct Checkpoint {
        pub height: u64,
        pub hash: &'static str,
    }

    /// Mainnet checkpoints (the genesis block is verified separately).
    pub const MAIN_CHECKPOINTS: &[Checkpoint] = &[];
    /// Testnet checkpoints.
    pub const TEST_CHECKPOINTS: &[Checkpoint] = &[];
    /// Regtest checkpoints (none: regtest chains are disposable).
    pub const REGTEST_CHECKPOINTS: &[Checkpoint] = &[];

    /// Checkpoints of the running network.
    pub fn list() -> &'static [Checkpoint] {
        match spec::current_network() {
            Network::Main => MAIN_CHECKPOINTS,
            Network::Test => TEST_CHECKPOINTS,
            Network::Regtest => REGTEST_CHECKPOINTS,
        }
    }

    /// Hash expected at `height`, if a checkpoint exists there.
    pub fn find(height: u64) -> Option<&'static str> {
        list().iter().find(|c| c.height == height).map(|c| c.hash)
    }

    /// True when a checkpoint exists at `height`.
    pub fn is_checkpoint(height: u64) -> bool {
        list().iter().any(|c| c.height == height)
    }

    /// Height of the highest checkpoint (0 when there is none).
    pub fn highest() -> u64 {
        list().iter().map(|c| c.height).max().unwrap_or(0)
    }

    /// False when a checkpoint at `height` in `list` expects a different hash.
    pub fn verify_in(list: &[Checkpoint], height: u64, hash: &str) -> bool {
        match list.iter().find(|c| c.height == height) {
            Some(c) => c.hash.eq_ignore_ascii_case(hash),
            None => true,
        }
    }

    /// False when a checkpoint of this network expects a different hash.
    pub fn verify(height: u64, hash: &str) -> bool {
        verify_in(list(), height, hash)
    }

    /// Highest checkpoint height in `list` at or below `tip_height`
    /// (0 when none): blocks up to there are final.
    pub fn locked_height_in(list: &[Checkpoint], tip_height: u64) -> u64 {
        list.iter()
            .map(|c| c.height)
            .filter(|h| *h <= tip_height)
            .max()
            .unwrap_or(0)
    }

    /// Same as `locked_height_in` for the checkpoints of this network.
    pub fn locked_height(tip_height: u64) -> u64 {
        locked_height_in(list(), tip_height)
    }

    /// A reorganization that keeps blocks up to `fork_point` (the common
    /// ancestor) is allowed only if it does not replace a checkpointed block.
    pub fn reorg_allowed_in(list: &[Checkpoint], fork_point: u64, tip_height: u64) -> bool {
        fork_point >= locked_height_in(list, tip_height)
    }

    /// Deepest reorganization (blocks taken off the tip) that a node accepts, per network.
    /// `None`: no limit, which is the running rule. NOT active: it is a rule change and needs an
    /// activation by release (`docs/REORG_DEPTH_LIMIT.md`); `validate_max_reorg_depth` guards the
    /// value.
    pub const MAX_REORG_DEPTH_MAIN: Option<u64> = None;
    pub const MAX_REORG_DEPTH_TEST: Option<u64> = None;
    pub const MAX_REORG_DEPTH_REGTEST: Option<u64> = None;

    /// The smallest limit that `validate_max_reorg_depth` accepts. A limit below it could split
    /// the network on an ordinary fork after a few hours of low hashrate.
    pub const MIN_REORG_DEPTH_LIMIT: u64 = 1_000;

    /// The reorganization depth limit of the running network.
    pub fn max_reorg_depth() -> Option<u64> {
        match spec::current_network() {
            Network::Main => MAX_REORG_DEPTH_MAIN,
            Network::Test => MAX_REORG_DEPTH_TEST,
            Network::Regtest => MAX_REORG_DEPTH_REGTEST,
        }
    }

    /// Is a reorganization from `fork_point` while the tip is at `tip_height` within `max`?
    pub fn reorg_depth_ok_in(max: Option<u64>, fork_point: u64, tip_height: u64) -> bool {
        match max {
            None => true,
            Some(limit) => tip_height.saturating_sub(fork_point) <= limit,
        }
    }

    /// Check one limit: `None`, or at least `MIN_REORG_DEPTH_LIMIT`.
    pub fn validate_max_reorg_depth(max: Option<u64>) -> Result<(), String> {
        match max {
            Some(d) if d < MIN_REORG_DEPTH_LIMIT => Err(format!(
                "the reorganization depth limit {} is below the minimum {}",
                d, MIN_REORG_DEPTH_LIMIT
            )),
            _ => Ok(()),
        }
    }

    /// Check the limits of the three networks (`rules::validate_schedule` calls it).
    pub fn validate_reorg_limits() -> Result<(), String> {
        validate_max_reorg_depth(MAX_REORG_DEPTH_MAIN)?;
        validate_max_reorg_depth(MAX_REORG_DEPTH_TEST)?;
        validate_max_reorg_depth(MAX_REORG_DEPTH_REGTEST)
    }

    /// Same as `reorg_allowed_in` for the checkpoints of this network, and within the depth limit
    /// of this network (none today).
    pub fn reorg_allowed(fork_point: u64, tip_height: u64) -> bool {
        reorg_allowed_in(list(), fork_point, tip_height)
            && reorg_depth_ok_in(max_reorg_depth(), fork_point, tip_height)
    }

    /// Hash of the genesis block of the running network (checkpoint 0).
    pub fn genesis_hash() -> &'static str {
        use crate::consensus::genesis;
        match spec::current_network() {
            Network::Main => genesis::EXPECTED_GENESIS_HASH,
            Network::Test => genesis::TESTNET_EXPECTED_GENESIS_HASH,
            Network::Regtest => genesis::REGTEST_EXPECTED_GENESIS_HASH,
        }
    }

    /// Reject a malformed table: heights must start above 0 and strictly
    /// increase, hashes must be 64 lowercase hex characters. A typo in a
    /// checkpoint would otherwise silently lock a node out of the real chain.
    pub fn validate_table(list: &[Checkpoint]) -> Result<(), String> {
        let mut previous: Option<u64> = None;
        for c in list {
            if c.height == 0 {
                return Err("checkpoint height 0 is the genesis block (implicit)".to_string());
            }
            if let Some(p) = previous {
                if c.height <= p {
                    return Err(format!(
                        "checkpoint {} is not above the previous one",
                        c.height
                    ));
                }
            }
            let ok = c.hash.len() == 64
                && c.hash
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
            if !ok {
                return Err(format!("checkpoint {} has a malformed hash", c.height));
            }
            previous = Some(c.height);
        }
        Ok(())
    }

    /// Check every shipped table. Called at node start.
    pub fn self_check() -> Result<(), String> {
        validate_table(MAIN_CHECKPOINTS)?;
        validate_table(TEST_CHECKPOINTS)?;
        validate_table(REGTEST_CHECKPOINTS)
    }

    /// Verify a loaded chain against the genesis hash and every checkpoint
    /// that is already inside it. A mismatch means the data directory was
    /// tampered with or belongs to a different fork.
    pub fn verify_chain(blocks: &[crate::block::Block]) -> Result<(), String> {
        verify_chain_in(list(), genesis_hash(), blocks)
    }

    /// Same as `verify_chain` with an explicit table and genesis hash. It never
    /// panics: a missing block (the chain is shorter than a checkpoint height)
    /// is not an error, a different hash is reported as `Err`.
    pub fn verify_chain_in(
        list: &[Checkpoint],
        genesis_hash: &str,
        blocks: &[crate::block::Block],
    ) -> Result<(), String> {
        if let Some(g) = blocks.first() {
            if !genesis_hash.eq_ignore_ascii_case(&g.hash) {
                return Err(format!(
                    "genesis block {} does not match the network genesis {}",
                    g.hash, genesis_hash
                ));
            }
        }
        for c in list {
            if let Some(b) = blocks.get(c.height as usize) {
                if b.index != c.height || !c.hash.eq_ignore_ascii_case(&b.hash) {
                    return Err(format!(
                        "block at height {} is {} but the checkpoint requires {}",
                        c.height, b.hash, c.hash
                    ));
                }
            }
        }
        Ok(())
    }
}

pub mod dns_seed {
    use crate::consensus::spec;

    pub const MAINNET_SEEDS: &[&str] = &["seed.xepay.io", "dnsseed.xepay.io"];
    pub const TESTNET_SEEDS: &[&str] = &["testnet-seed.xepay.io"];
    pub const REGTEST_SEEDS: &[&str] = &[];

    pub fn seeds_for_current_network() -> &'static [&'static str] {
        match spec::current_network() {
            spec::Network::Main => MAINNET_SEEDS,
            spec::Network::Test => TESTNET_SEEDS,
            spec::Network::Regtest => REGTEST_SEEDS,
        }
    }
}

pub mod network {
    use crate::consensus::spec;

    pub const PRUNE_AFTER_HEIGHT: u64 = 100_000;
    pub const ASSUMED_BLOCKCHAIN_SIZE: u64 = 496;
    pub const ASSUMED_CHAIN_STATE_SIZE: u64 = 6;

    pub fn network_name() -> &'static str {
        spec::current_network().name()
    }

    pub fn default_port() -> u16 {
        spec::current_network().default_port()
    }

    pub fn network_magic_hex() -> String {
        spec::current_network().magic_hex()
    }
}

pub use consensus::consensus_fingerprint;
pub use consensus::consensus_fingerprint_for;
pub use consensus::genesis_coinbase_txid;
pub use consensus::genesis_coinbase_txid_for;
pub use genesis::genesis_message;
pub use genesis::genesis_output_script;
pub use genesis::genesis_secret;
pub use genesis::genesis_timestamp;
pub use spec::coin_name;
pub use spec::decimals;
pub use spec::difficulty_adjust_interval;
pub use spec::hash_algo;
pub use spec::initial_reward;
pub use spec::max_supply;
pub use spec::max_supply_xepc;
pub use spec::miner_confirmation_window;
pub use spec::pow_target_spacing_secs;
pub use spec::pow_target_timespan_secs;
pub use spec::protocol_version;
pub use spec::reward_reduction_denominator;
pub use spec::reward_reduction_numerator;
pub use spec::signature_algo;
pub use spec::subsidy_halving_interval;
pub use spec::symbol;
pub use spec::version;

pub use spec::ald_per_xepc;
pub use spec::ALD_PER_XEPC;
pub use spec::UNIT_NAME;
pub use spec::UNIT_SYMBOL;

pub fn max_tx_per_block() -> usize {
    rules::MAX_TX_PER_BLOCK
}

pub fn pow_limit() -> &'static str {
    cpow::pow_limit()
}

pub fn genesis_nbits() -> u32 {
    spec::current_network().genesis_nbits()
}

/// Why `Blockchain::prune_mempool_with_reasons` dropped a mempool entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PruneReason {
    /// The transaction is in the block that was just connected.
    AlreadyConfirmed,
    /// Its nonce is below the account nonce: it was mined in an earlier block,
    /// or another transaction with the same nonce was mined.
    NonceAlreadyUsed,
    /// A lower nonce of the sender is missing, so it can not be mined.
    NonceGap,
    /// The sender can not pay for it together with its earlier pending entries.
    InsufficientBalance,
    /// The nonce space of the sender is used up.
    NonceExhausted,
    /// An earlier entry of the same sender was dropped, so this one can not be
    /// mined either (it needs that entry first).
    FollowsDroppedTx,
    /// The key it presents is not the key the sender's account expects at this
    /// nonce (a block rotated the key to another one, so the pending chain of
    /// keys built on the old key can never be mined).
    AuthHashMismatch,
}

impl PruneReason {
    /// The word used in the log line `Removed txid=... reason=...`.
    pub fn as_str(self) -> &'static str {
        match self {
            PruneReason::AlreadyConfirmed => "already_confirmed",
            PruneReason::NonceAlreadyUsed => "nonce_already_used",
            PruneReason::NonceGap => "nonce_gap",
            PruneReason::InsufficientBalance => "insufficient_balance",
            PruneReason::NonceExhausted => "nonce_exhausted",
            PruneReason::FollowsDroppedTx => "follows_dropped_tx",
            PruneReason::AuthHashMismatch => "auth_hash_mismatch",
        }
    }
}

#[derive(Debug)]
pub struct Blockchain {
    pub chain: Vec<Block>,
    pub nbits: u32,
    pub mempool: Vec<Transaction>,
    pub balances: std::collections::HashMap<String, u64>,
    pub nonces: std::collections::HashMap<String, u64>,
    pub mempool_timestamps: std::collections::HashMap<String, u64>,
    /// Transactions that wait for an earlier nonce of the same sender (see `chain/src/txpool.rs`).
    /// Policy only: not part of consensus, not saved, not relayed.
    pub queued: Vec<crate::chain::txpool::QueuedTx>,
    /// Txids that left the queue for the mempool because a new block filled their nonce gap.
    /// The network layer announces them to peers (`take_promoted_for_relay`). Policy only.
    pub promoted_unannounced: Vec<String>,
    pub addresses: Vec<String>,
    pub state: StateDB,
    /// Set when the chain, the state database and the block index may no
    /// longer agree (a failed reorganization that could not be undone). A
    /// faulted chain refuses every block and transaction; the node stops and
    /// repairs itself from the block store and the reorganization journal
    /// at the next start.
    pub fault: Option<String>,
    /// Lookup table from block hash to height (see `ChainHashIndex`).
    pub hash_index: std::sync::Mutex<ChainHashIndex>,
    /// Running total of the subsidies of the chain (see `SupplyIndex`).
    pub supply_index: std::sync::Mutex<SupplyIndex>,
}

/// The sum of `subsidy` over the active chain, kept so that the supply check of one block does not
/// add up the whole chain again (it did, which made the sync of a chain of n blocks cost O(n^2)).
///
/// Like `ChainHashIndex` it is not updated by the writers of `Blockchain::chain` (reorganizations
/// and tests change that vector in many places); it remembers the length, the tip hash and the tip
/// subsidy it was built for. One block appended on top of that tip adds one subsidy; anything else
/// (a reorganization, a shorter chain, a different tip) adds the chain up again. The hash of a
/// block commits to its subsidy and to the hash of its parent, so the same length and tip hash is
/// the same chain. The total saturates exactly like `Blockchain::circulating_supply`.
///
/// `circulating_supply` stays the plain sum (the check of the whole chain, and the reference that
/// the tests compare this with); `circulating_supply_fast` is for the paths that run per block.
#[derive(Debug, Default)]
pub struct SupplyIndex {
    len: usize,
    tip: String,
    tip_subsidy: u64,
    sum: u64,
}

impl SupplyIndex {
    fn total(&mut self, chain: &[Block]) -> u64 {
        let last = match chain.last() {
            Some(b) => b,
            None => {
                *self = SupplyIndex::default();
                return 0;
            }
        };
        if self.len == chain.len() && self.tip == last.hash && self.tip_subsidy == last.subsidy {
            return self.sum;
        }
        let appended_one = self.len > 0
            && chain.len() == self.len.saturating_add(1)
            && chain
                .get(self.len - 1)
                .map(|b| b.hash == self.tip && b.subsidy == self.tip_subsidy)
                .unwrap_or(false);
        if appended_one {
            self.sum = self.sum.saturating_add(last.subsidy);
        } else {
            self.sum = chain
                .iter()
                .fold(0u64, |acc, b| acc.saturating_add(b.subsidy));
        }
        self.len = chain.len();
        self.tip = last.hash.clone();
        self.tip_subsidy = last.subsidy;
        self.sum
    }
}

/// A table from block hash to height, so that "do I have this block?" is one
/// lookup and not a scan of the whole chain. A peer can ask this question
/// thousands of times per message, and the scan used to run while the chain
/// lock was held.
///
/// `chain` is a public vector that reorganizations and tests change in many
/// places, so the table is not kept up to date by every writer. It is rebuilt
/// on demand: it remembers the chain length and the tip hash it was built for
/// and, when either differs, it is updated (one appended block) or rebuilt
/// (anything else). A positive answer is always checked against the chain
/// itself, so a stale entry can never return a wrong block.
#[derive(Debug, Default)]
pub struct ChainHashIndex {
    len: usize,
    tip: String,
    heights: std::collections::HashMap<String, usize>,
}

impl ChainHashIndex {
    fn refresh(&mut self, chain: &[Block]) {
        let tip = chain.last().map(|b| b.hash.as_str()).unwrap_or("");
        if self.len == chain.len() && self.tip == tip {
            return;
        }
        let appended_one = chain.len() == self.len.saturating_add(1)
            && self.len > 0
            && chain
                .get(self.len - 1)
                .map(|b| b.hash == self.tip)
                .unwrap_or(false);
        if appended_one {
            if let Some(b) = chain.last() {
                self.heights.insert(b.hash.clone(), chain.len() - 1);
            }
        } else {
            self.heights.clear();
            for (i, b) in chain.iter().enumerate() {
                self.heights.insert(b.hash.clone(), i);
            }
        }
        self.len = chain.len();
        self.tip = tip.to_string();
    }
}

impl Blockchain {
    /// The block with this hash, if it is on the active chain.
    pub fn block_by_hash(&self, hash: &str) -> Option<&Block> {
        let height = {
            // A poisoned lock only means another thread panicked while it
            // held the table; the table is rebuilt from the chain anyway.
            let mut index = self.hash_index.lock().unwrap_or_else(|e| e.into_inner());
            index.refresh(&self.chain);
            index.heights.get(hash).copied()
        }?;
        self.chain.get(height).filter(|b| b.hash == hash)
    }

    /// Is the block with this hash on the active chain?
    pub fn has_block_hash(&self, hash: &str) -> bool {
        self.block_by_hash(hash).is_some()
    }

    pub fn new() -> Self {
        let genesis = Block::genesis();

        let db_path = crate::datadir::state_db_path();
        let mut state = StateDB::open(&db_path).expect("failed to open state db");

        let genesis_acc = state.get_account("GENESIS").unwrap_or(None);
        if genesis_acc.is_none() {
            state
                .update_account(
                    "GENESIS",
                    &Account {
                        nonce: 0,
                        balance: genesis.reward,
                        immature_rewards: BTreeMap::new(),
                        code: Vec::new(),
                        storage: BTreeMap::new(),
                        auth_hash: Vec::new(),
                    },
                )
                .expect("failed to init genesis account");
        }

        Blockchain {
            chain: vec![genesis],
            nbits: spec::current_network().genesis_nbits(),
            mempool: Vec::new(),
            balances: std::collections::HashMap::new(),
            nonces: std::collections::HashMap::new(),
            mempool_timestamps: std::collections::HashMap::new(),
            queued: Vec::new(),
            promoted_unannounced: Vec::new(),
            addresses: vec!["GENESIS".to_string()],
            state,
            fault: None,
            hash_index: std::sync::Mutex::new(ChainHashIndex::default()),
            supply_index: std::sync::Mutex::new(SupplyIndex::default()),
        }
    }

    /// Why this chain is halted, if it is (see the `fault` field).
    pub fn fault(&self) -> Option<&str> {
        self.fault.as_deref()
    }

    /// Halt the chain: from now on blocks and transactions are refused. The
    /// first reason is kept.
    pub fn raise_fault(&mut self, reason: &str) {
        if self.fault.is_none() {
            self.fault = Some(reason.to_string());
        }
    }

    pub fn height(&self) -> u64 {
        self.chain.last().unwrap().index
    }

    pub fn height_from_state(state: &StateDB) -> u64 {
        match state.get_account("GENESIS") {
            Ok(Some(acc)) => acc.nonce,
            _ => 0,
        }
    }

    /// The same number as `circulating_supply`, without adding the whole chain up each time: one
    /// block on top of the last answer costs one addition (`SupplyIndex`). For the checks that run
    /// for every block; `circulating_supply` stays the plain sum.
    pub fn circulating_supply_fast(&self) -> u64 {
        // A poisoned lock only means that another thread panicked while it held the total; the
        // total is rebuilt from the chain whenever it does not match it.
        let mut index = self.supply_index.lock().unwrap_or_else(|e| e.into_inner());
        index.total(&self.chain)
    }

    /// Total coins created so far. Only the subsidy is new money; the fees inside
    /// `reward` are moved from the senders to the miner and were already counted.
    pub fn circulating_supply(&self) -> u64 {
        // Sum the subsidy (not `reward`, which also contains the fees) of every block.
        // The saturation is deliberate and safe: the sum can only reach the
        // limit of u64 if the subsidies were wrong, and then the result is far
        // above MAX_SUPPLY, so every supply check rejects instead of seeing a
        // value that is too small. (The real total is below 7.8e16 ALD.)
        self.chain
            .iter()
            .fold(0u64, |acc, b| acc.saturating_add(b.subsidy))
    }

    pub fn calculate_reward(height: u64) -> u64 {
        // The era length is a RULE parameter: it comes from the rule set that is
        // active at `height`, never from the genesis block. The era stays a u64
        // (no narrowing), so a far-future height can never look like era 0.
        // There is no era limit: the reward reaches 0 by itself (see below).
        // The era counts reductions segment by segment, so changing the era
        // length later never re-measures the past.
        let era = crate::consensus::rules::reward_reductions_at(height);

        let mut reward = spec::INITIAL_REWARD;

        for _ in 0..era {
            reward = match reward.checked_mul(spec::REWARD_REDUCTION_NUMERATOR) {
                Some(v) => v / spec::REWARD_REDUCTION_DENOMINATOR,
                None => return 0,
            };
            if reward == 0 {
                return 0;
            }
        }

        reward
    }

    /// Number of reward reductions after which the subsidy is 0 (the same
    /// arithmetic as `calculate_reward`). `u64::MAX` when it never gets there.
    pub fn reductions_until_no_reward() -> u64 {
        // A reduction factor of 1 or more would never reach 0; the cap keeps
        // the loop finite for any constants.
        const CAP: u64 = 100_000;
        let mut reward = spec::INITIAL_REWARD;
        let mut reductions: u64 = 0;
        while reward != 0 && reductions < CAP {
            reward = match reward.checked_mul(spec::REWARD_REDUCTION_NUMERATOR) {
                Some(v) => v / spec::REWARD_REDUCTION_DENOMINATOR,
                None => 0,
            };
            reductions += 1;
        }
        if reward == 0 {
            reductions
        } else {
            u64::MAX
        }
    }

    /// The first height whose block pays no subsidy, according to `schedule`:
    /// the first height with `reductions_until_no_reward()` reductions behind
    /// it. Era lengths come from the rule schedule segment by segment (the same
    /// arithmetic as `rules::reward_reductions_in`), so a schedule that changes
    /// the era length is followed. `None` when no height reaches it.
    pub fn first_height_without_reward_in(
        schedule: &[crate::consensus::rules::RuleEra],
    ) -> Option<u64> {
        let needed = Self::reductions_until_no_reward();
        if needed == u64::MAX {
            return None;
        }
        let mut steps: u64 = 0;
        let mut start: u64 = 0;
        let mut interval = crate::consensus::rules::BASE_RULES
            .subsidy_halving_interval
            .max(1);
        for era in schedule {
            let in_segment = era.activation_height.saturating_sub(start) / interval;
            if steps.saturating_add(in_segment) >= needed {
                break; // the reductions are reached inside the current segment
            }
            steps = steps.saturating_add(in_segment);
            start = era.activation_height;
            interval = era.rules.subsidy_halving_interval.max(1);
        }
        let more = needed.saturating_sub(steps);
        Some(start.saturating_add(more.saturating_mul(interval)))
    }

    /// Blocks above `height` that will still pay a subsidy, according to
    /// `schedule`. This is what `getsupplyinfo` reports, so the number follows
    /// the real reward schedule and the era that has already been passed
    /// (it never starts again from the initial reward).
    pub fn rewarded_blocks_after_in(
        schedule: &[crate::consensus::rules::RuleEra],
        height: u64,
    ) -> u64 {
        match Self::first_height_without_reward_in(schedule) {
            Some(end) => end.saturating_sub(height.saturating_add(1)),
            None => u64::MAX,
        }
    }

    pub fn current_era(&self) -> u64 {
        crate::consensus::rules::reward_reductions_at(self.height())
    }

    pub fn blocks_until_halving(&self) -> u64 {
        let (start, interval) = crate::consensus::rules::reward_segment_in(
            crate::consensus::rules::rule_schedule(),
            self.height(),
        );
        let done = self.height().saturating_sub(start) / interval;
        let next = start.saturating_add(done.saturating_add(1).saturating_mul(interval));
        next.saturating_sub(self.height())
    }

    pub fn balance_of(&self, addr: &str) -> u64 {
        self.state.balance_of(addr)
    }

    pub fn mature_balance_at(&self, addr: &str, height: u64) -> u64 {
        self.state.mature_balance_at(addr, height)
    }

    pub fn mature_balance(&self, addr: &str) -> u64 {
        self.state.mature_balance_at(addr, self.height())
    }

    pub fn mature_balance_of(&self, addr: &str) -> u64 {
        self.state.mature_balance_of(addr, self.height())
    }

    pub fn immature_balance_of(&self, addr: &str) -> u64 {
        self.state.immature_balance_of(addr, self.height())
    }

    pub fn nonce_of(&self, addr: &str) -> u64 {
        self.state.nonce_of(addr)
    }

    pub fn next_nonce_for(&self, addr: &str) -> u64 {
        let base = self.state.nonce_of(addr);
        let mut next = base;
        loop {
            let has = self
                .mempool
                .iter()
                .any(|tx| tx.from == addr && tx.nonce == next);
            if !has {
                return next;
            }
            match next.checked_add(1) {
                Some(v) => next = v,
                None => return next,
            }
        }
    }

    /// The auth hash a NEW transaction of `addr` with nonce `upto_nonce` must
    /// present: the on-chain auth hash, advanced through the sender's pending
    /// mempool transactions with lower nonces (each one announces the key of
    /// the next). `None` when the address cannot be decoded.
    pub fn pending_auth_hash_of(&self, addr: &str, upto_nonce: u64) -> Option<Vec<u8>> {
        let mut auth = self.state.auth_hash_of(addr)?; // on-chain expectation
        let mut nonce = self.nonce_of(addr); // first nonce that is not mined yet
        while nonce < upto_nonce {
            match self
                .mempool
                .iter()
                .find(|t| t.from == addr && t.nonce == nonce)
            {
                Some(t) => {
                    auth = t.next_auth_hash.clone(); // that transaction rotates the key
                    nonce = nonce.checked_add(1)?;
                }
                None => break, // gap: the nonce rule rejects such a transaction anyway
            }
        }
        Some(auth)
    }

    /// Total amount + fee (in ald) that the mempool already commits for
    /// `addr`. It is summed in u128 so that no mix of values can wrap.
    pub fn pending_spend_of(&self, addr: &str) -> u128 {
        self.mempool
            .iter()
            .filter(|t| t.from == addr) // only transactions sent by this account
            .map(|t| t.amount as u128 + t.fee as u128) // what each one will take out of the balance
            .sum()
    }

    /// Mature balance of `addr` at `height` minus what its pending
    /// transactions already commit: the amount it can still spend.
    pub fn spendable_balance_at(&self, addr: &str, height: u64) -> u64 {
        let mature = self.mature_balance_at(addr, height) as u128; // confirmed and matured coins
        let pending = self.pending_spend_of(addr); // coins already promised in the mempool
        mature.saturating_sub(pending).min(u64::MAX as u128) as u64 // never below zero, always fits u64
    }

    /// Return true if the given txid is already included in any block of
    /// the active chain. This is used by `add_transaction` to reject a
    /// transaction that was already mined, even when the mempool no
    /// longer contains it.
    pub fn is_txid_in_chain(&self, txid: &str) -> bool {
        for block in &self.chain {
            if block.coinbase_txid == txid {
                return true;
            }
            for tx in &block.transactions {
                if tx.txid == txid {
                    return true;
                }
            }
        }
        false
    }

    pub fn apply_and_execute_transaction(&mut self, tx: &Transaction) -> Result<(), String> {
        if validation::is_special_tx(tx) {
            return Ok(());
        }

        if !self.addresses.contains(&tx.from) {
            self.addresses.push(tx.from.clone());
        }
        if !self.addresses.contains(&tx.to) {
            self.addresses.push(tx.to.clone());
        }

        let current_nonce = self.state.nonce_of(&tx.from);
        if tx.nonce != current_nonce {
            return Err(format!(
                "invalid nonce for {}: got {}, expected {}",
                tx.from, tx.nonce, current_nonce
            ));
        }

        self.state.apply_transaction_with_auth(
            &tx.from,
            &tx.to,
            tx.amount,
            tx.fee,
            tx.nonce,
            self.height(),
            &tx.next_auth_hash, // auto key-rotation: the sender's next key
        )?;

        Ok(())
    }

    pub fn apply_transaction(&mut self, tx: &Transaction) -> Result<(), String> {
        if !self.addresses.contains(&tx.from) {
            self.addresses.push(tx.from.clone());
        }
        if !self.addresses.contains(&tx.to) {
            self.addresses.push(tx.to.clone());
        }
        self.state.apply_transaction_with_auth(
            &tx.from,
            &tx.to,
            tx.amount,
            tx.fee,
            tx.nonce,
            self.height(),
            &tx.next_auth_hash, // auto key-rotation: the sender's next key
        )
    }

    pub fn credit_reward(
        &mut self,
        miner: &str,
        reward: u64,
        block_height: u64,
    ) -> Result<(), String> {
        if !self.addresses.contains(&miner.to_string()) {
            self.addresses.push(miner.to_string());
        }
        self.state.credit_reward(miner, reward, block_height)
    }

    pub fn total_chainwork(&self) -> u128 {
        self.chain.last().map(|b| b.chainwork).unwrap_or(0)
    }

    pub fn tx_size_bytes(tx: &Transaction) -> usize {
        let base = 32
            + tx.from.len()
            + tx.to.len()
            + 8
            + 8
            + 8
            + tx.public_key.len()
            + tx.signature.len()
            + tx.next_auth_hash.len();
        base + tx.note.len()
    }

    pub fn mempool_size_bytes(&self) -> usize {
        self.mempool.iter().map(Self::tx_size_bytes).sum()
    }

    pub fn fee_rate(tx: &Transaction) -> u64 {
        let size = Self::tx_size_bytes(tx).max(1) as u64;
        tx.fee / size
    }

    pub fn current_min_fee_per_byte(&mut self) -> u64 {
        self.evict_expired_transactions();

        // Fullness is the larger of the byte fill and the count fill.
        let max = MAX_MEMPOOL_SIZE_BYTES;
        let by_count =
            (self.mempool.len() as u128 * max as u128 / MEMPOOL_MAX_TXS as u128) as usize;
        let size = self.mempool_size_bytes().max(by_count);

        if size < max / 2 {
            MIN_RELAY_FEE_PER_BYTE
        } else if size < (max * 3) / 4 {
            MIN_RELAY_FEE_PER_BYTE * 2
        } else if size < (max * 9) / 10 {
            MIN_RELAY_FEE_PER_BYTE * 5
        } else {
            MIN_RELAY_FEE_PER_BYTE * 10
        }
    }

    /// Fee rate (ald per byte) a new transaction must pay to be mined in
    /// the NEXT block. While the mempool holds less than one block of
    /// transactions this is 0 (the default fee suffices). Once there is a
    /// backlog it is the rate of the marginal transaction that just fits
    /// in a block, plus a 10% margin to outbid it. This is what makes
    /// fees rise when the mempool fills up.
    pub fn next_block_fee_rate(&self) -> u64 {
        let cap = rules::max_tx_per_block_at(self.height().saturating_add(1));
        if self.mempool.len() < cap {
            return 0;
        }
        let mut rates: Vec<u64> = self.mempool.iter().map(Self::fee_rate).collect();
        rates.sort_unstable_by(|a, b| b.cmp(a));
        let marginal = rates[cap - 1];
        marginal.saturating_add((marginal / 10).max(1))
    }

    /// Suggested fee (ald) for a transaction of `size_bytes`: never below
    /// the 0.01 XEPC default, higher when the mempool is congested.
    pub fn suggested_fee(&self, size_bytes: u64) -> u64 {
        self.next_block_fee_rate()
            .saturating_mul(size_bytes)
            .max(DEFAULT_FEE_ALD)
    }

    /// Make room for `tx` in a full mempool as a fee market normally does: evict
    /// the cheapest transaction, but only if the newcomer pays clearly
    /// more (at least the RBF bump). Only the LAST transaction of a
    /// sender is evictable (evicting an earlier nonce would invalidate the
    /// ones after it), and never one of the newcomer's own sender.
    fn make_room_for(&mut self, tx: &Transaction, tx_size: usize) -> bool {
        let new_rate = Self::fee_rate(tx);
        // Plan first, change nothing: the mempool is only touched when the
        // WHOLE plan is possible. (It used to evict one victim at a time and
        // could drop several valid transactions before finding out that the
        // next victim pays more than the newcomer, and then reject the
        // newcomer anyway.)
        let mut plan = match Self::plan_eviction(
            &self.mempool,
            tx,
            tx_size,
            MEMPOOL_MAX_TXS,
            MAX_MEMPOOL_SIZE_BYTES,
        ) {
            Some(p) => p,
            None => return false, // the mempool is exactly as it was
        };
        // Remove from the highest index down so the remaining indexes stay valid.
        plan.sort_unstable_by(|a, b| b.cmp(a));
        for idx in plan {
            let removed = self.mempool.remove(idx);
            self.mempool_timestamps.remove(&removed.txid);
            println!(
                "[mempool] Evicted tx {} (fee rate {}) for a higher-paying tx ({})",
                removed.txid,
                Self::fee_rate(&removed),
                new_rate
            );
        }
        true
    }

    /// Decide which entries of `mempool` must go to admit `tx`, WITHOUT
    /// changing anything. Returns the indexes to remove (in eviction order),
    /// or `None` when `tx` cannot be admitted: the caller then leaves the
    /// mempool untouched.
    ///
    /// The victim of each step is the cheapest fee rate among the LAST
    /// transaction of every other sender (evicting an earlier nonce would
    /// invalidate the ones after it, and the newcomer's own sender is never
    /// evicted). After a victim is chosen, the previous nonce of that sender
    /// becomes its new last transaction. Every victim must be beaten by the
    /// newcomer by at least the RBF bump, otherwise the whole plan fails.
    pub fn plan_eviction(
        mempool: &[Transaction],
        tx: &Transaction,
        tx_size: usize,
        max_txs: usize,
        max_bytes: usize,
    ) -> Option<Vec<usize>> {
        let new_rate = Self::fee_rate(tx);
        let mut len = mempool.len();
        let mut bytes: usize = mempool.iter().map(Self::tx_size_bytes).sum();
        let mut gone: std::collections::HashSet<usize> = std::collections::HashSet::new();
        let mut plan: Vec<usize> = Vec::new();
        let mut guard = mempool.len() + 1;
        while (len >= max_txs || bytes.saturating_add(tx_size) > max_bytes) && guard > 0 {
            guard -= 1;
            let victim = {
                let mut tail: std::collections::HashMap<&str, usize> =
                    std::collections::HashMap::new();
                for (i, t) in mempool.iter().enumerate() {
                    if gone.contains(&i) || t.from == tx.from {
                        continue;
                    }
                    match tail.get(t.from.as_str()) {
                        Some(&j) if mempool[j].nonce >= t.nonce => {}
                        _ => {
                            tail.insert(t.from.as_str(), i);
                        }
                    }
                }
                tail.values()
                    .map(|&i| (i, Self::fee_rate(&mempool[i])))
                    .min_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(&a.0)))
            };
            let (idx, rate) = victim?;
            let bump = (rate.saturating_mul(RBF_MIN_FEE_BUMP_PERCENT) / 100).max(1);
            if new_rate < rate.saturating_add(bump) {
                return None;
            }
            gone.insert(idx);
            plan.push(idx);
            len -= 1;
            bytes = bytes.saturating_sub(Self::tx_size_bytes(&mempool[idx]));
        }
        if len < max_txs && bytes.saturating_add(tx_size) <= max_bytes {
            Some(plan)
        } else {
            None
        }
    }

    pub fn evict_lowest_fee_transactions(&mut self, needed_space: usize) {
        self.mempool.sort_by(|a, b| {
            let fee_a = Self::fee_rate(a).saturating_mul(Self::tx_size_bytes(a) as u64);
            let fee_b = Self::fee_rate(b).saturating_mul(Self::tx_size_bytes(b) as u64);
            fee_a.cmp(&fee_b)
        });

        let mut freed = 0;
        let mut to_remove = Vec::new();

        for (i, tx) in self.mempool.iter().enumerate() {
            if freed >= needed_space {
                break;
            }
            freed += Self::tx_size_bytes(tx);
            to_remove.push(i);
        }

        for i in to_remove.into_iter().rev() {
            let removed = self.mempool.remove(i);
            self.mempool_timestamps.remove(&removed.txid);
            println!(
                "[mempool] Evicted tx {} (fee rate {}) to make room",
                removed.txid,
                Self::fee_rate(&removed)
            );
        }
    }

    pub fn evict_expired_transactions(&mut self) {
        let now = (crate::utils::now_millis() / 1000) as u64;
        let mut to_remove = Vec::new();

        for tx in &self.mempool {
            if let Some(&ts) = self.mempool_timestamps.get(&tx.txid) {
                if now.saturating_sub(ts) > MEMPOOL_EXPIRY_SECS {
                    to_remove.push(tx.txid.clone());
                }
            }
        }

        if to_remove.is_empty() {
            return;
        }
        // One pass over the mempool. (A `retain` per expired entry was O(expired x mempool): 20,000
        // transactions that were all sent in one burst expire together, and removing them one by one
        // is 400 million comparisons under the chain write lock.)
        let gone: std::collections::HashSet<&str> = to_remove.iter().map(|t| t.as_str()).collect();
        self.mempool.retain(|tx| !gone.contains(tx.txid.as_str()));
        const MAX_LOGGED: usize = 20;
        for txid in to_remove.iter() {
            self.mempool_timestamps.remove(txid);
        }
        for txid in to_remove.iter().take(MAX_LOGGED) {
            println!("[mempool] Evicted expired tx {}", txid);
        }
        if to_remove.len() > MAX_LOGGED {
            println!(
                "[mempool] ... and {} more expired",
                to_remove.len() - MAX_LOGGED
            );
        }
    }

    /// SECURITY FIX: re-check the whole mempool after the tip changed.
    ///
    /// A new block consumes nonces and balances. Every pending transaction
    /// that was mined, whose nonce is now used, or that the sender can no
    /// longer afford together with its earlier pending transactions can
    /// never be mined any more, so it is dropped. Valid transactions of every
    /// sender (also of other users) stay. Without this step the unusable
    /// entries stayed in the mempool for days and were relayed to peers.
    pub fn prune_mempool_after_block(&mut self) {
        let removed = self.prune_mempool_with_reasons();
        // The new tip may have filled a gap for a queued transaction, or made one stale.
        let promoted = self.refresh_queue();
        self.note_promoted_for_relay(promoted);
        if removed.is_empty() {
            return;
        }
        // One line per entry with its id and the real reason (an entry that was
        // MINED is not "unusable"; it used to be counted as such). The number of
        // lines is bounded so a large cleanup does not flood the log.
        const MAX_LOGGED: usize = 20;
        for (txid, reason) in removed.iter().take(MAX_LOGGED) {
            println!("[mempool] Removed txid={} reason={}", txid, reason.as_str());
        }
        if removed.len() > MAX_LOGGED {
            println!("[mempool] ... and {} more", removed.len() - MAX_LOGGED);
        }
        let confirmed = removed
            .iter()
            .filter(|(_, r)| *r == PruneReason::AlreadyConfirmed)
            .count();
        println!(
            "[mempool] Removed {} transaction(s) after a new block ({} confirmed in it, {} no longer usable)",
            removed.len(),
            confirmed,
            removed.len() - confirmed
        );
    }

    /// The cleanup behind `prune_mempool_after_block`: drops what the new tip
    /// made unusable and returns `(txid, reason)` for every dropped entry, in
    /// the order sender, nonce. The decision about which entries stay is the
    /// same as before; only the reasons are new.
    pub fn prune_mempool_with_reasons(&mut self) -> Vec<(String, PruneReason)> {
        let height = self.height(); // same height the mempool admission rule uses
        let mut by_sender: BTreeMap<String, Vec<Transaction>> = BTreeMap::new(); // pending transactions per sender
        for tx in self.mempool.iter() {
            by_sender
                .entry(tx.from.clone())
                .or_default()
                .push(tx.clone()); // group a copy by its sender
        }
        // The transactions of the block that was just connected: an entry with a
        // used nonce that is among them was confirmed by this very block.
        let tip_txids: std::collections::HashSet<String> = self
            .chain
            .last()
            .map(|b| b.transactions.iter().map(|t| t.txid.clone()).collect())
            .unwrap_or_default();
        let mut keep: std::collections::HashSet<String> = std::collections::HashSet::new(); // txids that stay
        let mut removed: Vec<(String, PruneReason)> = Vec::new(); // every other entry, with its reason
        for (sender, mut txs) in by_sender {
            txs.sort_by_key(|t| t.nonce); // a sender's transactions must be checked in nonce order

            // A failed state read must not look like "nonce 0, balance 0": that
            // would drop valid entries. When the account cannot be read the
            // sender's entries are kept and checked again after the next block.
            let account = match self.state.get_account(&sender) {
                Ok(a) => a,
                Err(e) => {
                    println!("[mempool] cleanup skipped for {}: {}", sender, e);
                    for tx in txs {
                        keep.insert(tx.txid);
                    }
                    continue;
                }
            };
            let mut expected = account.map(|a| a.nonce).unwrap_or(0); // next nonce the chain accepts from this sender
            let mut budget = u128::from(self.mature_balance_at(&sender, height)); // what the sender can still spend

            // The key the next transaction must present: the account's active
            // auth hash, advanced by every pending entry that is kept (each one
            // announces the key of the next). `None` only for an address that
            // cannot be decoded; such an entry never passed admission.
            let mut auth = self.state.auth_hash_of(&sender);
            let mut stopped = false; // an earlier entry ended this sender's queue
            for tx in txs {
                if stopped {
                    removed.push((tx.txid, PruneReason::FollowsDroppedTx));
                    continue; // needs an entry that is gone: it can never be mined
                }
                if tx.nonce < expected {
                    // nonce already used (mined or conflicting): drop only this entry
                    let reason = if tip_txids.contains(&tx.txid) {
                        PruneReason::AlreadyConfirmed
                    } else {
                        PruneReason::NonceAlreadyUsed
                    };
                    removed.push((tx.txid, reason));
                    continue;
                }
                if tx.nonce != expected {
                    // a nonce gap: this and every later entry can never be mined
                    removed.push((tx.txid, PruneReason::NonceGap));
                    stopped = true;
                    continue;
                }
                if let Some(active) = auth.as_ref() {
                    if validation::rule_auth_hash_with(&tx, active).is_err() {
                        // a block rotated the key: this entry (and every later one,
                        // which is built on its key) can never be mined
                        removed.push((tx.txid, PruneReason::AuthHashMismatch));
                        stopped = true;
                        continue;
                    }
                }
                let cost = u128::from(tx.amount) + u128::from(tx.fee); // amount plus fee leaves the balance
                if cost > budget {
                    // not affordable: this and every later entry are dropped
                    removed.push((tx.txid, PruneReason::InsufficientBalance));
                    stopped = true;
                    continue;
                }
                budget -= cost; // reserve the coins for this transaction
                auth = Some(tx.next_auth_hash.clone()); // the next entry must use the key announced here
                expected = match expected.checked_add(1) {
                    Some(v) => v, // the next transaction of this sender needs the next nonce
                    None => {
                        // nonce space exhausted
                        removed.push((tx.txid, PruneReason::NonceExhausted));
                        stopped = true;
                        continue;
                    }
                };
                keep.insert(tx.txid.clone()); // this transaction can still be mined
            }
        }
        self.mempool.retain(|t| keep.contains(&t.txid)); // drop everything that is not kept
        self.mempool_timestamps.retain(|id, _| keep.contains(id)); // keep the arrival-time map in sync
        removed
    }

    /// After a reorganization has SUCCEEDED: give the mempool its transactions
    /// back. The transactions of the blocks that left the active chain
    /// (`abandoned`) and the transactions that were pending are admitted again,
    /// one by one and in that order, through the normal admission rules
    /// (`add_transaction_checked`) against the NEW state. So:
    ///
    /// * a transaction that the new chain confirmed has a used nonce and is
    ///   refused: it does not come back;
    /// * consecutive nonces of one sender are admitted in order, with the
    ///   pending balance counted;
    /// * pending entries of every other user are not lost.
    ///
    /// It must only be called after the switch is done; a failed reorganization
    /// leaves the mempool alone. Returns `(admitted, tried)`.
    pub fn requeue_after_reorg(&mut self, abandoned: &[Block]) -> (usize, usize) {
        let mut pending = std::mem::take(&mut self.mempool);
        let stamps = std::mem::take(&mut self.mempool_timestamps);
        // A sender's pending entries must be admitted in nonce order.
        pending.sort_by_key(|t| t.nonce);
        let mut candidates: Vec<Transaction> = Vec::new();
        // The mempool cannot hold more than MEMPOOL_MAX_TXS anyway, and every candidate is admitted
        // with a signature check and several mempool scans under the chain write lock. A long
        // reorganization abandons up to 1,000 blocks of 1,000 transactions; trying all of them
        // would hold the lock for minutes. The first blocks are tried, the rest is
        // not re-queued (a wallet can send them again).
        'abandoned: for block in abandoned {
            for tx in &block.transactions {
                if candidates.len() >= MEMPOOL_MAX_TXS {
                    break 'abandoned;
                }
                if !validation::is_special_tx(tx) {
                    candidates.push(tx.clone());
                }
            }
        }
        candidates.extend(pending);
        let tried = candidates.len();
        let mut admitted = 0usize;
        for tx in candidates {
            let txid = tx.txid.clone();
            if self.add_transaction_checked(tx).is_ok() {
                admitted += 1;
                // An entry that was pending keeps its arrival time.
                if let Some(ts) = stamps.get(&txid) {
                    self.mempool_timestamps.insert(txid, *ts);
                }
            }
        }
        println!(
            "[mempool] After a reorganization {} of {} transaction(s) are in the mempool again",
            admitted, tried
        );
        (admitted, tried)
    }

    /// Put back a mempool entry that was taken out for a replace-by-fee
    /// attempt which then failed. (SECURITY FIX: see `add_transaction`.)
    fn restore_replaced(&mut self, replaced: Option<(usize, Transaction, Option<u64>)>) {
        if let Some((pos, old_tx, old_ts)) = replaced {
            let old_txid = old_tx.txid.clone(); // keep the id for the timestamp map
            let at = pos.min(self.mempool.len()); // never insert past the end
            self.mempool.insert(at, old_tx); // restore the original position
            if let Some(ts) = old_ts {
                self.mempool_timestamps.insert(old_txid, ts); // restore its arrival time
            }
        }
    }

    /// Boolean wrapper kept for the callers that only need accept / reject.
    pub fn add_transaction(&mut self, tx: Transaction) -> bool {
        self.add_transaction_checked(tx).is_ok()
    }

    /// Try to put `tx` into the mempool and say WHY when it is refused.
    pub fn add_transaction_checked(&mut self, tx: Transaction) -> Result<(), String> {
        if let Some(f) = &self.fault {
            return Err(format!("node halted, chain state is inconsistent: {}", f));
        }
        self.evict_expired_transactions();

        // SECURITY FIX: coinbase / genesis transactions must never enter the
        // mempool (validate_transaction treats them as valid special cases).
        if validation::is_special_tx(&tx) {
            return Err("coinbase and genesis transactions cannot enter the mempool".to_string());
        }

        // SECURITY FIX (cheap early reject): a nonce below the account nonce
        // was already used, so the transaction is stale or a replay. This
        // avoids the expensive full-chain scan below for such spam.
        if tx.nonce < self.nonce_of(&tx.from) {
            return Err(format!(
                "nonce {} was already used (account nonce is {})",
                tx.nonce,
                self.nonce_of(&tx.from)
            ));
        }

        // A transaction that was already mined has a used nonce, so the check
        // above rejects it. The former full-chain scan (`is_txid_in_chain`,
        // O(chain length) per transaction) was a CPU DoS and is not needed.

        if self.mempool.iter().any(|t| t.txid == tx.txid) {
            return Err("transaction is already in the mempool".to_string());
        }

        let rbf_pos = self
            .mempool
            .iter()
            .position(|t| t.from == tx.from && t.nonce == tx.nonce);

        // Holds the entry removed for replacement so it can be restored if the
        // new transaction turns out to be invalid.
        let mut replaced: Option<(usize, Transaction, Option<u64>)> = None;

        if let Some(pos) = rbf_pos {
            let old_tx = &self.mempool[pos];
            let old_fee_rate = Self::fee_rate(old_tx);
            let new_fee_rate = Self::fee_rate(&tx);

            let min_bump = old_fee_rate.saturating_mul(RBF_MIN_FEE_BUMP_PERCENT) / 100;
            let min_new_fee_rate = old_fee_rate.saturating_add(min_bump.max(1));

            if new_fee_rate >= min_new_fee_rate {
                println!(
                    "[mempool] RBF: Replacing tx {} (fee rate {}) with {} (fee rate {})",
                    old_tx.txid, old_fee_rate, tx.txid, new_fee_rate
                );
                // SECURITY FIX: the old transaction used to be deleted here,
                // BEFORE the replacement was validated. Anyone could evict a
                // victim's pending transaction by sending an unsigned
                // look-alike with a higher fee. Now it is only taken out
                // temporarily and restored when validation fails.
                let old_txid = old_tx.txid.clone(); // id of the entry being replaced
                let old_ts = self.mempool_timestamps.remove(&old_txid); // remember arrival time
                let removed = self.mempool.remove(pos); // take the old entry out for now
                replaced = Some((pos, removed, old_ts)); // keep it for a possible restore
            } else {
                println!(
                    "[mempool] Rejected RBF attempt: new fee rate {} < required {}",
                    new_fee_rate, min_new_fee_rate
                );
                return Err(format!(
                    "replacement fee rate {} is below the required {}",
                    new_fee_rate, min_new_fee_rate
                ));
            }
        }

        // SECURITY FIX (mempool flooding): one sender may only keep a limited
        // number of unconfirmed transactions. A replaced entry was already
        // taken out above, so a replacement never counts twice.
        let sender_pending = self.mempool.iter().filter(|t| t.from == tx.from).count(); // pending entries of this sender
        if sender_pending >= MAX_PENDING_TXS_PER_SENDER {
            println!(
                "[mempool] Rejected tx {}: {} already has {} unconfirmed transactions",
                tx.txid, tx.from, sender_pending
            );
            self.restore_replaced(replaced); // keep the original entry
            return Err(format!(
                "too many unconfirmed transactions for {} (limit {}); wait for a block",
                tx.from, MAX_PENDING_TXS_PER_SENDER
            ));
        }

        match validation::validate_transaction(self, &tx) {
            Ok(_) => {}
            Err(e) => {
                println!(
                    "[mempool] Rejected tx {}: [{}] {}",
                    tx.txid, e.code, e.message
                );
                self.restore_replaced(replaced); // the replacement is invalid: keep the original
                return Err(format!("[{}] {}", e.code, e.message));
            }
        }

        let tx_size = Self::tx_size_bytes(&tx);
        let fee_rate = Self::fee_rate(&tx);

        let current_min_fee = self.current_min_fee_per_byte();
        if fee_rate < current_min_fee {
            println!(
                "[mempool] Rejected tx {}: fee rate {} < dynamic minRelayTxFee {} (mempool size: {} bytes)",
                tx.txid, fee_rate, current_min_fee, self.mempool_size_bytes()
            );
            self.restore_replaced(replaced); // keep the original entry
            return Err(format!(
                "fee rate {} is below the dynamic minimum relay fee {}",
                fee_rate, current_min_fee
            ));
        }

        if (self.mempool.len() >= MEMPOOL_MAX_TXS
            || self.mempool_size_bytes() + tx_size > MAX_MEMPOOL_SIZE_BYTES)
            && !self.make_room_for(&tx, tx_size)
        {
            println!(
                "[mempool] Rejected tx {}: mempool full and fee rate {} is too low",
                tx.txid, fee_rate
            );
            self.restore_replaced(replaced); // keep the original entry
            return Err(
                "mempool is full and the fee rate is too low to evict a cheaper transaction"
                    .to_string(),
            );
        }

        let now = (crate::utils::now_millis() / 1000) as u64;
        self.mempool_timestamps.insert(tx.txid.clone(), now);
        self.mempool.push(tx);
        Ok(())
    }

    /// Build the next block from the mempool. Every transaction is
    /// validated against an overlay that starts from the live state and
    /// is updated as each transaction is applied. This makes the
    /// selection robust to a mempool that contains a transaction whose
    /// txid is already in the chain, or whose nonce has already been
    /// consumed by a previous block. Such a transaction is skipped
    /// instead of aborting the whole mining attempt.
    fn note_address(&mut self, a: &str) {
        if !self.addresses.iter().any(|x| x == a) {
            self.addresses.push(a.to_string());
        }
    }

    /// Apply a block to the open state batch and return the resulting
    /// state root. Uses `block.index` as the maturity height everywhere,
    /// the same value the validation rules and the reindex path use.
    fn stage_block(&mut self, block: &Block) -> Result<String, String> {
        for tx in &block.transactions {
            if validation::is_special_tx(tx) {
                return Err(format!(
                    "special transaction {} in block {}",
                    tx.txid, block.index
                ));
            }
            self.note_address(&tx.from);
            self.note_address(&tx.to);
            // The same account write also rotates the sender's key: from now on
            // only the key that hashes to `tx.next_auth_hash` may sign.
            self.state
                .apply_transaction_with_auth(
                    &tx.from,
                    &tx.to,
                    tx.amount,
                    tx.fee,
                    tx.nonce,
                    block.index,
                    &tx.next_auth_hash,
                )
                .map_err(|e| {
                    format!(
                        "failed to apply tx {} in block {}: {}",
                        tx.txid, block.index, e
                    )
                })?;
        }
        self.note_address(&block.mined_for);
        // The including miner gets subsidy - uncle rewards + fees (`reward`).
        self.state
            .credit_reward(&block.mined_for, block.reward, block.index)
            .map_err(|e| format!("failed to credit reward for block {}: {}", block.index, e))?;
        // Every uncle miner gets 1/UNCLE_REWARD_DIVISOR of the subsidy, taken out
        // of the same subsidy, in block order (the order is part of the state).
        let uncle_reward = Block::uncle_reward_for(block.subsidy);
        for u in &block.uncles {
            self.note_address(&u.mined_for);
            self.state
                .credit_reward(&u.mined_for, uncle_reward, block.index)
                .map_err(|e| {
                    format!(
                        "failed to credit uncle reward for block {}: {}",
                        block.index, e
                    )
                })?;
        }
        self.state.pending_root()
    }

    /// Atomically connect a validated block to the state.
    ///
    /// Everything happens in an in-memory batch. The computed state root
    /// is compared with the one in the header (from the activation
    /// height). Only if all checks pass is the batch written to disk in
    /// one synced write together with the undo data. On any error the
    /// state on disk and in memory is untouched, so a bad block or a
    /// crash can never leave a half-applied state.
    pub fn connect_block(&mut self, block: &Block) -> Result<(), String> {
        if let Some(f) = &self.fault {
            return Err(format!("node halted, chain state is inconsistent: {}", f));
        }
        // Uncles must descend from this very chain. Every path that connects a
        // block (mining, sync, reorganization, reindex) passes here.
        validation::rule_block_uncle_ancestry(self, block).map_err(|e| e.to_string())?;
        self.state.abort_block();
        self.state.begin_block()?;
        let root = match self.stage_block(block) {
            Ok(r) => r,
            Err(e) => {
                self.state.abort_block();
                return Err(e);
            }
        };
        // Conservation of money: the block may create exactly its subsidy.
        // This catches any arithmetic bug before it can reach the disk.
        let expected = Self::calculate_reward(block.index) as i128;
        match self.state.pending_supply_delta() {
            Ok(d) if d == expected => {}
            Ok(d) => {
                self.state.abort_block();
                return Err(format!(
                    "bad-supply: block {} changes total money by {} (allowed {})",
                    block.index, d, expected
                ));
            }
            Err(e) => {
                self.state.abort_block();
                return Err(e);
            }
        }
        if crate::consensus::rules::state_root_active(block.index) && root != block.state_root {
            self.state.abort_block();
            return Err(format!(
                "bad-state-root: block {} declares {} but the computed root is {}",
                block.index, block.state_root, root
            ));
        }
        self.state.commit_block(block.index, &block.hash, &root)
    }

    /// Select valid transactions from `candidates`, simulate the block on
    /// a throw-away batch and return (txs, total_fees, state_root).
    /// The live state is never modified.
    pub fn build_block_candidate(
        &mut self,
        candidates: Vec<Transaction>,
        miner: &str,
        next_index: u64,
        subsidy: u64,
    ) -> Result<(Vec<Transaction>, u64, String), String> {
        // No uncles: the state root below matches a block without uncles.
        self.build_block_candidate_with_uncles(candidates, miner, next_index, subsidy, &[])
    }

    /// Same as `build_block_candidate`, for a block that includes `uncles`: the
    /// simulated rewards (and so the state root) follow the uncle split.
    pub fn build_block_candidate_with_uncles(
        &mut self,
        candidates: Vec<Transaction>,
        miner: &str,
        next_index: u64,
        subsidy: u64,
        uncles: &[Block],
    ) -> Result<(Vec<Transaction>, u64, String), String> {
        self.state.abort_block();
        self.state.begin_block()?;
        let r = self.build_candidate_inner(candidates, miner, next_index, subsidy, uncles);
        self.state.abort_block();
        r
    }

    /// Pick the uncles for the block at `next_index` out of `forks` (stale
    /// blocks the node has seen). A fork block is taken only when the full
    /// uncle rules accept it for that block, at most `max_uncles_per_block`
    /// of them, oldest first (they are the closest to expiring).
    pub fn select_uncles(&self, forks: &[Block], next_index: u64) -> Vec<Block> {
        let limit = crate::consensus::rules::max_uncles_per_block_at(next_index);
        if limit == 0 {
            return Vec::new();
        }
        let mut sorted: Vec<&Block> = forks.iter().collect();
        sorted.sort_by(|a, b| a.index.cmp(&b.index).then_with(|| a.hash.cmp(&b.hash)));
        let mut picked: Vec<Block> = Vec::new();
        for f in sorted {
            if picked.len() >= limit {
                break;
            }
            let mut h = f.header_only();
            h.uncles.clear();
            // Try the block as it would look with the uncles picked so far plus this one.
            let mut trial = picked.clone();
            trial.push(h.clone());
            let mut probe = match Block::new_for(
                next_index,
                String::new(),
                0,
                0,
                0,
                Vec::new(),
                String::new(),
                0,
            ) {
                Ok(b) => b,
                Err(_) => continue,
            };
            probe.uncles = trial;
            probe.uncles_hash = Block::compute_uncles_hash(&probe.uncles);
            if validation::rule_block_uncles_header(&probe).is_ok()
                && validation::rule_block_uncle_ancestry(self, &probe).is_ok()
            {
                picked.push(h);
            }
        }
        picked
    }

    fn build_candidate_inner(
        &mut self,
        mut candidates: Vec<Transaction>,
        miner: &str,
        next_index: u64,
        subsidy: u64,
        uncles: &[Block],
    ) -> Result<(Vec<Transaction>, u64, String), String> {
        // Highest fee rate first (as miners normally do). A sender's
        // transactions must stay in nonce order, so each sender has a
        // queue and only its next transaction competes in the heap.
        use std::cmp::Reverse;
        use std::collections::{BinaryHeap, VecDeque};
        candidates.sort_by(|a, b| a.from.cmp(&b.from).then_with(|| a.nonce.cmp(&b.nonce)));
        let mut queues: BTreeMap<String, VecDeque<Transaction>> = BTreeMap::new();
        for tx in candidates {
            queues.entry(tx.from.clone()).or_default().push_back(tx);
        }
        let mut heap: BinaryHeap<(u64, Reverse<String>)> = BinaryHeap::new();
        for (sender, q) in queues.iter() {
            if let Some(t) = q.front() {
                heap.push((Self::fee_rate(t), Reverse(sender.clone())));
            }
        }

        let mut valid: Vec<Transaction> = Vec::new();
        let mut fees: u64 = 0;
        let block_cap = crate::consensus::rules::max_tx_per_block_at(next_index);
        while valid.len() < block_cap {
            let sender = match heap.pop() {
                Some((_, Reverse(s))) => s,
                None => break,
            };
            let tx = match queues.get_mut(&sender).and_then(|q| q.pop_front()) {
                Some(t) => t,
                None => continue,
            };

            // No scan of the whole chain for the txid: it holds the sender and the nonce, and the
            // exact nonce rule (E022) in `validate_tx_for_block` already refuses a transaction
            // that is in the chain. (A scan per candidate made every template slow on a long chain.)
            let accepted = !validation::is_special_tx(&tx)
                && validation::validate_tx_for_block(self, &tx, next_index).is_ok()
                && match fees.checked_add(tx.fee) {
                    // The state is only touched when the fee total still fits in u64.
                    Some(nf) => match self.state.apply_transaction_with_auth(
                        &tx.from,
                        &tx.to,
                        tx.amount,
                        tx.fee,
                        tx.nonce,
                        next_index,
                        &tx.next_auth_hash,
                    ) {
                        Ok(()) => {
                            fees = nf;
                            true
                        }
                        Err(_) => false,
                    },
                    None => false,
                };

            if accepted {
                valid.push(tx);
                if let Some(next) = queues.get(&sender).and_then(|q| q.front()) {
                    heap.push((Self::fee_rate(next), Reverse(sender)));
                }
            } else {
                // Later nonces of this sender cannot be valid either.
                queues.remove(&sender);
            }
        }
        // The same split `stage_block` applies: the miner gets the subsidy minus
        // the uncle rewards plus the fees, every uncle miner gets its share.
        let uncle_reward = Block::uncle_reward_for(subsidy);
        let paid = Block::uncles_total_for(subsidy, uncles.len())
            .ok_or_else(|| "uncle reward overflow".to_string())?;
        let reward = subsidy
            .checked_sub(paid)
            .and_then(|net| net.checked_add(fees))
            .ok_or_else(|| "block reward overflow".to_string())?;
        self.state.credit_reward(miner, reward, next_index)?;
        for u in uncles {
            self.state
                .credit_reward(&u.mined_for, uncle_reward, next_index)?;
        }
        let root = self.state.pending_root()?;
        Ok((valid, fees, root))
    }

    pub fn mine_pending(&mut self) -> Result<u64, String> {
        let prev = self.chain.last().unwrap().clone();
        let next_index = prev
            .index
            .checked_add(1)
            .ok_or_else(|| "block index overflow".to_string())?;
        let subsidy = Self::calculate_reward(next_index);
        let miner = prev.mined_for.clone();

        let txs = self.mempool.clone();
        let (valid_txs, total_fees, root) =
            self.build_block_candidate(txs, &miner, next_index, subsidy)?;

        // Only the subsidy creates new coins; the fees are already in circulation.
        let new_supply = self
            .circulating_supply_fast()
            .checked_add(subsidy)
            .ok_or_else(|| "circulating supply overflow".to_string())?;
        if new_supply > spec::MAX_SUPPLY {
            return Err("max supply reached".into());
        }

        let mut new_block = Block::new_for(
            next_index,
            prev.hash.clone(),
            subsidy,
            total_fees,
            self.nbits,
            valid_txs,
            miner,
            prev.chainwork,
        )?
        .with_min_timestamp(prev.timestamp) // never earlier than the parent (E032)
        .with_state_root(root);

        if !pow::mine(&mut new_block, self.nbits) {
            return Err("mining failed: nonce exhausted".into());
        }

        self.connect_block(&new_block)?;
        let nonce = new_block.nonce;
        self.chain.push(new_block);
        self.adjust_difficulty();
        // SECURITY FIX: the whole mempool used to be wiped here, deleting the
        // still-valid pending transactions of every other user. Only entries
        // that the new block made unusable are dropped now.
        self.prune_mempool_after_block();
        Ok(nonce)
    }

    /// The `nbits` that `blocks[height]` must carry, from the blocks BEFORE it
    /// only (its own timestamp is not used). `None` for the genesis block and
    /// for a height that is not in `blocks`. This is the rule `validate_chain`
    /// applies to every historical block.
    pub fn expected_nbits_at(blocks: &[Block], height: usize) -> Option<u32> {
        if height == 0 || height >= blocks.len() {
            return None;
        }
        let parent = &blocks[height - 1];
        Some(Blockchain::nbits_after_view_anchored(
            parent.index,
            parent.nbits,
            &|h| blocks.get(h as usize).map(|b| b.timestamp),
            &|h| blocks.get(h as usize).map(|b| b.nbits),
        ))
    }

    /// The `nbits` the block after `tip` must carry, computed from a VIEW of a
    /// branch: `ts_at(i)` gives the timestamp (milliseconds) of block `i` of
    /// that branch. The active chain uses its own blocks (`adjust_difficulty`);
    /// a side branch passes a view that follows the branch (so a fork right at
    /// a retarget boundary can be verified and, if it is heavier, adopted).
    ///
    /// The window is measured with the median-time-past at both ends, so single
    /// timestamps cannot skew it, and `compute_retarget` applies the 0.25x-4x clamp.
    pub fn nbits_after_view(tip: u64, tip_nbits: u32, ts_at: &dyn Fn(u64) -> Option<u128>) -> u32 {
        // No view of the `nbits` of older blocks: the window rule needs none.
        Blockchain::nbits_after_view_anchored(tip, tip_nbits, ts_at, &|_| None)
    }

    /// `nbits_after_view` with a second view, `nbits_at(i)` = the `nbits` of
    /// block `i` of the same branch. The window rule does not need it; ASERT
    /// (`consensus/src/asert.rs`, not active unless a release sets it) reads the
    /// `nbits` and the timestamp of its anchor block from the branch.
    pub fn nbits_after_view_anchored(
        tip: u64,
        tip_nbits: u32,
        ts_at: &dyn Fn(u64) -> Option<u128>,
        nbits_at: &dyn Fn(u64) -> Option<u32>,
    ) -> u32 {
        let net = spec::current_network();
        if net == spec::Network::Regtest {
            return net.genesis_nbits(); // regtest never retargets
        }
        if tip.saturating_add(1) == rules::xephash_activation_height() {
            // The first Xephash block restarts the difficulty.
            return rules::xephash_start_nbits();
        }
        // ASERT (not active unless a release sets an anchor, see
        // `consensus/src/asert.rs`): every block follows the schedule of the
        // anchor and of the tip's timestamp; the window rule below is not used.
        if crate::consensus::asert::active_after(tip) {
            return crate::consensus::asert::nbits_from_view(
                tip,
                ts_at,
                nbits_at,
                rules::target_spacing_at(tip),
            )
            .unwrap_or(tip_nbits); // history not available
        }
        if !rules::retarget_after(tip) {
            return tip_nbits;
        }
        // The window is the retarget interval of the segment `tip` is in (see
        // `rules::retarget_segment_in`); its target time is that many block
        // times (the block time in force at `tip`).
        let interval = rules::retarget_interval_at(tip);
        let timespan = interval.saturating_mul(rules::target_spacing_at(tip));
        if tip < interval {
            return tip_nbits; // not enough history
        }
        let median_time_past = |height: u64| -> Option<i64> {
            let mut times: Vec<i64> = Vec::with_capacity(11);
            for i in height.saturating_sub(10)..=height {
                times.push(timestamp_secs(ts_at(i)?));
            }
            times.sort();
            Some(times[times.len() / 2])
        };
        let (last, first) = match (median_time_past(tip), median_time_past(tip - interval)) {
            (Some(l), Some(f)) => (l, f),
            _ => return tip_nbits, // history not available
        };
        // The block timestamps never go back (`rule_block_timestamp_monotonic`),
        // so the median-time-past at the end of the window is never below the one
        // at its start. Should a view ever say otherwise, a negative span must
        // not wrap into a huge unsigned one (that would read as "very slow
        // blocks" and ease the difficulty by the maximum): it counts as no usable
        // measurement and the difficulty stays.
        let span = u64::try_from(last.saturating_sub(first)).unwrap_or(0);
        compute_retarget(tip_nbits, span, timespan)
    }

    /// Recompute `self.nbits` purely from the chain (idempotent): correct
    /// after every block, after a restart and after a reorg.
    ///
    /// * Before the Xephash activation: retargeted every `retarget_interval`
    ///   blocks (2,400 blocks = 10 hours), counted from block 0.
    /// * From the activation: the difficulty restarts at
    ///   `rules::xephash_start_nbits()` and is retargeted every `retarget_interval`
    ///   blocks, counted from the activation.
    /// * `retarget_interval` is a scheduled RULE parameter (not in the genesis
    ///   hash); a change counts from its own activation height.
    ///
    /// Every block carries the difficulty it was mined with, so the difficulty
    /// of the next block follows from the tip alone: unchanged, restarted at
    /// the Xephash activation, or retargeted from the last window. This is
    /// O(1) per block. (Walking all windows from genesis would cost one
    /// retarget per 2,400 blocks of history on every connected block.)
    pub fn adjust_difficulty(&mut self) {
        let tip = self.height();
        let tip_nbits = match self.chain.last() {
            Some(b) => b.nbits,
            None => spec::current_network().genesis_nbits(),
        };
        let chain = &self.chain;
        self.nbits = Blockchain::nbits_after_view_anchored(
            tip,
            tip_nbits,
            &|i| chain.get(i as usize).map(|b| b.timestamp),
            &|i| chain.get(i as usize).map(|b| b.nbits),
        );
    }

    pub fn is_valid(&mut self) -> bool {
        validation::validate_chain(self).is_ok()
    }
}

impl Default for Blockchain {
    fn default() -> Self {
        Self::new()
    }
}

/// Compute `target * scale_256 / 256`, saturating at 2^256 - 1.
/// (`scale_256` is a fixed-point ratio: 256 means "unchanged".)
pub(crate) fn scale_target(target: &[u8; 32], scale_256: u128) -> [u8; 32] {
    let mut prod = [0u8; 32]; // low 256 bits of target * scale_256
    let mut carry: u128 = 0; // bits above 2^256
    for i in (0..32).rev() {
        // One byte at a time, least significant byte first (big-endian array).
        let v = (target[i] as u128)
            .saturating_mul(scale_256)
            .saturating_add(carry);
        prod[i] = (v & 0xff) as u8;
        carry = v >> 8;
    }
    // Dividing by 256 drops the lowest byte and moves the carry into the top byte.
    if carry >> 8 != 0 {
        return [0xff; 32]; // does not fit in 256 bits after the shift
    }
    let mut out = [0u8; 32];
    out[0] = carry as u8; // bits 248..255 of the result
    out[1..].copy_from_slice(&prod[..31]); // the remaining 31 bytes
    out
}

/// The proof-of-work limit (easiest allowed target) as 32 bytes.
pub(crate) fn pow_limit_bytes() -> [u8; 32] {
    // pub(crate): also used by header validation
    let mut out = [0xffu8; 32]; // fallback: no limit
    if let Ok(b) = hex::decode(cpow::pow_limit()) {
        if b.len() == 32 {
            out.copy_from_slice(&b);
        }
    }
    out
}

/// Pure retarget rule: the new compact difficulty after a window that took
/// `actual_secs` while `expected_secs` were intended. The change is clamped
/// to 0.25x .. 4x per window and never easier than the proof-of-work limit.
pub fn compute_retarget(current_nbits: u32, actual_secs: u64, expected_secs: u64) -> u32 {
    if actual_secs == 0 || expected_secs == 0 {
        return current_nbits; // no usable measurement: keep the difficulty
    }
    // Fixed point ratio (256 = on schedule), clamped to 64..=1024 (0.25x..4x).
    let ratio = (actual_secs as u128).saturating_mul(256) / expected_secs as u128;
    let ratio = ratio.clamp(64, 1024);
    let current_target = pow::nbits_to_target(current_nbits); // target of the old nbits
    let mut new_target = scale_target(&current_target, ratio); // slow blocks => bigger target
    let limit = pow_limit_bytes();
    if new_target.as_slice() > limit.as_slice() {
        new_target = limit; // never easier than the limit
    }
    target_to_nbits(&new_target)
}

/// The hardest and the easiest `nbits` that `compute_retarget` can return for a
/// window that ended with `current_nbits`: the results for a window 4x too fast
/// and 4x too slow (the clamp), in that order. Every valid retarget lies between
/// them because the rule is monotone in the measured time.
pub(crate) fn retarget_bounds(current_nbits: u32) -> (u32, u32) {
    // 250/1000 and 4000/1000 give the fixed-point ratios 64 and 1024 exactly.
    (
        compute_retarget(current_nbits, 250, 1000),
        compute_retarget(current_nbits, 4000, 1000),
    )
}

pub(crate) fn target_to_nbits(target: &[u8; 32]) -> u32 {
    let mut i = 0;
    while i < 32 && target[i] == 0 {
        i += 1;
    }
    if i == 32 {
        return spec::current_network().genesis_nbits();
    }

    let size = 32 - i;
    let mut mantissa: u32 = (target[i] as u32) << 16;
    if i + 1 < 32 {
        mantissa |= (target[i + 1] as u32) << 8;
    }
    if i + 2 < 32 {
        mantissa |= target[i + 2] as u32;
    }

    // The compact format reserves bit 23 of the mantissa as a sign bit. When
    // the leading mantissa bit is set, shift the mantissa right by one byte
    // and grow the size so that the value is never read as negative.
    let mut size = size as u32;
    if mantissa & 0x00800000 != 0 {
        mantissa >>= 8;
        size += 1;
    }

    (size << 24) | (mantissa & 0x007fffff)
}
