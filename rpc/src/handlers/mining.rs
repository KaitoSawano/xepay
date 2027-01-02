// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Mining: `getblocktemplate`, `submitblock`, `generatetoaddress`.

use crate::blockchain;
use crate::blockchain::Blockchain;
use crate::consensus;
use crate::node::trace::step;
use crate::p2p::network::NetworkCommand;
use crate::pow;
use crate::rpc::{optional_u64_param, to_aldian, to_coin, RpcHandler, RpcRequest, RpcResponse};
use crate::storage;
use crate::validation;
use serde_json::json;
use std::sync::atomic::Ordering;

impl RpcHandler {
    /// `getnetworkhashrate [nblocks] [height]`: estimated hash rate of the network.
    /// `nblocks` defaults to 120; `0` means "since the last difficulty change".
    /// `height` is the last block of the window (default: the tip).
    pub(in crate::rpc) fn m_getnetworkhashrate(&self, req: &RpcRequest) -> RpcResponse {
        let window = match optional_u64_param(req.params.first(), "nblocks") {
            Ok(v) => v.unwrap_or(crate::hashrate::DEFAULT_WINDOW),
            Err(e) => return RpcResponse::err(&e),
        };
        let at_height = match optional_u64_param(req.params.get(1), "height") {
            Ok(v) => v,
            Err(e) => return RpcResponse::err(&e),
        };
        let chain = self.state.chain.blocking_read();
        match crate::hashrate::network_hashrate(&chain, window, at_height) {
            Ok(h) => RpcResponse::ok(json!({
                "hashrate": h.hashes_per_second,
                "hashrate_text": crate::hashrate::format_hashrate(h.hashes_per_second),
                "blocks": h.blocks,
                "seconds": h.seconds,
                "work": h.work.to_string(),
                "from_height": h.from_height,
                "to_height": h.to_height,
            })),
            Err(e) => RpcResponse::err(&e),
        }
    }

    pub(in crate::rpc) fn m_getblocktemplate(&self, req: &RpcRequest) -> RpcResponse {
        let mining_address = match req.params.first().and_then(|v| v.as_str()) {
            Some(a) => a.to_string(),
            None => {
                return RpcResponse::err(
                    "getblocktemplate requires a mining address as the first parameter",
                )
            }
        };

        let mut c = self.state.chain.blocking_write();

        if !validation::is_valid_address(&mining_address, &c) {
            return RpcResponse::err("invalid mining address format");
        }

        let next_height = c.height() + 1;
        let subsidy = Blockchain::calculate_reward(next_height);

        let (prev_hash, previous_chainwork, nbits, previous_timestamp) = {
            let prev = c.chain.last().unwrap();
            (prev.hash.clone(), prev.chainwork, c.nbits, prev.timestamp)
        };

        // Transactions are selected and simulated on a throw-away state
        // batch (the live state is never touched). The same call yields
        // the post-block state root the miner must commit to.
        let candidates = c.mempool.clone();
        // Stale blocks the new block may include as uncles (their miners are
        // paid out of the subsidy; the state root below already reflects it).
        let forks = crate::storage::load_uncle_candidates(c.height());
        let uncles = c.select_uncles(&forks, next_height);
        let (mempool_snapshot, total_fees, state_root) = match c.build_block_candidate_with_uncles(
            candidates,
            &mining_address,
            next_height,
            subsidy,
            &uncles,
        ) {
            Ok(v) => v,
            Err(e) => return RpcResponse::err(&format!("template failed: {}", e)),
        };
        let uncle_paid = match crate::block::Block::uncles_total_for(subsidy, uncles.len()) {
            Some(v) => v,
            None => return RpcResponse::err("uncle reward overflow"),
        };
        let reward = match subsidy
            .checked_sub(uncle_paid)
            .and_then(|n| n.checked_add(total_fees))
        {
            Some(v) => v,
            None => return RpcResponse::err("block reward overflow"),
        };
        let state_root = if crate::consensus::rules::state_root_active(next_height) {
            state_root
        } else {
            String::new()
        };

        RpcResponse::ok(json!({
            "height": next_height,
            "previous_hash": prev_hash,
            "previous_chainwork": previous_chainwork.to_string(),
            // Milliseconds. A block must not be stamped earlier than its parent.
            "previous_timestamp": previous_timestamp.to_string(),
            "state_root": state_root,
            "nbits": nbits,
            "mining_address": mining_address,
            "reward_xepc": to_coin(reward),
            "reward_ald": to_aldian(reward),
            "subsidy_xepc": to_coin(subsidy),
            "subsidy_ald": to_aldian(subsidy),
            "total_fees_xepc": to_coin(total_fees),
            "total_fees_ald": to_aldian(total_fees),
            "mempool": mempool_snapshot,
            "uncles": uncles,
            "min_relay_fee_per_byte": blockchain::MIN_RELAY_FEE_PER_BYTE,
        }))
    }

