// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Monetary policy and arithmetic safety on the consensus paths.
//!
//! The XEPAY economy is fixed: 15 XEPC per block, reduced by 10% (9/10, rounded
//! down) every 5,200,000 blocks, at most 780,000,000 XEPC. These tests pin the
//! schedule, recompute the total emission with the same integer arithmetic as
//! the node, and check that every arithmetic failure on a consensus path is an
//! error and never a wrapped or silently capped value.

use serial_test::serial;
use std::sync::Mutex;
use xepay::block::Block;
use xepay::blockchain::{compute_retarget, max_supply, timestamp_secs, Blockchain};
use xepay::consensus::{rules, spec};
use xepay::validation;

static ENV_MUTEX: Mutex<()> = Mutex::new(());

fn with_temp_datadir<F: FnOnce()>(f: F) {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().expect("tempdir failed");
    std::env::set_var("XEPC_DATADIR", dir.path());
    f();
    std::env::remove_var("XEPC_DATADIR");
}

const START: u32 = 0x1d00ffff; // an nbits value far below the limit (room to ease)

/// A header with the given consensus numbers (nothing else matters here).
fn block_with(index: u64, subsidy: u64, fees: u64, reward: u64) -> Block {
    let mut b = Block::genesis();
    b.index = index;
    b.subsidy = subsidy;
    b.total_fees = fees;
    b.reward = reward;
    b.uncles.clear();
    b
}

// ------------------------------------------------------ monetary policy

#[test]
fn the_monetary_parameters_are_the_xepay_ones() {
    assert_eq!(spec::ALD_PER_XEPC, 100_000_000);
    assert_eq!(spec::INITIAL_REWARD, 15 * spec::ALD_PER_XEPC);
    assert_eq!(spec::REWARD_REDUCTION_NUMERATOR, 9);
    assert_eq!(spec::REWARD_REDUCTION_DENOMINATOR, 10);
    assert_eq!(spec::SUBSIDY_HALVING_INTERVAL, 5_200_000);
    assert_eq!(spec::UNCLE_REWARD_DIVISOR, 32);
    assert_eq!(spec::POW_TARGET_SPACING_SECS, 15);
    assert_eq!(spec::MAX_SUPPLY_XEPC, 780_000_000);
    assert_eq!(spec::MAX_SUPPLY, 780_000_000 * 100_000_000);
    assert_eq!(Blockchain::calculate_reward(0), 1_500_000_000); // 15 XEPC
}

#[test]
fn the_reward_drops_by_exactly_ten_percent_at_every_era() {
    let interval = spec::SUBSIDY_HALVING_INTERVAL;
    let mut expected = spec::INITIAL_REWARD;
    for era in 0..40u64 {
        let first = era * interval;
        let last = first + interval - 1;
        assert_eq!(
            Blockchain::calculate_reward(first),
            expected,
            "first block of era {}",
            era
        );
        assert_eq!(
            Blockchain::calculate_reward(last),
            expected,
            "last block of era {}",
            era
        );
        // Rounded down at every step, with integers only.
        expected = expected * spec::REWARD_REDUCTION_NUMERATOR / spec::REWARD_REDUCTION_DENOMINATOR;
    }
    // The boundary itself, written out.
    assert_eq!(Blockchain::calculate_reward(interval - 1), 1_500_000_000);
    assert_eq!(Blockchain::calculate_reward(interval), 1_350_000_000);
    assert_eq!(Blockchain::calculate_reward(2 * interval), 1_215_000_000);
}

