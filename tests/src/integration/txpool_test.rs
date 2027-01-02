// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! The transaction queue (`chain/src/txpool.rs`): a transaction with a later nonce waits instead of
//! being refused, and moves to the mempool when its turn comes. The mempool rules themselves are
//! unchanged (the first test checks that `add_transaction_checked` still refuses such a nonce).

use serial_test::serial;
use std::collections::BTreeMap;
use std::sync::Mutex;
use xepay::blockchain::Blockchain;
use xepay::ed25519::{address, keypair::KeyPair};
use xepay::storage::Account;
use xepay::transaction::Transaction;
use xepay::txpool::{
    Placement, MAX_NONCE_GAP, MAX_QUEUED_TXS, MAX_QUEUED_TXS_PER_SENDER, QUEUED_TX_LIFETIME_SECS,
};

static ENV_MUTEX: Mutex<()> = Mutex::new(());

fn with_temp_datadir<F: FnOnce()>(f: F) {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().expect("tempdir failed");
    std::env::set_var("XEPC_DATADIR", dir.path());
    f();
    std::env::remove_var("XEPC_DATADIR");
}

/// Put the account at `nonce` with `balance`, expecting the key that belongs to that nonce.
fn set_account(chain: &mut Blockchain, kp: &KeyPair, addr: &str, balance: u64, nonce: u64) {
    let auth_hash = if nonce == 0 {
        Vec::new()
    } else {
        let next_key = kp.key_at(nonce).expect("key");
        address::pubkey_hash20(&next_key.public_key)
            .expect("hash")
            .to_vec()
    };
    chain
        .state
        .update_account(
            addr,
            &Account {
                nonce,
                balance,
                immature_rewards: BTreeMap::new(),
                code: Vec::new(),
                storage: BTreeMap::new(),
                auth_hash,
            },
        )
        .expect("update account");
}

fn funded_pair(chain: &mut Blockchain, balance: u64) -> (KeyPair, String, String) {
    let kp = KeyPair::generate().expect("keypair");
    let to_kp = KeyPair::generate().expect("keypair");
    let from = address::address_from_public_key(&kp.public_key).expect("address");
    let to = address::address_from_public_key(&to_kp.public_key).expect("address");
    set_account(chain, &kp, &from, balance, 0);
    (kp, from, to)
}

fn signed_tx(kp: &KeyPair, from: &str, to: &str, amount: u64, fee: u64, nonce: u64) -> Transaction {
    let mut tx = Transaction::new(from, to, amount, fee, nonce);
    tx.sign(&kp.secret_key_hex()).expect("sign");
    tx
}

const RICH: u64 = 1_000_000_000_000;
const FEE: u64 = 1_000_000;

#[test]
#[serial]
fn the_plain_mempool_rule_is_unchanged() {
    with_temp_datadir(|| {
        let mut chain = Blockchain::new();
        let (kp, from, to) = funded_pair(&mut chain, RICH);
        let early = signed_tx(&kp, &from, &to, 1_000, FEE, 1);
        let err = chain
            .add_transaction_checked(early)
            .expect_err("nonce 1 before nonce 0");
        assert!(err.contains("E022"), "{}", err);
        assert!(chain.queued.is_empty());
    });
}

#[test]
#[serial]
fn a_transaction_with_a_later_nonce_waits_in_the_queue() {
    with_temp_datadir(|| {
        let mut chain = Blockchain::new();
        let (kp, from, to) = funded_pair(&mut chain, RICH);
        let early = signed_tx(&kp, &from, &to, 1_000, FEE, 1);
        let placed = chain.add_transaction_or_queue(early).expect("queued");
        assert_eq!(placed, Placement::Queued);
        assert!(
            chain.mempool.is_empty(),
            "a queued transaction is not mined"
        );
        assert_eq!(chain.txpool_counts(), (0, 1));
        assert_eq!(chain.queued_count_of(&from), 1);
    });
}

#[test]
#[serial]
fn the_missing_nonce_releases_the_queued_transaction() {
    with_temp_datadir(|| {
        let mut chain = Blockchain::new();
        let (kp, from, to) = funded_pair(&mut chain, RICH);
        let t1 = signed_tx(&kp, &from, &to, 1_000, FEE, 1);
        let t1_id = t1.txid.clone();
        chain.add_transaction_or_queue(t1).expect("queued");

        let t0 = signed_tx(&kp, &from, &to, 1_000, FEE, 0);
        let placed = chain.add_transaction_or_queue(t0).expect("pending");
        assert_eq!(
            placed,
            Placement::Pending {
                promoted: vec![t1_id]
            }
        );
        assert_eq!(chain.txpool_counts(), (2, 0));
        let nonces: Vec<u64> = chain.mempool.iter().map(|t| t.nonce).collect();
        assert_eq!(nonces, vec![0, 1]);
    });
}

