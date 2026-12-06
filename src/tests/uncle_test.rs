// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Uncle blocks: a stale block can be included by a later block of the main
//! chain. Its miner is paid `subsidy / UNCLE_REWARD_DIVISOR` OUT OF the
//! subsidy of the including block, so a block never creates more than its
//! subsidy and `MAX_SUPPLY` stays exact.
//!
//! The mainnet rules are used (uncles from height 50,000, legacy proof of work
//! below the Xephash activation at 60,000). On another network these tests
//! return early, because their heights only make sense on mainnet.

use serial_test::serial;
use std::sync::Mutex;
use xepay::block::Block;
use xepay::blockchain::Blockchain;
use xepay::consensus::rules;
use xepay::consensus::spec::{self, Network};
use xepay::ed25519::{address, keypair::KeyPair};
use xepay::pow;
use xepay::transaction::Transaction;
use xepay::validation;

/// Easiest regtest target: a header hash meets it after about 500 tries.
const EASY: u32 = 0x207fffff;
/// A height inside the uncle window of mainnet (activation 50,000, Xephash 60,000).
const BASE: u64 = 55_000;

static ENV_MUTEX: Mutex<()> = Mutex::new(());

fn with_temp_datadir<F: FnOnce()>(f: F) {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().expect("tempdir failed");
    std::env::set_var("XEPC_DATADIR", dir.path());
    f();
    std::env::remove_var("XEPC_DATADIR");
}

fn on_mainnet() -> bool {
    spec::current_network() == Network::Main
}

fn new_address() -> String {
    let kp = KeyPair::generate().expect("keypair");
    address::address_from_public_key_bech32(&kp.public_key).expect("address")
}

/// A header-only block that meets its (easy) proof of work.
fn mined_uncle(index: u64, prev_hash: &str, mined_for: &str, tag: u64) -> Block {
    let mut u = Block::genesis_unmined_for(spec::current_network());
    u.index = index;
    u.previous_hash = prev_hash.to_string();
    u.mined_for = mined_for.to_string();
    u.transactions.clear();
    u.uncles.clear();
    u.nversion = rules::block_version_at(index);
    u.nbits = EASY;
    u.timestamp = 1_700_000_000_000 + tag as u128;
    u.uncles_hash = Block::compute_uncles_hash(&[]);
    u.nonce = 0;
    loop {
        u.hash = u.calculate_hash();
        if pow::block_meets_pow(&u) {
            return u;
        }
        u.nonce += 1;
        assert!(u.nonce < 1_000_000, "could not mine an easy uncle");
    }
}

/// A block that includes `uncles` (the hash and the reward are set by `with_uncles`).
fn container(index: u64, subsidy: u64, fees: u64, uncles: Vec<Block>) -> Block {
    Block::new_for(
        index,
        "p".repeat(64),
        subsidy,
        fees,
        EASY,
        Vec::new(),
        "miner".into(),
        0,
    )
    .expect("block")
    .with_uncles(uncles)
}

/// Set the uncles of `b` as they are, WITHOUT the clean-up of `with_uncles`,
/// but with a matching `uncles_hash` (so only the rule under test can fail).
fn set_raw_uncles(b: &mut Block, uncles: Vec<Block>) {
    b.uncles = uncles;
    b.uncles_hash = Block::compute_uncles_hash(&b.uncles);
}

/// A header-only chain 0..=tip with unique hashes and the easy difficulty.
fn chain_to(tip: u64) -> Blockchain {
    let mut chain = Blockchain::new();
    let genesis = chain.chain[0].clone();
    for i in 1..=tip {
        let mut b = genesis.clone();
        b.index = i;
        b.transactions.clear();
        b.uncles.clear();
        b.nbits = EASY;
        b.nversion = rules::block_version_at(i);
        b.hash = format!("{:064x}", i);
        b.previous_hash = chain.chain.last().unwrap().hash.clone();
        chain.chain.push(b);
    }
    chain
}

fn fork_of(chain: &Blockchain, index: u64, tag: u64, miner: &str) -> Block {
    let parent = chain.chain[(index - 1) as usize].hash.clone();
    mined_uncle(index, &parent, miner, tag)
}

