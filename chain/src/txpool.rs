// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! The transaction pool beyond the mempool: transactions that arrive too early.
//!
//! The mempool (`Blockchain::mempool`) only takes a transaction whose nonce is exactly the next one
//! of its sender, counting the sender's pending transactions. That is unchanged. This file adds a
//! second, small pool, the **queue**, for a transaction with a LATER nonce (the sender sent nonce 5
//! before nonce 4 arrived, which happens on a network where messages overtake each other):
//!
//! ```text
//!   pending  = in the mempool, can go into the next block, is relayed
//!   queued   = valid but waiting for an earlier nonce, is NOT mined and NOT relayed
//! ```
//!
//! When the missing nonce arrives (or a block moves the account nonce), the queued transaction is
//! checked again by the normal mempool rules and moves to `pending`. If it fails them it is dropped.
//!
//! This is node policy, not consensus: blocks, validation of blocks and the state are not touched,
//! and a node without a queue accepts and mines the same chain. The queue is bounded (per sender,
//! in total, in the nonce gap and in time), is not saved to disk and is empty after a restart.
//! Replace-by-fee for the mempool already exists (`RBF_MIN_FEE_BUMP_PERCENT`); a queued transaction
//! can be replaced the same way.

use std::collections::{HashMap, HashSet};

use crate::blockchain::{Blockchain, RBF_MIN_FEE_BUMP_PERCENT};
use crate::transaction::Transaction;
use crate::validation;

/// Queued transactions one sender may have.
pub const MAX_QUEUED_TXS_PER_SENDER: usize = 16;
/// Queued transactions in the whole node.
pub const MAX_QUEUED_TXS: usize = 1024;
/// How far ahead of the next nonce a queued transaction may be.
pub const MAX_NONCE_GAP: u64 = 64;
/// A queued transaction that waits longer than this is dropped.
pub const QUEUED_TX_LIFETIME_SECS: u64 = 3 * 60 * 60;

/// A transaction in the queue and the time (Unix seconds) it was queued.
#[derive(Debug, Clone)]
pub struct QueuedTx {
    pub tx: Transaction,
    pub since: u64,
}

/// Where `add_transaction_or_queue` put a transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Placement {
    /// In the mempool. `promoted` lists the txids of queued transactions that this one released.
    Pending { promoted: Vec<String> },
    /// In the queue, waiting for an earlier nonce.
    Queued,
}

fn now_secs() -> u64 {
    (crate::utils::now_millis() / 1000) as u64
}

impl Blockchain {
    /// The nonce that the next transaction of `addr` must have: the account nonce, moved up past
    /// every consecutive nonce that is already pending in the mempool. `None` only if the nonce
    /// space is exhausted.
    pub fn next_pending_nonce(&self, addr: &str) -> Option<u64> {
        let mut expected = self.nonce_of(addr);
        while self
            .mempool
            .iter()
            .any(|t| t.from == addr && t.nonce == expected)
        {
            expected = expected.checked_add(1)?;
        }
        Some(expected)
    }

    /// Number of queued transactions of `addr`.
    pub fn queued_count_of(&self, addr: &str) -> usize {
        self.queued.iter().filter(|q| q.tx.from == addr).count()
    }

    /// Like `add_transaction_checked`, but a transaction whose nonce is ahead of the next one is
    /// kept in the queue instead of being refused. Every other case behaves exactly like
    /// `add_transaction_checked` (same checks, same errors).
    pub fn add_transaction_or_queue(&mut self, tx: Transaction) -> Result<Placement, String> {
        if self.fault.is_some() || validation::is_special_tx(&tx) {
            // the normal path gives the right error
            return self
                .add_transaction_checked(tx)
                .map(|_| Placement::Pending {
                    promoted: Vec::new(),
                });
        }
        let expected = self.next_pending_nonce(&tx.from);
        match expected {
            Some(e) if tx.nonce > e => {
                self.queue_transaction(tx, e)?;
                Ok(Placement::Queued)
            }
            _ => {
                self.add_transaction_checked(tx)?;
                let promoted = self.promote_queued();
                Ok(Placement::Pending { promoted })
            }
        }
    }

