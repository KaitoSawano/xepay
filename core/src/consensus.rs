// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Consensus engine: transaction and block validation.
//!
//! Rules that hold everywhere in this file:
//! * No panics: only `Result`, `checked_*` arithmetic and `.get(..)`.
//! * Atomicity: all work happens on an `Overlay`; the `State` is written once,
//!   at the very end, after every check passed.

use xepay_crypto::xephash::Engine; // PoW engine

use crate::block::{compute_roots, Block, BlockHeader}; // block types
use crate::error::{BlockError, ConsensusError}; // errors
use crate::params::{ConsensusParams, BLOCK_VERSION}; // parameters
use crate::scheme; // signature dispatch
use crate::state::{Overlay, State}; // state + overlay
use crate::types::{address_algo, Address, Hash32, Transaction, ZERO_HASH}; // data types
use crate::util::{ct_eq_32, xephash}; // hashing + constant-time compare

/// True when `address` carries an algorithm byte that is active at `height`.
fn address_is_valid(address: &Address, params: &ConsensusParams, height: u64) -> bool {
    params.is_algo_enabled(address_algo(address), height)
}

/// Validate one transaction against `overlay` and apply it to the overlay.
/// Returns the fee. Nothing is written to the overlay unless every check passed.
pub fn validate_and_apply_tx_in(
    overlay: &mut Overlay<'_>,
    tx: &Transaction,
    params: &ConsensusParams,
    height: u64,
) -> Result<u128, ConsensusError> {
    let core = &tx.core; // what is paid
    let witness = &tx.witness; // who authorizes it

    // 1. Replay protection across chains.
    if core.chain_id != params.chain_id {
        return Err(ConsensusError::WrongChainId);
    }
    // 2. The signature algorithm must be active at this height.
    if !params.is_algo_enabled(witness.algo_id, height) {
        return Err(ConsensusError::UnsupportedAlgorithm(witness.algo_id));
    }
    // 3. Exact key and signature sizes for that algorithm.
    let (pk_len, sig_len) = scheme::expected_lengths(witness.algo_id)
        .ok_or(ConsensusError::UnsupportedAlgorithm(witness.algo_id))?;
    if witness.public_key.len() != pk_len {
        return Err(ConsensusError::BadKeyLength);
    }
    if witness.signature.len() != sig_len {
        return Err(ConsensusError::BadSignatureLength);
    }
    // 4. Cheap value rules.
    if core.amount == 0 {
        return Err(ConsensusError::ZeroAmount);
    }
    if core.fee < params.min_fee {
        return Err(ConsensusError::FeeTooLow);
    }
    // 5. Both addresses must use an active algorithm prefix.
    if !address_is_valid(&core.sender_address, params, height)
        || !address_is_valid(&core.recipient_address, params, height)
    {
        return Err(ConsensusError::InvalidAddress);
    }
    // 6. The sender must exist.
    let mut sender = overlay
        .get(&core.sender_address)
        .ok_or(ConsensusError::UnknownAccount)?;
    // 7. The presented key must be the CURRENT key of the account. After a
    //    rotation the old key fails here, which also blocks replays.
    let presented_hash = xephash(&witness.public_key);
    if !ct_eq_32(&presented_hash, &sender.active_auth_hash) {
        return Err(ConsensusError::AuthHashMismatch);
    }
    // 8. Strict nonce.
    if core.nonce != sender.nonce {
        return Err(ConsensusError::BadNonce {
            expected: sender.nonce,
            got: core.nonce,
        });
    }
    // 9. The next key commitment must never brick the account.
    if ct_eq_32(&core.next_auth_hash, &ZERO_HASH)
        || ct_eq_32(&core.next_auth_hash, &sender.active_auth_hash)
    {
        return Err(ConsensusError::InvalidNextAuthHash);
    }
    // 10. Money math with checked arithmetic only.
    let total = core
        .amount
        .checked_add(core.fee)
        .ok_or(ConsensusError::ArithmeticOverflow)?;
    let remaining = sender
        .balance
        .checked_sub(total)
        .ok_or(ConsensusError::InsufficientBalance)?;
    let new_nonce = sender
        .nonce
        .checked_add(1)
        .ok_or(ConsensusError::ArithmeticOverflow)?;
    // 11. Signature (strict) over the domain-separated digest.
    let digest = core.signing_digest(witness.algo_id);
    scheme::verify_signature(
        witness.algo_id,
        &witness.public_key,
        &digest,
        &witness.signature,
    )?;

    // 12. Compute the new account versions BEFORE writing anything, so a
    //     failing credit cannot leave a half-applied transaction behind.
    sender.balance = remaining;
    sender.nonce = new_nonce;
    sender.active_auth_hash = core.next_auth_hash; // auto key-rotation
    if core.recipient_address == core.sender_address {
        // Self-payment: the amount returns to the same account.
        sender.balance = sender
            .balance
            .checked_add(core.amount)
            .ok_or(ConsensusError::BalanceOverflow)?;
        overlay.put(sender);
    } else {
        let mut recipient = overlay.get_or_new(&core.recipient_address);
        recipient.balance = recipient
            .balance
            .checked_add(core.amount)
            .ok_or(ConsensusError::BalanceOverflow)?;
        overlay.put(sender); // both writes happen only now
        overlay.put(recipient);
    }
    Ok(core.fee)
}