#[test]
#[serial]
fn a_whole_run_of_queued_transactions_is_released_in_order() {
    with_temp_datadir(|| {
        let mut chain = Blockchain::new();
        let (kp, from, to) = funded_pair(&mut chain, RICH);
        for nonce in [3u64, 1, 2] {
            let tx = signed_tx(&kp, &from, &to, 1_000, FEE, nonce);
            assert_eq!(
                chain.add_transaction_or_queue(tx).expect("queued"),
                Placement::Queued
            );
        }
        let t0 = signed_tx(&kp, &from, &to, 1_000, FEE, 0);
        match chain.add_transaction_or_queue(t0).expect("pending") {
            Placement::Pending { promoted } => assert_eq!(promoted.len(), 3),
            other => panic!("unexpected {:?}", other),
        }
        assert_eq!(chain.txpool_counts(), (4, 0));
        let mut nonces: Vec<u64> = chain.mempool.iter().map(|t| t.nonce).collect();
        nonces.sort_unstable();
        assert_eq!(nonces, vec![0, 1, 2, 3]);
    });
}

#[test]
#[serial]
fn a_nonce_too_far_ahead_is_refused() {
    with_temp_datadir(|| {
        let mut chain = Blockchain::new();
        let (kp, from, to) = funded_pair(&mut chain, RICH);
        let far = signed_tx(&kp, &from, &to, 1_000, FEE, MAX_NONCE_GAP + 1);
        let err = chain.add_transaction_or_queue(far).expect_err("too far");
        assert!(err.contains("too far ahead"), "{}", err);
        let edge = signed_tx(&kp, &from, &to, 1_000, FEE, MAX_NONCE_GAP);
        assert!(chain.add_transaction_or_queue(edge).is_ok());
    });
}

#[test]
#[serial]
fn one_sender_has_a_limit_in_the_queue() {
    with_temp_datadir(|| {
        let mut chain = Blockchain::new();
        let (kp, from, to) = funded_pair(&mut chain, RICH);
        for i in 0..MAX_QUEUED_TXS_PER_SENDER as u64 {
            let tx = signed_tx(&kp, &from, &to, 1_000, FEE, i + 1);
            chain
                .add_transaction_or_queue(tx)
                .expect("within the limit");
        }
        let extra = signed_tx(
            &kp,
            &from,
            &to,
            1_000,
            FEE,
            MAX_QUEUED_TXS_PER_SENDER as u64 + 1,
        );
        let err = chain.add_transaction_or_queue(extra).expect_err("limit");
        assert!(err.contains("too many queued"), "{}", err);
    });
}

#[test]
#[serial]
fn a_queued_transaction_needs_a_valid_signature() {
    with_temp_datadir(|| {
        let mut chain = Blockchain::new();
        let (kp, from, to) = funded_pair(&mut chain, RICH);
        let mut forged = signed_tx(&kp, &from, &to, 1_000, FEE, 1);
        forged.amount = 2_000; // changed after signing
        assert!(chain.add_transaction_or_queue(forged).is_err());
        assert!(chain.queued.is_empty());
    });
}

#[test]
#[serial]
fn a_queued_transaction_is_replaced_only_for_a_higher_fee() {
    with_temp_datadir(|| {
        let mut chain = Blockchain::new();
        let (kp, from, to) = funded_pair(&mut chain, RICH);
        chain
            .add_transaction_or_queue(signed_tx(&kp, &from, &to, 1_000, FEE, 1))
            .expect("queued");
        // same fee rate, other content: refused
        let same = signed_tx(&kp, &from, &to, 2_000, FEE, 1);
        let err = chain.add_transaction_or_queue(same).expect_err("same fee");
        assert!(err.contains("replacement fee rate"), "{}", err);
        // a clearly higher fee: replaces
        let higher = signed_tx(&kp, &from, &to, 2_000, FEE * 2, 1);
        let higher_id = higher.txid.clone();
        assert_eq!(
            chain.add_transaction_or_queue(higher).expect("replaced"),
            Placement::Queued
        );
        assert_eq!(chain.queued.len(), 1);
        assert_eq!(chain.queued[0].tx.txid, higher_id);
    });
}

#[test]
#[serial]
fn a_queued_transaction_that_cannot_be_paid_is_dropped_when_its_turn_comes() {
    with_temp_datadir(|| {
        let mut chain = Blockchain::new();
        // 0.99 coins: one 0.9 coin transfer fits, the second does not.
        let (kp, from, to) = funded_pair(&mut chain, 99_000_000);
        let t1 = signed_tx(&kp, &from, &to, 90_000_000, FEE, 1);
        chain.add_transaction_or_queue(t1).expect("queued");
        let t0 = signed_tx(&kp, &from, &to, 90_000_000, FEE, 0);
        let placed = chain.add_transaction_or_queue(t0).expect("pending");
        assert_eq!(placed, Placement::Pending { promoted: vec![] });
        assert_eq!(chain.txpool_counts(), (1, 0), "the second one was dropped");
    });
}

