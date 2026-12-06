// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! The cumulative supply (`MAX_SUPPLY`) when a branch takes over the chain.
//!
//! A block that extends the active tip gets the cumulative check from
//! `validate_block`. A branch switch (`switch_branch`, used by `reorganize` and
//! `handle_reorg`) does not pass through it, so `apply_new_branch` checks the
//! supply of the NEW branch: the supply up to its parent, plus the subsidy of
//! every new block. Fees are not new money and are never counted.
//!
//! With the real reward schedule the total can not reach the limit (the whole
//! emission is below `MAX_SUPPLY`), so these tests move the supply close to the
//! limit by raising the `subsidy` field of an ancestor block in memory. That
//! is the only way to put the cumulative check under test; the per-block
//! conservation check of `connect_block` accepts such a branch on its own.

use serial_test::serial;
use std::sync::Mutex;
use xepay::block::Block;
use xepay::blockchain::Blockchain;
use xepay::consensus::spec;
use xepay::p2p::sync::{rollback_to_height, switch_branch, BlockOutcome, SwitchError, SyncState};
use xepay::storage::reorg_journal;
use xepay::storage::{BlockStatus, BlockStore};

use super::branch_support::{mine_for, mine_for_pow, miner_address};

static ENV_MUTEX: Mutex<()> = Mutex::new(());

fn with_temp_datadir<F: FnOnce()>(f: F) {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().expect("tempdir failed");
    std::env::set_var("XEPC_DATADIR", dir.path());
    f();
    std::env::remove_var("XEPC_DATADIR");
}

fn hashes(blocks: &[Block]) -> Vec<String> {
    blocks.iter().map(|b| b.hash.clone()).collect()
}

/// A chain on its own branch (blocks 1..=3) and a competing branch of
/// `rival_len` blocks that leaves it at block 1 (heights 2..). Both were mined
/// for real (`real_pow`: the competitor also meets its proof of work, which
/// `process_block` checks and `switch_branch` does not); the chain is returned
/// on its own branch. The fork point is 1.
fn two_branches(rival_len: usize, real_pow: bool) -> (Blockchain, Vec<Block>, Vec<Block>) {
    let mut chain = Blockchain::new();
    for _ in 0..3 {
        chain.mine_pending().expect("our block");
    }
    let ours: Vec<Block> = chain.chain.clone();
    // Different timestamps, so the competing blocks are other blocks.
    std::thread::sleep(std::time::Duration::from_millis(20));
    rollback_to_height(&mut chain, 1).expect("rollback");
    // The competitor is mined for a payable address, so that its blocks can also
    // go through the full block validation (`process_block`).
    let miner = miner_address();
    for _ in 0..rival_len {
        if real_pow {
            mine_for_pow(&mut chain, &miner);
        } else {
            mine_for(&mut chain, &miner);
        }
    }
    let rival: Vec<Block> = chain.chain[2..].to_vec();
    assert_ne!(rival[0].hash, ours[2].hash);
    switch_branch(&mut chain, 1, &ours[2..]).expect("back to our branch");
    assert_eq!(hashes(&chain.chain), hashes(&ours));
    (chain, ours, rival)
}

/// Make the supply of the branch that leaves the chain at `anc` and then
/// continues with `branch` equal to `total`, by raising the subsidy of the
/// block at `anc` (it stays on both branches).
fn set_branch_total(chain: &mut Blockchain, anc: usize, branch: &[Block], total: u64) {
    let base: u64 = chain.chain[..=anc].iter().map(|b| b.subsidy).sum();
    let add: u64 = branch.iter().map(|b| b.subsidy).sum();
    assert!(total >= base + add, "the target is below the real supply");
    chain.chain[anc].subsidy += total - base - add;
}

fn statuses(hashes: &[String]) -> Vec<Option<BlockStatus>> {
    let store = BlockStore::open_default().expect("block store");
    hashes
        .iter()
        .map(|h| store.get_entry(h).expect("index read").map(|e| e.status))
        .collect()
}

