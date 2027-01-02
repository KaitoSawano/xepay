// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! How a block and its transactions are shown by `getblock`: in hex, not as raw text.
//!
//! - `hex` of a transaction (or, with verbosity 0, of the whole block) is the node's own
//!   serialization, the same bytes that the block files and the network messages carry. It is not
//!   the format of any other chain.
//! - The byte fields (`public_key`, `signature`, `next_auth_hash`) are hex strings.
//! - The text fields (`note`, `output_script`, the genesis script) are shown as `*_hex`: the
//!   UTF-8 bytes of the text. Verbosity 3 adds the readable text next to them.

use crate::block::Block;
use crate::pow;
use crate::rpc::{to_aldian, to_coin};
use crate::transaction::Transaction;
use serde_json::{json, Value};

/// What `getblock` shows when no verbosity is given.
pub const DEFAULT_BLOCK_VERBOSITY: u64 = 2;
/// The highest verbosity of `getblock`.
pub const MAX_BLOCK_VERBOSITY: u64 = 3;

/// The UTF-8 bytes of `text` as hex.
pub fn text_hex(text: &str) -> String {
    hex::encode(text.as_bytes())
}

/// The block as hex (bincode, as stored), or the reason it cannot be serialized.
pub fn block_hex(block: &Block) -> Result<String, String> {
    bincode::serialize(block)
        .map(hex::encode)
        .map_err(|e| format!("cannot serialize the block: {}", e))
}

/// A transaction with every byte field and every text field in hex. With `readable` the text
/// fields are also given as text.
pub fn tx_json(tx: &Transaction, readable: bool) -> Value {
    let raw = bincode::serialize(tx).unwrap_or_default();
    let mut obj = json!({
        "txid": tx.txid,
        "hex": hex::encode(&raw),
        "size": raw.len(),
        "from": tx.from,
        "to": tx.to,
        "amount_xepc": to_coin(tx.amount),
        "amount_ald": to_aldian(tx.amount),
        "fee_xepc": to_coin(tx.fee),
        "fee_ald": to_aldian(tx.fee),
        "nonce": tx.nonce,
        "is_message": tx.is_message_tx(),
        "note_hex": text_hex(&tx.note),
        "public_key": hex::encode(&tx.public_key),
        "signature": hex::encode(&tx.signature),
        "next_auth_hash": hex::encode(&tx.next_auth_hash),
        "output_script_hex": text_hex(&tx.output_script),
    });
    if readable {
        obj["note"] = json!(tx.note);
        obj["output_script"] = json!(tx.output_script);
    }
    obj
}

/// A block for `getblock` at `verbosity` 1 (transaction ids), 2 (transactions in hex) or 3 (as 2,
/// and the text fields as text too). Verbosity 0 is `block_hex`, not a JSON object.
/// `tip_height` gives `confirmations`; `next_hash` is the hash of the next block, if any.
pub fn block_json(
    block: &Block,
    tip_height: u64,
    next_hash: Option<&str>,
    verbosity: u64,
) -> Value {
    let readable = verbosity >= 3;
    let size = bincode::serialize(block).map(|b| b.len()).unwrap_or(0);
    let transactions: Vec<Value> = if verbosity <= 1 {
        block.transactions.iter().map(|t| json!(t.txid)).collect()
    } else {
        block
            .transactions
            .iter()
            .map(|t| tx_json(t, readable))
            .collect()
    };
    let mut obj = json!({
        "hash": block.hash,
        "confirmations": tip_height.saturating_sub(block.index).saturating_add(1),
        "height": block.index,
        "size": size,
        "nversion": block.nversion,
        "version_hex": format!("{:08x}", block.nversion),
        "index": block.index,
        "previous_hash": block.previous_hash,
        "merkle_root": block.merkle_root,
        "state_root": block.state_root,
        "transaction_root": block.transaction_root,
        "receipt_root": block.receipt_root,
        "uncles_hash": block.uncles_hash,
        "uncle_hashes": block.uncles.iter().map(|u| u.hash.clone()).collect::<Vec<String>>(),
        "timestamp": block.timestamp,
        "mined_at": block.mined_at,
        "mined_for": block.mined_for,
        "nonce": block.nonce,
        "nbits": block.nbits,
        "bits_hex": format!("{:08x}", block.nbits),
        "difficulty": pow::nbits_to_difficulty(block.nbits),
        "reward_xepc": to_coin(block.reward),
        "reward_ald": to_aldian(block.reward),
        "subsidy_xepc": to_coin(block.subsidy),
        "subsidy_ald": to_aldian(block.subsidy),
        "total_fees_xepc": to_coin(block.total_fees),
        "total_fees_ald": to_aldian(block.total_fees),
        "coinbase_txid": block.coinbase_txid,
        "blockchain_size": block.blockchain_size,
        "genesis_output_script_hex": text_hex(&block.genesis_output_script),
        "miner_pubkey": block.miner_pubkey,
        "miner_signature": block.miner_signature,
        "chainwork": block.chainwork.to_string(),
        "nextblockhash": next_hash,
        "transactions": transactions,
    });
    if readable {
        obj["genesis_output_script"] = json!(block.genesis_output_script);
    }
    obj
}
