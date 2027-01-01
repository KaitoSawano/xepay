// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Journal of a chain reorganization.
//!
//! A reorganization changes three things that live in different places: the
//! block index (which block is `Active` at which height), the state database
//! and the in-memory chain. They cannot be changed in one atomic write, so the
//! switch is protected by a small journal file that is replaced atomically
//! (`datadir::write_atomic`: write, fsync, rename, fsync of the directory):
//!
//! 1. `Applying`: written BEFORE anything is changed. The block index is not
//!    touched while the new branch is being applied, so a crash in this phase
//!    leaves the OLD chain active on disk. At the next start the journal tells
//!    the node that the state database may be anywhere between the two
//!    branches, so the state is rebuilt from the active blocks instead of being
//!    trusted.
//! 2. `Committed`: written after the new branch was applied completely and the
//!    state database is at the new tip. The index is then switched block by
//!    block; a crash in this phase is finished at the next start (roll
//!    forward): the new blocks become `Active`, the old ones `ValidFork`.
//! 3. The journal is removed after the index was switched (or after a failed
//!    attempt was undone completely).
//!
//! Every status change is idempotent, so recovery can be repeated after a
//! crash during the recovery itself; the journal is only removed at the end.

use crate::datadir;
use crate::storage::block_store::BlockStore;
use crate::storage::BlockStatus;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Name of the journal file in the chainstate directory.
pub const JOURNAL_FILE: &str = "reorg.journal";

/// How far a reorganization got.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Phase {
    /// The new branch is being applied; the block index still shows the old chain.
    Applying,
    /// The new branch is applied; the block index is being switched to it.
    Committed,
}

/// The two branches of a reorganization, as block hashes in ascending height.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReorgJournal {
    pub phase: Phase,
    /// Height of the last block both branches share.
    pub ancestor_height: u64,
    pub ancestor_hash: String,
    /// The blocks of the old active chain above the ancestor.
    pub old_branch: Vec<String>,
    /// The blocks of the new branch above the ancestor.
    pub new_branch: Vec<String>,
}

/// Location of the journal file.
pub fn path() -> PathBuf {
    datadir::chainstate_dir().join(JOURNAL_FILE)
}

/// Write (or replace) the journal. Durable when it returns.
pub fn write(journal: &ReorgJournal) -> Result<(), String> {
    datadir::ensure_dirs().map_err(|e| e.to_string())?;
    let bytes = serde_json::to_vec(journal).map_err(|e| e.to_string())?;
    datadir::write_sealed(&path(), &bytes, false).map_err(|e| e.to_string())
}

/// Read the journal. `Ok(None)` when there is none. A file that exists but
/// cannot be read or understood is an error: the node must not start on a
/// block index whose state it cannot judge.
pub fn read() -> Result<Option<ReorgJournal>, String> {
    let p = path();
    let bytes = match datadir::read_sealed(&p) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot read {}: {}", p.display(), e)),
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|e| format!("{} is damaged: {}", p.display(), e))
}

/// Remove the journal (it is not an error if it is already gone).
pub fn clear() -> Result<(), String> {
    let p = path();
    match std::fs::remove_file(&p) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("cannot remove {}: {}", p.display(), e)),
    }
    if let Some(parent) = p.parent() {
        datadir::sync_dir(parent);
    }
    Ok(())
}

/// Store every block of both branches in the block store (a block that is
/// stored already is left alone), so that the status changes of the
/// reorganization cannot fail because a block is missing from the index.
/// Old blocks are written as `Active`, new ones as `ValidFork`.
pub fn persist_branches(
    old_blocks: &[crate::block::Block],
    new_blocks: &[crate::block::Block],
) -> Result<(), String> {
    let store =
        BlockStore::open_default().map_err(|e| format!("failed to open block store: {}", e))?;
    for b in old_blocks {
        store.write_block(b, BlockStatus::Active)?;
    }
    for b in new_blocks {
        store.write_block(b, BlockStatus::ValidFork)?;
    }
    Ok(())
}

/// Set the status of the given blocks: `demote` become `ValidFork`, `activate`
/// become `Active`. Idempotent. Every block must be in the index; the first
/// failure is returned (blocks changed before it stay changed, and running the
/// same call again finishes the job).
pub fn set_statuses(demote: &[String], activate: &[String]) -> Result<(), String> {
    let store =
        BlockStore::open_default().map_err(|e| format!("failed to open block store: {}", e))?;
    apply_statuses(&store, demote, activate)
}

fn apply_statuses(
    store: &BlockStore,
    demote: &[String],
    activate: &[String],
) -> Result<(), String> {
    for h in demote {
        store.set_status(h, BlockStatus::ValidFork)?;
    }
    for h in activate {
        store.set_status(h, BlockStatus::Active)?;
    }
    Ok(())
}

/// Finish or undo an interrupted reorganization. Call it at start, with the
/// block store open and before the active chain is read from it.
///
/// Returns the phase the node was in when it stopped (`None`: no journal).
/// After `Applying` the caller must rebuild the state database; after
/// `Committed` the state is already at the new tip.
pub fn recover(store: &BlockStore) -> Result<Option<Phase>, String> {
    let journal = match read()? {
        Some(j) => j,
        None => return Ok(None),
    };
    let (demote, activate) = match journal.phase {
        // The switch never completed: the old chain stays (or becomes again) the active one.
        Phase::Applying => (&journal.new_branch, &journal.old_branch),
        // The state is at the new tip: finish the switch.
        Phase::Committed => (&journal.old_branch, &journal.new_branch),
    };
    apply_statuses(store, demote, activate)?;
    clear()?;
    Ok(Some(journal.phase))
}
