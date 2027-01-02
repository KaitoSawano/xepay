// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Chain synchronization logic for the XEPAY peer-to-peer network.
//!
//! The synchronization model mirrors the reference node:
//!
//! - Every block that is received is validated against every consensus
//!   rule. A block that fails validation is rejected and never connected.
//! - A block whose parent is unknown is an orphan. It is kept in a
//!   bounded in-memory orphan pool until its parent arrives, at which
//!   point it is connected like any other block. Orphans are not treated
//!   as misbehavior and do not cause a disconnect.
//! - A block that connects to a branch other than the active tip is
//!   stored on disk as a side branch (`ValidFork`). It is not applied to
//!   the live state until its branch has more total chainwork than the
//!   active chain.
//! - When a side branch gains more chainwork than the active chain, a
//!   reorganization is performed: the blocks on the old branch are
//!   disconnected by applying their undo data in reverse order, the old
//!   active blocks are demoted to `ValidFork`, the new active blocks are
//!   promoted to `Active`, and transactions from the abandoned branch
//!   are returned to the mempool when still valid.
//! - From the state-root activation height the block header commits to a state root. The undo data
//!   stored on disk is what makes a fast rollback possible without
//!   replaying the whole chain from genesis. The security of the chain
//!   comes from the strict per-transaction validation, the exact reward
//!   check, the merkle root, the proof of work, and the chainwork.

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use super::admission;
use crate::block::Block;
use crate::blockchain::Blockchain;
use crate::storage::{self, BlockStatus};
use crate::validation;

/// How long past the consensus limit a block that is "too far in the future" is
/// still only WAITED for, in seconds. A block whose timestamp is ahead of the
/// local clock by more than `max_future_block_time_at` is not valid YET, but it
/// is not a forgery either: the clock of the node that mined it, or this node's
/// own clock, may be off. Such a block is kept and checked again when the local
/// clock has caught up; the peer that sent it is not punished. A block that is
/// further ahead than this stays an ordinary rejection. This is a node policy,
/// not a consensus rule: it never changes which blocks are valid.
pub const FUTURE_BLOCK_WAIT_SECS: u64 = 7_200;

/// Maximum number of blocks waiting for the local clock (oldest dropped first).
pub const MAX_FUTURE_BLOCKS: usize = 32;

/// What the local clock says about a block timestamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FutureVerdict {
    /// Not ahead of the consensus limit: the normal rules decide.
    Current,
    /// Ahead of the consensus limit, but within `FUTURE_BLOCK_WAIT_SECS` of it:
    /// not valid yet, wait for the clock.
    Wait,
    /// Further ahead than that: an ordinary rejection (E050).
    TooFar,
}

/// Classify `timestamp_ms` against the local clock `now_ms` (both milliseconds).
/// `limit_secs` is the consensus limit in force (`rules::max_future_block_time_at`).
/// Pure: no clock is read, so it is testable with any "now".
pub fn future_verdict(timestamp_ms: u128, now_ms: u128, limit_secs: u64) -> FutureVerdict {
    let limit_ms = now_ms.saturating_add(u128::from(limit_secs).saturating_mul(1000));
    if timestamp_ms <= limit_ms {
        return FutureVerdict::Current;
    }
    let wait_ms = u128::from(FUTURE_BLOCK_WAIT_SECS).saturating_mul(1000);
    if timestamp_ms <= limit_ms.saturating_add(wait_ms) {
        FutureVerdict::Wait
    } else {
        FutureVerdict::TooFar
    }
}

/// A block that waits for the local clock, and the peer that sent it.
#[derive(Debug, Clone)]
pub struct FutureBlock {
    pub block: Block,
    pub from_peer: Option<u64>,
}

/// Maximum number of blocks that can be requested from a single peer at once.
pub const MAX_BLOCKS_IN_TRANSIT_PER_PEER: usize = 16;

/// Maximum number of blocks that can be in flight across all peers.
pub const MAX_BLOCKS_IN_FLIGHT_TOTAL: usize = 1024;

/// Timeout before considering a block download peer unresponsive.
pub const BLOCK_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60);

/// Timeout during which a peer must stall block download progress before being disconnected.
/// The actual value is provided by the caller so that it can adapt to the
/// observed peer behaviour, mirroring the adaptive stalling timeout used by
/// reference node implementations.
/// FIX (sync stall): 2 seconds was far too short on a real network. A peer
/// that is busy (mining, saving the chain, serving another large message)
/// was declared "stalling" every time, so the node never finished syncing.
/// The base value is now 20 seconds and it is only counted while the peer is
/// completely silent (see `PeerSyncState::last_activity_at`).
pub const BLOCK_STALLING_TIMEOUT: Duration = Duration::from_secs(20);

/// FIX (sync stall): how long hashes that a peer failed to deliver are kept
/// out of new requests to that same peer. Before this fix the hashes were
/// blacklisted for the whole lifetime of the connection, so a node that had
/// only one peer could never download those blocks again.
pub const GIVE_UP_RETRY_COOLDOWN: Duration = Duration::from_secs(5);

/// Number of headers requested in a single getheaders message.
pub const MAX_HEADERS_RESULTS: u64 = 2000;

/// Size of the block download window: how far ahead of the current height
/// blocks are fetched. Larger windows tolerate larger download speed
/// differences between peers, but increase disordering of blocks on disk.
pub const BLOCK_DOWNLOAD_WINDOW: u64 = 1024;

/// Maximum number of orphans kept in memory. The pool is pruned in FIFO
/// order when it exceeds this limit.
pub const MAX_ORPHAN_BLOCKS: usize = 100;

/// Maximum age of an orphan block. Orphans older than this are pruned
/// from the pool on every insertion. This mirrors the reference node's
/// orphan expiry of 20 minutes and keeps the pool from filling up with
/// blocks whose parent will never arrive.
pub const ORPHAN_MAX_AGE: Duration = Duration::from_secs(20 * 60);

/// Maximum number of side chain blocks whose parent is still unknown.
/// The pool is pruned in FIFO order when it exceeds this limit.
pub const MAX_SIDE_CHAIN_BLOCKS: usize = 2000;

/// How many tips of refused branches are remembered, and for how long (seconds). A branch that was
/// heavier but not valid on the state it would extend costs a journal write, a rollback, a
/// validation and a restore, all under the chain write lock; without a memory of it a peer could
/// send the same branch again and again. Only the tip is remembered, and only for a short time, so
/// a block that was refused because of a local fault does not stay refused.
pub const MAX_REJECTED_TIPS: usize = 256;
/// Most hashes kept in `blocks_received` (blocks that arrived but are not connected yet).
const MAX_BLOCKS_RECEIVED: usize = 20_000;
pub const REJECTED_TIP_TTL_SECS: u64 = 600;

/// Tracks a single peer's in-flight block requests and stall state.
#[derive(Debug)]
pub struct PeerSyncState {
    /// Block hashes that have been requested from this peer and not yet received.
    pub in_flight: HashSet<String>,
    /// Block hashes that were requested from this peer but never delivered.
    /// The peer is not asked for these hashes again until it announces
    /// them through a fresh `inv` message.
    /// FIX (sync stall): this is now a map of hash -> time it was given up,
    /// so the hash can be requested again after `GIVE_UP_RETRY_COOLDOWN`.
    pub requested_but_not_received: HashMap<String, Instant>,
    /// The height of the last block received from this peer.
    pub last_received_height: u64,
    /// When the last block was received from this peer.
    pub last_received_at: Instant,
    /// FIX (sync stall): when ANY bytes were last read from this peer. A big
    /// `headers` or `block` message takes a while to arrive; during that time
    /// the peer is busy delivering data and must not be called stalling.
    pub last_activity_at: Instant,
    /// Whether this peer is currently considered to be stalling.
    pub stalling: bool,
    /// When the current stalling period started, if any.
    pub stalling_since: Option<Instant>,
}

impl Default for PeerSyncState {
    fn default() -> Self {
        Self::new()
    }
}

impl PeerSyncState {
    pub fn new() -> Self {
        PeerSyncState {
            in_flight: HashSet::new(),
            requested_but_not_received: HashMap::new(),
            last_received_height: 0,
            last_received_at: Instant::now(),
            last_activity_at: Instant::now(),
            stalling: false,
            stalling_since: None,
        }
    }

    /// Return true if this peer has capacity for another block request.
    pub fn can_request(&self) -> bool {
        self.in_flight.len() < MAX_BLOCKS_IN_TRANSIT_PER_PEER
    }

    /// Mark a block as requested from this peer.
    pub fn request(&mut self, hash: &str) {
        // FIX (sync stall): the stall timer must start when the request is
        // made, not at the time of the last received block (which could be
        // minutes ago, e.g. right after a long header download).
        if self.in_flight.is_empty() {
            self.last_received_at = Instant::now();
            self.last_activity_at = Instant::now();
            self.stalling = false;
            self.stalling_since = None;
        }
        // A fresh request replaces any earlier give-up mark for this hash.
        self.requested_but_not_received.remove(hash);
        self.in_flight.insert(hash.to_string());
    }

    /// FIX (sync stall): record that bytes were just read from this peer.
    pub fn note_activity(&mut self) {
        self.last_activity_at = Instant::now();
    }

    /// Mark a block as received from this peer.
    pub fn received(&mut self, hash: &str, height: u64) {
        self.in_flight.remove(hash);
        self.requested_but_not_received.remove(hash);
        self.last_received_height = height;
        self.last_received_at = Instant::now();
        self.stalling = false;
        self.stalling_since = None;
    }

    /// Move every in-flight hash into the give-up set and clear the
    /// in-flight set. The peer is not asked for those hashes again, but
    /// the connection stays open so that the peer can still deliver
    /// blocks it announces later through `inv`.
    pub fn give_up_on_in_flight(&mut self) {
        for hash in self.in_flight.drain() {
            self.requested_but_not_received.insert(hash, Instant::now());
        }
        self.stalling = false;
        self.stalling_since = None;
    }

