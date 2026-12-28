// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! The waiting pools of the synchronization layer: orphans, blocks ahead of the clock and
//! side-branch blocks (`p2p/src/relay/admission.rs`, `docs/P2P_NETWORK.md`, "Waiting pools").
//!
//! Node policy only: nothing here changes which blocks are valid. The tests check that a block is
//! looked at before it is kept, that a pool is bounded by memory as well as by count, and that one
//! peer cannot take a whole pool.

use serial_test::serial;
use std::sync::Mutex;
use xepay::block::Block;
use xepay::blockchain::Blockchain;
use xepay::consensus::rules;
use xepay::p2p::admission::{
    block_bytes, cheap_checks, index_in_window, rule_nbits_within_limit, INDEX_WINDOW,
    MAX_FUTURE_BYTES, MAX_FUTURE_PER_PEER, MAX_ORPHANS_PER_PEER, MAX_ORPHAN_BYTES,
};
use xepay::p2p::sync::{
    rollback_to_height, BlockOutcome, SyncState, MAX_FUTURE_BLOCKS, MAX_REJECTED_TIPS,
};
use xepay::pow;
use xepay::transaction::Transaction;

use super::branch_support::{mine_for_pow, miner_address};

static ENV_MUTEX: Mutex<()> = Mutex::new(());

fn with_temp_datadir<F: FnOnce()>(f: F) {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().expect("tempdir failed");
    std::env::set_var("XEPC_DATADIR", dir.path());
    f();
    std::env::remove_var("XEPC_DATADIR");
}

const MIB: usize = 1024 * 1024;

/// A block (not a valid one) whose size is mostly one note of `note_len` bytes.
fn block_with_note(hash: &str, note_len: usize) -> Block {
    let mut b = Block::genesis();
    b.index = 5;
    b.hash = hash.to_string();
    b.transactions.push(Transaction::new_with_note(
        "a",
        "b",
        1,
        1,
        1,
        "n".repeat(note_len),
    ));
    b
}

/// A small block with a made-up hash.
fn small_block(hash: &str) -> Block {
    let mut b = Block::genesis();
    b.index = 5;
    b.hash = hash.to_string();
    b
}

// ---- the size of a block ----

#[test]
fn the_size_of_a_block_grows_with_its_contents() {
    let empty = small_block("e");
    let with_note = block_with_note("n", 10_000);
    assert!(block_bytes(&empty) >= 512, "a block has a base size");
    assert!(block_bytes(&with_note) >= block_bytes(&empty) + 10_000);
    // uncles count too
    let mut with_uncle = small_block("u");
    with_uncle.uncles.push(block_with_note("x", 5_000));
    assert!(block_bytes(&with_uncle) >= block_bytes(&empty) + 5_000);
}

#[test]
fn the_window_around_the_tip_is_the_same_on_both_sides() {
    assert!(index_in_window(100, 100));
    assert!(index_in_window(100 + INDEX_WINDOW, 100));
    assert!(!index_in_window(100 + INDEX_WINDOW + 1, 100));
    assert!(index_in_window(0, INDEX_WINDOW));
    assert!(!index_in_window(0, INDEX_WINDOW + 1));
    // the ends of the number range do not wrap around
    assert!(!index_in_window(u64::MAX, 5));
    assert!(!index_in_window(5, u64::MAX));
    assert!(index_in_window(u64::MAX, u64::MAX));
}

// ---- the cheap rules ----

#[test]
fn a_zero_difficulty_is_not_a_difficulty() {
    let mut b = small_block("z");
    b.nbits = 0;
    let err = rule_nbits_within_limit(&b).expect_err("zero target");
    assert_eq!(err.code, "E037");
    // an exponent that pushes the mantissa out of 32 bytes is a zero target too
    b.nbits = 0x2100_ffff;
    assert_eq!(
        rule_nbits_within_limit(&b).expect_err("empty target").code,
        "E037"
    );
}

