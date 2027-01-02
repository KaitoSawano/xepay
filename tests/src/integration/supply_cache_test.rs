// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! `Blockchain::circulating_supply_fast` (`SupplyIndex`) must give the same number as the plain
//! sum `circulating_supply` in every situation that changes the chain vector: a block appended, a
//! reorganization to a shorter or a different chain, a replaced tip, a saturated total.

use serial_test::serial;
use std::sync::Mutex;
use xepay::block::Block;
use xepay::blockchain::Blockchain;

static ENV_MUTEX: Mutex<()> = Mutex::new(());

fn with_temp_datadir<F: FnOnce()>(f: F) {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().expect("tempdir failed");
    std::env::set_var("XEPC_DATADIR", dir.path());
    f();
    std::env::remove_var("XEPC_DATADIR");
}

/// A block that only carries what the supply reads: index, hash and subsidy.
fn block(index: u64, hash: &str, subsidy: u64) -> Block {
    let mut b = Block::genesis();
    b.index = index;
    b.hash = hash.to_string();
    b.subsidy = subsidy;
    b.uncles.clear();
    b
}

fn same(chain: &Blockchain, why: &str) {
    assert_eq!(
        chain.circulating_supply_fast(),
        chain.circulating_supply(),
        "{}",
        why
    );
}

#[test]
#[serial]
fn a_new_chain_and_an_appended_block_give_the_plain_sum() {
    with_temp_datadir(|| {
        let mut chain = Blockchain::new();
        same(&chain, "genesis only");
        for i in 1..=20u64 {
            chain.chain.push(block(i, &format!("a{}", i), i * 1_000));
            same(&chain, "after one more block");
        }
        // asking twice changes nothing; 1,000 + 2,000 + ... + 20,000 = 210,000
        same(&chain, "asked again");
        let genesis = chain.chain[0].subsidy;
        assert_eq!(chain.circulating_supply_fast(), genesis + 210_000);
    });
}

#[test]
#[serial]
fn a_reorganization_to_a_shorter_or_a_different_chain_is_followed() {
    with_temp_datadir(|| {
        let mut chain = Blockchain::new();
        for i in 1..=10u64 {
            chain.chain.push(block(i, &format!("a{}", i), 100 + i));
        }
        same(&chain, "ten blocks");

        // shorter chain
        chain.chain.truncate(6);
        same(&chain, "truncated to six blocks");

        // a different chain of the same length: the tip has another hash and subsidy
        chain.chain.pop();
        chain.chain.push(block(5, "b5", 7_777));
        same(&chain, "tip replaced by a sibling");

        // a longer different branch on top of the replaced tip
        chain.chain.push(block(6, "b6", 1));
        chain.chain.push(block(7, "b7", 2));
        same(&chain, "longer branch");

        // the same length and tip hash with a changed tip subsidy is noticed too
        let last = chain.chain.len() - 1;
        chain.chain[last].subsidy = 999;
        same(&chain, "tip subsidy changed");
        // genesis + (101 + 102 + 103 + 104) + 7,777 + 1 + 999
        let genesis = chain.chain[0].subsidy;
        assert_eq!(
            chain.circulating_supply_fast(),
            genesis + 410 + 7_777 + 1 + 999
        );
    });
}

#[test]
#[serial]
fn a_total_that_does_not_fit_saturates_like_the_plain_sum() {
    with_temp_datadir(|| {
        let mut chain = Blockchain::new();
        chain.chain.push(block(1, "big1", u64::MAX));
        same(&chain, "one huge subsidy");
        chain.chain.push(block(2, "big2", u64::MAX));
        chain.chain.push(block(3, "big3", 5));
        same(&chain, "saturated");
        assert_eq!(chain.circulating_supply_fast(), u64::MAX);
        // going back below the limit is followed
        chain.chain.truncate(1);
        same(&chain, "back to genesis");
        assert!(chain.circulating_supply_fast() < u64::MAX);
    });
}
