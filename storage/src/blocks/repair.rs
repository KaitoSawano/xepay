// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Repair of the block index from the block files.
//!
//! The block files (`blk*.dat`) hold every block that was ever stored, written once and synced
//! before the index points to it. The index (a key-value database) says which of them is on the
//! active chain. When the index is damaged, for example one block of the active chain is missing
//! from it after a crash, the node used to stop with "the block store is not a continuous chain".
//! The blocks themselves were still on disk, so this module reads the files again and puts the
//! index right:
//!
//! 1. every block record in the files is read (a damaged tail of a file ends that file only);
//! 2. a block that the index does not know is added to it (as a side block);
//! 3. starting at the genesis block, the blocks that link to each other with heights that go up
//!    by one form a tree; a block that the index marks `Invalid` is left out;
//! 4. the tip with the most chainwork is the new tip (the rule of the node: the chain with the
//!    most work wins), and the path from genesis to it becomes the active chain;
//! 5. every other block that was marked active is demoted to a side block.
//!
//! Nothing is deleted: the files are only read, and index entries are added or change status.
//! `backup_index` copies the index folder first. Running the repair twice changes nothing the
//! second time. The blocks of the repaired chain are not validated again here: the node's normal
//! start checks the structure and recovers the state by replaying them.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};

use crate::block::Block;
use crate::consensus::spec;
use crate::storage::block_index::BlockStatus;
use crate::storage::block_store::BlockStore;

/// One block record that was read from a block file.
struct Record {
    hash: String,
    previous_hash: String,
    height: u64,
    chainwork: u128,
    file_number: u32,
    offset: u64,
}

/// What the repair found and did.
#[derive(Debug, Default, Clone)]
pub struct RepairReport {
    /// Block files that were read.
    pub files: usize,
    /// Different blocks found in them.
    pub records: usize,
    /// Blocks that the index did not know and that were added to it.
    pub added: usize,
    /// Height of the highest active block before the repair, if there was one.
    pub previous_tip_height: Option<u64>,
    /// Height of the tip of the repaired chain.
    pub tip_height: u64,
    /// Hash of the tip of the repaired chain.
    pub tip_hash: String,
    /// Blocks that became active.
    pub promoted: usize,
    /// Blocks that were active and are side blocks now.
    pub demoted: usize,
    /// One line for every block file that ends in a damaged record.
    pub damaged: Vec<String>,
}

impl RepairReport {
    /// A short text for the log.
    pub fn summary(&self) -> String {
        let before = match self.previous_tip_height {
            Some(h) => h.to_string(),
            None => "none".to_string(),
        };
        format!(
            "{} blocks in {} files, {} added to the index, {} made active, {} made side blocks; \
             tip was {} and is now {} ({})",
            self.records,
            self.files,
            self.added,
            self.promoted,
            self.demoted,
            before,
            self.tip_height,
            self.tip_hash
        )
    }
}

/// The block files of `dir`, by file number.
fn block_files(dir: &Path) -> Result<Vec<(u32, PathBuf)>, String> {
    let mut files = Vec::new();
    let entries =
        std::fs::read_dir(dir).map_err(|e| format!("cannot read {}: {}", dir.display(), e))?;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().to_string();
        let number = name
            .strip_prefix("blk")
            .and_then(|s| s.strip_suffix(".dat"))
            .and_then(|s| s.parse::<u32>().ok());
        if let Some(n) = number {
            files.push((n, entry.path()));
        }
    }
    files.sort_by_key(|(n, _)| *n);
    Ok(files)
}

