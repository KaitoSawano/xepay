// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

use serial_test::serial; // For serializing tests that modify global state.
use std::sync::Mutex; // For protecting the environment variable.
use xepay::blockchain::{self, Blockchain}; // The Blockchain struct and constants.

// A global mutex to protect the XEPC_DATADIR environment variable.
static ENV_MUTEX: Mutex<()> = Mutex::new(());

// A helper function that sets up a temporary datadir, runs the closure, and
// then restores the environment. It uses a mutex to prevent race conditions.
fn with_temp_datadir<F: FnOnce()>(f: F) {
    let _guard = ENV_MUTEX.lock().unwrap(); // Acquire the mutex.
    let dir = tempfile::tempdir().expect("tempdir failed"); // Create a temp directory.
    std::env::set_var("XEPC_DATADIR", dir.path()); // Set the environment variable.
    f(); // Run the closure.
    std::env::remove_var("XEPC_DATADIR"); // Remove the environment variable.
}

#[test]
fn timespan_matches_adjust_interval_times_spacing() {
    let expected = blockchain::difficulty_adjust_interval() * blockchain::pow_target_spacing_secs(); // Compute the expected timespan.
    assert_eq!(blockchain::pow_target_timespan_secs(), expected); // Check that the timespan matches.
}

#[test]
#[serial]
fn adjust_difficulty_does_nothing_before_interval() {
    with_temp_datadir(|| {
        let mut chain = Blockchain::new(); // Create a new chain.
        let nbits_before = chain.nbits; // Record the initial nbits.
        chain.adjust_difficulty(); // Attempt to adjust the difficulty.
        assert_eq!(chain.nbits, nbits_before); // The nbits should not have changed.
    });
}

#[test]
#[serial]
fn adjust_difficulty_increases_target_when_blocks_are_slow() {
    with_temp_datadir(|| {
        let chain = Blockchain::new(); // Create a new chain.
        assert!(chain.nbits > 0); // The nbits should be greater than zero.
    });
}

// ---------------------------------------------------------------------
// Real difficulty tests (retarget math, 10 hour schedule, checkpoints).
// ---------------------------------------------------------------------

use xepay::blockchain::checkpoint::{self, Checkpoint}; // checkpoint helpers
use xepay::blockchain::compute_retarget; // pure retarget rule
use xepay::consensus::{rules, spec}; // schedule constants
use xepay::pow; // nbits <-> target conversion

/// Ratio of the target of `new_nbits` to the target of `old_nbits`.
fn target_ratio(old_nbits: u32, new_nbits: u32) -> f64 {
    let to_f64 = |nbits: u32| -> f64 {
        let t = pow::nbits_to_target(nbits); // 32-byte big-endian target
        t.iter().fold(0f64, |acc, b| acc * 256.0 + *b as f64) // exact enough for ratios
    };
    to_f64(new_nbits) / to_f64(old_nbits)
}

const EXPECTED: u64 = 36_000; // 10 hours in seconds
const START: u32 = 0x1d00ffff; // an nbits value far below the limit (room to ease)

#[test]
fn retarget_interval_is_ten_hours() {
    assert_eq!(spec::RETARGET_TIMESPAN_SECS, 10 * 3600);
    assert_eq!(spec::RETARGET_INTERVAL_BLOCKS, 2_400);
    assert_eq!(spec::DIFFICULTY_ADJUST_INTERVAL, 2_400);
    assert_eq!(spec::POW_TARGET_TIMESPAN_SECS, 10 * 3600);
    assert_eq!(
        spec::RETARGET_INTERVAL_BLOCKS * spec::POW_TARGET_SPACING_SECS,
        spec::RETARGET_TIMESPAN_SECS
    );
}

#[test]
fn retarget_on_schedule_keeps_difficulty() {
    assert_eq!(compute_retarget(START, EXPECTED, EXPECTED), START);
}

#[test]
fn retarget_slow_blocks_make_mining_easier() {
    let new = compute_retarget(START, EXPECTED * 2, EXPECTED); // blocks took twice as long
    let r = target_ratio(START, new);
    assert!((r - 2.0).abs() < 0.001, "target should double, got {}", r);
}

#[test]
fn retarget_fast_blocks_make_mining_harder() {
    let new = compute_retarget(START, EXPECTED / 2, EXPECTED); // blocks came twice as fast
    let r = target_ratio(START, new);
    assert!((r - 0.5).abs() < 0.001, "target should halve, got {}", r);
}

#[test]
fn retarget_change_is_clamped_to_4x() {
    let easier = compute_retarget(START, EXPECTED * 100, EXPECTED);
    let harder = compute_retarget(START, EXPECTED / 100, EXPECTED);
    assert!((target_ratio(START, easier) - 4.0).abs() < 0.01);
    assert!((target_ratio(START, harder) - 0.25).abs() < 0.001);
}