/// The chain, the state and the block index are what they were before the switch.
fn assert_unchanged(chain: &Blockchain, ours: &[Block], root: &str, rival: &[Block]) {
    assert_eq!(
        hashes(&chain.chain),
        hashes(ours),
        "the active chain changed"
    );
    let tip = ours.last().unwrap();
    let st = chain.state.tip().expect("state tip marker");
    assert_eq!(
        (st.height, st.hash.as_str()),
        (tip.index, tip.hash.as_str())
    );
    assert_eq!(chain.state.state_root(), root, "the state changed");
    assert!(chain.fault().is_none());
    assert!(
        reorg_journal::read().unwrap().is_none(),
        "a journal was left behind"
    );
    assert_eq!(
        statuses(&[ours[2].hash.clone(), ours[3].hash.clone()]),
        [Some(BlockStatus::Active), Some(BlockStatus::Active)]
    );
    for b in rival {
        assert_ne!(
            statuses(std::slice::from_ref(&b.hash))[0],
            Some(BlockStatus::Active),
            "a block of the refused branch is active"
        );
    }
}

#[test]
#[serial]
fn a_branch_that_ends_exactly_at_max_supply_is_accepted() {
    with_temp_datadir(|| {
        let (mut chain, _ours, rival) = two_branches(2, false);
        set_branch_total(&mut chain, 1, &rival, spec::MAX_SUPPLY);

        switch_branch(&mut chain, 1, &rival).expect("a total equal to the limit is allowed");
        assert_eq!(hashes(&chain.chain[2..]), hashes(&rival));
        assert_eq!(chain.circulating_supply(), spec::MAX_SUPPLY);
    });
}

#[test]
#[serial]
fn a_branch_one_unit_over_max_supply_is_refused_in_its_last_block() {
    with_temp_datadir(|| {
        let (mut chain, ours, rival) = two_branches(2, false);
        set_branch_total(&mut chain, 1, &rival, spec::MAX_SUPPLY + 1);
        let root = chain.state.state_root();
        let supply_before = chain.circulating_supply();

        // The first new block still fits, so it is applied; the second one pushes
        // the total over the limit. Everything must go back to the old chain.
        let err = switch_branch(&mut chain, 1, &rival).unwrap_err();
        match &err {
            SwitchError::Rejected(m) => assert!(m.contains("E041"), "wrong reason: {}", m),
            other => panic!("expected a rejection, got {:?}", other),
        }
        assert_eq!(
            chain.circulating_supply(),
            supply_before,
            "the supply is what it was"
        );
        assert_unchanged(&chain, &ours, &root, &rival);
    });
}

#[test]
#[serial]
fn a_branch_whose_first_block_is_over_max_supply_changes_nothing() {
    with_temp_datadir(|| {
        let (mut chain, ours, rival) = two_branches(2, false);
        // Over the limit already after the FIRST new block.
        set_branch_total(
            &mut chain,
            1,
            &rival,
            spec::MAX_SUPPLY + 1 + rival[1].subsidy,
        );
        let root = chain.state.state_root();

        let err = switch_branch(&mut chain, 1, &rival).unwrap_err();
        assert!(
            matches!(err, SwitchError::Rejected(ref m) if m.contains("E041")),
            "got {:?}",
            err
        );
        assert_unchanged(&chain, &ours, &root, &rival);
    });
}

#[test]
#[serial]
fn the_supply_of_the_abandoned_blocks_is_not_counted_for_the_new_branch() {
    with_temp_datadir(|| {
        let (mut chain, _ours, rival) = two_branches(2, false);
        // The blocks that are going to be abandoned claim an absurd supply; the
        // branch that replaces them is fine, because it is measured from its own
        // parent (block 1), not from the active tip.
        chain.chain[2].subsidy = spec::MAX_SUPPLY;
        chain.chain[3].subsidy = spec::MAX_SUPPLY;
        assert!(
            chain.circulating_supply() > spec::MAX_SUPPLY,
            "the active chain must look over the limit for this test"
        );

        switch_branch(&mut chain, 1, &rival).expect("measured from the parent of the branch");
        assert_eq!(hashes(&chain.chain[2..]), hashes(&rival));
        assert!(chain.circulating_supply() <= spec::MAX_SUPPLY);
    });
}

