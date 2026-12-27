// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! What a block must show before the node keeps it in memory, and how much memory the waiting
//! pools may use (`docs/P2P_NETWORK.md`, "Waiting pools").
//!
//! Three pools hold blocks that cannot be connected yet: orphans (the parent is unknown), blocks
//! ahead of the local clock, and side-branch blocks. They used to be bounded by a COUNT only, and
//! the orphan pool took a block without looking at it. A peer could therefore fill it with junk
//! (no work needed) and, because a pool is keyed by the claimed hash, keep the real block of that
//! hash out. The rules here are node policy, not consensus: they never change which blocks are
//! valid, they only decide what is worth keeping while waiting.
//!
//! * `cheap_checks`: the hash matches the contents, the difficulty is not easier than the proof-of-
//!   work limit, the body belongs to the header (Merkle root, transaction and receipt roots, txids),
//!   and the work is really there. A block that fails is an invalid block, not an orphan.
//! * `index_in_window`: the claimed height is near the tip. The Xephash epoch cache of a height far
//!   away would have to be built just to look at the block, which is a cheap way to burn CPU.
//! * `block_bytes` and the `MAX_*_BYTES` budgets: a pool also has a size in bytes, so a few huge
//!   blocks cannot use what a hundred ordinary ones would. A block bigger than the whole budget is
//!   not kept.
//! * `MAX_ORPHANS_PER_PEER`, `MAX_FUTURE_PER_PEER`: one peer cannot take the whole pool; its own
//!   oldest entry goes first.

use crate::block::Block;
use crate::pow;
use crate::transaction::Transaction;
use crate::validation::{self, ValidationError};

/// Memory the orphan pool may use (estimated, `block_bytes`).
pub const MAX_ORPHAN_BYTES: usize = 32 * 1024 * 1024;
/// Memory the pool of blocks waiting for the local clock may use.
pub const MAX_FUTURE_BYTES: usize = 32 * 1024 * 1024;
/// Memory the side-branch pool may use (the blocks are also on disk).
pub const MAX_SIDE_CHAIN_BYTES: usize = 256 * 1024 * 1024;
/// Orphans one peer may have in the pool at the same time.
pub const MAX_ORPHANS_PER_PEER: usize = 25;
/// Blocks one peer may have waiting for the clock at the same time.
pub const MAX_FUTURE_PER_PEER: usize = 8;
/// A block that cannot be connected is only kept when its height is within this many blocks of the
/// tip: a retarget window (2,400) plus the download window (1,024). On the main network that is
/// less than one Xephash epoch (30,000 blocks), so at most two epoch caches are ever needed.
pub const INDEX_WINDOW: u64 = 3_424;

/// Estimated size in memory of a transaction.
fn tx_bytes(tx: &Transaction) -> usize {
    [
        256,
        tx.txid.len(),
        tx.from.len(),
        tx.to.len(),
        tx.note.len(),
        tx.output_script.len(),
        tx.public_key.len(),
        tx.signature.len(),
        tx.next_auth_hash.len(),
    ]
    .iter()
    .fold(0usize, |sum, part| sum.saturating_add(*part))
}

/// Estimated size in memory of a block with its transactions and uncles. An estimate: it counts
/// the text and byte fields and adds a fixed amount per object, which is close enough to bound a pool.
pub fn block_bytes(block: &Block) -> usize {
    let mut total = [
        512,
        block.mined_at.len(),
        block.mined_for.len(),
        block.previous_hash.len(),
        block.merkle_root.len(),
        block.hash.len(),
        block.coinbase_txid.len(),
        block.genesis_output_script.len(),
        block.miner_pubkey.len(),
        block.miner_signature.len(),
        block.state_root.len(),
        block.transaction_root.len(),
        block.receipt_root.len(),
        block.uncles_hash.len(),
    ]
    .iter()
    .fold(0usize, |sum, part| sum.saturating_add(*part));
    for tx in &block.transactions {
        total = total.saturating_add(tx_bytes(tx));
    }
    for uncle in &block.uncles {
        total = total.saturating_add(block_bytes(uncle));
    }
    total
}

/// The difficulty of the block is a valid one: not zero, and not easier than the proof-of-work
/// limit (a retarget never goes above it, so no valid block does).
pub fn rule_nbits_within_limit(block: &Block) -> Result<(), ValidationError> {
    let target = pow::nbits_to_target(block.nbits);
    let limit = crate::blockchain::pow_limit_bytes();
    if target.iter().all(|&b| b == 0) || target.as_slice() > limit.as_slice() {
        return Err(ValidationError::new(
            "E037",
            format!(
                "nbits {:#010x} of block {} is not a valid difficulty",
                block.nbits, block.index
            ),
        ));
    }
    Ok(())
}

/// The cheap part of the block rules, in order of cost: the hash is the hash of the contents, the
/// difficulty is a valid one, the work is there. The same functions the full validation calls.
pub fn cheap_checks(block: &Block) -> Result<(), ValidationError> {
    validation::rule_block_hash_consistent(block)?;
    rule_nbits_within_limit(block)?;
    // The body must belong to the header. From the state-root height the block hash covers only
    // the header, so without these checks anyone could put a foreign body under a real header
    // (real work, real hash) and keep the real block out of the pool. The txid covers every
    // field of a transaction, and the roots cover the txids, so a body that passes is the real
    // one. All of this is hashing only (no signatures) and runs before the proof-of-work check.
    validation::rule_block_merkle_root(block)?;
    validation::rule_block_roots(block)?;
    for tx in &block.transactions {
        validation::rule_txid_consistent(tx)?;
    }
    validation::rule_block_pow(block)
}

/// True when `index` is within `INDEX_WINDOW` blocks of `tip_index`, on either side.
pub fn index_in_window(index: u64, tip_index: u64) -> bool {
    index <= tip_index.saturating_add(INDEX_WINDOW)
        && index.saturating_add(INDEX_WINDOW) >= tip_index
}
