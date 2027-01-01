// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Sealing of the data directory.
//!
//! What the node keeps in its data directory (the block files and the block index, the state
//! database, the undo files, the reorg journal, the state snapshot, the mempool, the ban list and
//! the anchors) is written as AES-256-GCM ciphertext, so that opening a file shows nothing but
//! noise. The key is a random 32 byte key in `data.key`, made at the first start. It is NOT
//! protected by a passphrase: the node has to start without anyone typing one, so the key sits
//! next to the data. This hides the data from a casual look and from tools that scan files; it is
//! not a defence against someone who copies the whole folder, `data.key` included. The wallet is
//! different: it is sealed with the passphrase of its owner (`wallet/src/file.rs`).
//!
//! Two modes, kept in `data.key`:
//!
//! - **files**: every small file of the data directory is written sealed. A sealed file starts
//!   with a marker, so a plain file of an earlier release is still read (and sealed at its next
//!   write). This is always on once the key exists.
//! - **chain**: the block files and the databases (values only; keys stay readable because the
//!   databases order and scan them). All records of a store are sealed or none is, so this is
//!   switched on only for a data directory that holds no chain data when the node starts. A
//!   directory with chain data of an earlier release stays plain until its chain data is removed
//!   and synced again (the `data.key` of that directory then switches to sealing by itself).
//!
//! Do not delete `data.key` while the folder holds sealed data: nothing can open it without the
//! key, and the chain has to be synced again.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use xepay_crypto::encryption::{aes_decrypt_aad, aes_encrypt_aad};

/// File name of the key, in the root of the data directory.
pub const KEY_FILE: &str = "data.key";

/// First bytes of a sealed file. Neither JSON nor the bincode of the undo data starts with them.
const FILE_MAGIC: &[u8; 8] = b"XEPAYSL\x01";
const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;
/// Bytes that sealing adds to a value or a block record: nonce and tag.
pub const OVERHEAD: usize = NONCE_LEN + TAG_LEN;

#[derive(Clone, Copy)]
struct State {
    key: [u8; 32],
    chain: bool,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

thread_local! {
    /// A setting that holds for the calling thread only and wins over `STATE`. The node never
    /// sets it. Tests use it, so that a test that seals does not change what the tests that run at
    /// the same time in other threads read and write.
    static THREAD_STATE: std::cell::Cell<Option<Option<State>>> = const { std::cell::Cell::new(None) };
}

fn state() -> Option<State> {
    if let Some(local) = THREAD_STATE.with(|c| c.get()) {
        return local;
    }
    *STATE.lock().unwrap_or_else(|p| p.into_inner())
}

/// True when the small files of the data directory are written sealed.
pub fn files_sealed() -> bool {
    state().is_some()
}

/// True when the block files and the databases are written sealed.
pub fn chain_sealed() -> bool {
    state().map(|s| s.chain).unwrap_or(false)
}

fn set(key: [u8; 32], chain: bool) {
    *STATE.lock().unwrap_or_else(|p| p.into_inner()) = Some(State { key, chain });
}

/// For tests: seal with `key` in the calling thread only (see `THREAD_STATE`).
pub fn set_for_this_thread(key: [u8; 32], chain: bool) {
    THREAD_STATE.with(|c| c.set(Some(Some(State { key, chain }))));
}

/// For tests: seal nothing in the calling thread, whatever the node set.
pub fn off_for_this_thread() {
    THREAD_STATE.with(|c| c.set(Some(None)));
}

/// For tests: follow the setting of the node again in the calling thread.
pub fn reset_this_thread() {
    THREAD_STATE.with(|c| c.set(None));
}

/// Where the key of `datadir` is.
pub fn key_path(datadir: &Path) -> PathBuf {
    datadir.join(KEY_FILE)
}

/// True when `dir` holds at least one entry.
fn has_entries(dir: &Path) -> bool {
    match std::fs::read_dir(dir) {
        Ok(mut entries) => entries.next().is_some(),
        Err(_) => false,
    }
}

/// True when `datadir` holds chain data: block files, a block index, a state database, undo
/// files or chain state. Empty folders do not count (the node creates them).
pub fn has_chain_data(datadir: &Path) -> bool {
    ["blocks", "state_db", "undo", "chainstate"]
        .iter()
        .any(|name| has_entries(&datadir.join(name)))
}

fn parse_key_file(text: &str) -> Result<([u8; 32], bool), String> {
    let mut lines = text.lines();
    let first = lines.next().unwrap_or("").trim();
    let bytes = hex::decode(first).map_err(|_| "data.key does not hold a key".to_string())?;
    let key: [u8; 32] = bytes
        .try_into()
        .map_err(|_| "data.key does not hold a 32 byte key".to_string())?;
    let chain = lines.any(|l| l.trim() == "chain=1");
    Ok((key, chain))
}

fn key_file_text(key: &[u8; 32], chain: bool) -> String {
    format!("{}\nchain={}\n", hex::encode(key), u8::from(chain))
}

/// What `init` decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Status {
    /// The key was made now.
    pub new_key: bool,
    /// The block files and the databases are sealed.
    pub chain_sealed: bool,
    /// The folder holds chain data of an earlier release and stays plain.
    pub plain_chain_data: bool,
}