    /// Check if this peer is stalling.
    ///
    /// The `timeout` parameter is supplied by the caller so that the
    /// threshold can adapt to observed peer behaviour. Returning `true`
    /// only means the peer has been silent for too long; the caller
    /// decides whether to drop the in-flight requests or disconnect.
    pub fn check_stalling(&mut self, now: Instant, timeout: Duration) -> bool {
        if self.in_flight.is_empty() {
            self.stalling = false;
            self.stalling_since = None;
            return false;
        }

        // FIX (sync stall): a peer is only silent when no bytes at all were
        // read from it for `timeout`; it is only slow when it delivered no
        // block for the (much longer) BLOCK_DOWNLOAD_TIMEOUT. The slow check
        // keeps a peer from holding our requests forever by sending pings.
        let silent = now.duration_since(self.last_activity_at) > timeout;
        let slow = now.duration_since(self.last_received_at) > BLOCK_DOWNLOAD_TIMEOUT;
        if !(silent || slow) {
            self.stalling = false;
            self.stalling_since = None;
            return false;
        }

        if !self.stalling {
            self.stalling = true;
            self.stalling_since = Some(now);
            return false;
        }

        if let Some(since) = self.stalling_since {
            if now.duration_since(since) > timeout {
                return true;
            }
        }

        false
    }
}

/// A block whose parent is not yet known.
#[derive(Debug, Clone)]
pub struct OrphanBlock {
    pub block: Block,
    /// The peer that sent the orphan, if known. Used to request the
    /// missing parent from the same peer.
    pub from_peer: Option<u64>,
}

/// Outcome of processing a block through the sync layer.
#[derive(Debug, PartialEq, Eq)]
pub enum BlockOutcome {
    /// The block connected to the active tip and was applied to the
    /// live state. The node is now one block higher on the same branch.
    Connected,
    /// The block connected to a side branch and was stored as a
    /// `ValidFork`. The active tip did not change.
    SideChain,
    /// The block connected to a side branch whose total chainwork now
    /// exceeds the active chain. A reorganization was performed.
    Reorganized,
    /// The block's parent is not known. It was added to the orphan pool.
    Orphan,
    /// The block was already known.
    Duplicate,
    /// The block is ahead of the local clock by more than the consensus limit,
    /// but not by much (`FUTURE_BLOCK_WAIT_SECS`). It was kept and is checked
    /// again when the clock has caught up (`SyncState::take_due_future_blocks`).
    /// It is not an invalid block and the peer must not be punished.
    Deferred,
    /// The block failed validation. The `code` field is the validation
    /// error code (for example "E021" or "E022") so that the caller can
    /// decide whether the failure is a misbehavior or a state mismatch
    /// that should be ignored.
    Invalid { code: &'static str, message: String },
}

/// Global synchronization state across all peers.
pub struct SyncState {
    /// The best known height across all peers.
    pub best_known_height: u64,
    /// The height of the last block that was successfully connected to the chain.
    pub last_connected_height: u64,
    /// Per-peer sync state, keyed by peer ID.
    pub peer_states: HashMap<u64, PeerSyncState>,
    /// Blocks that have been requested globally (across all peers).
    pub blocks_requested: HashSet<String>,
    /// Blocks that have been received but not yet connected.
    pub blocks_received: HashSet<String>,
    /// The peer ID that is currently our primary sync peer.
    pub sync_peer: Option<u64>,
    /// Orphan blocks, keyed by hash. Bounded by `MAX_ORPHAN_BLOCKS`.
    pub orphan_pool: HashMap<String, OrphanBlock>,
    /// Insertion order of the orphan pool, used for FIFO pruning.
    pub orphan_order: VecDeque<String>,
    /// Insertion time of each orphan, used for age-based pruning.
    pub orphan_added_at: HashMap<String, Instant>,
    /// Side chain blocks whose parent is not yet known, keyed by hash.
    /// Bounded by `MAX_SIDE_CHAIN_BLOCKS`.
    pub side_chain_pool: HashMap<String, Block>,
    /// Insertion order of the side chain pool, used for FIFO pruning.
    pub side_chain_order: VecDeque<String>,
    /// Estimated size in bytes of each block of the side chain pool
    /// (`admission::block_bytes`), so the pool can be bounded by memory.
    pub side_chain_sizes: HashMap<String, usize>,
    /// Blocks that are ahead of the local clock and wait for it (oldest first).
    /// Bounded by `MAX_FUTURE_BLOCKS`.
    pub future_blocks: VecDeque<FutureBlock>,
    /// Tips of branches that `switch_branch` refused (`SwitchError::Rejected`), oldest first.
    /// Bounded by `MAX_REJECTED_TIPS`, each entry lives `REJECTED_TIP_TTL_SECS`.
    pub rejected_tips: VecDeque<(String, Instant)>,
}

impl Default for SyncState {
    fn default() -> Self {
        Self::new()
    }
}

impl SyncState {
    pub fn new() -> Self {
        SyncState {
            best_known_height: 0,
            last_connected_height: 0,
            peer_states: HashMap::new(),
            blocks_requested: HashSet::new(),
            blocks_received: HashSet::new(),
            sync_peer: None,
            orphan_pool: HashMap::new(),
            orphan_order: VecDeque::new(),
            orphan_added_at: HashMap::new(),
            side_chain_pool: HashMap::new(),
            side_chain_order: VecDeque::new(),
            side_chain_sizes: HashMap::new(),
            future_blocks: VecDeque::new(),
            rejected_tips: VecDeque::new(),
        }
    }

    /// Remember the tip of a branch that was refused.
    pub fn remember_rejected_tip(&mut self, hash: &str) {
        self.forget_old_rejected_tips();
        if self.rejected_tips.iter().any(|(h, _)| h == hash) {
            return;
        }
        while self.rejected_tips.len() >= MAX_REJECTED_TIPS {
            self.rejected_tips.pop_front();
        }
        self.rejected_tips
            .push_back((hash.to_string(), Instant::now()));
    }

    /// Was this block the tip of a branch that was refused a short time ago?
    pub fn is_rejected_tip(&self, hash: &str) -> bool {
        self.rejected_tips
            .iter()
            .any(|(h, at)| h == hash && at.elapsed() < Duration::from_secs(REJECTED_TIP_TTL_SECS))
    }

    fn forget_old_rejected_tips(&mut self) {
        let ttl = Duration::from_secs(REJECTED_TIP_TTL_SECS);
        while let Some((_, at)) = self.rejected_tips.front() {
            if at.elapsed() >= ttl {
                self.rejected_tips.pop_front();
            } else {
                break;
            }
        }
    }

    /// Register a peer for sync tracking.
    pub fn register_peer(&mut self, peer_id: u64) {
        self.peer_states.entry(peer_id).or_default();
    }

    /// Remove a peer and release its in-flight requests back to the global pool.
    pub fn remove_peer(&mut self, peer_id: u64) {
        if let Some(state) = self.peer_states.remove(&peer_id) {
            for hash in state.in_flight {
                self.blocks_requested.remove(&hash);
            }
        }
        if self.sync_peer == Some(peer_id) {
            self.sync_peer = None;
        }
    }

    /// Was this block asked from this peer and not yet answered?
    pub fn is_in_flight(&self, peer_id: u64, hash: &str) -> bool {
        self.peer_states
            .get(&peer_id)
            .map(|s| s.in_flight.contains(hash))
            .unwrap_or(false)
    }

    /// Drop a single block from the in-flight set of a peer.
    ///
    /// This is called when the peer reports that it does not have the
    /// block (via a `NotFound` message). Without this, the peer would be
    /// considered to be stalling until the stalling timeout expires,
    /// even though it has explicitly told us that the request cannot be
    /// satisfied.
    pub fn remove_in_flight(&mut self, peer_id: u64, hash: &str) {
        if let Some(state) = self.peer_states.get_mut(&peer_id) {
            state.in_flight.remove(hash);
        }
        self.blocks_requested.remove(hash);
    }

    /// Mark the peer as having given up on every in-flight block.
    ///
    /// The peer stays connected, but the hashes it failed to deliver are
    /// not requested from it again unless the peer announces them via a
    /// fresh `inv` message. This keeps the connection alive for peers
    /// that are slow or that need to fetch the blocks themselves before
    /// they can serve them.
    pub fn give_up_on_stalling_peer(&mut self, peer_id: u64) {
        if let Some(state) = self.peer_states.get_mut(&peer_id) {
            let hashes: Vec<String> = state.in_flight.iter().cloned().collect();
            state.give_up_on_in_flight();
            for hash in hashes {
                self.blocks_requested.remove(&hash);
            }
        }
    }

    /// FIX (sync stall): record that bytes were just read from a peer, so a
    /// peer that is delivering a large message is not seen as stalling.
    pub fn note_peer_activity(&mut self, peer_id: u64) {
        if let Some(state) = self.peer_states.get_mut(&peer_id) {
            state.note_activity();
        }
    }

    /// Return the total number of blocks currently in flight across all peers.
    pub fn total_in_flight(&self) -> usize {
        self.blocks_requested.len()
    }

    /// Return the current download window: the range of heights that should
    /// be requested from peers.
    pub fn download_window(&self, chain: &Blockchain) -> (u64, u64) {
        self.download_window_from(chain.height().saturating_add(1))
    }

    /// The download window that starts at `start`. A branch that leaves our
    /// chain BELOW our tip has to be downloaded from its first block, which is
    /// lower than `height + 1` (see `Network::request_blocks_from_peers`).
    pub fn download_window_from(&self, start: u64) -> (u64, u64) {
        // `best_known_height` comes from a peer: it can be u64::MAX.
        let end = std::cmp::min(
            start.saturating_add(BLOCK_DOWNLOAD_WINDOW),
            self.best_known_height.saturating_add(1),
        );
        (start, end)
    }

    /// Check if a block at the given height is within the download window.
    pub fn is_in_window(&self, height: u64, chain: &Blockchain) -> bool {
        let (start, end) = self.download_window(chain);
        height >= start && height < end
    }

    /// Request a block from a peer. Returns true if the request was accepted.
    pub fn request_block(&mut self, peer_id: u64, hash: &str) -> bool {
        if self.blocks_requested.contains(hash) {
            return false;
        }

        let peer_state = match self.peer_states.get_mut(&peer_id) {
            Some(s) => s,
            None => return false,
        };

        // FIX (sync stall): only skip a hash during the cooldown. After it,
        // the same peer is asked again (it may simply have been busy).
        if let Some(given_up_at) = peer_state.requested_but_not_received.get(hash) {
            if given_up_at.elapsed() < GIVE_UP_RETRY_COOLDOWN {
                return false;
            }
        }

        if !peer_state.can_request() {
            return false;
        }

        peer_state.request(hash);
        self.blocks_requested.insert(hash.to_string());
        true
    }

