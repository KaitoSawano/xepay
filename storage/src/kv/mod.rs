// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! The key-value store under the state database and the block index.
//!
//! The node needs very little from its store: get, put, delete, an atomic batch with an optional
//! fsync, a flush, "every entry", and a scan of the keys under a prefix. This module is that small surface. The engine under it is a
//! Rust crate chosen when the node is built, and there is one of two:
//!
//! - `fjall` (the default): an LSM-tree, built for fast writes, which is what a syncing node does
//!   (`fjall_engine.rs`);
//! - `redb`: a copy-on-write B-tree with checksums, fast reads, one file (`redb_engine.rs`).
//!
//! `cargo build --release` builds the first one; `cargo build --release --no-default-features
//! --features redb` the second. See `docs/STORAGE_ENGINES.md`.
//!
//! The contract, held by `tests/src/integration/kv_test.rs` for whichever engine is built:
//!
//! - a read that fails is an `Err`, never a `None` ("not found");
//! - a value is never empty, so a write of one is refused;
//! - a write with `sync`, and `flush`, return only when the data is on disk: the engine syncs its
//!   log, and then this module syncs the directory itself;
//! - one opener at a time: a directory is locked with a file next to it (`index.lock`), by this
//!   module, whatever the engine;
//! - a database directory records the engine that created it, in a file NEXT TO the directory
//!   (`index` has `index.engine`), and a build of another engine refuses to open it (see
//!   `docs/STORAGE_ENGINES.md`). Data folders from before (made by RocksDB or by the pure-Rust
//!   engine of the earliest builds) are recognised as such; `set_aside` moves one out of the way so
//!   that the node can rebuild it from the block files.

use std::path::{Path, PathBuf};

#[cfg(feature = "fjall")]
mod fjall_engine;
#[cfg(all(feature = "redb", not(feature = "fjall")))]
mod redb_engine;

#[cfg(feature = "fjall")]
use fjall_engine::Engine;
#[cfg(all(feature = "redb", not(feature = "fjall")))]
use redb_engine::Engine;

/// A list of (key, value) pairs, as returned by `entries` and `scan`.
pub type KvEntries = Vec<(Vec<u8>, Vec<u8>)>;

#[cfg(not(any(feature = "fjall", feature = "redb")))]
compile_error!("enable one storage engine: the feature `fjall` (the default) or `redb`");

/// Which engine this build uses. With both features on, `fjall` is the one.
#[cfg(feature = "fjall")]
pub const ENGINE: &str = "fjall";
/// Which engine this build uses.
#[cfg(all(feature = "redb", not(feature = "fjall")))]
pub const ENGINE: &str = "redb";

/// The engine of the earliest builds (the pure-Rust LevelDB): a directory that holds a LevelDB
/// (a `CURRENT` file) and has no marker was made by it.
pub const LEGACY_ENGINE: &str = "rusty-leveldb";

/// The name that the first builds that had a marker gave to a file INSIDE the database
/// directory. The pure-Rust engine failed with `While parsing "XEPAY_ENGINE": unknown file type`
/// when it found it, so it is moved out of the directory the next time the directory is opened.
pub const LEGACY_ENGINE_MARKER: &str = "XEPAY_ENGINE";

/// The suffix of the file next to a database directory that names the engine that created it.
pub const ENGINE_MARKER_SUFFIX: &str = ".engine";

/// Set to `1` to let this build open (and re-stamp) a directory that another engine created.
/// Back the directory up first.
pub const SWITCH_ENV: &str = "XEPAY_ALLOW_ENGINE_SWITCH";

/// Prefix of the error that `KvDb::open` returns for a directory of another engine.
pub const ENGINE_MISMATCH: &str = "engine mismatch";

/// One write of a batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchOp {
    Put(Vec<u8>, Vec<u8>),
    Delete(Vec<u8>),
}

/// Writes that are applied together or not at all.
#[derive(Debug, Default, Clone)]
pub struct KvBatch {
    ops: Vec<BatchOp>,
}

