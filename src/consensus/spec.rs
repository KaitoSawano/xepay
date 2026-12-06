// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Economic consensus parameters for XEPAY.
//!
//! Two kinds of parameters live here:
//!
//! * FATAL (genesis) parameters: `HASH_ALGO`, `SIGNATURE_ALGO`, `DECIMALS`,
//!   `ALD_PER_XEPC`, `MAX_SUPPLY(_XEPC)`, `INITIAL_REWARD`,
//!   `REWARD_REDUCTION_NUMERATOR/DENOMINATOR`,
//!   the genesis timestamp and nbits of every
//!   network. They are committed in the genesis hash (`consensus::genesis`).
//! * RULE parameters: `SUBSIDY_HALVING_INTERVAL` and
//!   `MINER_CONFIRMATION_WINDOW`, `DIFFICULTY_ADJUST_INTERVAL` and
//!   `POW_TARGET_SPACING_SECS` and `MAX_FUTURE_BLOCK_TIME_SECS`. They are the BASE values of the rule set
//!   (`consensus::rules::BASE_RULES`), never enter the genesis hash, and change
//!   through an activation height only.

use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Network {
    #[default]
    Main,
    Test,
    Regtest,
}

impl Network {
    pub fn name(&self) -> &'static str {
        match self {
            Network::Main => "main",
            Network::Test => "test",
            Network::Regtest => "regtest",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        match s {
            "main" => Some(Network::Main),
            "test" | "testnet" => Some(Network::Test),
            "regtest" => Some(Network::Regtest),
            _ => None,
        }
    }

    pub fn magic(&self) -> [u8; 4] {
        match self {
            Network::Main => NETWORK_MAGIC_MAIN,
            Network::Test => NETWORK_MAGIC_TEST,
            Network::Regtest => NETWORK_MAGIC_REGTEST,
        }
    }

    pub fn magic_hex(&self) -> String {
        let m = self.magic();
        format!("{:02x}{:02x}{:02x}{:02x}", m[0], m[1], m[2], m[3])
    }

    pub fn default_port(&self) -> u16 {
        match self {
            Network::Main => DEFAULT_PORT_MAIN,
            Network::Test => DEFAULT_PORT_TEST,
            Network::Regtest => DEFAULT_PORT_REGTEST,
        }
    }

    pub fn default_rpc_port(&self) -> u16 {
        match self {
            Network::Main => DEFAULT_RPC_PORT_MAIN,
            Network::Test => DEFAULT_RPC_PORT_TEST,
            Network::Regtest => DEFAULT_RPC_PORT_REGTEST,
        }
    }

    pub fn datadir_name(&self) -> &'static str {
        match self {
            Network::Main => DATADIR_NAME_MAIN,
            Network::Test => DATADIR_NAME_TEST,
            Network::Regtest => DATADIR_NAME_REGTEST,
        }
    }

    pub fn genesis_timestamp(&self) -> u128 {
        match self {
            Network::Main => GENESIS_TIMESTAMP_MAIN,
            Network::Test => GENESIS_TIMESTAMP_TEST,
            Network::Regtest => GENESIS_TIMESTAMP_REGTEST,
        }
    }

    pub fn genesis_nbits(&self) -> u32 {
        match self {
            Network::Main => GENESIS_NBITS_MAIN,
            Network::Test => GENESIS_NBITS_TEST,
            Network::Regtest => GENESIS_NBITS_REGTEST,
        }
    }

    pub fn expected_genesis_nonce(&self) -> u64 {
        match self {
            // Single source of truth: the genesis module.
            Network::Main => crate::consensus::genesis::EXPECTED_GENESIS_NONCE,
            Network::Test => crate::consensus::genesis::TESTNET_EXPECTED_GENESIS_NONCE,
            Network::Regtest => crate::consensus::genesis::REGTEST_EXPECTED_GENESIS_NONCE,
        }
    }
}

static CURRENT_NETWORK: OnceLock<Network> = OnceLock::new();

pub fn current_network() -> Network {
    *CURRENT_NETWORK.get_or_init(|| {
        if let Ok(v) = std::env::var("XEPAY_NETWORK") {
            if let Some(n) = Network::from_name(&v) {
                return n;
            }
        }
        Network::Main
    })
}

pub fn set_current_network(network: Network) {
    let _ = CURRENT_NETWORK.set(network);
}

// ----------------------------------------------------------------------
// Coin identity (shared by all networks)
// ----------------------------------------------------------------------

pub const COIN_NAME: &str = "XEPAY";
pub const SYMBOL: &str = "XEPC";

/// Name of the smallest unit (the smallest indivisible unit).
pub const UNIT_NAME: &str = "Aldian";
/// Symbol of the smallest unit.
pub const UNIT_SYMBOL: &str = "ALD";