/// Read the records of one block file. A record that is cut off, carries another network's
/// magic or cannot be decoded ends the file: what comes after it cannot be found again. That is
/// returned as a description; an I/O error is an `Err`.
fn scan_file(
    path: &Path,
    file_number: u32,
    magic: &[u8; 4],
    out: &mut Vec<Record>,
) -> Result<Option<String>, String> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let file = File::open(path).map_err(|e| format!("cannot open {}: {}", path.display(), e))?;
    let len = file
        .metadata()
        .map_err(|e| format!("cannot read the size of {}: {}", path.display(), e))?
        .len();
    let mut reader = BufReader::new(file);
    let mut offset: u64 = 0;
    while offset < len {
        let remaining = len - offset;
        if remaining < 8 {
            return Ok(Some(format!(
                "{}: only {} bytes are left at offset {}, a record header needs 8",
                name, remaining, offset
            )));
        }
        let mut head = [0u8; 8];
        reader
            .read_exact(&mut head)
            .map_err(|e| format!("cannot read {}: {}", path.display(), e))?;
        if head[..4] != magic[..] {
            return Ok(Some(format!(
                "{}: the record at offset {} does not start with the network magic",
                name, offset
            )));
        }
        let size = u64::from(u32::from_le_bytes([head[4], head[5], head[6], head[7]]));
        if size > remaining - 8 {
            return Ok(Some(format!(
                "{}: the record at offset {} claims {} bytes but only {} are left",
                name,
                offset,
                size,
                remaining - 8
            )));
        }
        let mut payload = Vec::new();
        let got = reader
            .by_ref()
            .take(size)
            .read_to_end(&mut payload)
            .map_err(|e| format!("cannot read {}: {}", path.display(), e))?;
        if got as u64 != size {
            return Ok(Some(format!(
                "{}: the record at offset {} ends early",
                name, offset
            )));
        }
        let payload = match crate::seal::unseal_chain(super::block_store::BLOCK_AAD, payload) {
            Ok(p) => p,
            Err(e) => {
                return Ok(Some(format!(
                    "{}: the record at offset {} cannot be opened: {}",
                    name, offset, e
                )));
            }
        };
        match Block::from_bincode(&payload) {
            Ok(block) => out.push(Record {
                hash: block.hash.clone(),
                previous_hash: block.previous_hash.clone(),
                height: block.index,
                chainwork: block.chainwork,
                file_number,
                offset,
            }),
            Err(e) => {
                return Ok(Some(format!(
                    "{}: the record at offset {} cannot be decoded: {}",
                    name, offset, e
                )));
            }
        }
        offset = offset
            .checked_add(8)
            .and_then(|o| o.checked_add(size))
            .ok_or_else(|| "block file offset overflow".to_string())?;
    }
    Ok(None)
}

/// True when `dir` holds at least one block file that is not empty.
pub fn has_block_records(dir: &Path) -> bool {
    match block_files(dir) {
        Ok(files) => files.iter().any(|(_, path)| {
            std::fs::metadata(path)
                .map(|m| m.len() > 0)
                .unwrap_or(false)
        }),
        Err(_) => false,
    }
}

/// Copy the index folder of `blocks_dir` to `index.before-repair`, once. A copy that already
/// exists is kept (it is the state before the first repair). Returns the folder of the copy.
pub fn backup_index(blocks_dir: &Path) -> Result<PathBuf, String> {
    let source = blocks_dir.join("index");
    let target = blocks_dir.join("index.before-repair");
    if target.exists() {
        return Ok(target);
    }
    std::fs::create_dir_all(&target)
        .map_err(|e| format!("cannot create {}: {}", target.display(), e))?;
    let entries = std::fs::read_dir(&source)
        .map_err(|e| format!("cannot read {}: {}", source.display(), e))?;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if path.is_file() {
            let name = entry.file_name();
            // The lock file belongs to the open database, not to its data.
            if name == "LOCK" {
                continue;
            }
            std::fs::copy(&path, target.join(&name))
                .map_err(|e| format!("cannot copy {}: {}", path.display(), e))?;
        }
    }
    Ok(target)
}