/// Validate one transaction and, only if it is fully valid, apply it to `state`.
/// `height` is the height of the block the transaction would be included in.
pub fn validate_and_apply_tx(
    state: &mut State,
    tx: &Transaction,
    params: &ConsensusParams,
    height: u64,
) -> Result<u128, ConsensusError> {
    let (fee, dirty) = {
        let mut overlay = Overlay::new(&*state); // read-only view of the state
        let fee = validate_and_apply_tx_in(&mut overlay, tx, params, height)?;
        (fee, overlay.into_dirty())
    }; // the borrow of `state` ends here
    state.commit(dirty); // the only write, after all checks
    Ok(fee)
}

/// Where the next block must attach.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChainTip {
    /// Height the next block must have.
    pub next_height: u64,
    /// Hash the next block must reference.
    pub prev_hash: Hash32,
    /// Timestamp of the tip (the next block must be later).
    pub prev_timestamp: u64,
}

impl ChainTip {
    /// The "tip" before the genesis block.
    pub fn genesis_parent() -> Self {
        ChainTip {
            next_height: 0,
            prev_hash: ZERO_HASH,
            prev_timestamp: 0,
        }
    }

    /// The tip after `header` was accepted.
    pub fn after(header: &BlockHeader) -> Result<Self, BlockError> {
        Ok(ChainTip {
            next_height: header
                .height
                .checked_add(1)
                .ok_or(ConsensusError::ArithmeticOverflow)?,
            prev_hash: header.hash(),
            prev_timestamp: header.timestamp,
        })
    }
}

/// Everything block validation needs besides the block and the state.
pub struct BlockContext<'a> {
    pub params: &'a ConsensusParams,
    pub engine: &'a Engine,
    pub tip: ChainTip,
    /// Target the header must carry (the retarget algorithm lives outside this core).
    pub expected_target: Hash32,
    /// Local clock (unix seconds) used for the future-timestamp rule.
    pub now: u64,
}

/// Result of an accepted block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockSummary {
    pub block_hash: Hash32,
    pub reward: u128,
    pub total_fees: u128,
    pub tx_count: usize,
}

/// Validate a whole block (header, roots, PoW, every transaction, reward) and
/// apply it to `state` atomically: on any error `state` is left untouched.
pub fn validate_and_apply_block(
    state: &mut State,
    block: &Block,
    ctx: &BlockContext<'_>,
) -> Result<BlockSummary, BlockError> {
    let header = &block.header;

    // --- cheap header rules first ---
    if header.version != BLOCK_VERSION {
        return Err(BlockError::BadVersion);
    }
    if header.height != ctx.tip.next_height {
        return Err(BlockError::BadHeight {
            expected: ctx.tip.next_height,
            got: header.height,
        });
    }
    if !ct_eq_32(&header.prev_block_hash, &ctx.tip.prev_hash) {
        return Err(BlockError::BadPrevHash);
    }
    if header.timestamp <= ctx.tip.prev_timestamp {
        return Err(BlockError::TimestampNotAfterParent);
    }
    let latest_allowed = ctx.now.saturating_add(ctx.params.max_future_drift_secs);
    if header.timestamp > latest_allowed {
        return Err(BlockError::TimestampTooFarInFuture);
    }
    if header.difficulty_target != ctx.expected_target {
        return Err(BlockError::BadTarget);
    }
    if block.transactions.len() > ctx.params.max_txs_per_block {
        return Err(BlockError::TooManyTransactions);
    }
    if !address_is_valid(&header.miner_address, ctx.params, header.height) {
        return Err(BlockError::InvalidMinerAddress);
    }

    // --- Merkle roots (cheap, and they bind the transactions to the header) ---
    let (tx_root, witness_root) = compute_roots(&block.transactions)?;
    if !ct_eq_32(&tx_root, &header.tx_root) {
        return Err(BlockError::TxRootMismatch);
    }
    if !ct_eq_32(&witness_root, &header.witness_root) {
        return Err(BlockError::WitnessRootMismatch);
    }

    // --- proof of work before any signature work (DoS protection) ---
    if !header.meets_pow(ctx.engine)? {
        return Err(BlockError::InsufficientPow);
    }

    // --- transactions, all on the overlay ---
    let (summary, dirty) = {
        let mut overlay = Overlay::new(&*state);
        let mut total_fees: u128 = 0;
        for (index, tx) in block.transactions.iter().enumerate() {
            let fee = validate_and_apply_tx_in(&mut overlay, tx, ctx.params, header.height)
                .map_err(|source| BlockError::InvalidTransaction { index, source })?;
            total_fees = total_fees
                .checked_add(fee)
                .ok_or(BlockError::RewardOverflow)?;
        }
        // --- miner payout: block reward + all fees ---
        let reward = ctx.params.block_reward(header.height);
        let payout = reward
            .checked_add(total_fees)
            .ok_or(BlockError::RewardOverflow)?;
        let mut miner = overlay.get_or_new(&header.miner_address);
        miner.balance = miner
            .balance
            .checked_add(payout)
            .ok_or(BlockError::RewardOverflow)?;
        overlay.put(miner);
        let summary = BlockSummary {
            block_hash: header.hash(),
            reward,
            total_fees,
            tx_count: block.transactions.len(),
        };
        (summary, overlay.into_dirty())
    }; // the borrow of `state` ends here

    state.commit(dirty); // the single state mutation, after 100% of the checks
    Ok(summary)
}