    /// Mark a block as received from a peer.
    pub fn received_block(&mut self, peer_id: u64, hash: &str, height: u64) {
        if let Some(peer_state) = self.peer_states.get_mut(&peer_id) {
            peer_state.received(hash, height);
        }
        self.blocks_requested.remove(hash);
        // Bounded: a hash that is never connected (the block was not kept) would stay for good.
        // Forgetting the set is harmless, the header sync downloads such a block again.
        if self.blocks_received.len() >= MAX_BLOCKS_RECEIVED {
            self.blocks_received.clear();
        }
        self.blocks_received.insert(hash.to_string());
    }

    /// Mark a block as connected to the chain.
    pub fn connected_block(&mut self, hash: &str) {
        self.blocks_received.remove(hash);
    }

    /// Check for stalling peers and return the peer IDs that should be
    /// handled. The caller is expected to give up on their in-flight
    /// requests without disconnecting the peer, so that slow peers can
    /// still serve blocks announced later through `inv`.
    pub fn check_stalling_peers(&mut self, timeout: Duration) -> Vec<u64> {
        let now = Instant::now();
        let mut stalling = Vec::new();

        for (peer_id, state) in self.peer_states.iter_mut() {
            if state.check_stalling(now, timeout) {
                stalling.push(*peer_id);
            }
        }

        stalling
    }

    /// Expire requests that have been in flight for too long.
    pub fn expire_requests(&mut self) {
        // Requests are tracked globally; individual peer timeouts are
        // handled by check_stalling_peers.
    }

    /// Return the number of blocks in flight.
    pub fn in_flight_count(&self) -> usize {
        self.blocks_requested.len()
    }

    /// Prune orphans that have been in the pool longer than
    /// `ORPHAN_MAX_AGE`. This mirrors the reference node's orphan
    /// expiry and keeps the pool from filling up with blocks whose
    /// parent will never arrive.
    pub fn prune_old_orphans(&mut self) {
        let now = Instant::now();
        let mut to_remove = Vec::new();
        for (hash, added_at) in &self.orphan_added_at {
            if now.duration_since(*added_at) > ORPHAN_MAX_AGE {
                to_remove.push(hash.clone());
            }
        }
        for hash in to_remove {
            self.orphan_pool.remove(&hash);
            self.orphan_added_at.remove(&hash);
        }
        if !self.orphan_order.is_empty() {
            let added_at = &self.orphan_added_at;
            self.orphan_order.retain(|hash| added_at.contains_key(hash));
        }
    }

    /// Add an orphan block to the pool. If the pool is full, the oldest
    /// orphan is evicted first. Orphans older than `ORPHAN_MAX_AGE` are
    /// pruned before the insertion. Returns `true` if the block was
    /// added, `false` if it was already present.
    pub fn add_orphan(&mut self, hash: &str, block: Block, from_peer: Option<u64>) -> bool {
        if self.orphan_pool.contains_key(hash) {
            return false;
        }
        let size = admission::block_bytes(&block);
        if size > admission::MAX_ORPHAN_BYTES {
            return false; // bigger than the whole budget: not kept
        }
        self.prune_old_orphans();
        // One peer cannot take the pool: its own oldest orphan goes first.
        if let Some(peer) = from_peer {
            while self.orphans_of(peer) >= admission::MAX_ORPHANS_PER_PEER {
                match self.oldest_orphan_of(peer) {
                    Some(oldest) => self.remove_orphan(&oldest),
                    None => break,
                }
            }
        }
        // The pool is bounded by count and by bytes; the oldest orphan makes room.
        let mut used = self.orphan_bytes();
        while self.orphan_pool.len() >= MAX_ORPHAN_BLOCKS
            || used.saturating_add(size) > admission::MAX_ORPHAN_BYTES
        {
            let oldest = match self.orphan_order.pop_front() {
                Some(h) => h,
                None => break,
            };
            self.orphan_added_at.remove(&oldest);
            if let Some(gone) = self.orphan_pool.remove(&oldest) {
                used = used.saturating_sub(admission::block_bytes(&gone.block));
            }
        }
        self.orphan_pool
            .insert(hash.to_string(), OrphanBlock { block, from_peer });
        self.orphan_added_at
            .insert(hash.to_string(), Instant::now());
        self.orphan_order.push_back(hash.to_string());
        true
    }

    /// Estimated memory of the orphan pool in bytes.
    pub fn orphan_bytes(&self) -> usize {
        self.orphan_pool.values().fold(0usize, |sum, o| {
            sum.saturating_add(admission::block_bytes(&o.block))
        })
    }

    /// Orphans in the pool that came from `peer`.
    fn orphans_of(&self, peer: u64) -> usize {
        self.orphan_pool
            .values()
            .filter(|o| o.from_peer == Some(peer))
            .count()
    }

    /// The hash of the oldest orphan that came from `peer`.
    fn oldest_orphan_of(&self, peer: u64) -> Option<String> {
        self.orphan_order
            .iter()
            .find(|h| {
                self.orphan_pool
                    .get(*h)
                    .is_some_and(|o| o.from_peer == Some(peer))
            })
            .cloned()
    }

    /// Take one orphan out of the pool and out of the order list.
    fn remove_orphan(&mut self, hash: &str) {
        self.orphan_pool.remove(hash);
        self.orphan_added_at.remove(hash);
        self.orphan_order.retain(|h| h != hash);
    }

    /// Remove and return every orphan whose parent is now known. The
    /// caller is expected to connect them in turn, which may reveal
    /// further orphans. This is repeated by the caller until the pool
    /// stops yielding new blocks.
    ///
    /// A block is considered known when it is on the active chain or in
    /// the side chain pool. An orphan whose parent is another orphan
    /// becomes connectable in a later pass of this call, as soon as that
    /// parent has itself been released, so a whole chain of orphans is
    /// drained in a single call once the missing ancestor arrives. The
    /// result is always in parent-before-child order.
    pub fn take_connectable_orphans(&mut self, chain: &Blockchain) -> Vec<(String, OrphanBlock)> {
        self.prune_old_orphans();

        // Collect the hashes of every block that is really known:
        // the active chain and the side chain pool.
        // BUG FIX (node hang): the orphan pool used to be counted as known
        // too. A child whose parent was itself still an orphan was then
        // returned as "ready", `drain_orphans` could not find the parent,
        // put the child back, and the next pass returned it again, forever.
        // The node spun at 100% CPU while it held the chain write lock.
        //
        // Nothing to release (the normal case) costs nothing. The active chain
        // is asked through its hash index; it used to be copied into a set of
        // strings on every call, after every connected block.
        if self.orphan_pool.is_empty() {
            self.orphan_order.clear(); // only stale names can be left in it
            return Vec::new();
        }
        let mut known: std::collections::HashSet<String> = std::collections::HashSet::new();
        for hash in self.side_chain_pool.keys() {
            known.insert(hash.clone());
        }

        let mut ready = Vec::new();
        loop {
            let mut progressed = false;
            let mut still_pending = VecDeque::new();

            while let Some(hash) = self.orphan_order.pop_front() {
                let entry = match self.orphan_pool.remove(&hash) {
                    Some(e) => e,
                    None => continue,
                };
                if known.contains(&entry.block.previous_hash)
                    || chain.has_block_hash(&entry.block.previous_hash)
                {
                    // From now on this orphan is a known parent too, so its own
                    // children are released in the next pass.
                    known.insert(hash.clone());
                    self.orphan_added_at.remove(&hash);
                    ready.push((hash, entry));
                    progressed = true;
                } else {
                    still_pending.push_back(hash.clone());
                    self.orphan_pool.insert(hash, entry);
                }
            }

            self.orphan_order = still_pending;
            // Repeat while a pass released at least one orphan: its children may follow.
            if !progressed || self.orphan_order.is_empty() {
                break;
            }
        }
        ready
    }

    /// Keep a block that is ahead of the local clock. Returns `false` when the
    /// block is already waiting. The pool is bounded: the oldest entry makes room.
    pub fn defer_future_block(&mut self, block: Block, from_peer: Option<u64>) -> bool {
        if self
            .future_blocks
            .iter()
            .any(|f| f.block.hash == block.hash)
        {
            return false;
        }
        let size = admission::block_bytes(&block);
        if size > admission::MAX_FUTURE_BYTES {
            return false; // bigger than the whole budget: not kept
        }
        // One peer cannot take the pool: its own oldest waiting block goes first.
        if let Some(peer) = from_peer {
            while self
                .future_blocks
                .iter()
                .filter(|f| f.from_peer == Some(peer))
                .count()
                >= admission::MAX_FUTURE_PER_PEER
            {
                match self
                    .future_blocks
                    .iter()
                    .position(|f| f.from_peer == Some(peer))
                {
                    Some(i) => {
                        self.future_blocks.remove(i);
                    }
                    None => break,
                }
            }
        }
        // Bounded by count and by bytes; the oldest entry makes room.
        let mut used = self.future_bytes();
        while self.future_blocks.len() >= MAX_FUTURE_BLOCKS
            || used.saturating_add(size) > admission::MAX_FUTURE_BYTES
        {
            match self.future_blocks.pop_front() {
                Some(gone) => used = used.saturating_sub(admission::block_bytes(&gone.block)),
                None => break,
            }
        }
        self.future_blocks
            .push_back(FutureBlock { block, from_peer });
        true
    }

    /// Estimated memory of the blocks waiting for the clock, in bytes.
    pub fn future_bytes(&self) -> usize {
        self.future_blocks.iter().fold(0usize, |sum, f| {
            sum.saturating_add(admission::block_bytes(&f.block))
        })
    }