#[test]
fn the_total_emission_is_exact_and_stays_below_the_cap() {
    let interval = spec::SUBSIDY_HALVING_INTERVAL;
    let mut total: u128 = 0;
    let mut nonzero_eras = 0u64;
    let mut last_nonzero = (0u64, 0u64);
    let mut first_zero_era = None;
    for era in 0..400u64 {
        let reward = Blockchain::calculate_reward(era * interval);
        if reward == 0 {
            first_zero_era = Some(era);
            break;
        }
        total = total
            .checked_add(u128::from(reward) * u128::from(interval))
            .expect("the total fits in u128");
        nonzero_eras += 1;
        last_nonzero = (era, reward);
    }
    assert_eq!(nonzero_eras, 185);
    assert_eq!(last_nonzero, (184, 1), "the last era pays 1 ALD per block");
    assert_eq!(first_zero_era, Some(185));
    // 779,999,957.88 XEPC, 42.12 XEPC below the maximum supply.
    assert_eq!(total, 77_999_995_788_000_000);
    assert_eq!(u128::from(spec::MAX_SUPPLY) - total, 4_212_000_000);
    assert!(total < u128::from(spec::MAX_SUPPLY));
    // 185 eras of 15 seconds blocks, about 457 years.
    let years = nonzero_eras as f64 * interval as f64 * 15.0 / 86_400.0 / 365.25;
    assert!((456.0..458.0).contains(&years), "{} years", years);
    // Far in the future the reward is zero, without a panic or a long loop.
    assert_eq!(Blockchain::calculate_reward(185 * interval - 1), 1);
    assert_eq!(Blockchain::calculate_reward(185 * interval), 0);
    assert_eq!(Blockchain::calculate_reward(u64::MAX), 0);
}

#[test]
fn a_block_with_no_subsidy_can_still_be_paid_by_its_fees() {
    let height = 185 * spec::SUBSIDY_HALVING_INTERVAL; // first era without subsidy
    let b = block_with(height, 0, 5_000, 5_000);
    assert!(validation::rule_block_subsidy(&b).is_ok());
    assert!(validation::rule_block_reward(&b).is_ok());
    // Fees are not new money: the reward may not exceed the fees.
    let greedy = block_with(height, 0, 5_000, 5_001);
    assert!(validation::rule_block_reward(&greedy).is_err());
    // A subsidy where the schedule says zero is refused.
    let wrong = block_with(height, 1, 0, 1);
    assert!(validation::rule_block_subsidy(&wrong).is_err());
}

#[test]
fn a_block_that_claims_more_than_the_schedule_is_rejected() {
    let ok = block_with(10, spec::INITIAL_REWARD, 100, spec::INITIAL_REWARD + 100);
    assert!(validation::rule_block_subsidy(&ok).is_ok());
    assert!(validation::rule_block_reward(&ok).is_ok());

    let more_subsidy = block_with(10, spec::INITIAL_REWARD + 1, 0, spec::INITIAL_REWARD + 1);
    assert!(validation::rule_block_subsidy(&more_subsidy).is_err());

    let more_reward = block_with(10, spec::INITIAL_REWARD, 100, spec::INITIAL_REWARD + 101);
    assert!(validation::rule_block_reward(&more_reward).is_err());

    // A claimed reward of u64::MAX with fees: the sum overflows and is refused.
    let overflow = block_with(10, spec::INITIAL_REWARD, u64::MAX, u64::MAX);
    assert!(validation::rule_block_reward(&overflow).is_err());
}

#[test]
fn uncle_rewards_are_paid_out_of_the_subsidy_and_create_no_extra_coins() {
    let subsidy = spec::INITIAL_REWARD;
    let fees = 12_345u64;
    for n in 0..=spec::UNCLE_REWARD_DIVISOR as usize {
        let paid = Block::uncles_total_for(subsidy, n).expect("no overflow");
        assert!(paid <= subsidy, "{} uncles take more than the subsidy", n);
        let mut b = block_with(10, subsidy, fees, 0);
        b.uncles = vec![Block::genesis(); n];
        let miner = validation::expected_block_reward(&b).expect("reward");
        assert_eq!(miner, subsidy - paid + fees);
        // Miner net + uncle miners = subsidy + fees: no coin beyond the subsidy.
        assert_eq!(
            u128::from(miner) + u128::from(paid),
            u128::from(subsidy) + u128::from(fees)
        );
    }
    // More uncles than the divisor would pay out more than the subsidy: refused.
    let mut too_many = block_with(10, subsidy, 0, 0);
    too_many.uncles = vec![Block::genesis(); spec::UNCLE_REWARD_DIVISOR as usize + 1];
    assert!(validation::expected_block_reward(&too_many).is_err());
    // And the multiplication itself cannot overflow silently.
    assert_eq!(Block::uncles_total_for(u64::MAX, 33), None);
}

// ------------------------------------------------------- supply cap