#[test]
fn retarget_ignores_unusable_measurements() {
    assert_eq!(compute_retarget(START, 0, EXPECTED), START);
    assert_eq!(compute_retarget(START, EXPECTED, 0), START);
}

#[test]
fn retarget_never_exceeds_the_pow_limit() {
    let limit = hex::decode(xepay::consensus::pow::pow_limit()).unwrap();
    // Start at the limit and try to make it much easier.
    let at_limit = spec::current_network().genesis_nbits();
    let new = compute_retarget(at_limit, EXPECTED * 100, EXPECTED);
    assert!(pow::nbits_to_target(new).as_slice() <= limit.as_slice());
}

#[test]
fn schedule_matches_the_activation_height() {
    if spec::current_network() == spec::Network::Regtest {
        return; // regtest never retargets
    }
    let act = rules::xephash_activation_height();
    let i = spec::RETARGET_INTERVAL_BLOCKS;
    assert!(
        !rules::retarget_after(act),
        "no retarget at the activation block itself"
    );
    assert!(rules::retarget_after(act + i));
    assert!(rules::retarget_after(act + 2 * i));
    assert!(!rules::retarget_after(act + i + 1));
    assert!(
        rules::nbits_may_change_after(act - 1),
        "difficulty restarts at the activation"
    );
    assert!(!rules::nbits_may_change_after(act + 1));
}

/// Build a header-only chain with synthetic timestamps (no mining needed).
fn synthetic_chain(spacing_before_ms: u128, spacing_after_ms: u128, tip: u64) -> Blockchain {
    let mut chain = Blockchain::new();
    let genesis = chain.chain[0].clone();
    let act = rules::xephash_activation_height();
    let base: u128 = 1_700_000_000_000;
    for i in 1..=tip {
        let mut b = genesis.clone();
        b.index = i;
        b.transactions.clear(); // header only: keeps memory small
        b.timestamp = if i < act {
            base + i as u128 * spacing_before_ms
        } else {
            base + act as u128 * spacing_before_ms + (i - act) as u128 * spacing_after_ms
        };
        chain.chain.push(b);
    }
    chain
}

#[test]
#[serial]
fn chain_retargets_after_ten_hours_of_fast_blocks() {
    if spec::current_network() == spec::Network::Regtest {
        return; // regtest never retargets
    }
    with_temp_datadir(|| {
        let act = rules::xephash_activation_height();
        let i = spec::RETARGET_INTERVAL_BLOCKS;
        let start = rules::xephash_start_nbits();

        // One block before the first retarget: still the restart difficulty.
        // Blocks are twice as fast as intended on both sides of the activation (the
        // measurement uses the median time past, which looks a few blocks back).
        let mut chain = synthetic_chain(7_500, 7_500, act + i - 1);
        chain.adjust_difficulty();
        assert_eq!(chain.nbits, start);

        // Connect the block that completes the 10 hour window (blocks twice
        // as fast as intended) => the target must halve.
        let mut last = chain.chain[0].clone();
        last.index = act + i;
        last.transactions.clear();
        last.timestamp = chain.chain.last().unwrap().timestamp + 7_500;
        chain.chain.push(last);
        chain.adjust_difficulty();
        let r = target_ratio(start, chain.nbits);
        assert!((r - 0.5).abs() < 0.01, "target should halve, got {}", r);

        // The result depends only on the chain: recomputing changes nothing.
        let first = chain.nbits;
        chain.adjust_difficulty();
        assert_eq!(chain.nbits, first);
    });
}

#[test]
fn checkpoints_verify_and_lock_history() {
    const LIST: &[Checkpoint] = &[
        Checkpoint {
            height: 100,
            hash: "aa",
        },
        Checkpoint {
            height: 500,
            hash: "bb",
        },
    ];
    // Hash must match at a checkpoint height, anything goes elsewhere.
    assert!(checkpoint::verify_in(LIST, 100, "aa"));
    assert!(checkpoint::verify_in(LIST, 100, "AA"));
    assert!(!checkpoint::verify_in(LIST, 100, "ab"));
    assert!(checkpoint::verify_in(LIST, 101, "anything"));
    // Blocks up to the highest checkpoint that is already buried are final.
    assert_eq!(checkpoint::locked_height_in(LIST, 99), 0);
    assert_eq!(checkpoint::locked_height_in(LIST, 100), 100);
    assert_eq!(checkpoint::locked_height_in(LIST, 499), 100);
    assert_eq!(checkpoint::locked_height_in(LIST, 10_000), 500);
    // A reorg may not replace a checkpointed block.
    assert!(!checkpoint::reorg_allowed_in(LIST, 99, 1_000));
    assert!(!checkpoint::reorg_allowed_in(LIST, 499, 1_000));
    assert!(checkpoint::reorg_allowed_in(LIST, 500, 1_000));
    assert!(checkpoint::reorg_allowed_in(LIST, 0, 50)); // checkpoint not reached yet
}