    /// Remove and return the waiting blocks whose timestamp the local clock
    /// `now_ms` now allows, in the order they were deferred. The caller runs them
    /// through `process_block` again, which applies every rule in full. Nothing
    /// is returned for a block that is still ahead of the consensus limit.
    pub fn take_due_future_blocks(&mut self, now_ms: u128) -> Vec<FutureBlock> {
        let mut due: Vec<FutureBlock> = Vec::new();
        let mut waiting: VecDeque<FutureBlock> = VecDeque::new();
        while let Some(f) = self.future_blocks.pop_front() {
            let limit = crate::consensus::rules::max_future_block_time_at(f.block.index);
            if future_verdict(f.block.timestamp, now_ms, limit) == FutureVerdict::Current {
                due.push(f);
            } else {
                waiting.push_back(f);
            }
        }
        self.future_blocks = waiting;
        due
    }

    /// Add a block whose parent is known to the side chain pool. The
    /// block has already been validated. Returns `true` if the block was
    /// added, `false` if it was already present.
    pub fn add_side_chain_block(&mut self, hash: &str, block: Block) -> bool {
        if self.side_chain_pool.contains_key(hash) {
            return false;
        }
        let size = admission::block_bytes(&block);
        if size > admission::MAX_SIDE_CHAIN_BYTES {
            return false; // bigger than the whole budget: not kept (it is on disk)
        }
        // Forget the sizes of blocks that left the pool by another way.
        let pool = &self.side_chain_pool;
        self.side_chain_sizes.retain(|h, _| pool.contains_key(h));
        // Bounded by count and by bytes; the oldest block makes room.
        let mut used = self.side_chain_bytes();
        while self.side_chain_pool.len() >= MAX_SIDE_CHAIN_BLOCKS
            || used.saturating_add(size) > admission::MAX_SIDE_CHAIN_BYTES
        {
            let oldest = match self.side_chain_order.pop_front() {
                Some(h) => h,
                None => break,
            };
            let known = self.side_chain_sizes.remove(&oldest);
            if let Some(gone) = self.side_chain_pool.remove(&oldest) {
                used = used.saturating_sub(known.unwrap_or_else(|| admission::block_bytes(&gone)));
            }
        }
        self.side_chain_pool.insert(hash.to_string(), block);
        self.side_chain_sizes.insert(hash.to_string(), size);
        self.side_chain_order.push_back(hash.to_string());
        true
    }

    /// Estimated memory of the side chain pool in bytes.
    pub fn side_chain_bytes(&self) -> usize {
        self.side_chain_pool
            .iter()
            .fold(0usize, |sum, (hash, block)| {
                let size = self
                    .side_chain_sizes
                    .get(hash)
                    .copied()
                    .unwrap_or_else(|| admission::block_bytes(block));
                sum.saturating_add(size)
            })
    }

    /// Process a single block that has already been deserialized from
    /// the wire. This is the single entry point used by the network
    /// layer. It performs every consensus check, updates the live chain
    /// if the block extends the active tip, stores the block on a side
    /// branch if it extends a known fork, and returns the outcome so
    /// that the caller can decide whether the peer should be punished.
    pub fn process_block(
        chain: &mut Blockchain,
        block: Block,
        from_peer: Option<u64>,
        sync_state: &mut SyncState,
    ) -> Result<BlockOutcome, String> {
        let result = Self::process_block_inner(chain, block, from_peer, sync_state);
        record_block_outcome(&result);
        result
    }

    fn process_block_inner(
        chain: &mut Blockchain,
        block: Block,
        from_peer: Option<u64>,
        sync_state: &mut SyncState,
    ) -> Result<BlockOutcome, String> {
        // A halted chain (see `Blockchain::fault`) takes no more blocks.
        if let Some(f) = chain.fault() {
            return Err(format!("node halted, chain state is inconsistent: {}", f));
        }
        // Duplicate check.
        if chain.has_block_hash(&block.hash) || sync_state.side_chain_pool.contains_key(&block.hash)
        {
            return Ok(BlockOutcome::Duplicate);
        }
        // The tip of a branch that was just refused: nothing new to learn, and checking it
        // again would repeat the whole switch (see `MAX_REJECTED_TIPS`). Not punished.
        if sync_state.is_rejected_tip(&block.hash) {
            return Ok(BlockOutcome::Duplicate);
        }

        // A block that is only a little ahead of the local clock is not a
        // forgery: wait for the clock instead of rejecting it (and punishing the
        // peer that relayed it). Only a block that already carries valid work for
        // the difficulty we expect is kept, so junk cannot fill the pool; every
        // rule is applied in full when the block is processed again.
        let limit = crate::consensus::rules::max_future_block_time_at(block.index);
        if future_verdict(block.timestamp, crate::utils::now_millis(), limit) == FutureVerdict::Wait
        {
            let extends_tip =
                chain.chain.last().map(|t| t.hash == block.previous_hash) == Some(true);
            let difficulty_fits = !extends_tip || block.nbits == chain.nbits;
            // The cheap rules first (hash, difficulty range, work), and a height near the
            // tip: junk must not be able to fill the queue or make the node build an
            // epoch cache of a height it never saw. Everything is checked again in full
            // when the block is processed after the wait.
            let near = admission::index_in_window(block.index, chain.height());
            if difficulty_fits && near && admission::cheap_checks(&block).is_ok() {
                sync_state.defer_future_block(block, from_peer);
                return Ok(BlockOutcome::Deferred);
            }
        }

        // Validate the block against the current active tip. A block
        // that extends the active tip is applied immediately. A block
        // that extends an older block is validated against that block
        // and stored as a side branch.
        let prev = match chain.chain.last() {
            Some(p) => p.clone(),
            None => return Err("chain is empty".into()),
        };

        let parent_is_active_tip = block.previous_hash == prev.hash;

        if parent_is_active_tip {
            // Path 1: the block extends the active tip. Full validation
            // against the tip, then apply to the live state.
            if let Err(e) = validation::validate_block(chain, &prev, &block) {
                return Ok(BlockOutcome::Invalid {
                    code: e.code,
                    message: e.message,
                });
            }
            apply_block_with_undo(chain, &block)?;
            chain.chain.push(block.clone());
            chain.adjust_difficulty();
            // SECURITY FIX: a block received from a peer never touched the
            // mempool, so mined transactions and entries that became
            // unaffordable stayed in it and kept being relayed.
            chain.prune_mempool_after_block();

            // Persist the new active block. A failure is never ignored: the
            // state and the in-memory chain are already at this block, so the
            // chain is halted (the caller stops the node, and the next start
            // finds the state one block ahead of the block store and rolls it
            // back with the undo data).
            if let Err(e) = persist_active_block(&block) {
                return Err(persistence_fault(chain, "an accepted block", &e));
            }

            // Try to connect any orphans whose parent is now known.
            drain_orphans(chain, sync_state);

            return Ok(BlockOutcome::Connected);
        }

        // Path 2: the block does not extend the active tip. Find its
        // parent in the active chain or in the side chain pool.
        let parent_active = chain.block_by_hash(&block.previous_hash).cloned();
        let parent_side = sync_state
            .side_chain_pool
            .get(&block.previous_hash)
            .cloned();
        let parent = match parent_active.or(parent_side) {
            Some(p) => p,
            None => {
                // Path 3: the parent is unknown. Keep the block as an
                // orphan. An honest orphan is not misbehavior, but it is not kept
                // unseen either: the hash must match the contents (or junk would
                // sit under the name of the real block and keep it out), the work
                // must be there, and the height must be near the tip. A block far
                // from the tip is neither kept nor punished.
                if !admission::index_in_window(block.index, prev.index) {
                    return Ok(BlockOutcome::Orphan);
                }
                if let Err(e) = admission::cheap_checks(&block) {
                    return Ok(BlockOutcome::Invalid {
                        code: e.code,
                        message: e.message,
                    });
                }
                let hash = block.hash.clone();
                sync_state.add_orphan(&hash, block, from_peer);
                return Ok(BlockOutcome::Orphan);
            }
        };

        // The window of `docs/P2P_NETWORK.md` holds for a block whose parent is known too: a block
        // far from the tip is neither verified, nor stored, nor punished. Checking its work needs the
        // Xephash cache of the epoch of its height, which the node does not keep for old heights
        // (a new cache per block is CPU an attacker can spend), and a fork that deep cannot win.
        if !admission::index_in_window(block.index, prev.index) {
            return Ok(BlockOutcome::Orphan);
        }

        // Validate the block against its parent. The per-transaction
        // state checks (nonce and mature balance) are intentionally not
        // run here, because the live state reflects the active tip and
        // not the side branch. They are re-run in `reorganize` and in
        // `drain_orphans` right before the block is applied, when the
        // state has already been rolled back to the ancestor.
        if let Err(e) =
            validate_block_structural(chain, &parent, &block, &sync_state.side_chain_pool)
        {
            return Ok(BlockOutcome::Invalid {
                code: e.code,
                message: e.message,
            });
        }

        // Compute the total chainwork of the branch that ends at this
        // block. If it exceeds the active chain's chainwork, a
        // reorganization is required.
        let branch_chainwork = block.chainwork;
        let active_chainwork = chain.total_chainwork();

        // Store the block on disk as a side branch before deciding
        // whether to reorganize. If the node restarts, the block is
        // still available.
        // A branch that cannot be stored cannot be switched to (the
        // reorganization reads its blocks from the block store), so a failed
        // write halts the chain instead of being ignored.
        if let Err(e) = storage::save_side_chain_block(&block) {
            return Err(persistence_fault(chain, "a side-branch block", &e));
        }

        if branch_chainwork > active_chainwork {
            // Path 4: the side branch is now heavier. Reorganize.
            let hash = block.hash.clone();
            sync_state.add_side_chain_block(&hash, block.clone());
            match reorganize(chain, sync_state) {
                Ok(_) => return Ok(BlockOutcome::Reorganized),
                // The reorganization failed and could not be undone: this is
                // not a bad block, it is a fatal node error. The caller stops
                // the node (`halt_node`).
                Err(e) if chain.fault().is_some() => return Err(e),
                Err(e) => {
                    return Ok(BlockOutcome::Invalid {
                        code: "E900",
                        message: format!("reorganization failed: {}", e),
                    })
                }
            }
        }

        // Path 5: the side branch is still lighter. Keep the block in
        // the side chain pool so that it can be connected later if the
        // branch grows.
        let hash = block.hash.clone();
        sync_state.add_side_chain_block(&hash, block);
        Ok(BlockOutcome::SideChain)
    }