#[test]
#[serial]
fn a_heavier_branch_that_would_pass_the_limit_is_not_adopted_by_the_chain_selection() {
    with_temp_datadir(|| {
        // The competitor has 4 blocks (heights 2..=5); ours reaches height 3. Fed
        // block by block, the competitor is stored while it is not heavier, and
        // the reorganization starts with its third block (height 4), which is the
        // first one with more work than our tip. The first three competitor
        // blocks are the branch that is switched to, so the supply is made to
        // pass the limit exactly with them.
        let (mut chain, ours, rival) = two_branches(4, true);
        set_branch_total(&mut chain, 1, &rival[..3], spec::MAX_SUPPLY + 1);
        let root = chain.state.state_root();

        let mut sync = SyncState::new();
        let mut outcomes = Vec::new();
        for b in &rival[..3] {
            outcomes.push(
                SyncState::process_block(&mut chain, b.clone(), Some(1), &mut sync)
                    .expect("process_block"),
            );
        }
        // The first two are stored as a side branch; the third one asks for the
        // reorganization, which is refused because of the supply.
        assert!(
            matches!(outcomes[0], BlockOutcome::SideChain)
                && matches!(outcomes[1], BlockOutcome::SideChain),
            "unexpected outcomes: {:?}",
            outcomes
        );
        match &outcomes[2] {
            BlockOutcome::Invalid { code, message } => {
                assert_eq!(*code, "E900");
                assert!(message.contains("E041"), "wrong reason: {}", message);
            }
            other => panic!("the reorganization must be refused, got {:?}", other),
        }
        assert!(!outcomes
            .iter()
            .any(|o| matches!(o, BlockOutcome::Reorganized)));
        assert_eq!(
            hashes(&chain.chain),
            hashes(&ours),
            "our chain is still the active one"
        );
        assert_eq!(chain.state.state_root(), root, "the state is what it was");
        assert!(chain.fault().is_none());
        assert!(reorg_journal::read().unwrap().is_none());
    });
}

#[test]
#[serial]
fn the_same_heavier_branch_is_adopted_when_the_supply_is_fine() {
    with_temp_datadir(|| {
        // Control for the test above: nothing is forged, so the chain selection
        // adopts the branch. The refusal above is therefore caused by the supply.
        let (mut chain, _ours, rival) = two_branches(4, true);
        let mut sync = SyncState::new();
        let mut outcomes = Vec::new();
        for b in &rival[..3] {
            outcomes.push(
                SyncState::process_block(&mut chain, b.clone(), Some(1), &mut sync)
                    .expect("process_block"),
            );
        }
        assert!(
            matches!(outcomes[2], BlockOutcome::Reorganized),
            "the third block must take the chain over: {:?}",
            outcomes
        );
        assert_eq!(hashes(&chain.chain[2..]), hashes(&rival[..3]));
    });
}

#[test]
#[serial]
fn a_side_branch_block_with_an_inflated_subsidy_is_refused_when_it_arrives() {
    with_temp_datadir(|| {
        let (mut chain, ours, rival) = two_branches(2, false);
        let mut bad = rival[0].clone();
        bad.subsidy += 1; // creates one unit too many
        bad.hash = bad.calculate_hash();

        let mut sync = SyncState::new();
        match SyncState::process_block(&mut chain, bad, Some(1), &mut sync).expect("process_block")
        {
            BlockOutcome::Invalid { code, .. } => assert_eq!(code, "E031"),
            other => panic!("expected E031, got {:?}", other),
        }
        assert_eq!(hashes(&chain.chain), hashes(&ours));
    });
}

#[test]
#[serial]
fn the_real_emission_stays_below_max_supply_at_every_height() {
    // The reason the check above can only be exercised with a forged supply:
    // adding up the reward schedule era by era never reaches the limit.
    let mut total: u128 = 0;
    for era in 0..400u64 {
        let height = era * spec::SUBSIDY_HALVING_INTERVAL;
        let reward = Blockchain::calculate_reward(height) as u128;
        total += reward * spec::SUBSIDY_HALVING_INTERVAL as u128;
        assert!(
            total <= spec::MAX_SUPPLY as u128,
            "era {} passes the limit",
            era
        );
    }
}