#[test]
fn a_difficulty_easier_than_the_limit_is_refused_and_the_limit_itself_is_fine() {
    let limit = hex::decode(xepay::blockchain::pow_limit()).expect("limit is hex");
    let mut b = small_block("l");
    b.nbits = 0x207f_ffff; // about 2^255: easier than the main limit, inside the regtest one
    let above = pow::nbits_to_target(b.nbits).as_slice() > limit.as_slice();
    assert_eq!(rule_nbits_within_limit(&b).is_err(), above);
    // the difficulty of the genesis block is valid on every network
    b.nbits = xepay::consensus::pow::genesis_nbits();
    rule_nbits_within_limit(&b).expect("the genesis difficulty");
}

// ---- orphan pool ----

#[test]
fn the_orphan_pool_keeps_its_count_limit() {
    let mut sync = SyncState::new();
    for i in 0..105 {
        let hash = format!("o{}", i);
        assert!(sync.add_orphan(&hash, small_block(&hash), None));
    }
    assert_eq!(sync.orphan_pool.len(), 100);
    assert!(!sync.orphan_pool.contains_key("o0"), "the oldest made room");
    assert!(sync.orphan_pool.contains_key("o104"));
}

#[test]
fn the_orphan_pool_is_bounded_in_bytes() {
    let mut sync = SyncState::new();
    for i in 0..40 {
        let hash = format!("big{}", i);
        sync.add_orphan(&hash, block_with_note(&hash, MIB), None);
        assert!(sync.orphan_bytes() <= MAX_ORPHAN_BYTES, "after block {}", i);
    }
    assert!(sync.orphan_pool.len() < 40, "some were evicted");
    assert!(sync.orphan_pool.len() >= 25, "and a good number is kept");
    assert!(
        !sync.orphan_pool.contains_key("big0"),
        "the oldest went first"
    );
    assert!(sync.orphan_pool.contains_key("big39"), "the newest stays");
    // the order list and the time list follow the pool
    assert_eq!(sync.orphan_added_at.len(), sync.orphan_pool.len());
}

#[test]
fn a_block_bigger_than_the_whole_orphan_budget_is_not_kept() {
    let mut sync = SyncState::new();
    let huge = block_with_note("huge", MAX_ORPHAN_BYTES + MIB);
    assert!(!sync.add_orphan("huge", huge, Some(1)));
    assert!(sync.orphan_pool.is_empty());
}

#[test]
fn one_peer_cannot_fill_the_orphan_pool() {
    let mut sync = SyncState::new();
    for i in 0..3 {
        let hash = format!("q2-{}", i);
        sync.add_orphan(&hash, small_block(&hash), Some(2));
    }
    for i in 0..30 {
        let hash = format!("p1-{}", i);
        sync.add_orphan(&hash, small_block(&hash), Some(1));
    }
    let from_peer_1 = sync
        .orphan_pool
        .values()
        .filter(|o| o.from_peer == Some(1))
        .count();
    assert_eq!(from_peer_1, MAX_ORPHANS_PER_PEER);
    // its own oldest ones went, the other peer's orphans are untouched
    assert!(!sync.orphan_pool.contains_key("p1-0"));
    assert!(sync.orphan_pool.contains_key("p1-29"));
    for i in 0..3 {
        assert!(sync.orphan_pool.contains_key(&format!("q2-{}", i)));
    }
    assert_eq!(sync.orphan_order.len(), sync.orphan_pool.len());
}

// ---- blocks waiting for the clock ----

#[test]
fn the_waiting_pool_is_bounded_in_bytes() {
    let mut sync = SyncState::new();
    for i in 0..40 {
        let hash = format!("fut{}", i);
        sync.defer_future_block(block_with_note(&hash, MIB), None);
        assert!(sync.future_bytes() <= MAX_FUTURE_BYTES, "after block {}", i);
        assert!(sync.future_blocks.len() <= MAX_FUTURE_BLOCKS);
    }
    assert!(sync.future_blocks.iter().all(|f| f.block.hash != "fut0"));
    assert!(sync.future_blocks.iter().any(|f| f.block.hash == "fut39"));
}

