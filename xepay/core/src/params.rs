// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Chain parameters shared by transaction and block validation.

use crate::scheme::{ALGO_ED25519, ALGO_FALCON_512}; // algorithm ids

/// The only block header version understood today.
pub const BLOCK_VERSION: u32 = 1;

/// Consensus parameters of one network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsensusParams {
    /// Chain id mixed into every signed digest (replay protection across chains).
    pub chain_id: u64,
    /// Block reward of height 0, in the smallest coin unit.
    pub initial_reward: u128,
    /// Number of blocks between two reward halvings (0 = reward is always zero).
    pub halving_interval: u64,
    /// Smallest fee a transaction must pay.
    pub min_fee: u128,
    /// Maximum number of transactions in one block.
    pub max_txs_per_block: usize,
    /// How far (seconds) a block timestamp may be ahead of the local clock.
    pub max_future_drift_secs: u64,
    /// Height from which `ALGO_FALCON_512` witnesses are accepted
    /// (`None` = Falcon-512 is not active yet).
    pub falcon_activation_height: Option<u64>,
}

impl ConsensusParams {
    /// Small values for local tests and the regression network.
    pub fn regtest() -> Self {
        ConsensusParams {
            chain_id: 1337,
            initial_reward: 5_000_000_000,
            halving_interval: 150,
            min_fee: 1,
            max_txs_per_block: 1_000,
            max_future_drift_secs: 7_200,
            falcon_activation_height: None,
        }
    }

    /// True when witnesses / addresses of `algo_id` are valid at `height`.
    pub fn is_algo_enabled(&self, algo_id: u8, height: u64) -> bool {
        match algo_id {
            ALGO_ED25519 => true, // always active
            // Falcon-512 turns on at the configured hard-fork height.
            ALGO_FALCON_512 => matches!(self.falcon_activation_height, Some(h) if height >= h),
            _ => false, // unknown algorithms are never valid
        }
    }

    /// Block reward at `height` (halves every `halving_interval` blocks).
    ///
    /// Supply note (design decision, not decided here): this crate has NO
    /// explicit maximum supply. The halving schedule bounds the total reward
    /// mathematically (about `2 * initial_reward * halving_interval`), and
    /// every credit uses checked arithmetic (`State::total_supply` is a
    /// checked `u128` sum), but no rule rejects a block for passing a cap.
    /// The node (`xepay`, `validation.rs`) enforces `MAX_SUPPLY_XEPC` itself and
    /// does not use this crate. A cap here needs a value chosen by the owner
    /// (and a matching consensus rule), so none is invented.
    pub fn block_reward(&self, height: u64) -> u128 {
        // Number of halvings so far; a zero interval gives the largest value => reward 0.
        let halvings = height
            .checked_div(self.halving_interval)
            .unwrap_or(u64::MAX);
        // Shift amounts must fit u32; a bigger value means "shifted away completely".
        let shift = u32::try_from(halvings).unwrap_or(u32::MAX);
        // checked_shr returns None for shifts >= 128 bits, i.e. reward = 0.
        self.initial_reward.checked_shr(shift).unwrap_or(0)
    }
}