fn code_of<T>(r: Result<T, validation::ValidationError>) -> &'static str {
    match r {
        Ok(_) => "ok",
        Err(e) => e.code,
    }
}

fn total_of(chain: &Blockchain, addr: &str) -> u64 {
    let acc = chain
        .state
        .get_account(addr)
        .unwrap()
        .expect("account exists");
    acc.immature_rewards
        .values()
        .fold(acc.balance, |s, v| s + *v)
}

// ----------------------------------------------------------------------
// Reward arithmetic
// ----------------------------------------------------------------------

#[test]
fn uncle_reward_is_one_thirty_second_of_the_subsidy() {
    assert_eq!(spec::UNCLE_REWARD_DIVISOR, 32);
    let subsidy = 15 * spec::ALD_PER_XEPC;
    assert_eq!(Block::uncle_reward_for(subsidy), subsidy / 32);
    assert_eq!(
        Block::uncles_total_for(subsidy, 2),
        Some(2 * (subsidy / 32))
    );
    // At most two uncles can never take the whole subsidy.
    for s in [0u64, 1, 31, 32, 33, 1_000, subsidy, u64::MAX] {
        let paid = Block::uncles_total_for(s, rules::MAX_UNCLES_PER_BLOCK).expect("no overflow");
        assert!(paid <= s, "uncle rewards must come out of the subsidy");
    }
}

#[test]
fn uncle_rewards_come_out_of_the_subsidy_not_on_top() {
    if !on_mainnet() {
        return;
    }
    let subsidy = 15 * spec::ALD_PER_XEPC;
    let fees = 1_000;
    let u1 = mined_uncle(BASE + 3, &"1".repeat(64), "a1", 1);
    let u2 = mined_uncle(BASE + 4, &"2".repeat(64), "a2", 2);
    let b = container(BASE + 10, subsidy, fees, vec![u1, u2]);

    let each = subsidy / 32;
    assert_eq!(
        b.subsidy, subsidy,
        "the subsidy field stays the full subsidy (it is the new money)"
    );
    assert_eq!(
        b.reward,
        subsidy - 2 * each + fees,
        "the miner gets the subsidy minus the uncle rewards plus the fees"
    );
    // What is paid in total is exactly subsidy + fees: nothing is created on top.
    assert_eq!(b.reward + 2 * each, subsidy + fees);
    assert_eq!(validation::expected_block_reward(&b).unwrap(), b.reward);
    assert!(validation::rule_block_reward(&b).is_ok());
    assert_eq!(b.hash, b.calculate_hash());

    // A miner who keeps the full reward while including uncles is rejected.
    let mut greedy = b.clone();
    greedy.reward += 1;
    greedy.hash = greedy.calculate_hash();
    assert_eq!(code_of(validation::rule_block_reward(&greedy)), "E046");
}

#[test]
fn a_block_without_uncles_keeps_the_old_reward_rule() {
    if !on_mainnet() {
        return;
    }
    let subsidy = 15 * spec::ALD_PER_XEPC;
    let b = container(BASE + 10, subsidy, 7, Vec::new());
    assert_eq!(b.reward, subsidy + 7);
    assert!(validation::rule_block_reward(&b).is_ok());
    assert_eq!(b.uncles_hash, Block::compute_uncles_hash(&[]));
}

#[test]
fn the_uncles_are_committed_to_by_the_block_hash() {
    if !on_mainnet() {
        return;
    }
    let subsidy = 15 * spec::ALD_PER_XEPC;
    let u1 = mined_uncle(BASE + 3, &"1".repeat(64), "a1", 1);
    let u1b = mined_uncle(BASE + 3, &"1".repeat(64), "a1", 9);
    let none = container(BASE + 10, subsidy, 0, Vec::new());
    let one = container(BASE + 10, subsidy, 0, vec![u1.clone()]);
    let other = container(BASE + 10, subsidy, 0, vec![u1b]);
    assert_ne!(none.uncles_hash, one.uncles_hash);
    assert_ne!(one.uncles_hash, other.uncles_hash);
    // The hash covers the uncles through uncles_hash (the timestamp is shared
    // by construction only when it is the same millisecond, so compare the
    // header hash through a fixed copy).
    let mut a = one.clone();
    let mut b = one.clone();
    b.uncles_hash = other.uncles_hash.clone();
    a.hash = a.calculate_hash();
    b.hash = b.calculate_hash();
    assert_ne!(a.hash, b.hash, "uncles_hash is part of the header hash");
}

