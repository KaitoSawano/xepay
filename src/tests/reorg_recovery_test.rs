// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Chain reorganization: all-or-nothing branch switch, restore after a failed
//! rollback or a failed apply, block index consistency, the reorganization
//! journal, restart recovery after a crash, and the halt of a chain whose
//! recovery failed.
//!
//! Failures are induced without relying on the proof of work or on the state
//! root activation height: a block whose `reward` is one unit above its subsidy
//! is refused by `connect_block` ("bad-supply") on every network.

use serial_test::serial;
use std::sync::Mutex;
use xepay::block::Block;
use xepay::blockchain::Blockchain;
use xepay::p2p::sync::{rollback_to_height, switch_branch, SwitchError};
use xepay::storage::reorg_journal::{self, Phase, ReorgJournal};
use xepay::storage::{self, BlockStatus, BlockStore, StateTip};

static ENV_MUTEX: Mutex<()> = Mutex::new(());

fn with_temp_datadir<F: FnOnce()>(f: F) {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().expect("tempdir failed");
    std::env::set_var("XEPC_DATADIR", dir.path());
    f();
    std::env::remove_var("XEPC_DATADIR");
}

const MINER: &str = "xreg1q4t3vtam8l8lz8hzr9fwakycgrm2c2z89yg7n0n";

fn hashes(blocks: &[Block]) -> Vec<String> {
    blocks.iter().map(|b| b.hash.clone()).collect()
}

/// A chain with `n` mined blocks above genesis, and the state root after each block.
fn mined_chain(n: usize) -> (Blockchain, Vec<String>) {
    let mut chain = Blockchain::new();
    let mut roots = vec![chain.state.state_root()];
    for _ in 0..n {
        chain.mine_pending().expect("mining a block");
        roots.push(chain.state.state_root());
    }
    (chain, roots)
}

/// A block on top of `parent` that `connect_block` refuses: it pays one unit
/// more than its subsidy.
fn bad_block(parent: &Block) -> Block {
    let index = parent.index + 1;
    let subsidy = Blockchain::calculate_reward(index);
    let mut b = Block::new_for(
        index,
        parent.hash.clone(),
        subsidy,
        0,
        parent.nbits,
        Vec::new(),
        MINER.to_string(),
        parent.chainwork,
    )
    .expect("block");
    b.reward = subsidy + 1;
    b.hash = b.calculate_hash();
    b
}

/// Status of every given block in the block index (None: not in the index).
fn statuses(hashes: &[String]) -> Vec<Option<BlockStatus>> {
    let store = BlockStore::open_default().expect("block store");
    hashes
        .iter()
        .map(|h| store.get_entry(h).expect("index read").map(|e| e.status))
        .collect()
}

fn assert_state_at(chain: &Blockchain, tip: &Block, root: &str) {
    let st = chain.state.tip().expect("state tip marker");
    assert_eq!(
        (st.height, st.hash.as_str()),
        (tip.index, tip.hash.as_str())
    );
    assert_eq!(chain.state.state_root(), root);
}

// ------------------------------------------------------------------ success

#[test]
#[serial]
fn a_successful_switch_updates_chain_state_and_block_index() {
    with_temp_datadir(|| {
        let (mut chain, roots) = mined_chain(3);
        let orig = chain.chain.clone();

        // Make another block 2 the active one: roll back, mine it, then switch
        // back to the original branch (blocks 2 and 3).
        std::thread::sleep(std::time::Duration::from_millis(20));
        rollback_to_height(&mut chain, 1).expect("rollback");
        chain.mine_pending().expect("alternative block 2");
        let alt2 = chain.chain[2].clone();
        assert_ne!(alt2.hash, orig[2].hash);

        switch_branch(&mut chain, 1, &orig[2..]).expect("switch");

        assert_eq!(hashes(&chain.chain), hashes(&orig));
        assert_state_at(&chain, &orig[3], &roots[3]);
        assert!(chain.fault().is_none());
        // The index follows the active chain: new blocks Active, old block ValidFork.
        assert_eq!(
            statuses(&[
                orig[2].hash.clone(),
                orig[3].hash.clone(),
                alt2.hash.clone()
            ]),
            [
                Some(BlockStatus::Active),
                Some(BlockStatus::Active),
                Some(BlockStatus::ValidFork)
            ]
        );
        assert!(reorg_journal::read().unwrap().is_none(), "journal removed");
        // The state is really usable: the chain can go on.
        chain
            .mine_pending()
            .expect("a block on top of the new branch");
    });
}