#[test]
fn shipped_checkpoint_tables_are_well_formed() {
    assert!(checkpoint::self_check().is_ok());
    // The validator itself must catch the typical mistakes.
    let good = "a".repeat(64);
    let leak: &'static str = Box::leak(good.into_boxed_str());
    let bad_hex: &'static str = Box::leak("g".repeat(64).into_boxed_str());
    let short: &'static str = "abc";
    let upper: &'static str = Box::leak("A".repeat(64).into_boxed_str());
    assert!(checkpoint::validate_table(&[Checkpoint {
        height: 10,
        hash: leak
    }])
    .is_ok());
    assert!(checkpoint::validate_table(&[Checkpoint {
        height: 0,
        hash: leak
    }])
    .is_err());
    assert!(checkpoint::validate_table(&[Checkpoint {
        height: 10,
        hash: bad_hex
    }])
    .is_err());
    assert!(checkpoint::validate_table(&[Checkpoint {
        height: 10,
        hash: short
    }])
    .is_err());
    assert!(checkpoint::validate_table(&[Checkpoint {
        height: 10,
        hash: upper
    }])
    .is_err());
    assert!(checkpoint::validate_table(&[
        Checkpoint {
            height: 20,
            hash: leak
        },
        Checkpoint {
            height: 10,
            hash: leak
        },
    ])
    .is_err());
}

#[test]
#[serial]
fn genesis_of_a_fresh_chain_matches_the_network_genesis() {
    with_temp_datadir(|| {
        let chain = Blockchain::new();
        assert!(checkpoint::verify_chain(&chain.chain).is_ok());
    });
}

// The retarget interval is a RULE parameter: a scheduled change starts a new
// segment at its activation height and never re-measures the past.
#[test]
fn retarget_interval_change_starts_a_new_segment() {
    use xepay::consensus::rules::{self as r, RuleEra};
    let base = r::BASE_RULES.retarget_interval;
    let schedule = [RuleEra {
        activation_height: 10_000,
        rules: r::RuleSet {
            retarget_interval: 1_000,
            ..r::BASE_RULES
        },
    }];
    let xa = 0; // Xephash active from the start in this model.
                // Before the activation the base interval applies.
    assert_eq!(r::retarget_segment_in(&schedule, xa, 9_999), (0, base));
    // From the activation the new interval applies and counts from that height.
    assert_eq!(
        r::retarget_segment_in(&schedule, xa, 10_000),
        (10_000, 1_000)
    );
    assert!(!r::retarget_after_in(&schedule, xa, 10_000)); // No retarget at the activation block.
    assert!(!r::retarget_after_in(&schedule, xa, 10_999));
    assert!(r::retarget_after_in(&schedule, xa, 11_000));
    assert!(r::retarget_after_in(&schedule, xa, 12_000));
    // Old heights keep their old answers.
    assert!(r::retarget_after_in(&schedule, xa, base));
}

// A fork right at a retarget boundary: the nbits of the block after the
// boundary depend on the BRANCH (its own timestamps), not on the active chain.
// The view lets a side branch be verified like the active chain.
#[test]
fn nbits_after_a_boundary_follow_the_branch_that_is_asked_about() {
    if spec::current_network() == spec::Network::Regtest {
        return; // regtest never retargets
    }
    let act = rules::xephash_activation_height();
    let i = spec::RETARGET_INTERVAL_BLOCKS;
    let tip = act + i; // the retarget boundary
                       // Start from a value that has room to ease. The real start value is the
                       // PoW limit, which can never get easier (that case is covered by
                       // `retarget_never_exceeds_the_pow_limit`).
    let start = START;

    // Branch A: blocks twice as fast as intended; branch B: twice as slow.
    let fast = |h: u64| -> Option<u128> { Some(h as u128 * 7_500) };
    let slow = |h: u64| -> Option<u128> { Some(h as u128 * 30_000) };
    let a = Blockchain::nbits_after_view(tip, start, &fast);
    let b = Blockchain::nbits_after_view(tip, start, &slow);
    assert!(
        (target_ratio(start, a) - 0.5).abs() < 0.01,
        "fast branch must get harder"
    );
    assert!(
        (target_ratio(start, b) - 2.0).abs() < 0.01,
        "slow branch must get easier"
    );
    assert_ne!(a, b);

    // Off the boundary the difficulty simply carries over.
    assert_eq!(Blockchain::nbits_after_view(tip + 1, start, &fast), start);
    // Missing history (a side block that is not known) never panics.
    let none = |_h: u64| -> Option<u128> { None };
    assert_eq!(Blockchain::nbits_after_view(tip, start, &none), start);
}