#[test]
#[serial]
fn the_cumulative_supply_cap_is_enforced_without_wrapping() {
    with_temp_datadir(|| {
        let mut chain = Blockchain::new();
        // Exactly the cap is fine, one ALD more is not.
        chain.chain[0].subsidy = max_supply();
        assert!(validation::rule_total_supply(&chain).is_ok());
        chain.chain[0].subsidy = max_supply() + 1;
        assert!(validation::rule_total_supply(&chain).is_err());

        // Two subsidies of u64::MAX would wrap to a tiny number with a plain
        // addition. The sum is capped upwards instead, so it is refused.
        chain.chain[0].subsidy = u64::MAX;
        let mut second = chain.chain[0].clone();
        second.index = 1;
        chain.chain.push(second);
        assert_eq!(chain.circulating_supply(), u64::MAX);
        assert!(validation::rule_total_supply(&chain).is_err());
    });
}

// ----------------------------------------------- chainwork and difficulty

#[test]
fn cumulative_chainwork_that_overflows_is_an_error() {
    let work = Block::compute_work(START);
    assert!(work >= 1);
    // The miner side: no block can be built on top of a chainwork at the limit.
    let e = Block::new_for(
        1,
        "p".to_string(),
        0,
        0,
        START,
        Vec::new(),
        "m".to_string(),
        u128::MAX,
    )
    .expect_err("overflow must be an error");
    assert!(e.contains("chainwork"), "{}", e);
    assert!(Block::new_for(
        1,
        "p".to_string(),
        0,
        0,
        START,
        Vec::new(),
        "m".to_string(),
        0
    )
    .is_ok());

    // The validation side says the same, and the exact limit is still fine.
    let mut prev = Block::genesis();
    prev.chainwork = u128::MAX - work;
    let mut cur = Block::genesis();
    cur.index = prev.index + 1;
    cur.nbits = START;
    cur.chainwork = u128::MAX;
    assert!(validation::rule_block_chainwork(&prev, &cur).is_ok());
    prev.chainwork = u128::MAX - work + 1;
    assert!(validation::rule_block_chainwork(&prev, &cur).is_err());
}

#[test]
fn retarget_input_that_is_unusable_or_extreme_never_panics() {
    assert_eq!(compute_retarget(START, 0, 36_000), START);
    assert_eq!(compute_retarget(START, 36_000, 0), START);
    // Huge numbers are clamped to the 0.25x..4x range, without overflow.
    let _ = compute_retarget(START, u64::MAX, 1);
    let _ = compute_retarget(START, u64::MAX, u64::MAX);
    let _ = compute_retarget(START, 1, u64::MAX);
}

#[test]
fn a_retarget_window_that_runs_backwards_keeps_the_difficulty() {
    if spec::current_network() == spec::Network::Regtest {
        return; // regtest never retargets
    }
    let tip = rules::xephash_activation_height() + spec::RETARGET_INTERVAL_BLOCKS;
    // Timestamps that DEcrease with the height (never produced by a valid
    // chain): the span is negative. It must not wrap into a huge unsigned span
    // (that would ease the difficulty by the maximum): it is "no usable
    // measurement" and the difficulty stays.
    let backwards = |h: u64| -> Option<u128> { Some((10_000_000u128 - h as u128) * 15_000) };
    assert_eq!(Blockchain::nbits_after_view(tip, START, &backwards), START);
}

#[test]
fn integer_conversions_do_not_truncate() {
    // A timestamp far beyond i64 saturates, it does not wrap to a small or
    // negative number.
    assert_eq!(timestamp_secs(u128::MAX), i64::MAX);
    assert_eq!(timestamp_secs(1_500), 1);
    assert_eq!(timestamp_secs(0), 0);
}

// ------------------------------------------- block index and header limits
//
// Values that come from a peer (a claimed height, a header index) can be
// u64::MAX. A plain `+ 1` panics in a debug build and wraps to 0 in a release
// build; each case below must give an error or a harmless value in both.

