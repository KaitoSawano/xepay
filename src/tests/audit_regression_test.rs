// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Boundary cases found in the code audit: uncle rewards and rule schedules.

use xepay::block::Block;
use xepay::consensus::rules::{self, RuleEra};
use xepay::consensus::spec;

#[test]
fn uncle_rewards_never_exceed_the_subsidy_at_the_divisor() {
    let divisor = spec::UNCLE_REWARD_DIVISOR as usize;
    for subsidy in [0u64, 1, 31, 32, 33, 1_500_000_000, u64::MAX] {
        let paid = Block::uncles_total_for(subsidy, divisor).expect("no overflow at the divisor");
        assert!(paid <= subsidy, "subsidy {}: paid {}", subsidy, paid);
    }
    // More uncles than the divisor can overflow or exceed the subsidy: the
    // arithmetic reports it instead of wrapping.
    assert_eq!(Block::uncles_total_for(u64::MAX, usize::MAX), None);
}

#[test]
fn a_schedule_cannot_allow_more_uncles_than_the_reward_divisor() {
    let ok = rules::RuleSet {
        max_uncles_per_block: spec::UNCLE_REWARD_DIVISOR as usize,
        ..rules::BASE_RULES
    };
    let too_many = rules::RuleSet {
        max_uncles_per_block: spec::UNCLE_REWARD_DIVISOR as usize + 1,
        ..rules::BASE_RULES
    };
    assert!(rules::validate_schedule_in(&[RuleEra {
        activation_height: 10,
        rules: ok
    }])
    .is_ok());
    assert!(rules::validate_schedule_in(&[RuleEra {
        activation_height: 10,
        rules: too_many
    }])
    .is_err());
}

// ---- state reset crash marker ----

fn empty_account(balance: u64) -> xepay::storage::Account {
    xepay::storage::Account {
        nonce: 0,
        balance,
        immature_rewards: std::collections::BTreeMap::new(),
        code: Vec::new(),
        storage: std::collections::BTreeMap::new(),
        auth_hash: Vec::new(),
    }
}

/// `StateDB::reset()` writes an impossible tip (height `u64::MAX`, hash
/// "rebuilding") before it deletes anything, and leaves it in place until a
/// rebuild writes the real tip. A process that dies in between therefore
/// finds a tip that matches no block, so the startup code (`recover_state`)
/// can only take its "full rebuild" branch: the height is neither equal to,
/// nor behind, nor one ahead of any real chain tip.
#[test]
fn reset_leaves_a_marker_tip_that_matches_no_block_and_survives_a_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s");
    {
        let mut db = xepay::storage::StateDB::open(&path).unwrap();
        db.begin_block().unwrap();
        db.update_account("alice", &empty_account(10)).unwrap();
        let root = db.pending_root().unwrap();
        db.commit_block(1, "h1", &root).unwrap();
        assert_eq!(db.tip().unwrap().height, 1);

        db.reset().unwrap();
        assert_eq!(db.account_count(), 0);
        let marker = db.tip().expect("the marker must be present after reset");
        assert_eq!(marker.height, u64::MAX);
        assert_eq!(marker.hash, "rebuilding");
    }
    // Simulated crash right after the reset: reopen the same directory.
    let db = xepay::storage::StateDB::open(&path).unwrap();
    assert_eq!(db.account_count(), 0);
    let marker = db.tip().expect("the marker must survive a reopen");
    assert_eq!(marker.height, u64::MAX);
    // No real tip can be equal to, or one ahead of, the marker.
    assert_ne!(marker.height, 0);
    assert!(marker.height.checked_add(1).is_none());
}

// ---- timestamp conversion ----

#[test]
fn timestamp_seconds_conversion_is_checked() {
    use xepay::blockchain::timestamp_secs;
    assert_eq!(timestamp_secs(0), 0);
    assert_eq!(timestamp_secs(1_796_119_200_000), 1_796_119_200);
    assert_eq!(timestamp_secs(999), 0);
    // A value that does not fit in i64 saturates; it must never wrap negative.
    assert_eq!(timestamp_secs(u128::MAX), i64::MAX);
    assert_eq!(timestamp_secs((i64::MAX as u128 + 1) * 1000), i64::MAX);
    assert!(timestamp_secs(u128::MAX) > 0);
}