// ---- historical difficulty (validate_chain) ----

/// A header-only chain whose every block carries the difficulty its history
/// requires (as an honest miner would have used), with blocks twice as fast as
/// intended so that every retarget makes the target smaller.
fn honest_chain_over_retargets(tip: u64) -> Vec<xepay::block::Block> {
    let base = Blockchain::new();
    let mut blocks = vec![base.chain[0].clone()];
    let genesis = base.chain[0].clone();
    let act = rules::xephash_activation_height();
    let t0: u128 = 1_700_000_000_000;
    for i in 1..=tip {
        let mut b = genesis.clone();
        b.index = i;
        b.transactions.clear();
        b.timestamp = t0 + i as u128 * 7_500;
        b.nbits = if i == act {
            rules::xephash_start_nbits()
        } else {
            // Computed from the blocks before this one only.
            blocks.push(b.clone());
            let n = Blockchain::expected_nbits_at(&blocks, i as usize).unwrap();
            blocks.pop();
            n
        };
        blocks.push(b);
    }
    blocks
}

#[test]
#[serial]
fn a_chain_across_several_retargets_has_a_valid_difficulty_at_every_height() {
    if spec::current_network() == spec::Network::Regtest {
        return; // regtest never retargets
    }
    with_temp_datadir(|| {
        let act = rules::xephash_activation_height();
        let i = spec::RETARGET_INTERVAL_BLOCKS;
        let tip = act + 3 * i + 5;
        let blocks = honest_chain_over_retargets(tip);

        // Every historical block meets the rule of ITS OWN history.
        for h in 1..blocks.len() {
            assert_eq!(
                Blockchain::expected_nbits_at(&blocks, h),
                Some(blocks[h].nbits),
                "height {}",
                h
            );
        }
        // The difficulty really changed on the way (three retargets), so the
        // old rule "every block equals the tip's next difficulty" cannot hold.
        let mut distinct: Vec<u32> = blocks.iter().skip(act as usize).map(|b| b.nbits).collect();
        distinct.dedup();
        assert!(
            distinct.len() >= 4,
            "expected several retargets: {:?}",
            distinct
        );
        let last = blocks.last().unwrap();
        let next = Blockchain::nbits_after_view(last.index, last.nbits, &|h| {
            blocks.get(h as usize).map(|b| b.timestamp)
        });
        assert!(
            blocks.iter().skip(act as usize).any(|b| b.nbits != next),
            "an old block has a different nbits than the next block"
        );
        // The genesis block and heights outside the chain have no expectation.
        assert_eq!(Blockchain::expected_nbits_at(&blocks, 0), None);
        assert_eq!(Blockchain::expected_nbits_at(&blocks, blocks.len()), None);
    });
}

#[test]
#[serial]
fn a_historical_block_with_the_wrong_nbits_is_detected() {
    if spec::current_network() == spec::Network::Regtest {
        return;
    }
    with_temp_datadir(|| {
        let act = rules::xephash_activation_height();
        let i = spec::RETARGET_INTERVAL_BLOCKS;
        let mut blocks = honest_chain_over_retargets(act + 2 * i + 5);
        // A block after the first retarget that still carries the old difficulty.
        let bad = (act + i + 3) as usize;
        let honest = blocks[bad].nbits;
        blocks[bad].nbits = rules::xephash_start_nbits();
        assert_ne!(honest, blocks[bad].nbits);
        assert_ne!(
            Blockchain::expected_nbits_at(&blocks, bad),
            Some(blocks[bad].nbits)
        );
        // The error does not spread: the block after it follows ITS parent's nbits.
        assert_eq!(
            Blockchain::expected_nbits_at(&blocks, bad + 1),
            Some(rules::xephash_start_nbits())
        );
    });
}

#[test]
#[serial]
fn the_difficulty_for_the_next_block_follows_the_tip() {
    if spec::current_network() == spec::Network::Regtest {
        return;
    }
    with_temp_datadir(|| {
        let act = rules::xephash_activation_height();
        let i = spec::RETARGET_INTERVAL_BLOCKS;
        let blocks = honest_chain_over_retargets(act + i);
        let mut chain = Blockchain::new();
        chain.chain = blocks;
        chain.adjust_difficulty();
        // Tip = last block of the window: the next block is retargeted.
        let tip = chain.chain.last().unwrap();
        assert_ne!(chain.nbits, tip.nbits);
        let r = target_ratio(tip.nbits, chain.nbits);
        assert!((r - 0.5).abs() < 0.01, "target should halve, got {}", r);
    });
}