// ----------------------------------------------------------------------
// Header rules (E070 - E076)
// ----------------------------------------------------------------------

#[test]
fn uncles_are_not_allowed_before_activation() {
    let mut b = Block::new_for(10, "p".repeat(64), 1, 0, EASY, Vec::new(), "m".into(), 0).unwrap();
    b.uncles = vec![Block::genesis_unmined_for(spec::current_network())];
    assert_eq!(code_of(validation::rule_block_uncles_header(&b)), "E070");
    let mut c = Block::new_for(10, "p".repeat(64), 1, 0, EASY, Vec::new(), "m".into(), 0).unwrap();
    c.uncles_hash = "x".into();
    assert_eq!(code_of(validation::rule_block_uncles_header(&c)), "E070");
    let d = Block::new_for(10, "p".repeat(64), 1, 0, EASY, Vec::new(), "m".into(), 0).unwrap();
    assert!(validation::rule_block_uncles_header(&d).is_ok());
}

#[test]
fn header_rules_accept_a_good_uncle_and_reject_every_defect() {
    if !on_mainnet() {
        return;
    }
    let subsidy = 15 * spec::ALD_PER_XEPC;
    let idx = BASE + 10;
    let good = mined_uncle(BASE + 6, &"1".repeat(64), "a1", 1);
    let ok = container(idx, subsidy, 0, vec![good.clone()]);
    assert!(validation::rule_block_uncles_header(&ok).is_ok());

    // Too many uncles.
    let many: Vec<Block> = (0..3)
        .map(|i| mined_uncle(BASE + 6, &"1".repeat(64), "a1", 10 + i))
        .collect();
    let mut b = ok.clone();
    set_raw_uncles(&mut b, many);
    assert_eq!(code_of(validation::rule_block_uncles_header(&b)), "E070");

    // The commitment does not match the uncles.
    let mut b = ok.clone();
    b.uncles_hash = "0".repeat(64);
    assert_eq!(code_of(validation::rule_block_uncles_header(&b)), "E071");

    // Too far back (depth 7 with a limit of 6) and not behind the block at all.
    let far = mined_uncle(idx - 7, &"1".repeat(64), "a1", 2);
    let mut b = ok.clone();
    set_raw_uncles(&mut b, vec![far]);
    assert_eq!(code_of(validation::rule_block_uncles_header(&b)), "E072");
    let same = mined_uncle(idx, &"1".repeat(64), "a1", 3);
    let mut b = ok.clone();
    set_raw_uncles(&mut b, vec![same]);
    assert_eq!(code_of(validation::rule_block_uncles_header(&b)), "E072");
    // The deepest allowed uncle (depth 6) is accepted.
    let edge = mined_uncle(idx - 6, &"1".repeat(64), "a1", 4);
    let mut b = ok.clone();
    set_raw_uncles(&mut b, vec![edge]);
    assert!(validation::rule_block_uncles_header(&b).is_ok());

    // An uncle is a bare header: no transactions.
    let mut fat = good.clone();
    fat.transactions.push(Transaction::coinbase("x".into()));
    let mut b = ok.clone();
    set_raw_uncles(&mut b, vec![fat]);
    assert_eq!(code_of(validation::rule_block_uncles_header(&b)), "E073");

    // The hash must match the header.
    let mut bad_hash = good.clone();
    bad_hash.mined_for = "someone-else".into();
    let mut b = ok.clone();
    set_raw_uncles(&mut b, vec![bad_hash]);
    assert_eq!(code_of(validation::rule_block_uncles_header(&b)), "E074");

    // The proof of work must meet the uncle's own target.
    let mut weak = good.clone();
    weak.nbits = 0x1d00ffff; // a target a single try practically never meets
    weak.hash = weak.calculate_hash();
    let mut b = ok.clone();
    set_raw_uncles(&mut b, vec![weak]);
    assert_eq!(code_of(validation::rule_block_uncles_header(&b)), "E075");

    // The same uncle twice.
    let mut b = ok.clone();
    set_raw_uncles(&mut b, vec![good.clone(), good.clone()]);
    assert_eq!(code_of(validation::rule_block_uncles_header(&b)), "E076");
}