    pub(in crate::rpc) fn m_submitblock(&mut self, req: &RpcRequest) -> RpcResponse {
        if req.params.is_empty() {
            return RpcResponse::err("submitblock requires a block parameter");
        }
        let block: crate::block::Block = match serde_json::from_value(req.params[0].clone()) {
            Ok(b) => b,
            Err(e) => return RpcResponse::err(&format!("invalid block: {}", e)),
        };

        let mut chain = self.state.chain.blocking_write();
        let prev = chain.chain.last().unwrap().clone();

        if block.previous_hash != prev.hash {
            if chain.has_block_hash(&block.previous_hash) {
                println!("[rpc] submitblock: potential reorg detected, calling handle_reorg");
                let result = crate::p2p::sync::SyncState::handle_reorg(&mut chain, block.clone());
                // A reorganization that failed and could not be undone halts the node.
                if let Some(reason) = chain.fault() {
                    crate::p2p::sync::halt_node(reason);
                }
                drop(chain);
                return match result {
                    Ok(_) => {
                        let tx = self.state.network_cmd_tx.clone();
                        let hash = block.hash.clone();
                        let _ = tx.blocking_send(NetworkCommand::BroadcastBlock(hash));
                        RpcResponse::ok(json!({
                            "accepted": true,
                            "height": block.index,
                            "hash": block.hash,
                            "reorg": true,
                        }))
                    }
                    Err(e) => RpcResponse::err(&format!("reorg failed: {}", e)),
                };
            } else {
                return RpcResponse::err("block rejected: parent not found (orphan)");
            }
        }

        // Full validation, including the strict per-transaction overlay
        // checks performed by `validate_block_transactions`. The security
        // comes from the exact reward check, the merkle root, the proof
        // of work, and the per-transaction nonce, balance, and signature
        // validation.
        if let Err(e) = validation::validate_block(&mut chain, &prev, &block) {
            return RpcResponse::err(&format!("block rejected: {}", e));
        }

        // Atomic apply: batch, state-root check, single synced write. On
        // any error nothing was changed.
        if let Err(e) = chain.connect_block(&block) {
            return RpcResponse::err(&format!("block rejected: {}", e));
        }

        chain.chain.push(block.clone());
        chain.adjust_difficulty();
        // SECURITY/USABILITY FIX: only drop transactions that are now stale
        // (mined or nonce already used). The old code cleared the whole
        // mempool, deleting every other user's pending transaction.
        chain.prune_mempool_after_block(); // drops mined entries and entries the sender can no longer afford

        block.log_add_to_wallet();

        if let Err(e) = storage::save_chain(&mut chain) {
            return RpcResponse::err(&format!("failed to save chain: {}", e));
        }

        drop(chain);

        let tx = self.state.network_cmd_tx.clone();
        let hash = block.hash.clone();
        let _ = tx.blocking_send(NetworkCommand::BroadcastBlock(hash));

        RpcResponse::ok(json!({
            "accepted": true,
            "height": block.index,
            "hash": block.hash,
            "txid": block.coinbase_txid,
            "merkle_root": block.merkle_root,
            "mined_at": block.mined_at,
            "mined_for": block.mined_for,
            "nbits": block.nbits,
        }))
    }