#[test]
fn one_peer_cannot_fill_the_waiting_pool() {
    let mut sync = SyncState::new();
    sync.defer_future_block(small_block("other"), Some(9));
    for i in 0..12 {
        let hash = format!("w{}", i);
        assert!(sync.defer_future_block(small_block(&hash), Some(3)));
    }
    let mine = sync
        .future_blocks
        .iter()
        .filter(|f| f.from_peer == Some(3))
        .count();
    assert_eq!(mine, MAX_FUTURE_PER_PEER);
    assert!(sync.future_blocks.iter().all(|f| f.block.hash != "w0"));
    assert!(sync.future_blocks.iter().any(|f| f.block.hash == "other"));
    // a block bigger than the whole budget is not kept
    assert!(!sync.defer_future_block(block_with_note("huge", MAX_FUTURE_BYTES + MIB), None));
}

// ---- side-branch pool ----

#[test]
fn the_side_pool_knows_the_size_of_its_blocks() {
    let mut sync = SyncState::new();
    for name in ["s1", "s2", "s3"] {
        assert!(sync.add_side_chain_block(name, block_with_note(name, 10_000)));
    }
    assert_eq!(sync.side_chain_sizes.len(), 3);
    let one = block_bytes(&block_with_note("s1", 10_000));
    assert_eq!(sync.side_chain_bytes(), 3 * one);
    // a block that left the pool by another way is forgotten at the next insertion
    sync.side_chain_pool.remove("s2");
    assert!(sync.add_side_chain_block("s4", block_with_note("s4", 10_000)));
    assert_eq!(sync.side_chain_sizes.len(), 3);
    assert!(!sync.side_chain_sizes.contains_key("s2"));
    assert_eq!(sync.side_chain_bytes(), 3 * one);
    // a block that is already there is not added again
    assert!(!sync.add_side_chain_block("s4", block_with_note("s4", 10_000)));
}

// ---- blocks from a peer, through `process_block` ----

/// A node at height 1 and the valid block 2 that would follow it.
fn node_and_next_block() -> (Blockchain, Block) {
    let mut chain = Blockchain::new();
    let miner = miner_address();
    let _b1 = mine_for_pow(&mut chain, &miner);
    let b2 = mine_for_pow(&mut chain, &miner);
    rollback_to_height(&mut chain, 1).expect("rollback to block 1");
    assert_eq!(chain.height(), 1);
    (chain, b2)
}

/// Search a nonce for which the block meets (or does not meet) its proof of work.
fn with_nonce_search(mut b: Block, wanted: bool) -> Block {
    assert!(
        !rules::xephash_active(b.index),
        "these tests use the header-hash rule"
    );
    b.nonce = 0;
    loop {
        b.hash = b.calculate_hash();
        if pow::block_meets_pow(&b) == wanted {
            return b;
        }
        b.nonce = b.nonce.checked_add(1).expect("nonce space exhausted");
    }
}

#[test]
#[serial]
fn an_orphan_with_real_work_is_kept() {
    with_temp_datadir(|| {
        let (mut chain, b2) = node_and_next_block();
        let mut orphan = b2.clone();
        orphan.previous_hash = "ab".repeat(32); // a parent nobody has
        let orphan = with_nonce_search(orphan, true);
        let mut sync = SyncState::new();
        let out = SyncState::process_block(&mut chain, orphan.clone(), Some(4), &mut sync)
            .expect("process");
        assert_eq!(out, BlockOutcome::Orphan);
        assert!(sync.orphan_pool.contains_key(&orphan.hash));
        assert_eq!(chain.height(), 1, "the chain did not move");
    });
}

#[test]
#[serial]
fn an_orphan_that_is_not_what_it_claims_to_be_is_refused_not_kept() {
    with_temp_datadir(|| {
        let (mut chain, b2) = node_and_next_block();
        let mut sync = SyncState::new();

        // the contents were changed, the hash was not
        let mut forged = b2.clone();
        forged.previous_hash = "ab".repeat(32);
        match SyncState::process_block(&mut chain, forged, Some(4), &mut sync).expect("process") {
            BlockOutcome::Invalid { .. } => {}
            other => panic!("expected a rejection, got {:?}", other),
        }

        // the hash fits the contents, but no work was done
        let mut idle = b2.clone();
        idle.previous_hash = "cd".repeat(32);
        let idle = with_nonce_search(idle, false);
        match SyncState::process_block(&mut chain, idle, Some(4), &mut sync).expect("process") {
            BlockOutcome::Invalid { .. } => {}
            other => panic!("expected a rejection, got {:?}", other),
        }
        assert!(sync.orphan_pool.is_empty(), "nothing was kept");
    });
}