// ------------------------------------------------------------------ failure

#[test]
#[serial]
fn a_switch_that_fails_on_the_first_new_block_changes_nothing() {
    with_temp_datadir(|| {
        let (mut chain, roots) = mined_chain(3);
        let orig = chain.chain.clone();
        let x2 = bad_block(&orig[1]);
        let x3 = bad_block(&x2);

        let err = switch_branch(&mut chain, 1, &[x2.clone(), x3.clone()]).unwrap_err();
        assert!(matches!(err, SwitchError::Failed(_)), "got {:?}", err);

        assert_eq!(hashes(&chain.chain), hashes(&orig));
        assert_state_at(&chain, &orig[3], &roots[3]);
        assert!(chain.fault().is_none());
        assert_eq!(
            statuses(&[
                orig[2].hash.clone(),
                orig[3].hash.clone(),
                x2.hash.clone(),
                x3.hash.clone()
            ]),
            [
                Some(BlockStatus::Active),
                Some(BlockStatus::Active),
                Some(BlockStatus::ValidFork),
                Some(BlockStatus::ValidFork)
            ]
        );
        assert!(reorg_journal::read().unwrap().is_none());
        chain.mine_pending().expect("the chain still works");
    });
}

#[test]
#[serial]
fn a_switch_that_fails_in_the_middle_goes_back_to_the_old_chain() {
    with_temp_datadir(|| {
        let (mut chain, _roots) = mined_chain(3);
        let orig = chain.chain.clone();

        // The active chain becomes [0, 1, alt2]; the new branch is the valid
        // original block 2 followed by a block that cannot be applied.
        std::thread::sleep(std::time::Duration::from_millis(20));
        rollback_to_height(&mut chain, 1).expect("rollback");
        chain.mine_pending().expect("alternative block 2");
        let before = chain.chain.clone();
        let root_before = chain.state.state_root();
        let tip_before = before[2].clone();
        let x3 = bad_block(&orig[2]);

        let err = switch_branch(&mut chain, 1, &[orig[2].clone(), x3.clone()]).unwrap_err();
        assert!(matches!(err, SwitchError::Failed(_)), "got {:?}", err);

        // Back on the old chain, with the matching state.
        assert_eq!(hashes(&chain.chain), hashes(&before));
        assert_state_at(&chain, &tip_before, &root_before);
        assert!(chain.fault().is_none());
        // The block of the new branch that WAS applied is not Active.
        assert_eq!(
            statuses(&[
                tip_before.hash.clone(),
                orig[2].hash.clone(),
                x3.hash.clone()
            ]),
            [
                Some(BlockStatus::Active),
                Some(BlockStatus::ValidFork),
                Some(BlockStatus::ValidFork)
            ]
        );
        assert!(reorg_journal::read().unwrap().is_none());
        chain.mine_pending().expect("the chain still works");
    });
}

#[test]
#[serial]
fn a_branch_that_does_not_connect_is_refused_before_anything_changes() {
    with_temp_datadir(|| {
        let (mut chain, roots) = mined_chain(2);
        let orig = chain.chain.clone();
        let mut stray = bad_block(&orig[1]);
        stray.previous_hash = "ff".repeat(32);
        let err = switch_branch(&mut chain, 1, &[stray]).unwrap_err();
        assert!(matches!(err, SwitchError::Failed(_)));
        assert!(switch_branch(&mut chain, 1, &[]).is_err());
        assert!(switch_branch(&mut chain, 99, &[bad_block(&orig[1])]).is_err());
        assert_eq!(hashes(&chain.chain), hashes(&orig));
        assert_state_at(&chain, &orig[2], &roots[2]);
        assert!(
            reorg_journal::read().unwrap().is_none(),
            "no journal was written"
        );
    });
}

// ---------------------------------------------------------------- rollback

#[test]
#[serial]
fn a_rollback_reaches_its_target_with_the_matching_state() {
    with_temp_datadir(|| {
        let (mut chain, roots) = mined_chain(4);
        rollback_to_height(&mut chain, 2).expect("rollback");
        assert_eq!(chain.height(), 2);
        let tip = chain.chain[2].clone();
        assert_state_at(&chain, &tip, &roots[2]);
        // Rolling back to the current height is a no-op, and the genesis block stays.
        rollback_to_height(&mut chain, 2).expect("no-op");
        assert!(rollback_to_height(&mut chain, 0).is_ok());
        assert_eq!(chain.height(), 0);
        assert!(chain.fault().is_none());
    });
}

