// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Validated headers kept as a TREE, not as one flat list.
//!
//! Peers can announce different branches. A flat list with "one header per
//! height, the one with the most work" mixes them: at a height where branch A
//! is ahead it keeps A's header, at the next height where B is ahead it keeps
//! B's, and the result is a sequence in which a header's parent is NOT the
//! header below it. A downloader following that sequence asks for blocks that
//! do not connect to each other and can stall.
//!
//! Here every header is stored by hash with its parent link. The branch to
//! follow is chosen by cumulative chainwork of its TIP and returned as the
//! path from that tip back through `previous_hash` links, so every element is
//! the child of the one before it. A branch that later overtakes simply
//! becomes the best path; nothing is thrown away when it is not the best yet.

use crate::block::Block;
use std::collections::{HashMap, HashSet};

/// What `insert_bounded` did with one header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admit {
    /// The header is new and was stored.
    Added,
    /// The header was stored already; nothing changed.
    Known,
    /// The tree is at its capacity and nothing may be dropped to make room: what
    /// is left is the ancestry of the header itself (it extends the best tip, or
    /// the stored branch it belongs to takes the whole tree). The header was NOT
    /// stored and the tree is exactly as it was.
    Full,
    /// The parent of the header is neither stored nor a block of our own
    /// chain (for example because the parent was pruned). The header was NOT
    /// stored and the tree was NOT changed in any way.
    Disconnected,
}

/// What may be dropped to make room, worked out without changing anything.
struct Plan {
    /// Headers that cost nothing to lose, best candidates first: blocks of our
    /// own chain (lowest first), then side branches (newest arrival first).
    easy: Vec<String>,
    /// The newest headers of the best branch, newest first, that are not the
    /// ancestry of the header being stored and not the lowest header of the
    /// best branch. Only these can be lost when `easy` is not enough.
    tail: Vec<String>,
    /// What stays of the best branch, newest first: its first element is the new
    /// top of the best branch when the whole `tail` goes.
    below: Vec<String>,
}

#[derive(Debug, Default)]
pub struct HeaderTree {
    /// hash -> (arrival number, header). The arrival number breaks ties in
    /// favour of the branch that was seen first.
    by_hash: HashMap<String, (u64, Block)>,
    next_arrival: u64,
    /// Hashes of the best branch in ascending height order; every entry is the
    /// child of the one before it. Kept up to date by `refresh_best`.
    path: Vec<String>,
    /// Work that is held for a branch whose newest headers had to be dropped
    /// (see `insert_bounded`): the cumulative chainwork of its dropped tip.
    /// The dropped headers can be fetched again, so until a branch shows MORE
    /// work than this, the trimmed branch keeps counting with it. Without it a
    /// lighter branch would look best only because the best one was trimmed.
    credit: u128,
    /// The headers that count with `credit`: the top of the trimmed branch and
    /// the headers stored on top of it afterwards. Empty when nothing is held.
    credited: HashSet<String>,
}