    /// Put a transaction with a later nonce into the queue. `expected` is the next pending nonce of
    /// the sender. Refuses what could never become valid or what would grow the queue without limit.
    fn queue_transaction(&mut self, tx: Transaction, expected: u64) -> Result<(), String> {
        let gap = tx.nonce.saturating_sub(expected);
        if gap > MAX_NONCE_GAP {
            return Err(format!(
                "nonce {} is too far ahead (next is {}, at most {} ahead)",
                tx.nonce, expected, MAX_NONCE_GAP
            ));
        }
        if self.queued.iter().any(|q| q.tx.txid == tx.txid)
            || self.mempool.iter().any(|t| t.txid == tx.txid)
        {
            return Err("transaction is already known".to_string());
        }
        // Format, signature and address rules do not depend on the missing transactions. The nonce
        // and key-rotation rules do, so they are checked again when the transaction is promoted.
        validation::validate_transaction_stateless(self, &tx)
            .map_err(|e| format!("[{}] {}", e.code, e.message))?;
        let min_fee = self.current_min_fee_per_byte();
        let rate = Self::fee_rate(&tx);
        if rate < min_fee {
            return Err(format!(
                "fee rate {} is below the dynamic minimum relay fee {}",
                rate, min_fee
            ));
        }

        // The same sender and nonce already waits: replace it only for a higher fee rate.
        if let Some(pos) = self
            .queued
            .iter()
            .position(|q| q.tx.from == tx.from && q.tx.nonce == tx.nonce)
        {
            let old = Self::fee_rate(&self.queued[pos].tx);
            let bump = old.saturating_mul(RBF_MIN_FEE_BUMP_PERCENT) / 100;
            let needed = old.saturating_add(bump.max(1));
            if rate < needed {
                return Err(format!(
                    "replacement fee rate {} is below the required {}",
                    rate, needed
                ));
            }
            self.queued.remove(pos);
        } else {
            if self.queued_count_of(&tx.from) >= MAX_QUEUED_TXS_PER_SENDER {
                return Err(format!(
                    "too many queued transactions for {} (limit {})",
                    tx.from, MAX_QUEUED_TXS_PER_SENDER
                ));
            }
            if self.queued.len() >= MAX_QUEUED_TXS {
                return Err("the transaction queue is full".to_string());
            }
        }
        self.queued.push(QueuedTx {
            tx,
            since: now_secs(),
        });
        Ok(())
    }

    /// Move every queued transaction whose turn has come into the mempool. Returns their txids.
    /// A queued transaction that fails the mempool rules is dropped.
    pub fn promote_queued(&mut self) -> Vec<String> {
        let mut promoted = Vec::new();
        // Each round promotes or drops at least one entry, so the loop ends after at most
        // `queued.len()` rounds; the counter is only a second guard.
        let mut rounds = self.queued.len();
        while rounds > 0 {
            rounds -= 1;
            // One pass over the mempool per round (not one per queued entry): the nonces that
            // are pending, for the senders that have something queued. The result is the same
            // as asking `next_pending_nonce` for every entry.
            let next = {
                let queued_senders: HashSet<&str> =
                    self.queued.iter().map(|q| q.tx.from.as_str()).collect();
                let mut used: HashMap<&str, HashSet<u64>> = HashMap::new();
                for t in &self.mempool {
                    if queued_senders.contains(t.from.as_str()) {
                        used.entry(t.from.as_str()).or_default().insert(t.nonce);
                    }
                }
                self.queued.iter().position(|q| {
                    let mut expected = self.nonce_of(&q.tx.from);
                    if let Some(set) = used.get(q.tx.from.as_str()) {
                        while set.contains(&expected) {
                            expected = match expected.checked_add(1) {
                                Some(v) => v,
                                None => return false,
                            };
                        }
                    }
                    expected == q.tx.nonce
                })
            };
            let pos = match next {
                Some(p) => p,
                None => break,
            };
            let entry = self.queued.remove(pos);
            let txid = entry.tx.txid.clone();
            if self.add_transaction_checked(entry.tx).is_ok() {
                promoted.push(txid);
            }
        }
        promoted
    }

    /// Drop queued transactions that can no longer be used (their nonce is used, or they waited too
    /// long), then promote the ones whose turn has come. Called after a new block.
    pub fn refresh_queue(&mut self) -> Vec<String> {
        if self.queued.is_empty() {
            return Vec::new();
        }
        let now = now_secs();
        let mut keep = Vec::with_capacity(self.queued.len());
        for q in std::mem::take(&mut self.queued) {
            let stale = q.tx.nonce < self.nonce_of(&q.tx.from);
            let expired = now.saturating_sub(q.since) > QUEUED_TX_LIFETIME_SECS;
            if !stale && !expired {
                keep.push(q);
            }
        }
        self.queued = keep;
        self.promote_queued()
    }

    /// Remember txids that a new block released from the queue, so that the network layer can
    /// announce them (they were accepted without a peer message and would never be relayed).
    /// The list is bounded by the size of the queue.
    pub fn note_promoted_for_relay(&mut self, promoted: Vec<String>) {
        self.promoted_unannounced.extend(promoted);
        let len = self.promoted_unannounced.len();
        if len > MAX_QUEUED_TXS {
            self.promoted_unannounced.drain(..len - MAX_QUEUED_TXS);
        }
    }

    /// Take the txids noted by `note_promoted_for_relay`. A txid that is no longer in the mempool
    /// (mined or dropped in the meantime) is left out.
    pub fn take_promoted_for_relay(&mut self) -> Vec<String> {
        let ids = std::mem::take(&mut self.promoted_unannounced);
        ids.into_iter()
            .filter(|id| self.mempool.iter().any(|t| &t.txid == id))
            .collect()
    }

    /// `(pending, queued)` counts, for `txpoolstatus`.
    pub fn txpool_counts(&self) -> (usize, usize) {
        (self.mempool.len(), self.queued.len())
    }
}