#[test]
#[serial]
fn undo_data_that_does_not_belong_to_the_block_is_not_applied() {
    with_temp_datadir(|| {
        let (mut chain, roots) = mined_chain(3);
        // The state says it is after some other block: the undo record of
        // height 3 must not be applied to it. The state is rebuilt instead.
        chain
            .state
            .set_tip(&StateTip {
                height: 3,
                hash: "not-the-block".to_string(),
                state_root: String::new(),
            })
            .unwrap();
        rollback_to_height(&mut chain, 1).expect("rollback by rebuild");
        assert_eq!(chain.height(), 1);
        let tip = chain.chain[1].clone();
        assert_state_at(&chain, &tip, &roots[1]);
        assert!(chain.fault().is_none());
        chain.mine_pending().expect("the chain still works");
    });
}

#[test]
#[serial]
fn a_failed_recovery_halts_the_chain_and_is_not_ignored() {
    with_temp_datadir(|| {
        let (mut chain, _roots) = mined_chain(3);
        // Damage the history in memory so that no rebuild can succeed, and make
        // the undo record unusable so that the rollback needs the rebuild.
        chain.chain[2].reward += 1;
        chain
            .state
            .set_tip(&StateTip {
                height: 3,
                hash: "not-the-block".to_string(),
                state_root: String::new(),
            })
            .unwrap();

        let err = rollback_to_height(&mut chain, 2).unwrap_err();
        assert!(err.starts_with("FATAL"), "got: {}", err);
        assert!(chain.fault().is_some(), "the chain must be halted");

        // A halted chain takes nothing more.
        assert!(chain.mine_pending().is_err());
        let probe = bad_block(&chain.chain[1].clone());
        assert!(chain.connect_block(&probe).is_err());
        assert!(rollback_to_height(&mut chain, 1).is_err());
        let orig = chain.chain.clone();
        let err = switch_branch(&mut chain, 1, &[bad_block(&orig[1])]).unwrap_err();
        assert!(matches!(err, SwitchError::Fatal(_)));
    });
}

// ------------------------------------------------------- journal and index

/// A well-formed block hash (64 hex digits) that is unique for `(tag, i)`.
/// The block index stores the hash of the parent as 32 bytes and refuses
/// anything else, so synthetic blocks need real-looking hashes.
fn hex_hash(tag: &str, i: u64) -> String {
    format!(
        "{:0>64}",
        format!("{}{:016x}", hex::encode(tag.as_bytes()), i)
    )
}

/// The common parent of the synthetic branches.
fn base_hash() -> String {
    hex_hash("base", 1)
}

/// Synthetic blocks `hex_hash(branch, i)` on top of each other, stored with `status`.
fn store_branch(
    store: &BlockStore,
    branch: &str,
    from: u64,
    to: u64,
    status: BlockStatus,
) -> Vec<String> {
    let mut out = Vec::new();
    for i in from..=to {
        let mut b = Block::genesis();
        b.index = i;
        b.hash = hex_hash(branch, i);
        b.previous_hash = if i == from {
            base_hash()
        } else {
            hex_hash(branch, i - 1)
        };
        b.chainwork = i as u128;
        store.write_block(&b, status).expect("write block");
        out.push(b.hash);
    }
    out
}

fn journal(phase: Phase, old: &[String], new: &[String]) -> ReorgJournal {
    ReorgJournal {
        phase,
        ancestor_height: 1,
        ancestor_hash: base_hash(),
        old_branch: old.to_vec(),
        new_branch: new.to_vec(),
    }
}

#[test]
#[serial]
fn the_journal_is_written_read_and_removed() {
    with_temp_datadir(|| {
        assert!(reorg_journal::read().unwrap().is_none());
        let j = journal(Phase::Applying, &["a2".into()], &["b2".into()]);
        reorg_journal::write(&j).unwrap();
        assert_eq!(reorg_journal::read().unwrap(), Some(j));
        reorg_journal::clear().unwrap();
        assert!(reorg_journal::read().unwrap().is_none());
        reorg_journal::clear().unwrap(); // already gone: not an error

        // A damaged journal is an error, not "no journal".
        std::fs::create_dir_all(reorg_journal::path().parent().unwrap()).unwrap();
        std::fs::write(reorg_journal::path(), b"{ not json").unwrap();
        assert!(reorg_journal::read().is_err());
    });
}

