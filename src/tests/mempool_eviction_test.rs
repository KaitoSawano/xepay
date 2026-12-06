// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Admission into a full mempool is planned first and applied only when the
//! WHOLE plan works: a rejected newcomer leaves the mempool exactly as it was.

use xepay::blockchain::Blockchain;
use xepay::transaction::Transaction;

/// A synthetic entry. Only the fields that decide size and fee rate matter
/// here; every sender name below has 3 letters, so all entries have the same
/// size and the fee rate is exactly `fee / size`.
fn tx(from: &str, nonce: u64, fee: u64) -> Transaction {
    Transaction {
        txid: format!("{}-{}", from, nonce),
        from: from.to_string(),
        to: "dest".to_string(),
        amount: 1,
        fee,
        nonce,
        note: String::new(),
        public_key: vec![0u8; 32],
        signature: vec![0u8; 64],
        next_auth_hash: vec![0u8; 20],
        output_script: String::new(),
    }
}

fn size(t: &Transaction) -> usize {
    Blockchain::tx_size_bytes(t)
}

/// Fee that gives exactly `rate` per byte for a transaction like `tx()`.
fn fee_for_rate(rate: u64) -> u64 {
    rate * size(&tx("aaa", 0, 0)) as u64
}

#[test]
fn a_failing_second_victim_means_nothing_is_evicted() {
    // Three senders, rates 1, 5 and 9. The mempool is full (3 entries).
    let pool = vec![
        tx("low", 0, fee_for_rate(1)),
        tx("mid", 0, fee_for_rate(5)),
        tx("hig", 0, fee_for_rate(9)),
    ];
    let before: Vec<String> = pool.iter().map(|t| t.txid.clone()).collect();

    // The newcomer pays rate 4: it beats "low" (1 + bump) but NOT "mid" (5).
    // With room for only 2 entries it would have to evict both "low" and
    // "mid" to fit; the first eviction is possible, the second is not.
    let newcomer = tx("new", 0, fee_for_rate(4));
    let plan = Blockchain::plan_eviction(&pool, &newcomer, size(&newcomer), 2, usize::MAX);
    assert!(plan.is_none(), "the plan must fail as a whole");
    // The planner never changes the pool.
    assert_eq!(
        pool.iter().map(|t| t.txid.clone()).collect::<Vec<_>>(),
        before
    );

    // With room for 3 entries (one slot to free) the same newcomer is fine:
    // exactly one victim, the cheapest.
    let plan = Blockchain::plan_eviction(&pool, &newcomer, size(&newcomer), 3, usize::MAX);
    assert_eq!(plan, Some(vec![0]));
}

#[test]
fn every_victim_must_be_beaten_by_the_rbf_bump() {
    let pool = vec![
        tx("low", 0, fee_for_rate(100)),
        tx("hig", 0, fee_for_rate(200)),
    ];
    // Equal rate is not enough, 10% more is (bump = max(1, rate * 10 / 100)).
    let equal = tx("new", 0, fee_for_rate(100));
    assert!(Blockchain::plan_eviction(&pool, &equal, size(&equal), 2, usize::MAX).is_none());
    let nine = tx("new", 0, fee_for_rate(109));
    assert!(Blockchain::plan_eviction(&pool, &nine, size(&nine), 2, usize::MAX).is_none());
    let ten = tx("new", 0, fee_for_rate(110));
    assert_eq!(
        Blockchain::plan_eviction(&pool, &ten, size(&ten), 2, usize::MAX),
        Some(vec![0])
    );
}

#[test]
fn only_the_last_nonce_of_a_sender_is_a_victim_and_then_the_previous_one() {
    // Sender "s" has nonces 0 (cheap) and 1 (dearer). The cheap nonce 0 must
    // not be evicted first: nonce 1 depends on it.
    let pool = vec![
        tx("sss", 0, fee_for_rate(1)),
        tx("sss", 1, fee_for_rate(3)),
        tx("ttt", 0, fee_for_rate(50)),
    ];
    let newcomer = tx("new", 0, fee_for_rate(10));
    // Free two slots: nonce 1 goes first (the tail), then nonce 0 becomes the
    // tail of "s" and goes second. "t" is never needed.
    let plan = Blockchain::plan_eviction(&pool, &newcomer, size(&newcomer), 2, usize::MAX).unwrap();
    assert_eq!(plan, vec![1, 0]);
}

#[test]
fn the_newcomers_own_transactions_are_never_victims() {
    let pool = vec![tx("mee", 0, fee_for_rate(1)), tx("oth", 0, fee_for_rate(2))];
    let newcomer = tx("mee", 1, fee_for_rate(100));
    let plan = Blockchain::plan_eviction(&pool, &newcomer, size(&newcomer), 2, usize::MAX);
    assert_eq!(plan, Some(vec![1])); // "other", never "me"
                                     // If only the newcomer's own entries could be evicted, there is no plan.
    let only_mine = vec![tx("mee", 0, fee_for_rate(1))];
    assert!(
        Blockchain::plan_eviction(&only_mine, &newcomer, size(&newcomer), 1, usize::MAX).is_none()
    );
}

#[test]
fn the_byte_limit_is_planned_like_the_count_limit() {
    let t0 = tx("aaa", 0, fee_for_rate(1));
    let one = size(&t0);
    let pool = vec![tx("aaa", 0, fee_for_rate(1)), tx("b", 0, fee_for_rate(2))];
    let newcomer = tx("new", 0, fee_for_rate(50));
    // Room for two entries in bytes: one must go.
    let plan = Blockchain::plan_eviction(&pool, &newcomer, one, usize::MAX, 2 * one);
    assert_eq!(plan, Some(vec![0]));
    // Room for three: nothing to evict, an empty plan.
    let plan = Blockchain::plan_eviction(&pool, &newcomer, one, usize::MAX, 3 * one);
    assert_eq!(plan, Some(vec![]));
}