pub const VERSION: &str = "0.1.0";
pub const PROTOCOL_VERSION: u32 = 2;

pub const HASH_ALGO: &str = "SHA3-256";
// [IMPORTANT] This label is part of the genesis commitment (and therefore of the
// pinned genesis hash). The signature scheme is Ed25519 with auto key-rotation
// (see `crate::ed25519`). Changing this text requires mining a new genesis block.
pub const SIGNATURE_ALGO: &str = "Ed25519";
pub const DECIMALS: u32 = 8;

/// The number of Aldian in one XEPC.
/// 1 XEPC = 100_000_000 Aldian (8 decimals).
pub const ALD_PER_XEPC: u64 = 100_000_000;

// === ECONOMIC PARAMETERS ===
// Total supply: 780,000,000 XEPC (maximum; the schedule pays 779,999,957.88 XEPC)
// Initial reward: 15 XEPC
// Reward reduction: 10% per era (not 50% halving)
// Era interval: 5,200,000 block (~2.47 years)
// The reward is constant inside an era and reduced when a new era starts, like
// the era based emission of Ethereum Classic (ECIP-1017), but with these
// values: 5,200,000 x 15 x (1 + 0.9 + 0.81 + ...) = 780,000,000 XEPC in the
// limit (the genesis block is block 0 of era 0 and counts inside the first
// era). The reward is rounded down at every era step, so the real total is
// 779,999,957.88 XEPC, 42.12 XEPC below the maximum supply. Uncle rewards are
// not extra coins: they are paid out of the subsidy of the including block.
// Supply exhaustion: ~108 years for 99%, ~200+ years for 99.99%
// Block time: 15 seconds (see POW_TARGET_SPACING_SECS).

pub const MAX_SUPPLY_XEPC: u64 = 780_000_000;
pub const MAX_SUPPLY: u64 = MAX_SUPPLY_XEPC * ALD_PER_XEPC;

// 15 XEPC expressed in Aldian.
pub const INITIAL_REWARD: u64 = 15 * ALD_PER_XEPC;

// Era interval (5,200,000 block ≈ 2.47 years).
// RULE parameter: base value only, it does not influence the genesis hash.
pub const SUBSIDY_HALVING_INTERVAL: u64 = 5_200_000;

// Reward reduction per era: 10% (0.9x).
// reward(era) = INITIAL_REWARD × 0.9^era
// In integer math: reward = INITIAL_REWARD × 9^era / 10^era
pub const REWARD_REDUCTION_NUMERATOR: u64 = 9;
pub const REWARD_REDUCTION_DENOMINATOR: u64 = 10;

// Uncle reward divisor: the miner of an uncle block receives
// `subsidy / UNCLE_REWARD_DIVISOR` (1/32 of the block reward of the block that
// includes it). The amount is TAKEN FROM the subsidy of the including block, so
// the total created per block never exceeds the subsidy and MAX_SUPPLY stays
// exact. It shapes the emission, so it is a FATAL (genesis) parameter.
pub const UNCLE_REWARD_DIVISOR: u64 = 32;

// There is no limit on the number of eras (the emission model has none). With
// a 10% reduction and integer rounding the reward reaches 0 Aldian by itself,
// after about 185 eras, and stays 0.

// Block time: a RULE parameter (NOT part of the genesis hash). This is the BASE
// value; a later value is scheduled with an activation height in
// `rules::RuleSet::target_spacing_secs`. A node that uses another block time
// than the rest of the network rejects their blocks at the next difficulty
// adjustment and is cut off from the chain.
pub const POW_TARGET_SPACING_SECS: u64 = 15;

// NOTE: DIFFICULTY_ADJUST_INTERVAL must be declared before
// POW_TARGET_TIMESPAN_SECS because the latter depends on the former.
// RULE parameter (NOT part of the genesis hash): the BASE limit for how far a
// block timestamp may lie ahead of the local clock, 10 minutes (40 blocks).
// Scheduled changes go through `rules::RuleSet::max_future_block_time_secs`.
pub const MAX_FUTURE_BLOCK_TIME_SECS: u64 = 600;

// RULE parameter (NOT part of the genesis hash): the BASE number of blocks
// between two difficulty adjustments, 2,400 blocks = 10 hours at the 15 second
// target. A later value is scheduled with an activation height in
// `rules::RuleSet::retarget_interval`; a node that uses another interval than
// the rest of the network rejects their blocks and is cut off from the chain.
pub const DIFFICULTY_ADJUST_INTERVAL: u64 = 2_400;