/// Read or make the key of `datadir` and decide what is sealed, without switching anything on.
/// A key file that cannot be read or understood is an error: the node must not start and write
/// plain data next to sealed data.
pub fn decide(datadir: &Path) -> Result<([u8; 32], bool, Status), String> {
    let path = key_path(datadir);
    let existing = has_chain_data(datadir);
    let (key, chain, new_key) = match std::fs::read_to_string(&path) {
        Ok(text) => {
            let (key, flag) = parse_key_file(&text)?;
            if !flag && !existing {
                // The chain data was removed (a new sync): from now on it is sealed.
                crate::datadir::write_atomic(&path, key_file_text(&key, true).as_bytes(), true)
                    .map_err(|e| format!("cannot write {}: {}", path.display(), e))?;
                (key, true, false)
            } else {
                (key, flag, false)
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let bytes = hex::decode(crate::utils::random_hex(32)).map_err(|e| e.to_string())?;
            let key: [u8; 32] = bytes
                .try_into()
                .map_err(|_| "the random key has the wrong length".to_string())?;
            let chain = !existing;
            std::fs::create_dir_all(datadir)
                .map_err(|e| format!("cannot create {}: {}", datadir.display(), e))?;
            crate::datadir::write_atomic(&path, key_file_text(&key, chain).as_bytes(), true)
                .map_err(|e| format!("cannot write {}: {}", path.display(), e))?;
            (key, chain, true)
        }
        Err(e) => return Err(format!("cannot read {}: {}", path.display(), e)),
    };
    Ok((
        key,
        chain,
        Status {
            new_key,
            chain_sealed: chain,
            plain_chain_data: !chain && existing,
        },
    ))
}

/// `decide`, and switch sealing on for this process. Call it once at start, BEFORE any store is
/// opened.
pub fn init(datadir: &Path) -> Result<Status, String> {
    let (key, chain, status) = decide(datadir)?;
    set(key, chain);
    Ok(status)
}

/// Seal `plain` with `key`: nonce, then ciphertext and tag. `aad` is bound to the ciphertext.
fn seal_with(key: &[u8; 32], aad: &[u8], plain: &[u8]) -> Result<Vec<u8>, String> {
    let nonce = hex::decode(crate::utils::random_hex(NONCE_LEN)).map_err(|e| e.to_string())?;
    let ciphertext = aes_encrypt_aad(key, &nonce, plain, aad)?;
    let mut out = Vec::with_capacity(NONCE_LEN + ciphertext.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

fn unseal_with(key: &[u8; 32], aad: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    if data.len() < OVERHEAD {
        return Err("sealed data is cut off".to_string());
    }
    aes_decrypt_aad(key, &data[..NONCE_LEN], &data[NONCE_LEN..], aad).map_err(|_| {
        "sealed data does not open: wrong or missing data.key, or the data is damaged".to_string()
    })
}

/// Seal a record of the block files or a value of a database when chain sealing is on; else the
/// data is returned as it is. `aad` names the place of the record.
pub fn seal_chain(aad: &[u8], plain: Vec<u8>) -> Result<Vec<u8>, String> {
    match state() {
        Some(s) if s.chain => seal_with(&s.key, aad, &plain),
        _ => Ok(plain),
    }
}

/// The reverse of `seal_chain`.
pub fn unseal_chain(aad: &[u8], data: Vec<u8>) -> Result<Vec<u8>, String> {
    match state() {
        Some(s) if s.chain => unseal_with(&s.key, aad, &data),
        _ => Ok(data),
    }
}

/// The bytes to write for the file `name`: sealed with the marker when the key exists, else as
/// they are.
pub fn seal_file(name: &str, plain: Vec<u8>) -> Result<Vec<u8>, String> {
    match state() {
        Some(s) => {
            let aad = format!("file:{}", name);
            let sealed = seal_with(&s.key, aad.as_bytes(), &plain)?;
            let mut out = Vec::with_capacity(FILE_MAGIC.len() + sealed.len());
            out.extend_from_slice(FILE_MAGIC);
            out.extend_from_slice(&sealed);
            Ok(out)
        }
        None => Ok(plain),
    }
}

/// The content of the file `name` that holds `data`: a sealed file is opened, a plain file (an
/// earlier release, or sealing off) is returned as it is.
pub fn open_file(name: &str, data: Vec<u8>) -> Result<Vec<u8>, String> {
    if !data.starts_with(FILE_MAGIC) {
        return Ok(data);
    }
    match state() {
        Some(s) => {
            let aad = format!("file:{}", name);
            unseal_with(&s.key, aad.as_bytes(), &data[FILE_MAGIC.len()..])
        }
        None => Err(format!(
            "{} is sealed and {} is missing or was not loaded",
            name, KEY_FILE
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_file_round_trip() {
        let key = [7u8; 32];
        let (back, chain) = parse_key_file(&key_file_text(&key, true)).unwrap();
        assert_eq!(back, key);
        assert!(chain);
        let (_, chain) = parse_key_file(&key_file_text(&key, false)).unwrap();
        assert!(!chain);
        assert!(parse_key_file("zz").is_err());
        assert!(parse_key_file(&"ab".repeat(16)).is_err());
    }

    #[test]
    fn the_overhead_is_the_nonce_and_the_tag() {
        let key = [1u8; 32];
        let sealed = seal_with(&key, b"x", b"hello").unwrap();
        assert_eq!(sealed.len(), 5 + OVERHEAD);
        assert_eq!(unseal_with(&key, b"x", &sealed).unwrap(), b"hello");
    }
}