#[test]
#[serial]
fn a_crash_while_applying_leaves_the_old_chain_active_after_restart() {
    with_temp_datadir(|| {
        let store = BlockStore::open_default().unwrap();
        // Heights 2..=3: old branch "a", new branch "b". The crash left a mix:
        // the new blocks are Active, one old block is ValidFork.
        let old = store_branch(&store, "a", 2, 3, BlockStatus::Active);
        let new = store_branch(&store, "b", 2, 3, BlockStatus::Active);
        store.set_status(&old[1], BlockStatus::ValidFork).unwrap();
        reorg_journal::write(&journal(Phase::Applying, &old, &new)).unwrap();

        let phase = reorg_journal::recover(&store).unwrap();
        assert_eq!(phase, Some(Phase::Applying));
        // Exactly the old branch is active, one block per height.
        let active: Vec<String> = store
            .all_blocks()
            .unwrap()
            .into_iter()
            .map(|b| b.hash)
            .collect();
        assert!(active.contains(&old[0]) && active.contains(&old[1]));
        assert!(!active.contains(&new[0]) && !active.contains(&new[1]));
        assert!(reorg_journal::read().unwrap().is_none(), "journal removed");
        // Running recovery again is harmless.
        assert_eq!(reorg_journal::recover(&store).unwrap(), None);
    });
}

#[test]
#[serial]
fn a_crash_after_the_commit_is_finished_after_restart() {
    with_temp_datadir(|| {
        let store = BlockStore::open_default().unwrap();
        let old = store_branch(&store, "a", 2, 3, BlockStatus::Active);
        let new = store_branch(&store, "b", 2, 3, BlockStatus::ValidFork);
        // The index switch had only just started.
        store.set_status(&old[1], BlockStatus::ValidFork).unwrap();
        reorg_journal::write(&journal(Phase::Committed, &old, &new)).unwrap();

        assert_eq!(
            reorg_journal::recover(&store).unwrap(),
            Some(Phase::Committed)
        );
        let active: Vec<String> = store
            .all_blocks()
            .unwrap()
            .into_iter()
            .map(|b| b.hash)
            .collect();
        assert!(active.contains(&new[0]) && active.contains(&new[1]));
        assert!(!active.contains(&old[0]) && !active.contains(&old[1]));
        assert!(reorg_journal::read().unwrap().is_none());
    });
}

#[test]
#[serial]
fn recovery_fails_loudly_when_a_block_of_the_journal_is_missing() {
    with_temp_datadir(|| {
        let store = BlockStore::open_default().unwrap();
        let old = store_branch(&store, "a", 2, 2, BlockStatus::Active);
        reorg_journal::write(&journal(Phase::Applying, &old, &["never-stored".into()])).unwrap();
        assert!(reorg_journal::recover(&store).is_err());
        // The journal stays, so the problem is not forgotten.
        assert!(reorg_journal::read().unwrap().is_some());
    });
}

// ------------------------------------------------------------ restart

#[test]
#[serial]
fn restart_after_a_crash_in_the_middle_of_a_reorganization_loads_the_old_chain() {
    with_temp_datadir(|| {
        let (mut chain, roots) = mined_chain(3);
        let orig = chain.chain.clone();
        storage::save_chain(&mut chain).expect("save chain");

        // The crash left the new branch (two blocks) Active next to the old one,
        // one old block demoted, and the journal in the Applying phase.
        let x2 = bad_block(&orig[1]);
        let x3 = bad_block(&x2);
        {
            let store = BlockStore::open_default().unwrap();
            store.write_block(&x2, BlockStatus::Active).unwrap();
            store.write_block(&x3, BlockStatus::Active).unwrap();
            store
                .set_status(&orig[3].hash, BlockStatus::ValidFork)
                .unwrap();
        }
        reorg_journal::write(&journal(
            Phase::Applying,
            &[orig[2].hash.clone(), orig[3].hash.clone()],
            &[x2.hash.clone(), x3.hash.clone()],
        ))
        .unwrap();
        // The process died: nothing of the in-memory node is left (this also
        // releases the state database).
        drop(chain);

        let loaded = storage::load_chain().expect("restart");
        assert_eq!(
            hashes(&loaded.chain),
            hashes(&orig),
            "the old chain is loaded"
        );
        let tip = loaded.chain[3].clone();
        assert_state_at(&loaded, &tip, &roots[3]);
        assert!(loaded.fault().is_none());
        assert!(reorg_journal::read().unwrap().is_none());
    });
}