// ----------------------------------------------------------------------
// Ancestry rules (E077 - E079) and selection
// ----------------------------------------------------------------------

#[test]
#[serial]
fn ancestry_accepts_a_child_of_an_ancestor() {
    if !on_mainnet() {
        return;
    }
    with_temp_datadir(|| {
        let chain = chain_to(BASE + 11);
        let next = chain.chain.len() as u64;
        let u = fork_of(&chain, BASE + 8, 1, &new_address());
        let b = container(next, 15 * spec::ALD_PER_XEPC, 0, vec![u]);
        assert!(validation::rule_block_uncles_header(&b).is_ok());
        assert!(validation::rule_block_uncle_ancestry(&chain, &b).is_ok());
    });
}

#[test]
#[serial]
fn ancestry_rejects_every_defect() {
    if !on_mainnet() {
        return;
    }
    with_temp_datadir(|| {
        let mut chain = chain_to(BASE + 11);
        let next = chain.chain.len() as u64;
        let subsidy = 15 * spec::ALD_PER_XEPC;
        let miner = new_address();
        let good = fork_of(&chain, BASE + 8, 1, &miner);

        // A block of the chain itself is not an uncle.
        let mut on_chain = chain.chain[(BASE + 8) as usize].clone();
        on_chain.previous_hash = chain.chain[(BASE + 7) as usize].hash.clone();
        on_chain.mined_for = miner.clone();
        let mut b = container(next, subsidy, 0, Vec::new());
        set_raw_uncles(&mut b, vec![on_chain]);
        assert_eq!(
            code_of(validation::rule_block_uncle_ancestry(&chain, &b)),
            "E078"
        );

        // Not a child of an ancestor.
        let mut orphan = good.clone();
        orphan.previous_hash = "f".repeat(64);
        let mut b = container(next, subsidy, 0, Vec::new());
        set_raw_uncles(&mut b, vec![orphan]);
        assert_eq!(
            code_of(validation::rule_block_uncle_ancestry(&chain, &b)),
            "E077"
        );

        // It must use the difficulty of its height.
        let mut easier = good.clone();
        easier.nbits = 0x2100ffff;
        let mut b = container(next, subsidy, 0, Vec::new());
        set_raw_uncles(&mut b, vec![easier]);
        assert_eq!(
            code_of(validation::rule_block_uncle_ancestry(&chain, &b)),
            "E078"
        );

        // Its miner address must be valid.
        let mut nobody = good.clone();
        nobody.mined_for = "not-an-address".into();
        let mut b = container(next, subsidy, 0, Vec::new());
        set_raw_uncles(&mut b, vec![nobody]);
        assert_eq!(
            code_of(validation::rule_block_uncle_ancestry(&chain, &b)),
            "E049"
        );

        // Already included by an earlier block.
        chain.chain[(BASE + 10) as usize].uncles = vec![good.clone()];
        let b = container(next, subsidy, 0, vec![good.clone()]);
        assert_eq!(
            code_of(validation::rule_block_uncle_ancestry(&chain, &b)),
            "E079"
        );
    });
}

#[test]
#[serial]
fn selection_takes_the_two_oldest_valid_forks_and_skips_the_rest() {
    if !on_mainnet() {
        return;
    }
    with_temp_datadir(|| {
        let mut chain = chain_to(BASE + 11);
        let next = chain.chain.len() as u64;
        let m = new_address();
        let f1 = fork_of(&chain, BASE + 6, 1, &m);
        let f2 = fork_of(&chain, BASE + 8, 2, &m);
        let f3 = fork_of(&chain, BASE + 9, 3, &m);
        let too_deep = fork_of(&chain, BASE + 2, 4, &m); // 10 blocks back
        let mut wrong_parent = fork_of(&chain, BASE + 7, 5, &m);
        wrong_parent.previous_hash = "e".repeat(64);
        wrong_parent.hash = wrong_parent.calculate_hash();
        let forks = vec![f3.clone(), wrong_parent, f2.clone(), too_deep, f1.clone()];

        let picked = chain.select_uncles(&forks, next);
        let hashes: Vec<&str> = picked.iter().map(|b| b.hash.as_str()).collect();
        assert_eq!(hashes, vec![f1.hash.as_str(), f2.hash.as_str()]);

        // Once f1 is in the chain it is not offered again.
        chain.chain[(BASE + 10) as usize].uncles = vec![f1.clone()];
        let picked = chain.select_uncles(&forks, next);
        let hashes: Vec<&str> = picked.iter().map(|b| b.hash.as_str()).collect();
        assert_eq!(hashes, vec![f2.hash.as_str(), f3.hash.as_str()]);

        // No forks, no uncles.
        assert!(chain.select_uncles(&[], next).is_empty());
    });
}