    /// Handle a chain reorganization.
    ///
    /// The function walks from the heaviest side branch tip back to the
    /// common ancestor with the active chain, validates every block on
    /// the new branch, then disconnects the old active blocks by
    /// applying their undo data in reverse order and applies the new
    /// branch on top of the ancestor. The old active blocks are demoted
    /// to `ValidFork`.
    ///
    /// Because the block header does not commit to a state root, there
    /// is no rollback target stored in the block. The undo data stored
    /// on disk is what makes the rollback possible without replaying
    /// the whole chain from genesis.
    pub fn handle_reorg(chain: &mut Blockchain, new_block: Block) -> Result<(), String> {
        if let Some(f) = chain.fault() {
            return Err(format!("node halted, chain state is inconsistent: {}", f));
        }
        let new_chain_work = new_block.chainwork;
        let our_chain_work = chain.total_chainwork();
        if new_chain_work <= our_chain_work {
            return Err("new chain has less or equal work".into());
        }

        let ancestor_hash = new_block.previous_hash.clone();
        let ancestor_index;

        match chain.block_by_hash(&ancestor_hash) {
            Some(our_block) => {
                ancestor_index = our_block.index;
                // The state is rolled back to the ancestor, so the ancestor
                // must carry a well-formed state root (disk corruption or a
                // damaged chain would otherwise be accepted silently). The
                // genesis block never commits to a state root by design.
                if crate::consensus::rules::state_root_active(our_block.index) {
                    let root = &our_block.state_root;
                    let well_formed = root.len() == 64
                        && root.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'));
                    if !well_formed {
                        return Err(format!(
                            "reorg rejected: ancestor block {} has a missing or invalid state root",
                            our_block.index
                        ));
                    }
                }
            }
            None => {
                return Err(format!(
                    "common ancestor {} not found in chain",
                    ancestor_hash
                ));
            }
        }

        // Validate the new block against the ancestor before touching the
        // live chain or state. The new block's previous_hash is the
        // ancestor hash, so the ancestor must be the current tip when
        // validate_block is called. We build a temporary view that ends at
        // the ancestor to validate the new block without mutating the
        // live chain.
        if new_block.previous_hash != ancestor_hash {
            return Err("reorg block does not extend the ancestor".into());
        }

        // Checkpoints are final: never replace a checkpointed block.
        if !crate::blockchain::checkpoint::reorg_allowed(ancestor_index, chain.height()) {
            return Err(format!(
                "reorg rejected: fork point {} is below the checkpoint at height {} or deeper than the reorganization limit",
                ancestor_index,
                crate::blockchain::checkpoint::locked_height(chain.height())
            ));
        }

        // SECURITY FIX: the new block used to be trusted blindly here. Its
        // proof of work, hash, merkle root, reward and chainwork were never
        // checked, so a forged block with a huge claimed `chainwork` could
        // roll the chain back and replace it. Run the full structural
        // validation against the real ancestor before anything is changed.
        let ancestor_block = match chain.block_by_hash(&ancestor_hash) {
            Some(b) => b.clone(), // copy of the real parent block on our chain
            None => return Err("reorg rejected: ancestor block not found".into()), // cannot happen, checked above
        };
        if let Err(e) =
            validate_block_structural(chain, &ancestor_block, &new_block, &HashMap::new())
        {
            // Reject the forged / invalid block with its error code.
            return Err(format!(
                "reorg block {} rejected: [{}] {}",
                new_block.index, e.code, e.message
            ));
        }

        let original_len = chain.chain.len();
        let rollback_blocks: Vec<Block> = if ancestor_index + 1 < original_len as u64 {
            chain.chain[(ancestor_index + 1) as usize..].to_vec()
        } else {
            Vec::new()
        };

        // Roll back, apply the new block and switch the block index, ALL OR
        // NOTHING (see `switch_branch`). The same rule as `reorganize`.
        switch_branch(chain, ancestor_index, std::slice::from_ref(&new_block)).map_err(
            |e| match e {
                SwitchError::Fatal(m) => format!("FATAL: {}", m),
                other => other.message().to_string(),
            },
        )?;

        chain.addresses = crate::chain::addresses::of_chain(&chain.chain);

        // The branch switch succeeded. Put the transactions of the abandoned
        // blocks back and keep the ones that were pending (the mempool used to
        // be REPLACED here, which dropped every pending transaction).
        chain.requeue_after_reorg(&rollback_blocks);

        Ok(())
    }
}

/// Validate every consensus rule that does not depend on the live state
/// of the active chain. This is the validation that a side-branch block
/// receives before it is stored in the side chain pool. The per-tx
/// nonce and mature-balance checks are intentionally excluded, because
/// they depend on the state of the branch, not on the state of the
/// active tip. They are re-run in `reorganize` and in `drain_orphans`
/// immediately before the block is applied.
fn validate_block_structural(
    chain: &Blockchain,
    parent: &Block,
    block: &Block,
    side_pool: &HashMap<String, Block>,
) -> Result<(), validation::ValidationError> {
    validation::rule_block_version(block)?;
    validation::rule_block_index_sequential(parent, block)?;
    validation::rule_block_hash_consistent(block)?;
    validation::rule_block_previous_hash(parent, block)?;
    // Constant-time checks first: they bound and filter the work done below.
    validation::rule_block_tx_count(block)?;
    validation::rule_block_timestamp_monotonic(parent, block)?;
    validation::rule_block_checkpoint(block)?;
    validation::rule_block_chainwork(parent, block)?;
    validation::rule_block_state_root_format(block)?; // state root must be well formed (was skipped for side branches)
    validation::rule_block_merkle_root(block)?;
    // E065/E066: the transaction root and the receipt root must match the body. A block
    // on the active tip is checked by `validate_block`; a side-branch block that later
    // wins a reorganization must meet the same rules, or nodes would disagree.
    validation::rule_block_roots(block)?;
    validation::rule_block_subsidy(block)?;
    validation::rule_block_total_fees(block)?;
    // Uncle checks that need only the block; the ancestry part runs when the
    // block is connected (`Blockchain::connect_block`), because the parent of a
    // side-branch block may not be on the active chain yet.
    validation::rule_block_uncles_header(block)?;
    validation::rule_block_reward(block)?;
    validation::rule_block_coinbase_consistent(block)?;
    validation::rule_mined_for_valid(block, chain)?;
    // The timestamp, the checkpoint, the chainwork and the transaction count
    // were checked above, before any loop over the transactions. The proof of
    // work is checked LAST: it is the only expensive step, so a block with a
    // wrong `nbits` is refused without hashing it.

    // The nbits of a side-branch block must be the nbits its branch calls for:
    // the parent's, or - right after a retarget boundary or the Xephash restart -
    // the value computed from the BRANCH (its own timestamps), not from the
    // active chain. A fork exactly at a boundary is therefore verified like any
    // other fork and can be adopted when it is heavier.
    let expected_nbits = if crate::consensus::rules::nbits_may_change_after(parent.index) {
        match branch_nbits_after(chain, parent, side_pool) {
            Some(n) => n,
            None => {
                return Err(validation::ValidationError::new(
                    "E901",
                    format!(
                        "block {} extends an adjustment boundary at height {} and its \
                         branch is not fully known yet",
                        block.index, parent.index
                    ),
                ))
            }
        }
    } else {
        parent.nbits
    };
    if block.nbits != expected_nbits {
        return Err(validation::ValidationError::new(
            "E902",
            format!(
                "block {} nbits {:#010x} does not match the expected {:#010x}",
                block.index, block.nbits, expected_nbits
            ),
        ));
    }

    validation::rule_block_pow(block)?;

    Ok(())
}

/// The `nbits` of the block that follows `parent` on the branch that ends at
/// `parent`. The branch is the active chain up to the fork point plus the side
/// blocks in `side_pool`. `None` when a side block of the branch is missing.
fn branch_nbits_after(
    chain: &Blockchain,
    parent: &Block,
    side_pool: &HashMap<String, Block>,
) -> Option<u32> {
    let on_active =
        |b: &Block| chain.chain.get(b.index as usize).map(|a| a.hash == b.hash) == Some(true);
    // Side blocks of the branch, from `parent` downwards (index parent.index - k).
    let mut side: Vec<&Block> = Vec::new();
    let mut cur = parent;
    while !on_active(cur) {
        side.push(cur);
        if side.len() > side_pool.len() + 1 {
            return None;
        }
        cur = side_pool.get(&cur.previous_hash)?;
    }
    let fork_index = cur.index; // last block that is on the active chain
    let ts_at = |i: u64| -> Option<u128> {
        if i <= fork_index {
            chain.chain.get(i as usize).map(|b| b.timestamp)
        } else if i <= parent.index {
            side.get((parent.index - i) as usize).map(|b| b.timestamp)
        } else {
            None
        }
    };
    let nbits_at = |i: u64| -> Option<u32> {
        if i <= fork_index {
            chain.chain.get(i as usize).map(|b| b.nbits)
        } else if i <= parent.index {
            side.get((parent.index - i) as usize).map(|b| b.nbits)
        } else {
            None
        }
    };
    Some(Blockchain::nbits_after_view_anchored(
        parent.index,
        parent.nbits,
        &ts_at,
        &nbits_at,
    ))
}

/// Apply a block to the live state atomically.
///
/// Delegates to `Blockchain::connect_block`: the block is applied to an
/// in-memory batch, the state root is verified, and accounts, undo data
/// and the tip marker are then written in one synced write. A failure or
/// crash leaves the previous state untouched.
fn apply_block_with_undo(chain: &mut Blockchain, block: &Block) -> Result<(), String> {
    chain.connect_block(block)
}

/// Disconnect blocks from the active tip down to (but not including)
/// `target_height`, applying the undo data of each block in reverse
/// order. The state is restored to the exact value it had after the
/// block at `target_height` was applied.
///
/// This is the account-based equivalent of the UTXO undo data used by
/// the reference node. It is O(number of disconnected blocks), not
/// O(chain length), so a reorganization only touches the blocks that
/// are actually being replaced.
///
/// This function is TRANSACTIONAL. It either reaches `target_height`, or it
/// puts the chain and the state back exactly as they were (see `restore_chain`)
/// and returns the error. If even that fails the chain is halted
/// (`Blockchain::raise_fault`) and the error starts with `FATAL`: the caller
/// must stop the node. It never leaves a half rolled back chain behind and
/// never reports success after a failed recovery.
pub fn rollback_to_height(chain: &mut Blockchain, target_height: u64) -> Result<(), String> {
    if let Some(f) = chain.fault() {
        return Err(format!("node halted, chain state is inconsistent: {}", f));
    }
    let original = chain.chain.clone();
    match rollback_inner(chain, target_height) {
        Ok(()) => Ok(()),
        Err(e) => match restore_chain(chain, original) {
            Ok(()) => Err(format!(
                "{} (the previous chain and state were restored)",
                e
            )),
            Err(re) => {
                let msg = format!(
                    "rollback to height {} failed ({}) and the previous state could not be restored: {}",
                    target_height, e, re
                );
                chain.raise_fault(&msg);
                eprintln!("[reorg] FATAL: {}", msg);
                Err(format!("FATAL: {}", msg))
            }
        },
    }
}

/// The rollback itself, WITHOUT recovery: on an error the chain and the state
/// may be partly rolled back. Block by block the pair (in-memory chain, state
/// tip marker) always changes together, so after an error the state is still
/// at the tip of `chain.chain`, except when the fallback rebuild failed.
/// Callers that need all-or-nothing use `rollback_to_height` or `switch_branch`.
///
/// The block index is NOT touched here: statuses change only in
/// `switch_branch`, after the journal is written.
fn rollback_inner(chain: &mut Blockchain, target_height: u64) -> Result<(), String> {
    while chain.height() > target_height {
        let n = chain.chain.len();
        if n < 2 {
            return Err("cannot roll back the genesis block".into());
        }
        let tip = chain.chain[n - 1].clone();
        let parent = chain.chain[n - 2].clone();
        let new_tip = crate::storage::StateTip {
            height: parent.index,
            hash: parent.hash.clone(),
            state_root: parent.state_root.clone(),
        };

        // Atomic: accounts restored/deleted, undo record removed and the
        // tip marker moved in a single write. The undo record is only used
        // when the state really is the state after THIS block.
        let mut done = chain
            .state
            .rollback_block_checked(tip.index, &tip.hash, &new_tip)?;
        // The state after the undo must be the state that the parent block
        // declares. A record that does not fit would otherwise go unnoticed
        // below the state root activation height.
        if done
            && crate::consensus::rules::state_root_active(parent.index)
            && chain.state.state_root() != parent.state_root
        {
            eprintln!(
                "[reorg] undo data of block {} does not give the state of block {}",
                tip.index, parent.index
            );
            done = false;
        }
        if !done {
            eprintln!(
                "[reorg] undo data missing or not matching for block {}; falling back to state rebuild",
                tip.index
            );
            chain.chain.truncate(target_height as usize + 1);
            rebuild_state_to_height(chain, target_height)?;
            chain.adjust_difficulty();
            return Ok(());
        }

        chain.chain.pop();
    }

    chain.adjust_difficulty();
    Ok(())
}

/// Check that the state database is exactly the state after the tip of the
/// in-memory chain: the tip marker names the same block and, from the state
/// root activation height, the computed root is the root the block declares.
fn verify_state_matches_tip(chain: &Blockchain) -> Result<(), String> {
    let tip = chain.chain.last().ok_or("chain is empty")?;
    match chain.state.tip() {
        Some(t) if t.height == tip.index && t.hash == tip.hash => {}
        Some(t) => {
            return Err(format!(
                "state tip is block {} at height {}, the chain tip is block {} at height {}",
                t.hash, t.height, tip.hash, tip.index
            ))
        }
        None => return Err("the state has no tip marker".into()),
    }
    if crate::consensus::rules::state_root_active(tip.index) {
        let computed = chain.state.state_root();
        if computed != tip.state_root {
            return Err(format!(
                "state root {} does not match the declared root {} of block {}",
                computed, tip.state_root, tip.index
            ));
        }
    }
    Ok(())
}

/// Fast way back to `original`: roll the state back to the last block that
/// the current chain and `original` share (undo data), then connect the blocks
/// of `original` above it again. It only works when the state is exactly at
/// the tip of `chain.chain` (checked first); anything else is an error and the
/// caller falls back to a full rebuild.
fn restore_fast(chain: &mut Blockchain, original: &[Block]) -> Result<(), String> {
    verify_state_matches_tip(chain).map_err(|e| format!("state is not at the chain tip: {}", e))?;
    let mut keep = 0usize;
    while keep < chain.chain.len()
        && keep < original.len()
        && chain.chain[keep].hash == original[keep].hash
    {
        keep += 1;
    }
    if keep == 0 {
        return Err("the chains do not share the genesis block".into());
    }
    if chain.chain.len() > keep {
        rollback_inner(chain, (keep - 1) as u64)?;
    }
    for b in &original[keep..] {
        chain.connect_block(b)?;
        chain.chain.push(b.clone());
    }
    Ok(())
}

/// Put the chain and the state database back to `original`, the active chain
/// as it was before a failed operation.
///
/// First the fast way (`restore_fast`); if that does not work, the state is
/// rebuilt from the blocks. The result is VERIFIED (`verify_state_matches_tip`):
/// an `Ok` means that the chain and the state agree again. An `Err` means they
/// may not, and the caller has to halt the node.
fn restore_chain(chain: &mut Blockchain, original: Vec<Block>) -> Result<(), String> {
    if original.is_empty() {
        return Err("the original chain is empty".into());
    }
    let tip_height = original[original.len() - 1].index;
    if let Err(e) = restore_fast(chain, &original) {
        eprintln!(
            "[reorg] quick restore not possible ({}); rebuilding the state",
            e
        );
        chain.chain = original.clone();
        rebuild_state_to_height(chain, tip_height)
            .map_err(|e| format!("state rebuild failed: {}", e))?;
    }
    chain.chain = original;
    verify_state_matches_tip(chain)
        .map_err(|e| format!("restored state is not consistent: {}", e))?;
    chain.adjust_difficulty();
    Ok(())
}

/// Why `switch_branch` did not switch.
#[derive(Debug)]
pub enum SwitchError {
    /// A block of the new branch is not valid on the state it would extend.
    /// The chain, the state and the block index are as they were.
    Rejected(String),
    /// The switch could not be done (for example a disk error). The chain, the
    /// state and the block index are as they were.
    Failed(String),
    /// The switch failed and going back failed too. `chain.fault` is set: the
    /// node must stop. Nothing may be processed any more; the next start
    /// repairs the data from the block store and the reorganization journal.
    Fatal(String),
}

impl SwitchError {
    pub fn message(&self) -> &str {
        match self {
            SwitchError::Rejected(m) | SwitchError::Failed(m) | SwitchError::Fatal(m) => m,
        }
    }
}

/// A step of the switch that went wrong (before recovery).
enum StepError {
    Rejected(String),
    Failed(String),
}

/// Replace the active blocks above `ancestor_height` by `new_blocks` (a
/// connected branch that starts on the ancestor): roll the state back, apply
/// the new blocks, and switch the block index. ALL OR NOTHING:
///
/// * before anything changes, every block of both branches is stored and the
///   reorganization journal (`Applying`) is written;
/// * the new blocks are validated and applied one by one on the rolled back
///   state. On any failure the original chain is restored (`restore_chain`:
///   in memory and in the state database, verified), the index is put back
///   (old blocks `Active`, new blocks `ValidFork`) and the journal is removed;
/// * after the last block the journal changes to `Committed`, the index is
///   switched (old blocks `ValidFork`, new blocks `Active`) and the journal is
///   removed.
///
/// If a recovery step fails the chain is halted (`Blockchain::raise_fault`) and
/// `SwitchError::Fatal` is returned; the journal stays on disk, so the next
/// start repairs the index and the state (see `storage::reorg_journal`).
pub fn switch_branch(
    chain: &mut Blockchain,
    ancestor_height: u64,
    new_blocks: &[Block],
) -> Result<(), SwitchError> {
    use crate::storage::reorg_journal::{self, Phase, ReorgJournal};

    if let Some(f) = chain.fault() {
        return Err(SwitchError::Fatal(format!(
            "node halted, chain state is inconsistent: {}",
            f
        )));
    }
    let anc = ancestor_height as usize;
    if anc >= chain.chain.len() || new_blocks.is_empty() {
        return Err(SwitchError::Failed(
            "reorganize: the branch does not fit the chain".into(),
        ));
    }
    // The new blocks must form one connected branch on top of the ancestor.
    let mut expected_parent = chain.chain[anc].hash.clone();
    for (i, b) in new_blocks.iter().enumerate() {
        if b.previous_hash != expected_parent || b.index != ancestor_height + 1 + i as u64 {
            return Err(SwitchError::Failed(format!(
                "reorganize: block {} does not extend the branch",
                b.index
            )));
        }
        expected_parent = b.hash.clone();
    }

    let original = chain.chain.clone();
    let old_blocks: Vec<Block> = original[anc + 1..].to_vec();
    let mut journal = ReorgJournal {
        phase: Phase::Applying,
        ancestor_height,
        ancestor_hash: original[anc].hash.clone(),
        old_branch: old_blocks.iter().map(|b| b.hash.clone()).collect(),
        new_branch: new_blocks.iter().map(|b| b.hash.clone()).collect(),
    };

    // Nothing has changed yet: a failure here is a plain refusal.
    reorg_journal::persist_branches(&old_blocks, new_blocks)
        .map_err(|e| SwitchError::Failed(format!("reorganize: cannot store the blocks: {}", e)))?;
    reorg_journal::write(&journal)
        .map_err(|e| SwitchError::Failed(format!("reorganize: cannot write the journal: {}", e)))?;

    // From here on the chain and the state change.
    if let Err(step) = apply_new_branch(chain, ancestor_height, new_blocks) {
        return Err(abort_switch(chain, original, &journal, step));
    }

    // The new branch is in place. Commit, then switch the block index.
    journal.phase = Phase::Committed;
    if let Err(e) = reorg_journal::write(&journal) {
        let step = StepError::Failed(format!("reorganize: cannot write the commit record: {}", e));
        return Err(abort_switch(chain, original, &journal, step));
    }
    // The journal is `Committed` now: if the status changes below fail, the
    // state is at the new tip and the next start finishes the switch. The
    // second attempt covers a transient error.
    let mut switched = reorg_journal::set_statuses(&journal.old_branch, &journal.new_branch);
    if switched.is_err() {
        switched = reorg_journal::set_statuses(&journal.old_branch, &journal.new_branch);
    }
    if let Err(e) = switched {
        return Err(fatal_switch(
            chain,
            format!(
                "the block index could not be switched to the new branch: {}",
                e
            ),
        ));
    }
    if let Err(e) = reorg_journal::clear() {
        return Err(fatal_switch(
            chain,
            format!("the reorganization journal could not be removed: {}", e),
        ));
    }
    Ok(())
}

/// Roll back to the ancestor and apply the new blocks (no recovery here).
fn apply_new_branch(
    chain: &mut Blockchain,
    ancestor_height: u64,
    new_blocks: &[Block],
) -> Result<(), StepError> {
    rollback_inner(chain, ancestor_height)
        .map_err(|e| StepError::Failed(format!("reorganize: state rollback failed: {}", e)))?;
    // Cumulative supply of the NEW branch. `validation::validate_block` makes
    // this check for a block that extends the active tip, but a branch switch
    // does not pass through it. After the rollback `chain.chain` ends at the
    // parent of the first new block, so the sum below is the supply of that
    // parent branch, never the supply of the blocks that are being abandoned.
    // Only the subsidy is new money; the fees inside `reward` already exist.
    let mut minted = chain.circulating_supply();
    for block in new_blocks {
        minted = match minted.checked_add(block.subsidy) {
            Some(v) if v <= crate::consensus::spec::MAX_SUPPLY => v,
            _ => {
                return Err(StepError::Rejected(format!(
                    "reorg block {} rejected: [E041] the supply of its branch would exceed MAX_SUPPLY {}",
                    block.index,
                    crate::consensus::spec::MAX_SUPPLY
                )))
            }
        };
        // The state now reflects the parent of this block, so the
        // per-transaction state checks (nonce and mature balance) can
        // be run here against the correct state.
        if let Err(e) =
            validation::validate_block_transactions(chain, &block.transactions, block.index)
        {
            return Err(StepError::Rejected(format!(
                "reorg block {} rejected: [{}] {}",
                block.index, e.code, e.message
            )));
        }
        if let Err(e) = apply_block_with_undo(chain, block) {
            return Err(StepError::Failed(format!(
                "failed to apply block {} after reorg: {}",
                block.index, e
            )));
        }
        chain.chain.push(block.clone());
        chain.adjust_difficulty();
    }
    Ok(())
}

/// Halt the chain after a failure that could not be undone.
fn fatal_switch(chain: &mut Blockchain, msg: String) -> SwitchError {
    chain.raise_fault(&msg);
    eprintln!("[reorg] FATAL: {}", msg);
    SwitchError::Fatal(msg)
}

/// A step of the switch failed: go back to `original` and report the failure.
/// Chain and state are restored and verified, the index is put back to the old
/// chain, and only then the journal is removed. If any of it fails the node is
/// halted and the journal is left for the next start.
fn abort_switch(
    chain: &mut Blockchain,
    original: Vec<Block>,
    journal: &crate::storage::reorg_journal::ReorgJournal,
    step: StepError,
) -> SwitchError {
    use crate::storage::reorg_journal;
    let reason = match &step {
        StepError::Rejected(m) | StepError::Failed(m) => m.clone(),
    };
    if let Err(e) = restore_chain(chain, original) {
        return fatal_switch(
            chain,
            format!(
                "{}; the previous chain could not be restored: {}",
                reason, e
            ),
        );
    }
    // Old blocks are Active, new blocks are ValidFork. Normally nothing changes
    // (the index is not touched before the commit); this repairs any drift.
    if let Err(e) = reorg_journal::set_statuses(&journal.new_branch, &journal.old_branch) {
        return fatal_switch(
            chain,
            format!("{}; the block index could not be restored: {}", reason, e),
        );
    }
    if let Err(e) = reorg_journal::clear() {
        return fatal_switch(
            chain,
            format!(
                "{}; the reorganization journal could not be removed: {}",
                reason, e
            ),
        );
    }
    match step {
        StepError::Rejected(m) => SwitchError::Rejected(m),
        StepError::Failed(m) => SwitchError::Failed(m),
    }
}

/// Write a block that was just connected to the block store as an active block.
fn persist_active_block(block: &Block) -> Result<(), String> {
    storage::save_block_only(block)?;
    storage::set_block_status(&block.hash, BlockStatus::Active)
}

/// A write to the block store failed after the chain changed (or, for a side
/// branch, before a reorganization that needs the block on disk). The chain is
/// halted, so no block, transaction or save is accepted from this memory any
/// more, and the error is returned. The callers that own the node (`handle_block`
/// and the RPC server) stop it at once when `Blockchain::fault` is set.
fn persistence_fault(chain: &mut Blockchain, what: &str, e: &str) -> String {
    let reason = format!("{} could not be written to the block store: {}", what, e);
    chain.raise_fault(&reason);
    eprintln!("[node] FATAL: {}", reason);
    reason
}

/// Stop the node because the chain is halted. Used by the callers that own the
/// process (the P2P loop and the RPC server): the in-memory chain is not
/// written to disk, and the next start repairs the data directory.
pub fn halt_node(reason: &str) -> ! {
    eprintln!(
        "[node] FATAL: the chain, the state database and the block index may not agree any more."
    );
    eprintln!("[node] {}", reason);
    eprintln!("[node] The node stops now without saving. Start it again: the data directory is repaired from the block store and the reorganization journal.");
    std::process::exit(1);
}

/// Rebuild the live state by replaying the block history from genesis
/// up to `target_height` (inclusive). The state database is reset first,
/// then every transaction and every block reward is applied in order.
///
/// This is the fallback mechanism that is used when the undo data for a
/// block is missing, and by the manual reindex path. The normal reorg
/// path uses `rollback_to_height`, which is much faster.
fn rebuild_state_to_height(chain: &mut Blockchain, target_height: u64) -> Result<(), String> {
    crate::storage::rebuild_state_upto(chain, target_height)
}

/// Return true when orphan-related debug logging is enabled. The
/// default is off, matching the reference node's behaviour where
/// orphan events are logged at the debug level and therefore do not
/// appear in the normal node output.
fn orphan_debug_enabled() -> bool {
    std::env::var("XEPAY_DEBUG_ORPHANS").is_ok()
}

/// Repeatedly connect orphan blocks whose parent is now known.
///
/// Each successful connection can reveal more orphans, so the loop runs
/// until no more orphans can be connected. The caller does not need to
/// know how many orphans were drained.
///
/// A single orphan that fails validation or fails to apply is dropped
/// from the pool and logged, but the peer that sent it is not punished
/// and the loop continues with the remaining orphans. This mirrors the
/// reference node's behaviour: an orphan is not misbehavior, and a
/// side-branch block whose state checks fail against the wrong state is
/// not a reason to disconnect a peer.
///
/// Orphan logging is disabled by default so that a chain split that
/// leaves many blocks orphaned does not flood the node output. Set
/// `XEPAY_DEBUG_ORPHANS=1` to enable it.
fn drain_orphans(chain: &mut Blockchain, sync_state: &mut SyncState) {
    let debug = orphan_debug_enabled();
    // Safety net against an endless loop: every useful pass releases at least
    // one orphan, so more passes than the pool can hold are never needed.
    for _ in 0..=MAX_ORPHAN_BLOCKS {
        let ready = sync_state.take_connectable_orphans(chain);
        if ready.is_empty() {
            return;
        }
        for (hash, orphan) in ready {
            let parent = chain
                .block_by_hash(&orphan.block.previous_hash)
                .cloned()
                .or_else(|| {
                    sync_state
                        .side_chain_pool
                        .get(&orphan.block.previous_hash)
                        .cloned()
                });
            let parent = match parent {
                Some(p) => p,
                None => {
                    // Should not happen: take_connectable_orphans only
                    // returns entries whose parent is known.
                    sync_state.add_orphan(&hash, orphan.block, orphan.from_peer);
                    continue;
                }
            };
            if let Err(e) = validate_block_structural(
                chain,
                &parent,
                &orphan.block,
                &sync_state.side_chain_pool,
            ) {
                // The orphan was validated as a structural unit, but
                // its parent may have changed. Drop it without
                // punishing the peer that sent it.
                if debug {
                    eprintln!(
                        "[p2p] dropping orphan {} after validation failure: [{}] {}",
                        hash, e.code, e.message
                    );
                }
                continue;
            }
            if orphan.block.previous_hash == chain.chain.last().unwrap().hash {
                // The orphan extends the active tip. Run the
                // per-transaction state checks against the live state
                // before applying, because the state now reflects the
                // parent of the orphan.
                if let Err(e) = validation::validate_block_transactions(
                    chain,
                    &orphan.block.transactions,
                    orphan.block.index,
                ) {
                    if debug {
                        eprintln!(
                            "[p2p] dropping orphan {} after state validation failure: [{}] {}",
                            hash, e.code, e.message
                        );
                    }
                    continue;
                }
                if let Err(e) = apply_block_with_undo(chain, &orphan.block) {
                    // Applying the orphan failed. The state may have
                    // been partially mutated, so the orphan is dropped
                    // and the loop continues. The peer is not punished
                    // because a failure at this point is not proof of
                    // misbehavior.
                    if debug {
                        eprintln!("[p2p] dropping orphan {} after apply failure: {}", hash, e);
                    }
                    continue;
                }
                chain.chain.push(orphan.block.clone());
                chain.adjust_difficulty();
                chain.prune_mempool_after_block(); // drop entries the connected orphan made unusable
                if let Err(e) = persist_active_block(&orphan.block) {
                    // The orphan is applied, but it could not be stored: the
                    // chain is halted and the caller stops the node.
                    persistence_fault(chain, "an accepted orphan block", &e);
                    return;
                }
                sync_state.connected_block(&hash);
            } else {
                if let Err(e) = storage::save_side_chain_block(&orphan.block) {
                    persistence_fault(chain, "a side-branch orphan block", &e);
                    return;
                }
                let branch_chainwork = orphan.block.chainwork;
                sync_state.add_side_chain_block(&hash, orphan.block);
                // A branch whose blocks came in a different order (the tip first, the parents
                // later) becomes heavier here, not in `process_block_inner`: the same check as
                // Path 4. Without it the node stays on the lighter chain until one more block of
                // that branch arrives, and two nodes with the same blocks disagree on the best chain.
                if branch_chainwork > chain.total_chainwork() {
                    if let Err(e) = reorganize(chain, sync_state) {
                        if chain.fault().is_some() {
                            return; // fatal: the caller stops the node
                        }
                        if debug {
                            eprintln!("[p2p] reorganization after orphan {} failed: {}", hash, e);
                        }
                    }
                }
            }
        }
    }
}

/// Count the result of `process_block` (see `node::metrics`). Only counts, changes nothing.
fn record_block_outcome(result: &Result<BlockOutcome, String>) {
    use crate::node::metrics::{metrics, Metrics};
    let m = metrics();
    match result {
        Ok(BlockOutcome::Connected) => Metrics::inc(&m.blocks_connected),
        Ok(BlockOutcome::SideChain) => Metrics::inc(&m.blocks_side_chain),
        Ok(BlockOutcome::Reorganized) => Metrics::inc(&m.blocks_reorganized),
        Ok(BlockOutcome::Orphan) => Metrics::inc(&m.blocks_orphan),
        Ok(BlockOutcome::Duplicate) => Metrics::inc(&m.blocks_duplicate),
        Ok(BlockOutcome::Deferred) => Metrics::inc(&m.blocks_deferred),
        Ok(BlockOutcome::Invalid { .. }) | Err(_) => Metrics::inc(&m.blocks_rejected),
    }
}

/// Reorganize the active chain to the heaviest side branch known.
///
/// The function walks from the current active tip back to the common
/// ancestor with the side branch, disconnects the old active blocks by
/// applying their undo data in reverse order, applies every block on
/// the side branch in order, and demotes the old active blocks to
/// `ValidFork`.
///
/// If applying the new branch fails (for example because the side
/// branch is not consistent with the state that would be rolled back
/// to), the original chain and state are restored, the side chain pool
/// is cleared so that the same reorganization is not attempted again on
/// every subsequent block, and an error is returned. The caller maps
/// that error to a state mismatch, which does not disconnect the peer.
fn reorganize(chain: &mut Blockchain, sync_state: &mut SyncState) -> Result<(), String> {
    // Try the side blocks from the heaviest down and take the first one whose branch leads back to
    // the active chain. A heavier block whose parents have left the pool (the pool is bounded)
    // must not hide a complete branch that is lighter but still heavier than the active chain.
    const MAX_TIPS_TRIED: usize = 16;
    let mut by_work: Vec<(u128, String)> = sync_state
        .side_chain_pool
        .iter()
        .map(|(hash, block)| (block.chainwork, hash.clone()))
        .collect();
    // Only a branch with more work than the active chain may replace it. (A connected branch that
    // is lighter must never be picked just because a heavier one has a gap.)
    let active_work = chain.total_chainwork();
    by_work.retain(|(work, _)| *work > active_work);
    by_work.sort_by(|a, b| b.0.cmp(&a.0));
    if by_work.is_empty() {
        return Ok(());
    }

    // Each branch is collected tip-to-ancestor.
    let mut new_branch: Vec<Block> = Vec::new();
    let mut ancestor_hash: Option<String> = None;
    for (_, tip_hash) in by_work.iter().take(MAX_TIPS_TRIED) {
        let mut branch: Vec<Block> = Vec::new();
        let mut cursor = sync_state.side_chain_pool.get(tip_hash).cloned();
        let mut found: Option<String> = None;
        while let Some(current) = cursor {
            if chain.has_block_hash(&current.hash) {
                found = Some(current.hash);
                break;
            }
            if chain.has_block_hash(&current.previous_hash) {
                found = Some(current.previous_hash.clone());
                branch.push(current);
                break;
            }
            branch.push(current.clone());
            cursor = sync_state
                .side_chain_pool
                .get(&current.previous_hash)
                .cloned();
        }
        if found.is_some() {
            ancestor_hash = found;
            new_branch = branch;
            break;
        }
    }

    let ancestor_hash = match ancestor_hash {
        Some(a) => a,
        None => return Err("reorganize: no common ancestor".into()),
    };

    // new_branch is collected tip-to-ancestor; reverse for apply order.
    new_branch.reverse();

    // Find the ancestor block on the active chain.
    let ancestor_block = chain
        .chain
        .iter()
        .find(|b| b.hash == ancestor_hash)
        .cloned()
        .ok_or_else(|| "reorganize: ancestor block not found".to_string())?;

    // Checkpoints are final: never replace a checkpointed block.
    if !crate::blockchain::checkpoint::reorg_allowed(ancestor_block.index, chain.height()) {
        return Err(format!(
            "reorganize: fork point {} is below the checkpoint at height {} or deeper than the reorganization limit",
            ancestor_block.index,
            crate::blockchain::checkpoint::locked_height(chain.height())
        ));
    }

    // The blocks that this reorganization takes off the active chain: their
    // transactions go back to the mempool when the switch has succeeded.
    let abandoned: Vec<Block> = chain
        .chain
        .get(ancestor_block.index as usize + 1..)
        .map(|blocks| blocks.to_vec())
        .unwrap_or_default();

    // Roll back, apply the new branch and switch the block index, ALL OR
    // NOTHING (see `switch_branch`): on a failure the original chain, state and
    // block index are restored and verified before this function returns. The
    // side chain pool is cleared after a plain failure so that the same
    // reorganization is not attempted again on every subsequent block.
    match switch_branch(chain, ancestor_block.index, &new_branch) {
        Ok(()) => {}
        Err(SwitchError::Rejected(m)) => {
            if let Some(t) = new_branch.last() {
                sync_state.remember_rejected_tip(&t.hash);
            }
            sync_state.side_chain_pool.clear();
            sync_state.side_chain_order.clear();
            return Err(m);
        }
        Err(SwitchError::Failed(m)) => {
            sync_state.side_chain_pool.clear();
            sync_state.side_chain_order.clear();
            return Err(m);
        }
        // Chain, state and index cannot be trusted any more: the chain is
        // halted and the caller stops the node.
        Err(SwitchError::Fatal(m)) => return Err(format!("FATAL: {}", m)),
    }

    // Rebuild the address list and mempool.
    chain.addresses = crate::chain::addresses::of_chain(&chain.chain);

    // Return the transactions of the abandoned blocks to the mempool when they
    // are still valid, and keep the transactions that were already pending. The
    // old code took them from the side chain pool, which does not hold the
    // abandoned blocks, and then REPLACED the mempool.
    chain.requeue_after_reorg(&abandoned);

    Ok(())
}

/// Compatibility wrapper used by callers that already validated the
/// block against the active tip. This is the entry point used by the
/// RPC `submitblock` handler and by the miner.
pub fn accept_block(chain: &mut Blockchain, block: Block) -> Result<(), String> {
    if chain.has_block_hash(&block.hash) {
        return Err("block already exists".into());
    }

    let prev = match chain.chain.last() {
        Some(p) => p.clone(),
        None => return Err("chain is empty".into()),
    };

    if block.previous_hash != prev.hash {
        if chain.has_block_hash(&block.previous_hash) {
            return SyncState::handle_reorg(chain, block);
        } else {
            return Err(format!(
                "block {} previous_hash mismatch (orphan)",
                block.index
            ));
        }
    }

    // Full validation before touching the live state. The state root is
    // not compared here; the security comes from the strict
    // per-transaction validation and the exact reward check performed
    // by `validation::validate_block`.
    if let Err(e) = validation::validate_block(chain, &prev, &block) {
        return Err(format!("block {} rejected: {}", block.index, e));
    }

    apply_block_with_undo(chain, &block)?;

    chain.chain.push(block);
    chain.adjust_difficulty();
    chain.prune_mempool_after_block(); // drop entries the new block made unusable
    Ok(())
}

// FIX (sync stall): regression tests for the stall handling.
#[cfg(test)]
mod stall_tests {
    use super::*;