impl HeaderTree {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.by_hash.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_hash.is_empty()
    }

    pub fn contains(&self, hash: &str) -> bool {
        self.by_hash.contains_key(hash)
    }

    pub fn get(&self, hash: &str) -> Option<&Block> {
        self.by_hash.get(hash).map(|(_, b)| b)
    }

    /// Store a header that was already validated against its parent. Returns
    /// `true` when it is new. The best branch is NOT recomputed here; call
    /// `refresh_best` after a batch.
    pub fn insert(&mut self, header: Block) -> bool {
        if self.by_hash.contains_key(&header.hash) {
            return false;
        }
        let arrival = self.next_arrival;
        self.next_arrival = self.next_arrival.saturating_add(1);
        if self.credited.contains(&header.previous_hash) {
            if header.chainwork >= self.credit {
                // The held work is reached by real headers: no need to hold it.
                self.credited.clear();
                self.credit = 0;
            } else {
                self.credited.insert(header.hash.clone());
            }
        }
        self.by_hash.insert(header.hash.clone(), (arrival, header));
        true
    }

    /// Iterate over every stored header (for tests and diagnostics).
    pub fn all_headers(&self) -> impl Iterator<Item = &Block> {
        self.by_hash.values().map(|(_, b)| b)
    }

    /// Like `insert`, but the tree never holds more than `max_len` headers.
    ///
    /// `in_chain(height, hash)` tells whether the block with that hash is on OUR
    /// active chain at that height. Connectivity is defined with it: a stored
    /// header's parent is either stored too or is a block of our own chain.
    ///
    /// The order of the checks is part of the contract, nothing is changed
    /// before the header is known to be acceptable:
    ///
    /// 1. a header that is stored already is `Known`;
    /// 2. a header whose parent is neither stored nor on our chain is
    ///    `Disconnected`, and it never causes any pruning;
    /// 3. with room left the header is stored;
    /// 4. when the tree is full, what may be dropped is worked out first
    ///    (`plan`, nothing is touched). If it is less than the one place that
    ///    is needed the header is `Full` and the tree is exactly as it was;
    ///    otherwise only then headers are dropped and the header is stored.
    ///
    /// What is dropped, in this order:
    ///
    /// * headers that are blocks of our own chain (their blocks are held);
    /// * side branches, newest arrival first;
    /// * the NEWEST headers of the best branch, never the ancestry of the
    ///   header being stored (so a competing branch can always get in, even
    ///   when the whole tree is the best branch), never the lowest header of
    ///   the best branch, and always from the top down, so what is left is
    ///   still connected. These headers can be fetched again; so that the best
    ///   branch keeps its rank in the meantime, the work of the dropped tip is
    ///   held for the trimmed branch (`credit`): a branch takes the lead only
    ///   when it has MORE work than that, as it would without the trimming.
    ///
    /// A caller that feeds a connected batch in order and stops at the first
    /// refusal keeps a connected prefix of the batch.
    pub fn insert_bounded(
        &mut self,
        header: Block,
        max_len: usize,
        in_chain: &dyn Fn(u64, &str) -> bool,
    ) -> Admit {
        if self.by_hash.contains_key(&header.hash) {
            return Admit::Known;
        }
        let parent_stored = self.by_hash.contains_key(&header.previous_hash);
        let parent_on_chain = header.index > 0 && in_chain(header.index - 1, &header.previous_hash);
        if !parent_stored && !parent_on_chain {
            return Admit::Disconnected;
        }
        let len = self.by_hash.len();
        if len >= max_len {
            let plan = self.plan(Some(&header.previous_hash), in_chain);
            let needed = len + 1 - max_len; // at least one place
            if plan.easy.len() + plan.tail.len() < needed {
                return Admit::Full; // nothing was touched
            }
            // Free about an eighth of the capacity at once, so that a full tree
            // is not scanned again for the very next header.
            let target = max_len.saturating_sub((max_len / 8).max(1));
            let take_easy = len.saturating_sub(target).max(needed).min(plan.easy.len());
            let mut take_tail = needed.saturating_sub(take_easy);
            if take_tail > 0 {
                // The best branch is only touched when nothing else is left to
                // drop, and then a little more than needed at once.
                take_tail = take_tail.max((max_len / 64).max(1)).min(plan.tail.len());
                self.hold_trimmed_branch(&plan, take_tail);
            }
            let Plan { easy, tail, .. } = plan;
            self.remove_all(
                easy.into_iter()
                    .take(take_easy)
                    .chain(tail.into_iter().take(take_tail)),
            );
        }
        self.insert(header);
        Admit::Added
    }

    /// Drop the headers that are blocks of our own chain (they are held as
    /// blocks); returns how many were removed. Nothing else is touched.
    pub fn drop_chain_headers(&mut self, in_chain: &dyn Fn(u64, &str) -> bool) -> usize {
        let plan = self.plan(None, in_chain);
        let chain_headers: Vec<String> = plan
            .easy
            .into_iter()
            .take_while(|h| self.get(h).is_some_and(|b| in_chain(b.index, &b.hash)))
            .collect();
        self.remove_all(chain_headers.into_iter())
    }

    /// Drop headers until at most `target_len` are left (or nothing more may be
    /// dropped); returns how many were removed. Only what `plan` lists as easy
    /// to lose is dropped: blocks of our own chain, then side branches. The
    /// best branch is never touched here.
    pub fn prune_to(&mut self, target_len: usize, in_chain: &dyn Fn(u64, &str) -> bool) -> usize {
        let len = self.by_hash.len();
        if len <= target_len {
            return 0;
        }
        let plan = self.plan(None, in_chain);
        let take = (len - target_len).min(plan.easy.len());
        self.remove_all(plan.easy.into_iter().take(take))
    }

    /// The headers from `start` back through the parent links, newest first,
    /// down to where it meets our own chain (that block is not included) or to
    /// the oldest stored header. The walk never uses heights alone.
    fn ancestry(&self, start: Option<&str>, in_chain: &dyn Fn(u64, &str) -> bool) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut cur = match start.and_then(|h| self.get(h)) {
            Some(b) => b,
            None => return out,
        };
        loop {
            if in_chain(cur.index, &cur.hash) {
                break;
            }
            out.push(cur.hash.clone());
            match self.get(&cur.previous_hash) {
                Some(p) if p.index.checked_add(1) == Some(cur.index) => cur = p,
                _ => break,
            }
        }
        out
    }

    /// What may be dropped, see `Plan`. Pure: nothing is changed. `extra` is the
    /// parent of a header that is about to be stored: its ancestry is never
    /// dropped. The ancestry of the best tip is protected from `easy`; only the
    /// part of it above the ancestry of `extra` is offered in `tail`.
    fn plan(&self, extra: Option<&str>, in_chain: &dyn Fn(u64, &str) -> bool) -> Plan {
        let best_anc = self.ancestry(self.best_tip().map(|b| b.hash.as_str()), in_chain);
        let extra_anc = self.ancestry(extra, in_chain);
        let extra_set: HashSet<&str> = extra_anc.iter().map(|h| h.as_str()).collect();
        let mut protected: HashSet<&str> = extra_set.clone();
        protected.extend(best_anc.iter().map(|h| h.as_str()));

        // Easy: not protected. Headers that are blocks of our own chain first,
        // lowest first (what is dropped is then the start of the best path,
        // never a hole in it, and the order is the same on every run). Then
        // side branches, NEWEST arrival first: a child always arrives after its
        // parent, so the tips of a side branch go before its base and no header
        // is left without its parent.
        let mut redundant: Vec<(u64, String)> = Vec::new();
        let mut side: Vec<(u64, String)> = Vec::new();
        for (hash, (arrival, b)) in &self.by_hash {
            if protected.contains(hash.as_str()) {
                continue;
            }
            if in_chain(b.index, hash) {
                redundant.push((b.index, hash.clone()));
            } else {
                side.push((*arrival, hash.clone()));
            }
        }
        redundant.sort_unstable();
        side.sort_unstable_by(|a, b| b.cmp(a));
        let easy: Vec<String> = redundant.into_iter().chain(side).map(|(_, h)| h).collect();

        // Tail: the best branch above the ancestry of `extra` (the part below
        // the meeting point is shared and stays) and always without its lowest
        // header.
        let keep_from = best_anc
            .iter()
            .position(|h| extra_set.contains(h.as_str()))
            .unwrap_or(best_anc.len().saturating_sub(1));
        let below = best_anc[keep_from..].to_vec();
        let mut tail = best_anc;
        tail.truncate(keep_from);
        Plan { easy, tail, below }
    }

    /// Before the top `take` headers of the best branch are dropped: hold the
    /// work of its tip for what is left of the branch (see `credit`).
    fn hold_trimmed_branch(&mut self, plan: &Plan, take: usize) {
        let new_top = match plan.tail.get(take).or_else(|| plan.below.first()) {
            Some(h) => h.clone(),
            None => return,
        };
        let work = match self.best_tip() {
            Some(b) => self.effective_work(b),
            None => return,
        };
        self.credited.clear();
        self.credited.insert(new_top);
        self.credit = work;
    }

    /// Remove the given headers, keep the cached best path in step with the
    /// stored headers, and return how many were removed.
    fn remove_all<I: Iterator<Item = String>>(&mut self, hashes: I) -> usize {
        let mut removed = 0;
        for h in hashes {
            if self.by_hash.remove(&h).is_some() {
                removed += 1;
                self.credited.remove(&h);
            }
        }
        if self.credited.is_empty() {
            self.credit = 0;
        }
        if removed > 0 {
            // Headers of our own chain are the start of the best path (they are
            // dropped lowest first), the trimmed headers are its end. Should a
            // hole appear anyway, the path is rebuilt from the tree.
            let by_hash = &self.by_hash;
            let gone = self
                .path
                .iter()
                .take_while(|h| !by_hash.contains_key(*h))
                .count();
            self.path.drain(..gone);
            if self.path.iter().any(|h| !by_hash.contains_key(h)) {
                self.path.clear();
            }
            self.refresh_best();
        }
        removed
    }

    /// The work a header counts with: its own, or the held work of a trimmed
    /// branch when that is more.
    fn effective_work(&self, b: &Block) -> u128 {
        if !self.credited.is_empty() && self.credited.contains(&b.hash) {
            b.chainwork.max(self.credit)
        } else {
            b.chainwork
        }
    }

    /// The tip with the most cumulative chainwork (the held work of a trimmed
    /// branch counts), then the one with the most real work, then the earliest
    /// arrival.
    fn best_tip(&self) -> Option<&Block> {
        self.by_hash
            .values()
            .max_by(|a, b| {
                self.effective_work(&a.1)
                    .cmp(&self.effective_work(&b.1))
                    .then(a.1.chainwork.cmp(&b.1.chainwork))
                    .then(b.0.cmp(&a.0))
            })
            .map(|(_, b)| b)
    }

    /// From `tip` back through the parent links, newest first. Stops when the
    /// parent is `stop_hash` (second value `true`) or is not stored (`false`).
    /// The walk is bounded by the number of stored headers.
    fn walk_back<'a>(&'a self, tip: &'a Block, stop_hash: Option<&str>) -> (Vec<&'a Block>, bool) {
        let mut out: Vec<&Block> = vec![tip];
        let mut cur = tip;
        while out.len() <= self.by_hash.len() {
            if Some(cur.previous_hash.as_str()) == stop_hash {
                return (out, true);
            }
            match self.get(&cur.previous_hash) {
                Some(p) if p.index.checked_add(1) == Some(cur.index) => {
                    out.push(p);
                    cur = p;
                }
                _ => return (out, false),
            }
        }
        (out, false)
    }

    /// Recompute the best branch: the one whose tip has the most cumulative
    /// chainwork, as a connected path (every header is the child of the one
    /// before it). When the new best tip extends the current path only the new
    /// part is added; when a different branch took the lead the path is rebuilt
    /// from that branch.
    pub fn refresh_best(&mut self) {
        let tip_hash = match self.best_tip() {
            Some(t) => t.hash.clone(),
            None => {
                self.path.clear();
                return;
            }
        };
        if self.path.last() == Some(&tip_hash) {
            return; // nothing changed
        }
        let last = self.path.last().cloned();
        let (new_hashes, extends) = {
            let tip = match self.by_hash.get(&tip_hash) {
                Some((_, b)) => b,
                None => return,
            };
            let (back, extends) = self.walk_back(tip, last.as_deref());
            let hashes: Vec<String> = back.iter().rev().map(|b| b.hash.clone()).collect();
            (hashes, extends)
        };
        if extends {
            self.path.extend(new_hashes);
        } else {
            self.path = new_hashes;
        }
    }

    pub fn path_is_empty(&self) -> bool {
        self.path.is_empty()
    }

    /// The tip of the best branch.
    pub fn path_tip(&self) -> Option<&Block> {
        self.path.last().and_then(|h| self.get(h))
    }

    /// The header of the best branch at `height` (a path has one header per
    /// height, so the position follows from the height of its first header).
    pub fn path_at_height(&self, height: u64) -> Option<&Block> {
        let base = self.get(self.path.first()?)?.index;
        let offset = usize::try_from(height.checked_sub(base)?).ok()?;
        let b = self.get(self.path.get(offset)?)?;
        if b.index == height {
            Some(b)
        } else {
            None
        }
    }

    /// The height of the first header of the best branch that is NOT a block of
    /// our own chain: where the blocks that we still need start. A branch that
    /// leaves our chain below our tip gives a height below our tip. Headers of
    /// our own chain are a prefix of the path, so a binary search is enough.
    pub fn first_missing_height(&self, in_chain: &dyn Fn(u64, &str) -> bool) -> Option<u64> {
        let on_chain = |h: &String| self.get(h).is_some_and(|b| in_chain(b.index, &b.hash));
        let pos = self.path.partition_point(on_chain);
        self.path
            .get(pos)
            .and_then(|h| self.get(h))
            .map(|b| b.index)
    }

    /// The best branch as blocks, ascending (for tests and diagnostics).
    pub fn best_path(&self) -> Vec<Block> {
        self.path
            .iter()
            .filter_map(|h| self.get(h).cloned())
            .collect()
    }
}
