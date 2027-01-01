// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Append-only block storage in flat files, modeled after established designs's
//! `blk*.dat` files. Each block is written with a 4-byte network magic
//! followed by a 4-byte little-endian size and the bincode-encoded block.
//!
//! The store is shared by every branch of the block tree. A block is
//! written once, and its location is recorded in the block index. The
//! active chain is a path through the index; side branches are kept in
//! the same files and distinguished only by the index status.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use crate::block::Block;
use crate::consensus::spec;
use crate::storage::block_index::{is_lock_error, BlockIndex, BlockIndexEntry, BlockStatus};

/// What a block record is bound to when the data directory is sealed (`crate::seal`).
pub const BLOCK_AAD: &[u8] = b"xepay-block-record";

/// Maximum size of a single block file before rolling over to a new one.
/// Mirrors the 128 MiB used by reference node implementations.
pub const MAX_BLOCKFILE_SIZE: u64 = 128 * 1024 * 1024;

/// A handle to the block files and the block index. Cloning is cheap: every clone shares the
/// one open index of its folder.
#[derive(Clone)]
pub struct BlockStore {
    blocks_dir: PathBuf,
    index: Arc<BlockIndex>,
}

/// The block index of every folder that was opened, for the whole life of the process.
///
/// The index used to be opened and dropped for every saved block (with the pure-Rust engine that
/// earlier builds used, dropping a handle that held many entries was suspected of a recursion
/// that overflowed the stack, see the note in `cmd/src/xepayd.rs`). The index is opened once per
/// folder and kept for the life of the process. That is also much faster, and it is how the
/// reference node works: one database handle for the life of the process.
static OPEN_INDEXES: OnceLock<Mutex<HashMap<PathBuf, Arc<BlockIndex>>>> = OnceLock::new();

/// Let go of an index handle whose folder was removed. The handle is dropped: a handle that is
/// only forgotten keeps the in-process lock of that path, so the folder could never be opened
/// again ("already held by process").
fn retire(old: Arc<BlockIndex>) {
    drop(old);
}