/// Base retarget window in seconds (10 hours).
pub const RETARGET_TIMESPAN_SECS: u64 = DIFFICULTY_ADJUST_INTERVAL * POW_TARGET_SPACING_SECS;
/// Base retarget window in blocks (2,400 blocks).
pub const RETARGET_INTERVAL_BLOCKS: u64 = DIFFICULTY_ADJUST_INTERVAL;
pub const POW_TARGET_TIMESPAN_SECS: u64 = DIFFICULTY_ADJUST_INTERVAL * POW_TARGET_SPACING_SECS;
// RULE parameter: base value only, it does not influence the genesis hash.
pub const MINER_CONFIRMATION_WINDOW: u64 = 69_120;

// ----------------------------------------------------------------------
// Mainnet parameters
// ----------------------------------------------------------------------

// The magic is exactly 4 bytes (it sits in every P2P message header), so "XEPAY" does not fit: "XEPA".
pub const NETWORK_MAGIC_MAIN: [u8; 4] = [0x58, 0x45, 0x50, 0x41]; // "XEPA" (hard fork: was "XEPC")
pub const DEFAULT_PORT_MAIN: u16 = 7555;
pub const DEFAULT_RPC_PORT_MAIN: u16 = 7554;
pub const DATADIR_NAME_MAIN: &str = ".xepay";

// HARD FORK: New genesis timestamp (2026-12-01 10:00:00 UTC).
pub const GENESIS_TIMESTAMP_MAIN: u128 = 1796119200000;
// Genesis difficulty (compact nbits) of the mainnet.
pub const GENESIS_NBITS_MAIN: u32 = 0x1e0ffff0;

// ----------------------------------------------------------------------
// Testnet parameters
// ----------------------------------------------------------------------

pub const NETWORK_MAGIC_TEST: [u8; 4] = [0x58, 0x54, 0x45, 0x53]; // "XTES" (hard fork: was "ZTES")
pub const DEFAULT_PORT_TEST: u16 = 12255;
pub const DEFAULT_RPC_PORT_TEST: u16 = 12254;
pub const DATADIR_NAME_TEST: &str = ".xepay-testnet";
pub const GENESIS_TIMESTAMP_TEST: u128 = 1796122800000;
// Genesis difficulty (compact nbits) of the testnet.
pub const GENESIS_NBITS_TEST: u32 = 0x1e0ffff0;

// ----------------------------------------------------------------------
// Regtest parameters
// ----------------------------------------------------------------------

pub const NETWORK_MAGIC_REGTEST: [u8; 4] = [0x58, 0x52, 0x45, 0x47]; // "XREG" (hard fork: was "ZREG")
pub const DEFAULT_PORT_REGTEST: u16 = 18444;
pub const DEFAULT_RPC_PORT_REGTEST: u16 = 18443;
pub const DATADIR_NAME_REGTEST: &str = ".xepay-regtest";
pub const GENESIS_TIMESTAMP_REGTEST: u128 = 1796126400000;
// Genesis difficulty (compact nbits) of regtest (trivial, for local development).
pub const GENESIS_NBITS_REGTEST: u32 = 0x207fffff;

// ----------------------------------------------------------------------
// Legacy accessors
// ----------------------------------------------------------------------

pub fn coin_name() -> &'static str {
    COIN_NAME
}
pub fn symbol() -> &'static str {
    SYMBOL
}
pub fn version() -> &'static str {
    VERSION
}
pub fn protocol_version() -> u32 {
    PROTOCOL_VERSION
}
pub fn hash_algo() -> &'static str {
    HASH_ALGO
}
pub fn signature_algo() -> &'static str {
    SIGNATURE_ALGO
}
pub fn decimals() -> u32 {
    DECIMALS
}
pub fn ald_per_xepc() -> u64 {
    ALD_PER_XEPC
}
pub fn max_supply_xepc() -> u64 {
    MAX_SUPPLY_XEPC
}
pub fn max_supply() -> u64 {
    MAX_SUPPLY
}
pub fn initial_reward() -> u64 {
    INITIAL_REWARD
}
pub fn subsidy_halving_interval() -> u64 {
    SUBSIDY_HALVING_INTERVAL
}
pub fn reward_reduction_numerator() -> u64 {
    REWARD_REDUCTION_NUMERATOR
}
pub fn reward_reduction_denominator() -> u64 {
    REWARD_REDUCTION_DENOMINATOR
}
pub fn uncle_reward_divisor() -> u64 {
    UNCLE_REWARD_DIVISOR
}
pub fn pow_target_spacing_secs() -> u64 {
    POW_TARGET_SPACING_SECS
}
pub fn pow_target_timespan_secs() -> u64 {
    POW_TARGET_TIMESPAN_SECS
}
pub fn miner_confirmation_window() -> u64 {
    MINER_CONFIRMATION_WINDOW
}
pub fn difficulty_adjust_interval() -> u64 {
    DIFFICULTY_ADJUST_INTERVAL
}
