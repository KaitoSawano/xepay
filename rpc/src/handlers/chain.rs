// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Reading the chain: balances, nonces, blocks, headers, tips, genesis, `verifychain`.

use crate::blockchain;
use crate::consensus;
use crate::pow;
use crate::rpc::{to_aldian, to_coin, RpcHandler, RpcRequest, RpcResponse};
use crate::validation;
use crate::wallet::Wallet;
use serde_json::json;
use serde_json::Value;

impl RpcHandler {
    pub(in crate::rpc) fn m_getbalance(&self, req: &RpcRequest) -> RpcResponse {
        if let Some(addr) = req.params.first().and_then(|v| v.as_str()) {
            let chain = self.state.chain.blocking_read();
            if !validation::is_valid_address(addr, &chain) {
                return RpcResponse::err("invalid address format");
            }
            let height = chain.height();
            let balance = chain.balance_of(addr);
            let mature = chain.mature_balance_at(addr, height);
            let immature = chain.immature_balance_of(addr);
            let nonce = chain.nonce_of(addr);
            drop(chain);
            return RpcResponse::ok(json!({
                "address": addr,
                "balance_xepc": to_coin(balance),
                "balance_ald": to_aldian(balance),
                "mature_balance_xepc": to_coin(mature),
                "mature_balance_ald": to_aldian(mature),
                "immature_balance_xepc": to_coin(immature),
                "immature_balance_ald": to_aldian(immature),
                "nonce": nonce,
            }));
        }

        let w = match Wallet::load_default() {
            Ok(w) => w,
            Err(e) => return RpcResponse::err(&Wallet::open_error_message(&e)),
        };
        let chain = self.state.chain.blocking_read();
        let mut total: u64 = 0;
        for entry in &w.entries {
            total = total.saturating_add(chain.balance_of(&entry.address));
        }
        RpcResponse::ok(json!({
            "wallet_total_balance_xepc": to_coin(total),
            "wallet_total_balance_ald": to_aldian(total),
            "addresses": w.entries.len(),
            "blockchain_height": chain.height(),
        }))
    }

    pub(in crate::rpc) fn m_getnonce(&self, req: &RpcRequest) -> RpcResponse {
        let addr = match req.params.first().and_then(|v| v.as_str()) {
            Some(a) => a.to_string(),
            None => match Wallet::load_default() {
                Ok(w) => match w.default_address() {
                    Some(e) => e.address.clone(),
                    None => return RpcResponse::err("wallet has no addresses"),
                },
                Err(e) => return RpcResponse::err(&Wallet::open_error_message(&e)),
            },
        };

        let chain = self.state.chain.blocking_read();
        if !validation::is_valid_address(&addr, &chain) {
            return RpcResponse::err("invalid address format");
        }
        drop(chain);

        let chain = self.state.chain.blocking_read();
        RpcResponse::ok(json!({
            "address": addr,
            "nonce": chain.nonce_of(&addr),
            "next_nonce": chain.next_nonce_for(&addr),
        }))
    }

    pub(in crate::rpc) fn m_getblockhash(&self, req: &RpcRequest) -> RpcResponse {
        let height = match req.params.first().and_then(|v| v.as_u64()) {
            Some(h) => h,
            None => return RpcResponse::err("getblockhash requires a height"),
        };
        let chain = self.state.chain.blocking_read();
        if height as usize >= chain.chain.len() {
            return RpcResponse::err("height out of range");
        }
        RpcResponse::ok(json!(chain.chain[height as usize].hash))
    }