#[test]
#[serial]
fn junk_with_the_name_of_a_real_block_does_not_keep_the_real_block_out() {
    with_temp_datadir(|| {
        let (mut chain, b2) = node_and_next_block();
        let mut sync = SyncState::new();
        // an unrelated parent and the hash of the real block 2
        let mut junk = b2.clone();
        junk.previous_hash = "ef".repeat(32);
        assert_eq!(junk.hash, b2.hash);
        match SyncState::process_block(&mut chain, junk, Some(4), &mut sync).expect("process") {
            BlockOutcome::Invalid { .. } => {}
            other => panic!("expected a rejection, got {:?}", other),
        }
        assert!(!sync.orphan_pool.contains_key(&b2.hash));
        // the real block still connects
        let out = SyncState::process_block(&mut chain, b2, Some(5), &mut sync).expect("process");
        assert_eq!(out, BlockOutcome::Connected);
        assert_eq!(chain.height(), 2);
    });
}

#[test]
#[serial]
fn a_block_far_from_the_tip_is_neither_kept_nor_punished() {
    with_temp_datadir(|| {
        let (mut chain, b2) = node_and_next_block();
        let far = chain.height() + INDEX_WINDOW + 10;
        if rules::xephash_active(far) {
            return; // this network starts Xephash too early for the header-hash search below
        }
        let mut orphan = b2.clone();
        orphan.index = far;
        orphan.previous_hash = "12".repeat(32);
        let orphan = with_nonce_search(orphan, true);
        let mut sync = SyncState::new();
        let out =
            SyncState::process_block(&mut chain, orphan, Some(4), &mut sync).expect("process");
        assert_eq!(out, BlockOutcome::Orphan);
        assert!(sync.orphan_pool.is_empty());
    });
}

#[test]
#[serial]
fn a_foreign_body_under_a_real_header_fails_the_cheap_rules() {
    with_temp_datadir(|| {
        let (_chain, b2) = node_and_next_block();
        cheap_checks(&b2).expect("the real block passes");
        // The header (and so the work) is untouched, only the body is another one. Before the
        // state-root height the body is part of the hash (E034); from it, the roots catch it (E043).
        let mut junk = b2.clone();
        junk.transactions
            .push(Transaction::new("GENESIS", "GENESIS", 1, 1, 0));
        let err = cheap_checks(&junk).expect_err("the body does not belong to the header");
        assert!(
            err.code == "E043" || err.code == "E034",
            "unexpected code {}",
            err.code
        );
    });
}

#[test]
#[serial]
fn a_mined_block_passes_the_cheap_rules_and_a_changed_one_does_not() {
    with_temp_datadir(|| {
        let (_chain, b2) = node_and_next_block();
        cheap_checks(&b2).expect("a block with real work");
        // the nonce changed, the hash did not: not the hash of the contents
        let mut forged = b2.clone();
        forged.nonce = forged.nonce.wrapping_add(1);
        let err = cheap_checks(&forged).expect_err("inconsistent hash");
        assert_eq!(err.code, "E034");
        // the hash fits the contents again, but the work is not there
        let idle = with_nonce_search(b2, false);
        cheap_checks(&idle).expect_err("no work");
    });
}

#[test]
fn the_tip_of_a_refused_branch_is_remembered_and_the_memory_is_bounded() {
    let mut state = SyncState::new();
    assert!(!state.is_rejected_tip("aa"));
    state.remember_rejected_tip("aa");
    assert!(state.is_rejected_tip("aa"));
    assert!(!state.is_rejected_tip("bb"));
    // the same tip twice takes one place
    state.remember_rejected_tip("aa");
    assert_eq!(state.rejected_tips.len(), 1);
    // the list never grows past its limit, the oldest tips go first
    for i in 0..(MAX_REJECTED_TIPS + 10) {
        state.remember_rejected_tip(&format!("tip{}", i));
    }
    assert_eq!(state.rejected_tips.len(), MAX_REJECTED_TIPS);
    assert!(!state.is_rejected_tip("aa"));
    assert!(state.is_rejected_tip(&format!("tip{}", MAX_REJECTED_TIPS + 9)));
}
