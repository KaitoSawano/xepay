// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! The rich list: `getrichlist` (`docs/RICH_LIST.md`, the numbers in `rpc/src/richlist.rs`).

use crate::rpc::richlist;
use crate::rpc::{optional_u64_param, RpcHandler, RpcRequest, RpcResponse};
use serde_json::Value;
use std::sync::Mutex;

/// The last answer: the hash of the tip it was made for, the limit, and the answer. The chain is
/// added up again only when the tip changes, so a program that asks every second costs nothing.
static LAST: Mutex<Option<(String, usize, Value)>> = Mutex::new(None);

impl RpcHandler {
    /// `getrichlist [limit]`: the accounts with the most coins, largest first (`limit` 1 to 500,
    /// default 100), and for each one where its coins came from: mined, received, sent, and what
    /// the chain does not explain (`unexplained_aldian`, 0 for every account the rules made).
    pub(in crate::rpc) fn m_getrichlist(&self, req: &RpcRequest) -> RpcResponse {
        let limit = match optional_u64_param(req.params.first(), "limit") {
            Ok(None) => richlist::DEFAULT_LIMIT,
            Ok(Some(n)) => match usize::try_from(n) {
                Ok(n) if (1..=richlist::MAX_LIMIT).contains(&n) => n,
                _ => {
                    return RpcResponse::err(&format!(
                        "limit must be a number from 1 to {}",
                        richlist::MAX_LIMIT
                    ))
                }
            },
            Err(e) => return RpcResponse::err(&e),
        };
        let chain = self.state.chain.blocking_read();
        let tip = match chain.chain.last() {
            Some(b) => b.hash.clone(),
            None => return RpcResponse::err("the chain is empty"),
        };
        {
            let last = LAST.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((hash, n, answer)) = last.as_ref() {
                if *hash == tip && *n == limit {
                    return RpcResponse::ok(answer.clone());
                }
            }
        }
        let (accounts, _keys) = match chain.state.export_all() {
            Ok(x) => x,
            Err(e) => return RpcResponse::err(&e),
        };
        let answer = richlist::answer(&accounts, &chain.chain, chain.circulating_supply(), limit);
        drop(chain);
        *LAST.lock().unwrap_or_else(|e| e.into_inner()) = Some((tip, limit, answer.clone()));
        RpcResponse::ok(answer)
    }
}
