// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

use xepay::blockchain::{self, Blockchain};

#[test]
fn reward_era_0() {
    let r = Blockchain::calculate_reward(0);
    assert_eq!(r, blockchain::initial_reward());
}

#[test]
fn reward_era_1() {
    // The reward is reduced by 10% per era, so era 1 is 90% of era 0.
    let r = Blockchain::calculate_reward(blockchain::subsidy_halving_interval());
    let expected = blockchain::initial_reward()
        .saturating_mul(blockchain::reward_reduction_numerator())
        / blockchain::reward_reduction_denominator();
    assert_eq!(r, expected);
}

#[test]
fn reward_era_2() {
    // Era 2 is 90% of era 1, which is 81% of era 0.
    let r = Blockchain::calculate_reward(blockchain::subsidy_halving_interval() * 2);
    let era1 = blockchain::initial_reward()
        .saturating_mul(blockchain::reward_reduction_numerator())
        / blockchain::reward_reduction_denominator();
    let expected = era1.saturating_mul(blockchain::reward_reduction_numerator())
        / blockchain::reward_reduction_denominator();
    assert_eq!(r, expected);
}

#[test]
fn reward_has_no_era_limit_and_reaches_zero_by_itself() {
    let interval = blockchain::subsidy_halving_interval();
    // The reward never grows from one era to the next ...
    let mut previous = Blockchain::calculate_reward(0);
    let mut reached_zero = false;
    for era in 1..400u64 {
        let r = Blockchain::calculate_reward(interval * era);
        assert!(r <= previous, "era {} pays more than era {}", era, era - 1);
        if r == 0 {
            reached_zero = true;
        }
        previous = r;
    }
    // ... it reaches 0 on its own (there is no cap on the number of eras) and stays there.
    assert!(reached_zero);
    assert_eq!(Blockchain::calculate_reward(u64::MAX), 0);
}

// A scheduled change of the era length must never re-measure the past: the
// reductions that already happened stay, otherwise the reward would jump back
// up and the supply cap would break.
#[test]
fn changing_the_era_length_keeps_past_reductions() {
    use xepay::consensus::rules::{self, RuleEra};
    let base = rules::BASE_RULES.subsidy_halving_interval;
    let schedule = [RuleEra {
        activation_height: 3 * base + 7,
        rules: rules::RuleSet {
            subsidy_halving_interval: base * 2,
            ..rules::BASE_RULES
        },
    }];
    // Before the change: one reduction per base era.
    assert_eq!(rules::reward_reductions_in(&schedule, 0), 0);
    assert_eq!(rules::reward_reductions_in(&schedule, base), 1);
    assert_eq!(rules::reward_reductions_in(&schedule, 3 * base + 6), 3);
    // At the change nothing steps back: still 3 reductions.
    assert_eq!(rules::reward_reductions_in(&schedule, 3 * base + 7), 3);
    // The new era length counts from the activation height.
    assert_eq!(
        rules::reward_reductions_in(&schedule, 3 * base + 7 + 2 * base - 1),
        3
    );
    assert_eq!(
        rules::reward_reductions_in(&schedule, 3 * base + 7 + 2 * base),
        4
    );
    // Without a schedule it is the plain division.
    assert_eq!(rules::reward_reductions_in(&[], 5 * base + 1), 5);
    // The count never decreases with the height.
    let mut last = 0;
    for h in (0..12 * base).step_by((base / 3) as usize) {
        let r = rules::reward_reductions_in(&schedule, h);
        assert!(r >= last);
        last = r;
    }
}
