// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! A branch with more cumulative chainwork must be able to get into a full
//! header tree, be followed by the block downloader, and take the chain through
//! the normal chain selection (`SyncState::process_block` -> reorganization),
//! even when the whole tree is made of a lighter best branch.

use serial_test::serial;
use std::sync::Mutex;
use std::time::Duration;
use xepay::block::Block;
use xepay::blockchain::Blockchain;
use xepay::p2p::header_tree::{Admit, HeaderTree};
use xepay::p2p::sync::{rollback_to_height, switch_branch, BlockOutcome, SyncState};

use super::branch_support::{mine_for_pow, miner_address};

static ENV_MUTEX: Mutex<()> = Mutex::new(());

fn with_temp_datadir<F: FnOnce()>(f: F) {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().expect("tempdir failed");
    std::env::set_var("XEPC_DATADIR", dir.path());
    f();
    std::env::remove_var("XEPC_DATADIR");
}

/// A header that hangs off `parent` and carries the given work.
fn header(name: &str, index: u64, parent: &str, work: u128) -> Block {
    let mut b = Block::genesis();
    b.index = index;
    b.hash = format!("{}{}", name, index);
    b.previous_hash = parent.to_string();
    b.chainwork = work;
    b.transactions.clear();
    b
}

#[test]
#[serial]
fn a_heavier_competitor_is_stored_downloaded_and_wins_the_chain_selection() {
    with_temp_datadir(|| {
        // Our chain: blocks 1..=3. The competitor leaves it at block 1 and has
        // the blocks 2..=5, so it has more work. It is made by mining on a
        // rolled back chain; then our own branch is put back (the pattern of
        // reorg_recovery_test).
        let mut chain = Blockchain::new();
        for _ in 0..3 {
            chain.mine_pending().expect("our block");
        }
        let ours: Vec<Block> = chain.chain.clone();
        std::thread::sleep(Duration::from_millis(20));
        rollback_to_height(&mut chain, 1).expect("rollback");
        // The competitor is mined for a payable address and meets its proof of
        // work (also with `skip-pow`): its blocks go through the full block
        // validation below.
        let miner = miner_address();
        for _ in 0..4 {
            mine_for_pow(&mut chain, &miner);
        }
        let rival: Vec<Block> = chain.chain[2..].to_vec(); // heights 2..=5
        assert_eq!(rival.len(), 4);
        assert_ne!(rival[0].hash, ours[2].hash);
        switch_branch(&mut chain, 1, &ours[2..]).expect("back to our branch");
        assert_eq!(chain.height(), 3);
        let our_work = chain.total_chainwork();
        assert!(
            rival[3].chainwork > our_work,
            "the competitor must have more work"
        );

        // The header tree is full of a LIGHT branch on top of our tip: six
        // headers whose work grows up to half of what the competitor will have.
        let step = (rival[3].chainwork - our_work) / 12;
        assert!(step >= 1, "block work is too small for this test");
        let mut t = HeaderTree::new();
        let max = 6usize;
        {
            let in_chain =
                |h: u64, hash: &str| chain.chain.get(h as usize).is_some_and(|b| b.hash == hash);
            for k in 0..6u64 {
                let parent = if k == 0 {
                    ours[3].hash.clone()
                } else {
                    format!("J{}", 3 + k)
                };
                let h = header("J", 4 + k, &parent, our_work + (k as u128 + 1) * step);
                assert_eq!(t.insert_bounded(h, max, &in_chain), Admit::Added);
            }
            t.refresh_best();
            assert_eq!(t.len(), max);

            // The competitor's headers arrive. The first ones have LESS work than
            // the light branch's tip, the last one has more. All must get in.
            for (i, b) in rival.iter().enumerate() {
                assert_eq!(
                    t.insert_bounded(b.clone(), max, &in_chain),
                    Admit::Added,
                    "competitor header {} was refused",
                    b.index
                );
                assert!(t.len() <= max);
                t.refresh_best();
                if i == 0 {
                    // Lighter than the light branch: it does not lead yet.
                    assert!(t.path_tip().unwrap().hash.starts_with('J'));
                }
            }
            // Every stored header is connected to the tree or to our chain.
            for b in t.all_headers() {
                assert!(
                    t.contains(&b.previous_hash) || in_chain(b.index - 1, &b.previous_hash),
                    "{} lost its parent",
                    b.hash
                );
            }
        }

        // The competitor is the best branch now, as one connected path.
        let path = t.best_path();
        assert_eq!(
            path.iter().map(|b| b.hash.clone()).collect::<Vec<_>>(),
            rival.iter().map(|b| b.hash.clone()).collect::<Vec<_>>()
        );
        assert!(
            t.path_tip().unwrap().chainwork > our_work,
            "the downloader follows it"
        );

        // The downloader asks for blocks from the first one we do not hold,
        // which is below our height, and it finds each header by height.
        let in_chain =
            |h: u64, hash: &str| chain.chain.get(h as usize).is_some_and(|b| b.hash == hash);
        assert_eq!(t.first_missing_height(&in_chain), Some(2));
        let mut sync = SyncState::new();
        sync.best_known_height = 5;
        let (start, end) = sync.download_window_from(2);
        assert_eq!((start, end), (2, 6));
        for h in start..end {
            let hdr = t.path_at_height(h).expect("a header for every height");
            assert_eq!(hdr.hash, rival[(h - 2) as usize].hash);
            // At height 2 and 3 we hold OTHER blocks, so these are downloaded.
            assert_ne!(
                chain.chain.get(h as usize).map(|b| b.hash.clone()),
                Some(hdr.hash.clone())
            );
        }

        // The blocks arrive and go through the normal chain selection: the
        // branch is stored while it is lighter and takes the chain over when it
        // has more work.
        let mut outcomes = Vec::new();
        for b in &rival {
            outcomes.push(
                SyncState::process_block(&mut chain, b.clone(), Some(1), &mut sync)
                    .expect("process_block"),
            );
        }
        assert!(
            outcomes
                .iter()
                .any(|o| matches!(o, BlockOutcome::Reorganized)),
            "no reorganization happened: {:?}",
            outcomes
                .iter()
                .map(|o| format!("{:?}", o))
                .collect::<Vec<_>>()
        );
        assert_eq!(chain.height(), 5);
        assert_eq!(chain.chain[5].hash, rival[3].hash);
        assert!(chain.fault().is_none());
    });
}