impl KvBatch {
    pub fn new() -> Self {
        KvBatch { ops: Vec::new() }
    }

    pub fn put(&mut self, key: &[u8], value: &[u8]) {
        self.ops.push(BatchOp::Put(key.to_vec(), value.to_vec()));
    }

    pub fn delete(&mut self, key: &[u8]) {
        self.ops.push(BatchOp::Delete(key.to_vec()));
    }

    pub fn len(&self) -> usize {
        self.ops.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    pub fn ops(&self) -> &[BatchOp] {
        &self.ops
    }

    /// The first write that the store refuses, if any (an empty value).
    fn refusal(&self) -> Option<String> {
        self.ops.iter().find_map(|op| match op {
            BatchOp::Put(key, value) if value.is_empty() => Some(format!(
                "an empty value is not supported (key of {} bytes)",
                key.len()
            )),
            _ => None,
        })
    }
}

/// An open store. Not `Sync`: callers wrap it in a `Mutex`.
pub struct KvDb {
    // Declared first, so that it is dropped (and has stopped its threads) before the lock goes.
    engine: Engine,
    path: PathBuf,
    _lock: std::fs::File,
}

/// True when `dir` is a directory with something in it: a database made by some engine.
fn holds_a_database(dir: &Path) -> bool {
    match std::fs::read_dir(dir) {
        Ok(mut entries) => entries.next().is_some(),
        Err(_) => false,
    }
}

/// The lock file of the database directory `dir`: next to it, `index.lock` for `index`.
pub fn lock_path(dir: &Path) -> PathBuf {
    let name = dir
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "db".to_string());
    dir.with_file_name(format!("{}.lock", name))
}

/// Take the exclusive lock of `dir`, for as long as the returned file lives. It fails when another
/// opener holds it, another process or this one. The text is the one that `is_lock_error` knows.
fn lock_dir(dir: &Path) -> Result<std::fs::File, String> {
    let path = lock_path(dir);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {}", parent.display(), e))?;
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|e| format!("IO error: cannot open {}: {}", path.display(), e))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(format!(
            "IO error: lock {}: Resource temporarily unavailable (the database is open elsewhere)",
            path.display()
        )),
        Err(std::fs::TryLockError::Error(e)) => {
            Err(format!("IO error: cannot lock {}: {}", path.display(), e))
        }
    }
}

/// Where the engine marker of the database directory `dir` is: a file next to it, named like the
/// directory with `.engine` added (`blocks/index` has `blocks/index.engine`).
pub fn marker_path(dir: &Path) -> PathBuf {
    let name = dir
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "db".to_string());
    dir.with_file_name(format!("{}{}", name, ENGINE_MARKER_SUFFIX))
}

/// An earlier build wrote the marker inside the database directory, where the pure-Rust engine
/// could not stand it. Move it out: its content becomes the marker next to the directory (unless that one
/// already exists), and the file in the directory is removed.
fn migrate_legacy_marker(dir: &Path) -> Result<(), String> {
    let old = dir.join(LEGACY_ENGINE_MARKER);
    let text = match std::fs::read_to_string(&old) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("cannot read {}: {}", old.display(), e)),
    };
    let new = marker_path(dir);
    if !new.exists() {
        std::fs::write(&new, text.trim().to_string() + "\n")
            .map_err(|e| format!("cannot write {}: {}", new.display(), e))?;
    }
    std::fs::remove_file(&old).map_err(|e| format!("cannot remove {}: {}", old.display(), e))
}

/// The engine that made the database in `dir`: `None` when `dir` holds no database.
fn engine_of(dir: &Path) -> Result<Option<String>, String> {
    migrate_legacy_marker(dir)?;
    if !holds_a_database(dir) {
        return Ok(None);
    }
    let marker = marker_path(dir);
    match std::fs::read_to_string(&marker) {
        Ok(text) => Ok(Some(text.trim().to_string())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // No marker: a LevelDB of the earliest builds has a CURRENT file; anything else is not
            // known.
            Ok(Some(
                if dir.join("CURRENT").is_file() {
                    LEGACY_ENGINE
                } else {
                    "unknown-engine"
                }
                .to_string(),
            ))
        }
        Err(e) => Err(format!("cannot read {}: {}", marker.display(), e)),
    }
}