#[test]
#[serial]
fn mining_on_a_tip_with_the_largest_index_is_an_error() {
    with_temp_datadir(|| {
        let mut chain = Blockchain::new();
        chain.chain.last_mut().unwrap().index = u64::MAX;
        let e = chain
            .mine_pending()
            .expect_err("no block can follow index u64::MAX");
        assert!(e.contains("overflow"), "{}", e);
    });
}

#[test]
fn the_download_window_survives_a_peer_that_claims_the_largest_height() {
    use xepay::p2p::sync::{SyncState, BLOCK_DOWNLOAD_WINDOW};
    let mut sync = SyncState::new();
    sync.best_known_height = u64::MAX; // `best_known_height + 1` wrapped to 0
    let (start, end) = sync.download_window_from(10);
    assert_eq!(start, 10);
    assert_eq!(
        end,
        10 + BLOCK_DOWNLOAD_WINDOW,
        "the window is still one window long"
    );

    // A start at the very end of the range gives an empty window, not a wrap.
    let (start, end) = sync.download_window_from(u64::MAX);
    assert_eq!((start, end), (u64::MAX, u64::MAX));
}

#[test]
fn a_header_with_the_largest_index_is_not_the_parent_of_index_zero() {
    use xepay::p2p::header_tree::HeaderTree;
    // `p.index + 1 == cur.index` wrapped: index u64::MAX looked like the parent
    // of a header with index 0, so the best path went through both.
    let header = |name: &str, index: u64, parent: &str, work: u128| {
        let mut b = Block::genesis();
        b.index = index;
        b.hash = name.to_string();
        b.previous_hash = parent.to_string();
        b.chainwork = work;
        b.transactions.clear();
        b
    };
    let mut t = HeaderTree::new();
    assert!(t.insert(header("A", u64::MAX, "ROOT", 5)));
    assert!(t.insert(header("B", 0, "A", 9)));
    t.refresh_best();
    let path: Vec<String> = t.best_path().into_iter().map(|b| b.hash).collect();
    assert_eq!(path, vec!["B".to_string()], "B must not be connected to A");
}

// ------------------------------------------------------ account balances

#[test]
#[serial]
fn the_immature_balance_adds_up_without_wrapping() {
    use std::collections::BTreeMap;
    use xepay::ed25519::{address, keypair::KeyPair};
    use xepay::storage::Account;
    with_temp_datadir(|| {
        let mut chain = Blockchain::new();
        let kp = KeyPair::generate().expect("keypair");
        let addr = address::address_from_public_key(&kp.public_key).expect("address");
        let now = 100u64;
        assert!(
            rules::coinbase_maturity_at(now) > 0,
            "rewards must take time to mature"
        );
        // Two entries that are both still immature. Their sum does not fit u64:
        // `sum()` panicked (debug) or wrapped to 4 (release).
        let mut immature = BTreeMap::new();
        immature.insert(now, u64::MAX);
        immature.insert(now - 1, 5u64);
        chain
            .state
            .update_account(
                &addr,
                &Account {
                    nonce: 0,
                    balance: 0,
                    immature_rewards: immature,
                    code: Vec::new(),
                    storage: BTreeMap::new(),
                    auth_hash: Vec::new(),
                },
            )
            .expect("write account");
        assert_eq!(chain.state.immature_balance_of(&addr, now), u64::MAX);
        // The same account in the total balance: saturated, not wrapped.
        assert_eq!(chain.state.balance_of(&addr), u64::MAX);
    });
}

// ---------------------------------------- mature / immature / total balance
//
// `balance_of`, `mature_balance_at` and `immature_balance_of` are read-only
// views. They saturate at `u64::MAX` instead of failing, which is safe because
// (a) every credit that builds the state is checked, and (b) all the coins of
// all accounts together never exceed `MAX_SUPPLY`, which is far below
// `u64::MAX`. A spend is decided by `apply_tx_to_account` on the stored
// `balance` after `settle_maturity` (both checked), never by these views.

/// The coinbase maturity around height 100; the heights below sit within a few
/// blocks of it, so the tests need it to be the same at all of them.
fn maturity_for_tests() -> u64 {
    let m = rules::coinbase_maturity_at(100);
    assert!(m > 0, "rewards must take time to mature");
    for h in [0, 100, 100 + m - 1, 100 + m, 101 + m] {
        assert_eq!(
            rules::coinbase_maturity_at(h),
            m,
            "one maturity expected at height {}",
            h
        );
    }
    m
}

