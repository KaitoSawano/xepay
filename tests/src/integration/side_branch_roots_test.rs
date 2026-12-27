// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! The transaction root (E065) and the receipt root (E066) of a side-branch block.
//!
//! A block that extends the active tip gets both checks from `validate_block`. A block
//! that extends an older block goes through `validate_block_structural`, which used to
//! leave them out: a side branch with a wrong root could then win a reorganization
//! although the same block is refused on the tip. These tests feed such a block through
//! `SyncState::process_block` and expect the refusal that the tip path gives.

use serial_test::serial;
use std::sync::Mutex;
use xepay::block::Block;
use xepay::blockchain::Blockchain;
use xepay::consensus::rules;
use xepay::p2p::sync::{BlockOutcome, SyncState};
use xepay::pow;

use super::branch_support::{mine_for_pow, miner_address};

static ENV_MUTEX: Mutex<()> = Mutex::new(());

fn with_temp_datadir<F: FnOnce()>(f: F) {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().expect("tempdir failed");
    std::env::set_var("XEPC_DATADIR", dir.path());
    f();
    std::env::remove_var("XEPC_DATADIR");
}

/// Search a nonce so that the changed block meets its proof of work again (the
/// header-hash rule, which is the rule below the Xephash activation height).
fn remine(block: &mut Block) {
    assert!(
        !rules::xephash_active(block.index),
        "this helper searches the header-hash rule only"
    );
    loop {
        block.hash = block.calculate_hash();
        if pow::block_meets_pow(block) {
            break;
        }
        block.nonce = block.nonce.checked_add(1).expect("nonce space exhausted");
    }
}

/// Two blocks on the active chain, and a copy of the second one that is changed by
/// `tamper`, hashed and mined again. The copy leaves the chain at block 1, so it is a
/// side-branch block and not an extension of the tip.
fn refused_code(tamper: impl FnOnce(&mut Block)) -> String {
    let mut chain = Blockchain::new();
    let miner = miner_address();
    mine_for_pow(&mut chain, &miner);
    let tip = mine_for_pow(&mut chain, &miner);
    let tip_hash = tip.hash.clone();

    let mut rival = tip.clone();
    tamper(&mut rival);
    remine(&mut rival);
    assert_ne!(rival.hash, tip_hash, "the rival must be another block");

    let mut sync = SyncState::new();
    let outcome =
        SyncState::process_block(&mut chain, rival, Some(1), &mut sync).expect("process_block");
    assert_eq!(
        chain.chain.last().map(|b| b.hash.clone()),
        Some(tip_hash),
        "the active chain does not change"
    );
    match outcome {
        BlockOutcome::Invalid { code, .. } => code.to_string(),
        other => panic!("the block must be refused, got {:?}", other),
    }
}

#[test]
#[serial]
fn a_side_branch_block_with_a_wrong_receipt_root_is_refused() {
    with_temp_datadir(|| {
        let code = refused_code(|b| b.receipt_root = "00".repeat(32));
        assert_eq!(code, "E066");
    });
}

#[test]
#[serial]
fn a_side_branch_block_with_a_wrong_transaction_root_is_refused() {
    with_temp_datadir(|| {
        let code = refused_code(|b| b.transaction_root = "00".repeat(32));
        assert_eq!(code, "E065");
    });
}
