// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Regression tests for the block file store and the configuration file.
//!
//! `MAX_BLOCKFILE_SIZE` is a STORAGE limit (when the next `blk*.dat` file is
//! started). None of these tests touches the consensus block size.

use xepay::block::Block;
use xepay::config::Config;
use xepay::storage::block_index::BlockStatus;
use xepay::storage::block_store::{BlockStore, MAX_BLOCKFILE_SIZE};

/// A distinct block for the store: the store keys blocks by `hash` and only
/// checks that the record holds the hash the index expects, so a different
/// 64-digit hash on a copy of the genesis gives a block of the same size.
fn numbered_block(i: u64) -> Block {
    let mut b = Block::genesis();
    b.hash = format!("{:064x}", i + 1);
    b
}

fn record_len(b: &Block) -> u64 {
    bincode::serialize(b).unwrap().len() as u64 + 8
}

#[test]
fn a_record_with_the_wrong_network_magic_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let store = BlockStore::open(dir.path()).unwrap();
    let b = numbered_block(0);
    store.write_block(&b, BlockStatus::Active).unwrap();
    assert_eq!(store.read_block(&b.hash).unwrap().unwrap().hash, b.hash);

    // Damage the 4 magic bytes at the start of the record.
    let path = dir.path().join("blk00000.dat");
    let mut bytes = std::fs::read(&path).unwrap();
    bytes[..4].copy_from_slice(&[0xff, 0xff, 0xff, 0xff]);
    std::fs::write(&path, &bytes).unwrap();

    let err = store.read_block(&b.hash).unwrap_err();
    assert!(err.contains("magic"), "unexpected error: {}", err);
}

#[test]
fn the_next_file_is_started_before_a_record_would_pass_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    let store = BlockStore::open(dir.path()).unwrap();
    let r = record_len(&numbered_block(0));
    let limit = 2 * r; // exactly two records fit in one file

    for i in 0..5 {
        store
            .write_block_with_limit(&numbered_block(i), BlockStatus::Active, limit)
            .unwrap();
    }
    // Records 0 and 1 share file 0; 2 and 3 share file 1; 4 is alone in file 2.
    let expect = [(0u32, 0u64), (0, r), (1, 0), (1, r), (2, 0)];
    for (i, (file, offset)) in expect.iter().enumerate() {
        let e = store
            .get_entry(&numbered_block(i as u64).hash)
            .unwrap()
            .unwrap();
        assert_eq!((e.file_number, e.offset), (*file, *offset), "block {}", i);
        // Every block is read back intact from its place.
        assert!(store.read_block(&e.hash).unwrap().is_some());
    }
    // No file is ever longer than the limit.
    for n in 0..3 {
        let len = std::fs::metadata(dir.path().join(format!("blk{:05}.dat", n)))
            .unwrap()
            .len();
        assert!(
            len <= limit,
            "file {} has {} bytes, limit {}",
            n,
            len,
            limit
        );
    }
}

#[test]
fn a_record_larger_than_the_limit_is_stored_alone_and_never_refused() {
    let dir = tempfile::tempdir().unwrap();
    let store = BlockStore::open(dir.path()).unwrap();
    let r = record_len(&numbered_block(0));
    let limit = r / 2; // smaller than a single record

    for i in 0..3 {
        store
            .write_block_with_limit(&numbered_block(i), BlockStatus::Active, limit)
            .unwrap();
    }
    for i in 0..3u64 {
        let e = store.get_entry(&numbered_block(i).hash).unwrap().unwrap();
        assert_eq!((e.file_number, e.offset), (i as u32, 0), "block {}", i);
        assert!(store.read_block(&e.hash).unwrap().is_some());
    }
}

#[test]
fn the_production_limit_is_unchanged() {
    // Storage limit only; the consensus block size is a separate constant.
    assert_eq!(MAX_BLOCKFILE_SIZE, 128 * 1024 * 1024);
}

#[cfg(unix)]
#[test]
fn the_config_file_with_a_password_is_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("xepay.conf");

    let mut cfg = Config::new();
    cfg.rpc_user = "alice".to_string();
    cfg.rpc_password = "correct horse battery staple".to_string();
    cfg.save_to(&path).unwrap();

    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "the file holding rpcpassword must be 0600");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("rpcpassword=correct horse battery staple"));
    assert!(!dir.path().join("xepay.conf.tmp").exists());

    // An older file with loose permissions is replaced by a private one.
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    cfg.save_to(&path).unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
}