fn shared_index(index_path: &Path) -> Result<Arc<BlockIndex>, String> {
    let cache = OPEN_INDEXES.get_or_init(|| Mutex::new(HashMap::new()));
    let mut open = cache.lock().unwrap_or_else(|e| e.into_inner());

    if let Some(existing) = open.get(index_path) {
        if index_path.is_dir() {
            return Ok(Arc::clone(existing));
        }
        // The folder was removed or replaced under us: the handle is useless. It is let go
        // (see `retire`), and the folder is opened again below.
        if let Some(old) = open.remove(index_path) {
            retire(old);
        }
    }

    // An index that the pure-Rust engine of earlier builds made cannot be read by this build.
    // It is derived data (the block files hold every block), so the folder is moved aside, nothing
    // is deleted, and a new index is made. `load_chain` then rebuilds it from the block files.
    match crate::storage::kv::set_aside(index_path) {
        Ok(Some(old)) => eprintln!(
            "[node] the block index was made by another storage engine; it was moved to {} and a new \
             one is made from the block files",
            old.display()
        ),
        Ok(None) => {}
        Err(e) => return Err(e),
    }

    // The index is a database that only one opener can hold at a time. Another process may hold
    // it for a moment; wait for it instead of
    // failing, because callers such as `save_block_only` treat a failure here as "the block
    // could not be persisted". Real errors are returned immediately.
    let mut attempts = 0u32;
    let index = loop {
        match BlockIndex::open(index_path) {
            Ok(i) => break i,
            Err(e) if is_lock_error(&e) && attempts < 200 => {
                attempts += 1;
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => return Err(e),
        }
    };
    let index = Arc::new(index);
    open.insert(index_path.to_path_buf(), Arc::clone(&index));
    Ok(index)
}

impl BlockStore {
    pub fn open(blocks_dir: &Path) -> Result<Self, String> {
        std::fs::create_dir_all(blocks_dir).map_err(|e| e.to_string())?;
        let index = shared_index(&blocks_dir.join("index"))?;
        Ok(BlockStore {
            blocks_dir: blocks_dir.to_path_buf(),
            index,
        })
    }

    pub fn open_default() -> Result<Self, String> {
        Self::open(&crate::datadir::blocks_dir())
    }

    pub fn index(&self) -> &BlockIndex {
        &self.index
    }

    /// The folder that holds the block files (`blk*.dat`) and the index.
    pub fn directory(&self) -> &Path {
        &self.blocks_dir
    }

    /// Write a block to disk in append-only format.
    ///
    /// The block is written to the current file. If the file would exceed
    /// `MAX_BLOCKFILE_SIZE`, a new file is started. The block index is
    /// updated with the file number, offset, height, previous hash,
    /// chainwork, and status.
    ///
    /// The status is passed in by the caller because the store does not
    /// know whether the block belongs to the active chain or to a side
    /// branch. The active chain selection lives in the sync layer.
    pub fn write_block(&self, block: &Block, status: BlockStatus) -> Result<(), String> {
        self.write_block_with_limit(block, status, MAX_BLOCKFILE_SIZE)
    }

    /// Same as `write_block`, with an explicit file size limit. The limit is a
    /// STORAGE limit only (when to start the next `blk*.dat` file); it has
    /// nothing to do with the consensus block size. Production code passes
    /// `MAX_BLOCKFILE_SIZE`; the parameter exists so that the rollover can be
    /// tested with small files.
    pub fn write_block_with_limit(
        &self,
        block: &Block,
        status: BlockStatus,
        max_file_size: u64,
    ) -> Result<(), String> {
        // A failed read is an error, not "not stored": writing the block again would add a second
        // record and overwrite the status the index already holds for it.
        if self.index.get(&block.hash)?.is_some() {
            return Ok(());
        }

        let magic = spec::current_network().magic();
        let encoded = bincode::serialize(block).map_err(|e| e.to_string())?;
        // With a sealed data directory the record holds the sealed block (`crate::seal`); the
        // size field and the roll-over of the files count the sealed bytes.
        let encoded = crate::seal::seal_chain(BLOCK_AAD, encoded)?;
        let size = u32::try_from(encoded.len())
            .map_err(|_| format!("block {} is too large to store", block.hash))?;

        let (file_number, offset) = self.append_to_file(&magic, size, &encoded, max_file_size)?;

        self.index
            .insert(
                &block.hash,
                file_number,
                offset,
                block.index,
                &block.previous_hash,
                block.chainwork,
                status,
            )
            .map_err(|e| format!("failed to update block index: {}", e))?;

        Ok(())
    }

    /// Update the status of an already stored block.
    pub fn set_status(&self, hash: &str, status: BlockStatus) -> Result<(), String> {
        self.index.update_status(hash, status)
    }

    /// Return the block index entry for the given hash, if present.
    pub fn get_entry(&self, hash: &str) -> Result<Option<BlockIndexEntry>, String> {
        self.index.get(hash)
    }

    /// Return every entry in the index.
    pub fn all_entries(&self) -> Result<Vec<BlockIndexEntry>, String> {
        self.index.all_entries()
    }

    /// Return every entry whose status is `Active`.
    pub fn all_active(&self) -> Result<Vec<BlockIndexEntry>, String> {
        self.index.all_active()
    }

    /// Return every entry whose status is `ValidFork`.
    pub fn all_valid_forks(&self) -> Result<Vec<BlockIndexEntry>, String> {
        self.index.all_valid_forks()
    }

    fn append_to_file(
        &self,
        magic: &[u8; 4],
        size: u32,
        payload: &[u8],
        max_file_size: u64,
    ) -> Result<(u32, u64), String> {
        let mut file_number = self.current_file_number()?;
        let mut path = self.block_file_path(file_number);

        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .read(true)
            .open(&path)
            .map_err(|e| format!("failed to open {}: {}", path.display(), e))?;

        let current_size = file.metadata().map_err(|e| e.to_string())?.len();

        // Start the next file BEFORE the record would push this one past the
        // limit (current size + the whole record: 4 magic + 4 size + payload).
        // The sum is checked: an overflow counts as "does not fit". A record
        // that is larger than the limit on its own is still written, alone,
        // into an empty file (a block must never be refused for a storage
        // reason); the next record then rolls over.
        let record_len = (payload.len() as u64).saturating_add(8);
        let fits = match current_size.checked_add(record_len) {
            Some(total) => total <= max_file_size,
            None => false,
        };
        if current_size > 0 && !fits {
            file_number = file_number
                .checked_add(1)
                .ok_or_else(|| "block file number overflow".to_string())?;
            path = self.block_file_path(file_number);
            file = OpenOptions::new()
                .create(true)
                .append(true)
                .read(true)
                .open(&path)
                .map_err(|e| format!("failed to open {}: {}", path.display(), e))?;
        }

        let offset = file.metadata().map_err(|e| e.to_string())?.len();

        // Write magic + size + payload as ONE record, so that a crash cannot
        // leave a header without its body in the middle of the file.
        let mut record = Vec::with_capacity(8 + payload.len());
        record.extend_from_slice(magic);
        record.extend_from_slice(&size.to_le_bytes());
        record.extend_from_slice(payload);
        if let Err(e) = file.write_all(&record).and_then(|_| file.flush()) {
            // A record that was cut off (for example the disk is full) must not stay in the file:
            // the next block would be appended behind it, and the repair of the index stops reading
            // a file at its first damaged record, so every later block would be lost to it. The
            // cut is best effort; the write error is what is reported.
            let _ = file.set_len(offset);
            return Err(e.to_string());
        }

        // The block data must be on disk BEFORE the index points to it,
        // otherwise a power loss could leave an index entry that refers to
        // data that never reached the disk.
        file.sync_data().map_err(|e| e.to_string())?;
        if offset == 0 {
            // A new block file was created: make its directory entry durable.
            crate::datadir::sync_dir(&self.blocks_dir);
        }

        Ok((file_number, offset))
    }

    fn current_file_number(&self) -> Result<u32, String> {
        let mut max = 0u32;
        let entries = std::fs::read_dir(&self.blocks_dir).map_err(|e| e.to_string())?;
        for entry in entries {
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry.file_name().to_string_lossy().to_string();
            if let Some(num_str) = name
                .strip_prefix("blk")
                .and_then(|s| s.strip_suffix(".dat"))
            {
                if let Ok(n) = num_str.parse::<u32>() {
                    max = max.max(n);
                }
            }
        }
        Ok(max)
    }

    fn block_file_path(&self, file_number: u32) -> PathBuf {
        self.blocks_dir.join(format!("blk{:05}.dat", file_number))
    }

    /// Read a block from disk using the index.
    pub fn read_block(&self, hash: &str) -> Result<Option<Block>, String> {
        let entry = match self.index.get(hash)? {
            Some(e) => e,
            None => return Ok(None),
        };

        let path = self.block_file_path(entry.file_number);
        let mut file =
            File::open(&path).map_err(|e| format!("failed to open {}: {}", path.display(), e))?;

        let file_len = file.metadata().map_err(|e| e.to_string())?.len();

        file.seek(SeekFrom::Start(entry.offset))
            .map_err(|e| e.to_string())?;

        let mut magic = [0u8; 4];
        file.read_exact(&mut magic).map_err(|e| e.to_string())?;
        // The record must carry the magic of the ACTIVE network. A record from
        // another network (a data directory mixed up between networks) or a
        // damaged header is refused before anything else is read from it.
        let expected_magic = spec::current_network().magic();
        if magic != expected_magic {
            return Err(format!(
                "block {} is corrupt: record at blk{:05}.dat:{} has network magic {} but this network uses {}",
                hash,
                entry.file_number,
                entry.offset,
                hex::encode(magic),
                hex::encode(expected_magic)
            ));
        }

        let mut size_buf = [0u8; 4];
        file.read_exact(&mut size_buf).map_err(|e| e.to_string())?;
        let size = u32::from_le_bytes(size_buf) as usize;

        // A corrupt size field must neither trigger a huge allocation nor a
        // read past the end of the file.
        let available = file_len.saturating_sub(entry.offset.saturating_add(8));
        if size as u64 > available {
            return Err(format!(
                "block {} is corrupt: record at blk{:05}.dat:{} claims {} bytes but only {} are available",
                hash, entry.file_number, entry.offset, size, available
            ));
        }

        let mut payload = vec![0u8; size];
        file.read_exact(&mut payload).map_err(|e| e.to_string())?;
        let payload = crate::seal::unseal_chain(BLOCK_AAD, payload).map_err(|e| {
            format!(
                "block {} cannot be read: record at blk{:05}.dat:{}: {}",
                hash, entry.file_number, entry.offset, e
            )
        })?;

        let block: Block = Block::from_bincode(&payload)?;

        // The record must hold exactly the block the index says it holds.
        if block.hash != hash {
            return Err(format!(
                "block store is corrupt: record at blk{:05}.dat:{} holds block {} but the index expects {}",
                entry.file_number, entry.offset, block.hash, hash
            ));
        }
        Ok(Some(block))
    }

    /// Iterate over every block on the active chain, in height order.
    ///
    /// Side branches are skipped. The order is determined by the `index`
    /// field of each block, not by the order of the index iteration.
    pub fn all_blocks(&self) -> Result<Vec<Block>, String> {
        let entries = self.all_active()?;
        let mut sorted: Vec<BlockIndexEntry> = entries;
        sorted.sort_by_key(|e| e.height);

        let mut blocks = Vec::with_capacity(sorted.len());
        for entry in sorted {
            if let Some(block) = self.read_block(&entry.hash)? {
                blocks.push(block);
            }
        }
        Ok(blocks)
    }

    /// Iterate over every block in the index, on the active chain or on
    /// a side branch, in no particular order.
    pub fn all_blocks_all_branches(&self) -> Result<Vec<(BlockIndexEntry, Block)>, String> {
        let entries = self.all_entries()?;
        let mut out = Vec::with_capacity(entries.len());
        for entry in entries {
            if let Some(block) = self.read_block(&entry.hash)? {
                out.push((entry, block));
            }
        }
        Ok(out)
    }
}