    pub(in crate::rpc) fn m_getblock(&self, req: &RpcRequest) -> RpcResponse {
        let hash = match req.params.first().and_then(|v| v.as_str()) {
            Some(h) => h,
            None => return RpcResponse::err("getblock requires a hash"),
        };
        let chain = self.state.chain.blocking_read();
        let block = match chain.block_by_hash(hash) {
            Some(b) => b,
            None => return RpcResponse::err("block not found"),
        };
        RpcResponse::ok(json!({
            "nversion": block.nversion,
            "index": block.index,
            "hash": block.hash,
            "previous_hash": block.previous_hash,
            "merkle_root": block.merkle_root,
            "timestamp": block.timestamp,
            "mined_at": block.mined_at,
            "mined_for": block.mined_for,
            "nonce": block.nonce,
            "nbits": block.nbits,
            "reward_xepc": to_coin(block.reward),
            "reward_ald": to_aldian(block.reward),
            "subsidy_xepc": to_coin(block.subsidy),
            "subsidy_ald": to_aldian(block.subsidy),
            "total_fees_xepc": to_coin(block.total_fees),
            "total_fees_ald": to_aldian(block.total_fees),
            "coinbase_txid": block.coinbase_txid,
            "blockchain_size": block.blockchain_size,
            "genesis_output_script": block.genesis_output_script,
            "miner_pubkey": block.miner_pubkey,
            "miner_signature": block.miner_signature,
            "chainwork": block.chainwork.to_string(),
            "transactions": block.transactions,
        }))
    }

    pub(in crate::rpc) fn m_getblockheader(&self, req: &RpcRequest) -> RpcResponse {
        let hash = match req.params.first().and_then(|v| v.as_str()) {
            Some(h) => h,
            None => return RpcResponse::err("getblockheader requires a hash"),
        };

        let chain = self.state.chain.blocking_read();
        let block = match chain.block_by_hash(hash) {
            Some(b) => b,
            None => return RpcResponse::err("block not found"),
        };

        RpcResponse::ok(json!({
            "hash": block.hash,
            "confirmations": chain.height() - block.index + 1,
            "height": block.index,
            "version": block.nversion,
            "merkleroot": block.merkle_root,
            "time": block.timestamp,
            "mediantime": block.timestamp,
            "nonce": block.nonce,
            "bits": block.nbits,
            "previousblockhash": block.previous_hash,
            "chainwork": block.chainwork.to_string(),
            "nextblockhash": if block.index + 1 < chain.chain.len() as u64 {
                Some(chain.chain[(block.index + 1) as usize].hash.clone())
            } else {
                None
            }
        }))
    }

    pub(in crate::rpc) fn m_getblockcount(&self) -> RpcResponse {
        let chain = self.state.chain.blocking_read();
        RpcResponse::ok(json!(chain.height()))
    }

    pub(in crate::rpc) fn m_getbestblockhash(&self) -> RpcResponse {
        let chain = self.state.chain.blocking_read();
        RpcResponse::ok(json!(chain.chain.last().unwrap().hash))
    }

    pub(in crate::rpc) fn m_getdifficulty(&self) -> RpcResponse {
        let chain = self.state.chain.blocking_read();
        let diff = pow::nbits_to_difficulty(chain.nbits);
        RpcResponse::ok(json!(diff))
    }