    pub(in crate::rpc) fn m_generatetoaddress(&mut self, req: &RpcRequest) -> RpcResponse {
        let n = match req.params.first().and_then(|v| v.as_u64()) {
            Some(n) => n,
            None => return RpcResponse::err("generatetoaddress requires a block count"),
        };
        let addr = match req.params.get(1).and_then(|v| v.as_str()) {
            Some(a) => a.to_string(),
            None => return RpcResponse::err("generatetoaddress requires an address"),
        };

        {
            let chain = self.state.chain.blocking_read();
            if !validation::is_valid_address(&addr, &chain) {
                return RpcResponse::err("invalid address format");
            }
            drop(chain);
        }

        self.state.interrupt.store(false, Ordering::SeqCst);

        let mut hashes: Vec<String> = Vec::new();

        for _ in 0..n {
            if self.state.interrupt.load(Ordering::SeqCst) {
                println!("[rpc] generatetoaddress interrupted by stop");
                break;
            }

            let (
                next_index,
                prev_hash,
                subsidy,
                nbits,
                valid_txs,
                previous_chainwork,
                total_fees,
                state_root,
                uncles,
                previous_timestamp,
            ) = {
                let mut chain = self.state.chain.blocking_write();
                let prev = chain.chain.last().unwrap().clone();
                let next_index = match prev.index.checked_add(1) {
                    Some(v) => v,
                    None => return RpcResponse::err("block index overflow"),
                };
                let subsidy = Blockchain::calculate_reward(next_index);

                if chain.circulating_supply_fast().saturating_add(subsidy) > consensus::max_supply()
                {
                    return RpcResponse::err("max supply reached");
                }

                // Selection and the state root are computed on a throw-away
                // batch. The live state and the mempool stay untouched
                // while the (long) proof of work runs, so an interrupt or
                // crash cannot leave a half-applied block behind.
                let candidates = chain.mempool.clone();
                // Include stale blocks as uncles when the rules allow it.
                step(
                    "mine",
                    &format!("looking for uncles for block {}", next_index),
                );
                let forks = crate::storage::load_uncle_candidates(chain.height());
                step("mine", "uncle candidates loaded");
                let uncles = chain.select_uncles(&forks, next_index);
                let (valid_txs, total_fees, root) = match chain.build_block_candidate_with_uncles(
                    candidates, &addr, next_index, subsidy, &uncles,
                ) {
                    Ok(v) => v,
                    Err(e) => return RpcResponse::err(&format!("failed to build block: {}", e)),
                };

                (
                    next_index,
                    prev.hash,
                    subsidy,
                    chain.nbits,
                    valid_txs,
                    prev.chainwork,
                    total_fees,
                    root,
                    uncles,
                    prev.timestamp,
                )
            };

            let mut block = match crate::block::Block::new_for(
                next_index,
                prev_hash,
                subsidy,
                total_fees,
                nbits,
                valid_txs,
                addr.clone(),
                previous_chainwork,
            ) {
                Ok(b) => b
                    .with_min_timestamp(previous_timestamp) // never earlier than the parent (E032)
                    .with_uncles(uncles)
                    .with_state_root(state_root),
                Err(e) => {
                    return RpcResponse::err(&format!("failed to create block: {}", e));
                }
            };

            step(
                "mine",
                &format!("proof of work starts for block {}", next_index),
            );
            if !pow::mine_interruptible(&mut block, nbits, Some(&self.state.interrupt)) {
                println!("[rpc] mining interrupted at height {}", next_index);
                break;
            }

            {
                let mut chain = self.state.chain.blocking_write();
                if chain.chain.last().map(|t| t.hash.as_str()) != Some(block.previous_hash.as_str())
                {
                    println!("[rpc] tip changed while mining; discarding block");
                    continue;
                }
                if let Err(e) = chain.connect_block(&block) {
                    return RpcResponse::err(&format!("block rejected: {}", e));
                }
                chain.chain.push(block.clone());
                chain.adjust_difficulty();
                chain.prune_mempool_after_block(); // drops mined entries and entries the sender can no longer afford
                block.log_add_to_wallet();
                // Like the P2P path: the block and the state are made durable at once; the
                // whole-chain save (mempool, snapshot, every block) runs once after the loop and
                // at shutdown. Saving the whole chain after every block is O(n) per block.
                step("mine", &format!("block {} connected", block.index));
                if let Err(e) = chain.state.flush() {
                    return RpcResponse::err(&format!("failed to flush state: {}", e));
                }
                step("mine", "state flushed");
                if let Err(e) = storage::save_block_only(&block) {
                    return RpcResponse::err(&format!("failed to save block: {}", e));
                }
                step("mine", "block stored");
            }

            step("mine", "broadcasting");
            let tx = self.state.network_cmd_tx.clone();
            let hash = block.hash.clone();
            let _ = tx.blocking_send(NetworkCommand::BroadcastBlock(hash));

            hashes.push(block.hash.clone());
        }

        // One full save when the run ends (normally, by an interrupt, or after `n` blocks).
        if !hashes.is_empty() {
            let mut chain = self.state.chain.blocking_write();
            if let Err(e) = storage::save_chain(&mut chain) {
                return RpcResponse::err(&format!("failed to save chain: {}", e));
            }
        }

        RpcResponse::ok(json!(hashes))
    }
}