#[test]
#[serial]
fn a_used_nonce_removes_the_queued_transaction() {
    with_temp_datadir(|| {
        let mut chain = Blockchain::new();
        let (kp, from, to) = funded_pair(&mut chain, RICH);
        chain
            .add_transaction_or_queue(signed_tx(&kp, &from, &to, 1_000, FEE, 1))
            .expect("queued");
        // a block (here: the state directly) used nonces 0 and 1 meanwhile
        set_account(&mut chain, &kp, &from, RICH, 2);
        chain.refresh_queue();
        assert!(chain.queued.is_empty());
    });
}

#[test]
#[serial]
fn a_transaction_does_not_wait_forever() {
    // Checked when the test is compiled: a lifetime of zero would drop every queued transaction.
    const _: () = assert!(QUEUED_TX_LIFETIME_SECS > 0);
    with_temp_datadir(|| {
        let mut chain = Blockchain::new();
        let (kp, from, to) = funded_pair(&mut chain, RICH);
        chain
            .add_transaction_or_queue(signed_tx(&kp, &from, &to, 1_000, FEE, 2))
            .expect("queued");
        chain.queued[0].since = 1; // queued long ago
        chain.refresh_queue();
        assert!(chain.queued.is_empty());
    });
}

#[test]
#[serial]
fn the_normal_case_behaves_like_the_plain_mempool() {
    with_temp_datadir(|| {
        let mut chain = Blockchain::new();
        let (kp, from, to) = funded_pair(&mut chain, RICH);
        let t0 = signed_tx(&kp, &from, &to, 1_000, FEE, 0);
        assert_eq!(
            chain.add_transaction_or_queue(t0.clone()).expect("pending"),
            Placement::Pending { promoted: vec![] }
        );
        // the same transaction again: refused like before
        assert!(chain.add_transaction_or_queue(t0).is_err());
        assert_eq!(chain.next_pending_nonce(&from), Some(1));
    });
}

#[test]
#[serial]
fn released_transactions_are_handed_to_the_relay_once() {
    with_temp_datadir(|| {
        let mut chain = Blockchain::new();
        let (kp, from, to) = funded_pair(&mut chain, RICH);
        let t0 = signed_tx(&kp, &from, &to, 1_000, FEE, 0);
        let t0_id = t0.txid.clone();
        chain.add_transaction_or_queue(t0).expect("pending");

        // one id is in the mempool, one is not (it was mined or dropped meanwhile)
        chain.note_promoted_for_relay(vec![t0_id.clone(), "00".repeat(32)]);
        assert_eq!(chain.take_promoted_for_relay(), vec![t0_id]);
        assert!(
            chain.take_promoted_for_relay().is_empty(),
            "an id is handed over only once"
        );
    });
}

#[test]
#[serial]
fn the_list_for_the_relay_is_bounded() {
    with_temp_datadir(|| {
        let mut chain = Blockchain::new();
        let ids: Vec<String> = (0..MAX_QUEUED_TXS + 10)
            .map(|i| format!("{:064x}", i))
            .collect();
        chain.note_promoted_for_relay(ids);
        assert_eq!(chain.promoted_unannounced.len(), MAX_QUEUED_TXS);
        // the newest ids are kept
        assert_eq!(
            chain.promoted_unannounced.last().map(String::as_str),
            Some(format!("{:064x}", MAX_QUEUED_TXS + 9).as_str())
        );
    });
}

#[test]
#[serial]
fn a_transaction_that_a_block_already_used_is_not_put_in_a_candidate_again() {
    with_temp_datadir(|| {
        let mut chain = Blockchain::new();
        let (kp, from, to) = funded_pair(&mut chain, RICH);
        let t0 = signed_tx(&kp, &from, &to, 1_000, FEE, 0);
        // A block used nonce 0 meanwhile: the account is at nonce 1. The exact nonce rule refuses
        // the old transaction (the candidate builder does not scan the chain for its txid).
        set_account(&mut chain, &kp, &from, RICH, 1);
        let next_index = chain.height() + 1;
        let subsidy = Blockchain::calculate_reward(next_index);
        let (txs, fees, _root) = chain
            .build_block_candidate(vec![t0], &to, next_index, subsidy)
            .expect("candidate");
        assert!(txs.is_empty());
        assert_eq!(fees, 0);
    });
}