/// Move the database in `dir` out of the way when ANOTHER engine made it, so that a new one can
/// be created there. The folder is renamed to `<dir>.<engine>` (with a number added when that name
/// is taken) and its marker is removed; nothing is deleted. Returns the new name, or `None` when
/// `dir` holds no database, or one of this engine.
pub fn set_aside(dir: &Path) -> Result<Option<PathBuf>, String> {
    let found = match engine_of(dir)? {
        Some(found) if found != ENGINE => found,
        _ => return Ok(None),
    };
    let name = dir
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "db".to_string());
    let mut target = dir.with_file_name(format!("{}.{}", name, found));
    let mut n = 1u32;
    while target.exists() {
        n += 1;
        target = dir.with_file_name(format!("{}.{}.{}", name, found, n));
    }
    std::fs::rename(dir, &target).map_err(|e| {
        format!(
            "cannot move {} to {}: {}",
            dir.display(),
            target.display(),
            e
        )
    })?;
    match std::fs::remove_file(marker_path(dir)) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(format!(
                "cannot remove the marker of {}: {}",
                dir.display(),
                e
            ))
        }
    }
    Ok(Some(target))
}

/// Check the engine marker of `dir` before the engine touches it. A directory without a marker
/// that holds a database was made before markers existed. A marker of a directory that holds no
/// database (it was wiped) says nothing: the database there is new.
fn check_marker(dir: &Path) -> Result<(), String> {
    let found = match engine_of(dir)? {
        Some(found) => found,
        None => return Ok(()), // a new database
    };
    if found == ENGINE {
        return Ok(());
    }
    if std::env::var(SWITCH_ENV).map(|v| v == "1").unwrap_or(false) {
        return Ok(());
    }
    Err(format!(
        "{}: {} was written by {} and this build uses {}. The node moves such a folder aside and \
         rebuilds it from the block files; to open it anyway, back it up and set {}=1 \
         (see docs/STORAGE_ENGINES.md)",
        ENGINE_MISMATCH,
        dir.display(),
        found,
        ENGINE,
        SWITCH_ENV
    ))
}

/// What a value is bound to when the databases are sealed (`crate::seal`): the name of the
/// database and the key, so that a value cannot be moved to another key or another database.
fn value_aad(db: &Path, key: &[u8]) -> Vec<u8> {
    let mut aad = b"kv|".to_vec();
    if let Some(name) = db.file_name() {
        aad.extend_from_slice(name.to_string_lossy().as_bytes());
    }
    aad.push(b'|');
    aad.extend_from_slice(key);
    aad
}

impl KvDb {
    /// The batch with every value sealed (only when chain sealing is on).
    fn sealed_batch(&self, batch: KvBatch) -> Result<KvBatch, String> {
        if !crate::seal::chain_sealed() {
            return Ok(batch);
        }
        let mut out = KvBatch::new();
        for op in batch.ops {
            match op {
                BatchOp::Put(key, value) => {
                    let sealed = crate::seal::seal_chain(&value_aad(&self.path, &key), value)?;
                    out.ops.push(BatchOp::Put(key, sealed));
                }
                BatchOp::Delete(key) => out.ops.push(BatchOp::Delete(key)),
            }
        }
        Ok(out)
    }

    /// Open the value of `key` that the engine returned.
    fn open_value(&self, key: &[u8], value: Vec<u8>) -> Result<Vec<u8>, String> {
        crate::seal::unseal_chain(&value_aad(&self.path, key), value)
    }