    pub(in crate::rpc) fn m_getchaintips(&self) -> RpcResponse {
        let chain = self.state.chain.blocking_read();
        let mut tips: Vec<Value> = Vec::new();

        // The active tip is always reported first.
        if let Some(tip) = chain.chain.last() {
            tips.push(json!({
                "height": tip.index,
                "hash": tip.hash,
                "branchlen": 0,
                "status": "active",
                "chainwork": tip.chainwork.to_string(),
            }));
        }

        // Report every stored side branch tip. A side branch tip is a
        // stored block whose hash is not referenced as the parent of any
        // other stored block. The branch length is the number of blocks
        // between the tip and the first ancestor that is on the active
        // chain.
        if let Ok(store) = crate::storage::BlockStore::open_default() {
            if let Ok(all) = store.all_entries() {
                // Build a set of every hash that is used as a parent.
                let mut has_child: std::collections::HashSet<String> =
                    std::collections::HashSet::new();
                for entry in &all {
                    if !entry.previous_hash.is_empty() {
                        has_child.insert(entry.previous_hash.clone());
                    }
                }

                // Build a map from hash to entry for ancestor walks.
                let by_hash: std::collections::HashMap<String, crate::storage::BlockIndexEntry> =
                    all.iter().map(|e| (e.hash.clone(), e.clone())).collect();

                for entry in &all {
                    if entry.status != crate::storage::BlockStatus::ValidFork {
                        continue;
                    }
                    if has_child.contains(&entry.hash) {
                        continue;
                    }

                    // Walk back until we reach a block on the active
                    // chain, counting the branch length.
                    let mut branchlen = 0u64;
                    let mut cursor = Some(entry.clone());
                    let mut reaches_active = false;
                    while let Some(current) = cursor {
                        if chain.has_block_hash(&current.hash) {
                            reaches_active = true;
                            break;
                        }
                        branchlen += 1;
                        cursor = by_hash.get(&current.previous_hash).cloned();
                    }

                    if !reaches_active {
                        // Orphan branch whose ancestor is not on the
                        // active chain. Report it as an unknown fork.
                        tips.push(json!({
                            "height": entry.height,
                            "hash": entry.hash,
                            "branchlen": branchlen,
                            "status": "unknown-fork",
                            "chainwork": entry.chainwork.to_string(),
                        }));
                        continue;
                    }

                    tips.push(json!({
                        "height": entry.height,
                        "hash": entry.hash,
                        "branchlen": branchlen,
                        "status": "valid-fork",
                        "chainwork": entry.chainwork.to_string(),
                    }));
                }
            }
        }

        RpcResponse::ok(json!(tips))
    }

    pub(in crate::rpc) fn m_getgenesishash(&self) -> RpcResponse {
        let chain = self.state.chain.blocking_read();
        match chain.chain.first() {
            Some(g) => RpcResponse::ok(json!(g.hash)),
            None => RpcResponse::err("chain is empty"),
        }
    }

    pub(in crate::rpc) fn m_getgenesis(&self) -> RpcResponse {
        let chain = self.state.chain.blocking_read();
        match chain.chain.first() {
            Some(g) => RpcResponse::ok(json!({
                "nversion": g.nversion,
                "hash": g.hash,
                "index": g.index,
                "timestamp": g.timestamp,
                "mined_at": g.mined_at,
                "previous_hash": g.previous_hash,
                "merkle_root": g.merkle_root,
                "nonce": g.nonce,
                "nbits": g.nbits,
                "reward_xepc": to_coin(g.reward),
                "reward_ald": to_aldian(g.reward),
                "subsidy_xepc": to_coin(g.subsidy),
                "subsidy_ald": to_aldian(g.subsidy),
                "total_fees_xepc": to_coin(g.total_fees),
                "total_fees_ald": to_aldian(g.total_fees),
                "coinbase_txid": g.coinbase_txid,
                "blockchain_size": g.blockchain_size,
                "genesis_output_script": g.genesis_output_script,
                "network": self.state.network.name(),
                "consensus_fingerprint": self.state.fingerprint(),
                "transactions": g.transactions,
                "chainwork": g.chainwork.to_string(),
            })),
            None => RpcResponse::err("chain is empty"),
        }
    }

    pub(in crate::rpc) fn m_verifychain(&self) -> RpcResponse {
        let mut chain = self.state.chain.blocking_write();
        match validation::validate_chain(&mut chain) {
            Ok(_) => RpcResponse::ok(json!({
                "valid": true,
                "blocks_checked": chain.chain.len(),
                "height": chain.height(),
                "nbits": format!("{:#010x}", chain.nbits),
                "pow_limit": consensus::pow_limit(),
                "signature_algo": consensus::signature_algo(),
                "checkpoints_count": blockchain::checkpoint::list().len(),
                "consensus_fingerprint": self.state.fingerprint(),
            })),
            Err(e) => RpcResponse::ok(json!({
                "valid": false,
                "code": e.code,
                "message": e.message,
                "blocks_checked": chain.chain.len(),
                "height": chain.height(),
            })),
        }
    }
}