/// Put the block index right from the block files. See the module documentation.
///
/// `expected_genesis` is the hash of the genesis block of the active network; the active chain
/// starts there. The genesis block itself does not have to be in the files (old data folders never
/// stored it): its place is taken by its hash.
pub fn repair_index(store: &BlockStore, expected_genesis: &str) -> Result<RepairReport, String> {
    let magic = spec::current_network().magic();
    let files = block_files(store.directory())?;
    let mut report = RepairReport {
        files: files.len(),
        ..RepairReport::default()
    };

    // 1. Read every record.
    let mut records: Vec<Record> = Vec::new();
    for (number, path) in &files {
        if let Some(damage) = scan_file(path, *number, &magic, &mut records)? {
            report.damaged.push(damage);
        }
    }
    // A block that is in the files twice counts once (the first copy is the one that the index
    // would have pointed to).
    let mut seen: HashSet<String> = HashSet::new();
    records.retain(|r| seen.insert(r.hash.clone()));
    report.records = records.len();

    // 2. Every block that the index does not know is added as a side block.
    for r in &records {
        if store.get_entry(&r.hash)?.is_none() {
            store.index().insert(
                &r.hash,
                r.file_number,
                r.offset,
                r.height,
                &r.previous_hash,
                r.chainwork,
                BlockStatus::ValidFork,
            )?;
            report.added += 1;
        }
    }

    // 3. The tree of blocks that link to genesis, with heights that go up by one.
    let entries = store.all_entries()?;
    let status_of: HashMap<&str, BlockStatus> = entries
        .iter()
        .map(|e| (e.hash.as_str(), e.status))
        .collect();
    report.previous_tip_height = entries
        .iter()
        .filter(|e| e.status == BlockStatus::Active)
        .map(|e| e.height)
        .max();

    let mut children: HashMap<&str, Vec<&Record>> = HashMap::new();
    for r in &records {
        children
            .entry(r.previous_hash.as_str())
            .or_default()
            .push(r);
    }
    let mut parent_of: HashMap<&str, &str> = HashMap::new();
    let mut visited: HashSet<&str> = HashSet::new();
    visited.insert(expected_genesis);
    let mut queue: VecDeque<(&str, u64)> = VecDeque::new();
    queue.push_back((expected_genesis, 0));
    // The best tip so far: most chainwork, then the greater height, then the smaller hash (so
    // that the choice does not depend on the order of the files).
    let mut best: (u128, u64, &str) = (0, 0, expected_genesis);
    while let Some((hash, height)) = queue.pop_front() {
        let next_height = match height.checked_add(1) {
            Some(h) => h,
            None => continue,
        };
        let kids = match children.get(hash) {
            Some(k) => k,
            None => continue,
        };
        for &child in kids {
            if child.height != next_height {
                continue;
            }
            if status_of.get(child.hash.as_str()) == Some(&BlockStatus::Invalid) {
                continue;
            }
            if !visited.insert(child.hash.as_str()) {
                continue;
            }
            parent_of.insert(child.hash.as_str(), hash);
            let candidate = (child.chainwork, child.height, child.hash.as_str());
            let better = candidate.0 > best.0
                || (candidate.0 == best.0 && candidate.1 > best.1)
                || (candidate.0 == best.0 && candidate.1 == best.1 && candidate.2 < best.2);
            if better {
                best = candidate;
            }
            queue.push_back((child.hash.as_str(), next_height));
        }
    }

    // 4. The path from the tip back to genesis is the active chain.
    let mut on_path: HashSet<&str> = HashSet::new();
    let mut cursor = best.2;
    on_path.insert(cursor);
    while let Some(&parent) = parent_of.get(cursor) {
        on_path.insert(parent);
        cursor = parent;
    }
    report.tip_height = best.1;
    report.tip_hash = best.2.to_string();

    // 5. Statuses. The blocks of the path first, so that an interrupted repair never leaves the
    // chain shorter than it was.
    for entry in &entries {
        if on_path.contains(entry.hash.as_str()) && entry.status != BlockStatus::Active {
            store.set_status(&entry.hash, BlockStatus::Active)?;
            report.promoted += 1;
        }
    }
    for entry in &entries {
        if !on_path.contains(entry.hash.as_str()) && entry.status == BlockStatus::Active {
            store.set_status(&entry.hash, BlockStatus::ValidFork)?;
            report.demoted += 1;
        }
    }
    Ok(report)
}