    // An `Instant` that lies `secs` seconds in the past.
    fn ago(secs: u64) -> Instant {
        Instant::now()
            .checked_sub(Duration::from_secs(secs))
            .unwrap_or_else(Instant::now)
    }

    #[test]
    fn request_restarts_the_stall_timer() {
        // The peer was last heard from long ago (for example before a long
        // header download). A new request must not be counted as stalling.
        let mut st = PeerSyncState::new();
        st.last_received_at = ago(600);
        st.last_activity_at = ago(600);
        st.request("aa");
        assert!(!st.check_stalling(Instant::now(), BLOCK_STALLING_TIMEOUT));
        assert!(!st.stalling);
    }

    #[test]
    fn silent_peer_is_reported_after_the_timeout() {
        let mut st = PeerSyncState::new();
        st.request("aa");
        st.last_activity_at = ago(60); // silent for longer than the timeout
        let now = Instant::now();
        // First call only marks the peer as stalling.
        assert!(!st.check_stalling(now, BLOCK_STALLING_TIMEOUT));
        assert!(st.stalling);
        // A later call, after another full timeout, reports it.
        let later = now + BLOCK_STALLING_TIMEOUT + Duration::from_secs(1);
        assert!(st.check_stalling(later, BLOCK_STALLING_TIMEOUT));
    }

    #[test]
    fn peer_that_keeps_sending_bytes_is_not_stalling() {
        let mut st = PeerSyncState::new();
        st.request("aa");
        st.last_received_at = ago(30); // no block yet, but still < BLOCK_DOWNLOAD_TIMEOUT
        st.note_activity(); // bytes are arriving right now
        assert!(!st.check_stalling(Instant::now(), BLOCK_STALLING_TIMEOUT));
        assert!(!st.stalling);
    }

    #[test]
    fn given_up_hash_can_be_requested_again_after_the_cooldown() {
        let mut sync = SyncState::new();
        sync.register_peer(1);
        assert!(sync.request_block(1, "h1"));
        sync.give_up_on_stalling_peer(1);
        // During the cooldown the hash is not requested again.
        assert!(!sync.request_block(1, "h1"));
        // After the cooldown the same (only) peer is asked again.
        sync.peer_states
            .get_mut(&1)
            .unwrap()
            .requested_but_not_received
            .insert("h1".to_string(), ago(60));
        assert!(sync.request_block(1, "h1"));
    }
}