fn account_with(chain: &mut Blockchain, balance: u64, immature: &[(u64, u64)]) -> String {
    use std::collections::BTreeMap;
    use xepay::ed25519::{address, keypair::KeyPair};
    use xepay::storage::Account;
    let kp = KeyPair::generate().expect("keypair");
    let addr = address::address_from_public_key(&kp.public_key).expect("address");
    chain
        .state
        .update_account(
            &addr,
            &Account {
                nonce: 0,
                balance,
                immature_rewards: immature.iter().copied().collect::<BTreeMap<u64, u64>>(),
                code: Vec::new(),
                storage: BTreeMap::new(),
                auth_hash: Vec::new(),
            },
        )
        .expect("write account");
    addr
}

#[test]
#[serial]
fn mature_immature_and_total_balance_split_at_the_maturity_height() {
    with_temp_datadir(|| {
        let mut chain = Blockchain::new();
        let m = maturity_for_tests();
        let now = 100 + m;
        // 100 is mature exactly now; `now` was minted now and is not.
        let addr = account_with(&mut chain, 1_000, &[(100, 50), (now, 70)]);

        assert_eq!(chain.state.mature_balance_at(&addr, now), 1_050);
        assert_eq!(chain.state.immature_balance_of(&addr, now), 70);
        assert_eq!(chain.state.balance_of(&addr), 1_120);
        // One block earlier the first reward is still immature.
        assert_eq!(chain.state.mature_balance_at(&addr, now - 1), 1_000);
        assert_eq!(chain.state.immature_balance_of(&addr, now - 1), 120);
        // Whatever the height, the two parts add up to the total.
        for h in [0, 100, now - 1, now, now + m, u64::MAX] {
            assert_eq!(
                chain.state.mature_balance_at(&addr, h) + chain.state.immature_balance_of(&addr, h),
                chain.state.balance_of(&addr),
                "height {}",
                h
            );
        }
        // An unknown address has nothing.
        assert_eq!(chain.state.mature_balance_at("unknown", now), 0);
    });
}

#[test]
#[serial]
fn the_largest_valid_balance_is_reported_exactly() {
    with_temp_datadir(|| {
        let mut chain = Blockchain::new();
        let m = maturity_for_tests();
        let reward = spec::MAX_SUPPLY / 3;
        // All the coins of the chain on one account: part spendable, part matured now.
        let addr = account_with(&mut chain, spec::MAX_SUPPLY - reward, &[(100, reward)]);
        assert_eq!(
            chain.state.mature_balance_at(&addr, 100 + m),
            spec::MAX_SUPPLY
        );
        assert_eq!(chain.state.balance_of(&addr), spec::MAX_SUPPLY);
        assert_eq!(chain.state.immature_balance_of(&addr, 100 + m), 0);
    });
}

#[test]
#[serial]
fn a_mature_balance_that_would_overflow_saturates_and_never_wraps() {
    with_temp_datadir(|| {
        let mut chain = Blockchain::new();
        let m = maturity_for_tests();
        // Not reachable with a valid state (see the next test); a wrapped sum
        // would be a tiny number, which would look like an almost empty account.
        let addr = account_with(&mut chain, u64::MAX - 2, &[(100, 5), (101, 1)]);
        assert_eq!(chain.state.mature_balance_at(&addr, 101 + m), u64::MAX);
        // Only the first reward matured at this height: still over the top.
        assert_eq!(chain.state.mature_balance_at(&addr, 100 + m), u64::MAX);
        assert_eq!(chain.state.balance_of(&addr), u64::MAX);
        // The views are read-only: the stored account is unchanged.
        assert_eq!(
            chain.state.get_account(&addr).unwrap().unwrap().balance,
            u64::MAX - 2
        );
    });
}

#[test]
fn the_supply_cap_leaves_a_large_margin_below_the_balance_type() {
    // The invariant behind the saturation: no valid account (or sum of
    // accounts) can come anywhere near u64::MAX. Even one hundred times the
    // whole supply fits.
    assert!((spec::MAX_SUPPLY as u128) * 100 < u64::MAX as u128);
}
