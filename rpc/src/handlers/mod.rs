// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! The RPC commands, one file per topic. Every file adds methods to `RpcHandler`
//! (`rpc/src/rpc.rs` reads the request and calls `RpcHandler::dispatch`).

#[path = "addrindex.rs"]
pub(super) mod addrindex;
#[path = "chain.rs"]
pub(super) mod chain;
#[path = "checkpoints.rs"]
pub(super) mod checkpoints;
#[path = "mempool.rs"]
pub(super) mod mempool;
#[path = "mining.rs"]
pub(super) mod mining;
#[path = "network.rs"]
pub(super) mod network;
#[path = "node.rs"]
pub(super) mod node;
#[path = "proof.rs"]
pub(super) mod proof;
#[path = "richlist.rs"]
pub(super) mod richlist;
#[path = "snapshot.rs"]
pub(super) mod snapshot;
#[path = "transactions.rs"]
pub(super) mod transactions;
#[path = "wallet.rs"]
pub(super) mod wallet;
