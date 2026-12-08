// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Two-stage commit-reveal mempool.
//!
//! Stage 1 (commit): the sender announces only `commitment_hash =
//! xephash(tx_bytes || salt)`. The transaction, and therefore the public key
//! inside its witness, stays hidden.
//! Stage 2 (reveal): at least `MIN_COMMIT_DELAY` blocks later (and at most
//! `MAX_COMMIT_EXPIRY` blocks later) the sender publishes the transaction and
//! the salt. A party that only learns the public key at reveal time cannot
//! get a conflicting transaction committed earlier, which defeats
//! front-running by an attacker who can derive a secret key from a public key.
//!
//! Note: the delay is measured in blocks observed by this pool (mempool
//! policy). To make the rule binding for every node, commitments would have to
//! be included in blocks as well; that is a possible future consensus rule.

use std::collections::BTreeMap; // ordered, deterministic maps

use crate::consensus::validate_and_apply_tx_in; // dry-run validation
use crate::error::ConsensusError; // errors
use crate::params::ConsensusParams; // chain parameters
use crate::state::{Overlay, State}; // read-only state access
use crate::types::{Hash32, Transaction}; // data types
use crate::util::xephash_concat; // hashing

/// Blocks that must pass between commit and reveal.
pub const MIN_COMMIT_DELAY: u64 = 2;
/// Blocks after which an unrevealed commitment is dropped.
pub const MAX_COMMIT_EXPIRY: u64 = 144;
/// Maximum number of pending commitments.
pub const MAX_PENDING_COMMITS: usize = 10_000;
/// Salt length in bytes (must come from a secure random source).
pub const SALT_LEN: usize = 32;
/// Maximum number of revealed transactions waiting to be mined.
pub const MAX_READY_TXS: usize = 10_000;
/// Maximum total encoded size of the ready queue, in bytes.
pub const MAX_READY_BYTES: usize = 16 * 1024 * 1024;
/// Maximum number of ready transactions of one sender. They chain through the
/// key rotation (each one announces the key of the next), so a sender may have
/// several, but not an unlimited number.
pub const MAX_READY_PER_SENDER: usize = 64;
/// Blocks after which a revealed transaction that was not mined is dropped.
pub const MAX_READY_AGE: u64 = MAX_COMMIT_EXPIRY;

/// Stage-1 message: only the commitment hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommitTx {
    /// `xephash(tx.to_bytes() || salt)`.
    pub commitment_hash: Hash32,
}

impl CommitTx {
    /// Compute the commitment of `tx` and `salt`.
    pub fn compute_commitment(
        tx: &Transaction,
        salt: &[u8; SALT_LEN],
    ) -> Result<Hash32, ConsensusError> {
        let tx_bytes = tx.to_bytes()?; // full encoding incl. witness
        let parts: [&[u8]; 2] = [&tx_bytes, salt]; // tx bytes first, then the salt
        Ok(xephash_concat(&parts))
    }

    /// Build the commit message for `tx` + `salt`.
    pub fn new(tx: &Transaction, salt: &[u8; SALT_LEN]) -> Result<Self, ConsensusError> {
        Ok(CommitTx {
            commitment_hash: Self::compute_commitment(tx, salt)?,
        })
    }

    /// Wire encoding (the 32 hash bytes).
    pub fn to_bytes(&self) -> Vec<u8> {
        self.commitment_hash.to_vec()
    }

    /// Decode; the input must be exactly 32 bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, ConsensusError> {
        let commitment_hash: Hash32 = bytes
            .try_into()
            .map_err(|_| ConsensusError::Malformed("commit must be 32 bytes"))?;
        Ok(CommitTx { commitment_hash })
    }
}

/// One revealed, validated transaction in the ready queue.
#[derive(Debug)]
struct ReadyEntry {
    tx: Transaction,
    txid: Hash32,
    size: usize,      // encoded size in bytes
    revealed_at: u64, // height at which it was revealed
}

/// Pending commitments plus the revealed transactions that are ready for mining.
#[derive(Debug, Default)]
pub struct MempoolCommitPool {
    commits: BTreeMap<Hash32, u64>, // commitment -> height at which it was seen
    ready: Vec<ReadyEntry>,         // revealed and validated transactions, oldest first
    ready_bytes: usize,             // sum of the sizes of `ready`
}

impl MempoolCommitPool {
    /// Empty pool.
    pub fn new() -> Self {
        MempoolCommitPool {
            commits: BTreeMap::new(),
            ready: Vec::new(),
            ready_bytes: 0,
        }
    }

    /// Number of pending commitments.
    pub fn pending_commits(&self) -> usize {
        self.commits.len()
    }

    /// Number of revealed transactions waiting to be mined.
    pub fn ready_count(&self) -> usize {
        self.ready.len()
    }

    /// Total encoded size of the ready queue in bytes.
    pub fn ready_bytes(&self) -> usize {
        self.ready_bytes
    }

    /// Remove commitments older than `MAX_COMMIT_EXPIRY`; returns how many.
    /// Revealed transactions that were not mined within `MAX_READY_AGE` blocks
    /// are dropped as well (they are not counted in the result).
    pub fn purge_expired(&mut self, current_height: u64) -> usize {
        let before = self.commits.len();
        // Keep a commitment while its age is within the limit. A height that
        // moved backwards (reorg) gives age 0 through saturating_sub.
        self.commits
            .retain(|_, seen| current_height.saturating_sub(*seen) <= MAX_COMMIT_EXPIRY);
        self.ready
            .retain(|r| current_height.saturating_sub(r.revealed_at) <= MAX_READY_AGE);
        self.recount_ready_bytes();
        before.saturating_sub(self.commits.len())
    }