    /// Open the store in `path`, creating it when it does not exist.
    pub fn open(path: &Path) -> Result<Self, String> {
        check_marker(path)?;
        let lock = lock_dir(path)?;
        let marker = marker_path(path);
        let stamped = |marker: &Path| {
            std::fs::read_to_string(marker)
                .map(|t| t.trim() == ENGINE)
                .unwrap_or(false)
        };
        // A new database is stamped BEFORE the engine creates its files, so that a crash in
        // between cannot leave a database that no marker names.
        let new_database = !holds_a_database(path);
        if new_database && !stamped(&marker) {
            if let Some(parent) = marker.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("cannot create {}: {}", parent.display(), e))?;
            }
            std::fs::write(&marker, format!("{}\n", ENGINE))
                .map_err(|e| format!("cannot write {}: {}", marker.display(), e))?;
        }
        let engine = Engine::open(path)?;
        let db = KvDb {
            engine,
            path: path.to_path_buf(),
            _lock: lock,
        };
        // A directory that was opened with the switch (SWITCH_ENV) is stamped after it opened.
        if !stamped(&marker) {
            std::fs::write(&marker, format!("{}\n", ENGINE))
                .map_err(|e| format!("cannot write {}: {}", marker.display(), e))?;
        }
        Ok(db)
    }

    /// The value of `key`, `None` when it is absent. A read that fails is an `Err`.
    pub fn get(&mut self, key: &[u8]) -> Result<Option<Vec<u8>>, String> {
        match self.engine.get(key)? {
            Some(value) => Ok(Some(self.open_value(key, value)?)),
            None => Ok(None),
        }
    }

    /// Write one value. Durable after the next `flush` (or any synced `write`).
    pub fn put(&mut self, key: &[u8], value: &[u8]) -> Result<(), String> {
        let mut batch = KvBatch::new();
        batch.put(key, value);
        self.write(batch, false)
    }

    /// Remove one key (no error when it is absent).
    pub fn delete(&mut self, key: &[u8]) -> Result<(), String> {
        let mut batch = KvBatch::new();
        batch.delete(key);
        self.write(batch, false)
    }

    /// Apply the batch atomically. With `sync` the data is on disk when this returns.
    pub fn write(&mut self, batch: KvBatch, sync: bool) -> Result<(), String> {
        if let Some(why) = batch.refusal() {
            return Err(why);
        }
        let batch = self.sealed_batch(batch)?;
        self.engine.write(&batch, sync)?;
        if sync {
            self.sync_files()?;
        }
        Ok(())
    }

    /// Make every earlier write durable.
    pub fn flush(&mut self) -> Result<(), String> {
        self.engine.flush()?;
        self.sync_files()
    }

    /// Every entry, in key order.
    pub fn entries(&mut self) -> Result<KvEntries, String> {
        let entries = self.engine.entries()?;
        let mut out = Vec::with_capacity(entries.len());
        for (key, value) in entries {
            let value = self.open_value(&key, value)?;
            out.push((key, value));
        }
        Ok(out)
    }

    /// Up to `limit` entries whose key starts with `prefix`, in key order, beginning at the first
    /// key that is `>= start` (use `start = prefix` for the first page, and the last key of a
    /// page plus a zero byte for the next one). It reads only what it returns.
    pub fn scan(
        &mut self,
        prefix: &[u8],
        start: &[u8],
        limit: usize,
    ) -> Result<KvEntries, String> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        // A start below the prefix would return keys that do not belong to it.
        let start = if start < prefix { prefix } else { start };
        let found = self.engine.scan(prefix, start, limit)?;
        let mut out = Vec::with_capacity(found.len());
        for (key, value) in found {
            let value = self.open_value(&key, value)?;
            out.push((key, value));
        }
        Ok(out)
    }

    /// Every key, in key order.
    pub fn keys(&mut self) -> Result<Vec<Vec<u8>>, String> {
        Ok(self.engine.entries()?.into_iter().map(|(k, _)| k).collect())
    }

    /// Sync the directory itself, so that a file the engine created since the last sync cannot
    /// vanish in a power loss. The engines sync their own files.
    fn sync_files(&self) -> Result<(), String> {
        #[cfg(unix)]
        {
            std::fs::File::open(&self.path)
                .and_then(|d| d.sync_all())
                .map_err(|e| format!("cannot sync {}: {}", self.path.display(), e))?;
        }
        Ok(())
    }
}