// ----------------------------------------------------------------------
// The state: who is paid what, and how much money is created
// ----------------------------------------------------------------------

#[test]
#[serial]
fn connecting_a_block_with_uncles_pays_everyone_and_creates_exactly_the_subsidy() {
    if !on_mainnet() {
        return;
    }
    with_temp_datadir(|| {
        let mut chain = chain_to(BASE + 11);
        let next = chain.chain.len() as u64;
        let subsidy = Blockchain::calculate_reward(next);
        let (nephew, a1, a2) = (new_address(), new_address(), new_address());
        let f1 = fork_of(&chain, BASE + 6, 1, &a1);
        let f2 = fork_of(&chain, BASE + 8, 2, &a2);

        let uncles = chain.select_uncles(&[f1, f2], next);
        assert_eq!(uncles.len(), 2);
        let (txs, fees, root) = chain
            .build_block_candidate_with_uncles(Vec::new(), &nephew, next, subsidy, &uncles)
            .expect("candidate");
        assert_eq!(fees, 0);
        let prev = chain.chain.last().unwrap().clone();
        let block = Block::new_for(
            next,
            prev.hash.clone(),
            subsidy,
            fees,
            EASY,
            txs,
            nephew.clone(),
            prev.chainwork,
        )
        .expect("block")
        .with_uncles(uncles)
        .with_state_root(root);
        assert!(validation::rule_block_reward(&block).is_ok());

        // connect_block checks the uncle ancestry, the state root declared in the
        // header and that the block created exactly its subsidy.
        chain.connect_block(&block).expect("connect");

        let each = subsidy / 32;
        assert_eq!(total_of(&chain, &a1), each);
        assert_eq!(total_of(&chain, &a2), each);
        assert_eq!(total_of(&chain, &nephew), subsidy - 2 * each);
        assert_eq!(
            total_of(&chain, &a1) + total_of(&chain, &a2) + total_of(&chain, &nephew),
            subsidy,
            "the three payouts add up to the subsidy and nothing more"
        );
    });
}

#[test]
#[serial]
fn connecting_a_block_that_reuses_an_uncle_fails() {
    if !on_mainnet() {
        return;
    }
    with_temp_datadir(|| {
        let mut chain = chain_to(BASE + 11);
        let next = chain.chain.len() as u64;
        let subsidy = Blockchain::calculate_reward(next);
        let u = fork_of(&chain, BASE + 8, 1, &new_address());
        // An earlier block already carries this uncle.
        chain.chain[(BASE + 10) as usize].uncles = vec![u.clone()];
        let block = container(next, subsidy, 0, vec![u]);
        let err = chain
            .connect_block(&block)
            .expect_err("a reused uncle must be refused");
        assert!(err.contains("E079"), "unexpected error: {}", err);
    });
}

#[test]
fn uncle_rules_are_rule_parameters_and_the_divisor_is_a_genesis_parameter() {
    // The reward divisor is part of the genesis commitment (it shapes the
    // emission); how many uncles a block may carry and how far back they may lie
    // are scheduled rules.
    assert_eq!(rules::BASE_RULES.max_uncles_per_block, 2);
    assert_eq!(rules::BASE_RULES.max_uncle_depth, 6);
    assert_eq!(
        rules::max_uncles_per_block_at(0),
        0,
        "the genesis block has no uncles"
    );
    assert_eq!(
        rules::max_uncles_per_block_at(1),
        0,
        "no uncles before the activation height"
    );
    assert_eq!(rules::max_uncles_per_block_at(u64::MAX), 2);
}