    /// Drop the ready transactions that no longer apply to `state` (for
    /// example because a block that contains them, or a conflicting one, was
    /// connected). The queue is replayed in order on a scratch overlay, so a
    /// transaction that depends on a dropped one is dropped too. Returns how
    /// many were removed. Call it after the chain state changed.
    pub fn prune_ready(&mut self, state: &State, params: &ConsensusParams, height: u64) -> usize {
        let before = self.ready.len();
        let mut overlay = Overlay::new(state);
        self.ready
            .retain(|r| validate_and_apply_tx_in(&mut overlay, &r.tx, params, height).is_ok());
        self.recount_ready_bytes();
        before.saturating_sub(self.ready.len())
    }

    // Recompute `ready_bytes` from the entries (keeps the counter exact after
    // any removal).
    fn recount_ready_bytes(&mut self) {
        self.ready_bytes = self
            .ready
            .iter()
            .fold(0usize, |sum, r| sum.saturating_add(r.size));
    }

    /// Stage 1: register a commitment seen at `current_height`.
    pub fn submit_commit(
        &mut self,
        commit: &CommitTx,
        current_height: u64,
    ) -> Result<(), ConsensusError> {
        if self.commits.contains_key(&commit.commitment_hash) {
            return Err(ConsensusError::CommitDuplicate);
        }
        if self.commits.len() >= MAX_PENDING_COMMITS {
            self.purge_expired(current_height); // free space first
            if self.commits.len() >= MAX_PENDING_COMMITS {
                return Err(ConsensusError::CommitPoolFull);
            }
        }
        self.commits.insert(commit.commitment_hash, current_height);
        Ok(())
    }

    /// Stage 2: reveal `tx` + `salt`. On success the commitment is consumed
    /// and the (dry-run validated) transaction becomes ready for mining.
    /// On a validation failure the commitment stays until it expires.
    pub fn reveal(
        &mut self,
        state: &State,
        params: &ConsensusParams,
        tx: Transaction,
        salt: &[u8; SALT_LEN],
        current_height: u64,
    ) -> Result<Hash32, ConsensusError> {
        let commitment = CommitTx::compute_commitment(&tx, salt)?;
        let seen = *self
            .commits
            .get(&commitment)
            .ok_or(ConsensusError::CommitNotFound)?;
        // Age in blocks; a negative age (height went backwards) counts as too early.
        let age = current_height
            .checked_sub(seen)
            .ok_or(ConsensusError::RevealTooEarly)?;
        if age < MIN_COMMIT_DELAY {
            return Err(ConsensusError::RevealTooEarly);
        }
        if age > MAX_COMMIT_EXPIRY {
            self.commits.remove(&commitment); // expired: drop it
            return Err(ConsensusError::CommitExpired);
        }
        let size = tx.to_bytes()?.len();
        let txid = tx.txid();
        // The same transaction can be committed again under another salt: it
        // must not enter the queue twice.
        if self.ready.iter().any(|r| r.txid == txid) {
            return Err(ConsensusError::DuplicateTransaction);
        }
        // The queue is bounded in count, in bytes and per sender.
        let sender = tx.core.sender_address;
        let from_sender = self
            .ready
            .iter()
            .filter(|r| r.tx.core.sender_address == sender)
            .count();
        if self.ready.len() >= MAX_READY_TXS
            || self.ready_bytes.saturating_add(size) > MAX_READY_BYTES
            || from_sender >= MAX_READY_PER_SENDER
        {
            return Err(ConsensusError::ReadyPoolFull);
        }
        // Dry run on a scratch overlay that already holds the earlier ready
        // transactions of the SAME sender, in order: a second transaction with
        // the same nonce (a conflict), one that spends what an earlier one
        // already spends, or one that uses an already rotated key is refused,
        // while a correct follow-up (next nonce, next key) is accepted. Ready
        // transactions that no longer apply (the chain moved on) are skipped,
        // and removed below once the new one is accepted.
        let mut overlay = Overlay::new(state);
        let mut stale: Vec<usize> = Vec::new();
        for (i, r) in self.ready.iter().enumerate() {
            if r.tx.core.sender_address == sender
                && validate_and_apply_tx_in(&mut overlay, &r.tx, params, current_height).is_err()
            {
                stale.push(i);
            }
        }
        // Up to here nothing was changed: a refused transaction leaves the pool
        // exactly as it was (the commitment stays until it expires).
        validate_and_apply_tx_in(&mut overlay, &tx, params, current_height)?;
        self.commits.remove(&commitment); // consumed
        for i in stale.into_iter().rev() {
            self.ready.remove(i);
        }
        self.ready.push(ReadyEntry {
            tx,
            txid,
            size,
            revealed_at: current_height,
        });
        self.recount_ready_bytes();
        Ok(txid)
    }

    /// Take up to `max` revealed transactions (oldest first) for a block template.
    pub fn drain_ready(&mut self, max: usize) -> Vec<Transaction> {
        let take = max.min(self.ready.len());
        let drained: Vec<Transaction> = self.ready.drain(..take).map(|r| r.tx).collect();
        self.recount_ready_bytes();
        drained
    }
}
