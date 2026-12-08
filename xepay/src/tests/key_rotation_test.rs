// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

// Auto key-rotation at node level: every transaction is signed with key number
// `nonce` and announces the hash of key number `nonce + 1`. A key that was
// already used, a zero or unchanged next key, a forged signature and the
// encoding of the new account field must all behave exactly as specified.

use std::collections::BTreeMap;
use std::sync::Mutex;
use xepay::blockchain::Blockchain;
use xepay::ed25519::{address, keypair::KeyPair, sign, AUTH_HASH_SIZE};
use xepay::storage::Account;
use xepay::transaction::Transaction;
use xepay::validation;

static ENV_MUTEX: Mutex<()> = Mutex::new(());

// Run a test body with its own empty data directory.
fn with_temp_datadir<F: FnOnce()>(f: F) {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().expect("tempdir failed");
    std::env::set_var("XEPC_DATADIR", dir.path());
    f();
    std::env::remove_var("XEPC_DATADIR");
}

// A funded sender (balance in the state, never rotated) and an empty receiver.
fn funded_sender(chain: &mut Blockchain, balance: u64) -> (KeyPair, String, String) {
    let kp = KeyPair::generate().expect("keypair");
    let to_kp = KeyPair::generate().expect("keypair");
    let from = address::address_from_public_key(&kp.public_key).expect("address");
    let to = address::address_from_public_key(&to_kp.public_key).expect("address");
    chain
        .state
        .update_account(
            &from,
            &Account {
                nonce: 0,
                balance,
                immature_rewards: BTreeMap::new(),
                code: Vec::new(),
                storage: BTreeMap::new(),
                auth_hash: Vec::new(),
            },
        )
        .unwrap();
    (kp, from, to)
}

// A transfer signed by the wallet itself (key number == nonce).
fn wallet_tx(kp: &KeyPair, from: &str, to: &str, nonce: u64) -> Transaction {
    let mut tx = Transaction::new(from, to, 1_000, 1_000_000, nonce);
    tx.sign(&kp.secret_key_hex()).expect("sign");
    tx
}

// A transfer signed by hand with key number `index` announcing key number `next_index`
// (lets a test build transactions an honest wallet would never produce).
fn forged_tx(
    kp: &KeyPair,
    from: &str,
    to: &str,
    nonce: u64,
    index: u64,
    next_index: u64,
) -> Transaction {
    let mut tx = Transaction::new(from, to, 1_000, 1_000_000, nonce);
    let key = kp.key_at(index).expect("key");
    let next = kp.key_at(next_index).expect("next key");
    tx.public_key = key.public_key.clone();
    tx.next_auth_hash = address::pubkey_hash20(&next.public_key)
        .expect("hash")
        .to_vec();
    let msg = hex::decode(tx.signing_hash()).expect("digest");
    tx.signature = sign::sign(&key.secret_key, &msg).expect("sign");
    tx.txid = tx.compute_txid();
    tx
}

#[test]
fn signed_transaction_is_small_and_announces_the_next_key() {
    let kp = KeyPair::generate().expect("keypair");
    let from = address::address_from_public_key(&kp.public_key).expect("address");
    let to = address::address_from_public_key(&KeyPair::generate().unwrap().public_key).unwrap();
    let tx = wallet_tx(&kp, &from, &to, 0);

    assert_eq!(tx.public_key.len(), 32); // Ed25519 public key
    assert_eq!(tx.signature.len(), 64); // Ed25519 signature
    assert_eq!(tx.next_auth_hash.len(), AUTH_HASH_SIZE);
    assert_eq!(tx.public_key, kp.key_at(0).unwrap().public_key); // nonce 0 uses key 0
    let key1 = kp.key_at(1).unwrap().public_key;
    assert_eq!(
        tx.next_auth_hash,
        address::pubkey_hash20(&key1).unwrap().to_vec()
    );
    assert_eq!(tx.txid, tx.compute_txid());
    assert!(tx.verify_signature());
    assert!(tx.is_valid()); // key 0 hashes to the sender address

    // A later transaction uses the next key and the address no longer matches it.
    let tx2 = wallet_tx(&kp, &from, &to, 1);
    assert_eq!(tx2.public_key, key1);
    assert_ne!(tx2.public_key, tx.public_key);
    assert!(tx2.verify_signature());
}

#[test]
fn signature_covers_the_next_auth_hash() {
    let kp = KeyPair::generate().expect("keypair");
    let from = address::address_from_public_key(&kp.public_key).expect("address");
    let to = address::address_from_public_key(&KeyPair::generate().unwrap().public_key).unwrap();
    let mut tx = wallet_tx(&kp, &from, &to, 0);
    assert!(tx.verify_signature());
    // An attacker who swaps the announced next key invalidates the signature.
    tx.next_auth_hash = vec![0x11; AUTH_HASH_SIZE];
    assert!(!tx.verify_signature());
}

#[test]
fn pending_transactions_chain_through_the_rotating_keys() {
    with_temp_datadir(|| {
        let mut chain = Blockchain::new();
        let (kp, from, to) = funded_sender(&mut chain, 1_000_000_000_000);

        // Nonces 0, 1, 2 are signed with keys 0, 1, 2 and are all accepted in a row.
        for nonce in 0..3u64 {
            let tx = wallet_tx(&kp, &from, &to, nonce);
            assert!(
                chain.add_transaction_checked(tx).is_ok(),
                "nonce {} must be accepted",
                nonce
            );
        }
        assert_eq!(chain.mempool.len(), 3);

        // The block builder selects all three and the state rotates the key each time.
        let next_index = chain.height() + 1;
        let subsidy = Blockchain::calculate_reward(next_index);
        let (txs, fees, _root) = chain
            .build_block_candidate(chain.mempool.clone(), &to, next_index, subsidy)
            .expect("candidate");
        assert_eq!(txs.len(), 3);
        assert_eq!(fees, 3 * 1_000_000);

        // The candidate was only simulated: the live state still expects key 0.
        let expected_now = chain.state.auth_hash_of(&from).expect("auth hash");
        let key0_hash = address::pubkey_hash20(&kp.key_at(0).unwrap().public_key).unwrap();
        assert_eq!(expected_now, key0_hash.to_vec());
        assert_eq!(chain.nonce_of(&from), 0);
    });
}

#[test]
fn a_key_that_was_already_used_cannot_sign_again() {
    with_temp_datadir(|| {
        let mut chain = Blockchain::new();
        let (kp, from, to) = funded_sender(&mut chain, 1_000_000_000_000);

        // Apply transaction 0 to the state: the account now expects key 1.
        let first = wallet_tx(&kp, &from, &to, 0);
        chain.apply_transaction(&first).expect("apply");
        let key1_hash = address::pubkey_hash20(&kp.key_at(1).unwrap().public_key).unwrap();
        assert_eq!(chain.state.auth_hash_of(&from), Some(key1_hash.to_vec()));
        assert_eq!(chain.nonce_of(&from), 1);

        // Computed first: a call cannot borrow `chain` mutably and read its height at once.
        let block_height = chain.height() + 1;

        // Nonce 1 signed with the OLD key 0 is refused (E017) ...
        let stale = forged_tx(&kp, &from, &to, 1, 0, 2);
        let err = validation::validate_transaction(&chain, &stale).expect_err("old key must fail");
        assert_eq!(err.code, "E017");
        // ... also by the block-level rules.
        let err = validation::validate_block_transactions(&mut chain, &[stale], block_height)
            .expect_err("old key must fail in a block");
        assert_eq!(err.code, "E017");

        // The same transaction signed with the right key 1 is accepted.
        let good = wallet_tx(&kp, &from, &to, 1);
        assert!(validation::validate_transaction(&chain, &good).is_ok());
        assert!(validation::validate_block_transactions(&mut chain, &[good], block_height).is_ok());

        // Replaying transaction 0 fails on the nonce, and its key is gone too.
        assert!(validation::validate_transaction(&chain, &first).is_err());
    });
}

#[test]
fn zero_or_unchanged_next_auth_hash_is_rejected() {
    with_temp_datadir(|| {
        let mut chain = Blockchain::new();
        let (kp, from, to) = funded_sender(&mut chain, 1_000_000_000_000);

        // Zero hash would lock the account for ever (re-signed so that only this rule can fail).
        let mut zero = wallet_tx(&kp, &from, &to, 0);
        zero.next_auth_hash = vec![0u8; AUTH_HASH_SIZE];
        let msg = hex::decode(zero.signing_hash()).unwrap();
        zero.signature = sign::sign(&kp.key_at(0).unwrap().secret_key, &msg).unwrap();
        zero.txid = zero.compute_txid();
        assert_eq!(
            validation::validate_transaction(&chain, &zero)
                .unwrap_err()
                .code,
            "E016"
        );

        // Wrong length.
        let mut short = wallet_tx(&kp, &from, &to, 0);
        short.next_auth_hash = vec![7u8; 19];
        let msg = hex::decode(short.signing_hash()).unwrap();
        short.signature = sign::sign(&kp.key_at(0).unwrap().secret_key, &msg).unwrap();
        short.txid = short.compute_txid();
        assert_eq!(
            validation::validate_transaction(&chain, &short)
                .unwrap_err()
                .code,
            "E016"
        );

        // "Next key" equal to the key that signs now: no rotation at all.
        let same = forged_tx(&kp, &from, &to, 0, 0, 0);
        assert_eq!(
            validation::validate_transaction(&chain, &same)
                .unwrap_err()
                .code,
            "E016"
        );

        // The honest transaction is fine.
        assert!(validation::validate_transaction(&chain, &wallet_tx(&kp, &from, &to, 0)).is_ok());
    });
}

#[test]
fn a_foreign_key_cannot_spend_the_account() {
    with_temp_datadir(|| {
        let mut chain = Blockchain::new();
        let (_kp, from, to) = funded_sender(&mut chain, 1_000_000_000_000);
        let thief = KeyPair::generate().expect("keypair");
        // Valid signature, but the key does not hash to the sender's auth hash.
        let tx = forged_tx(&thief, &from, &to, 0, 0, 1);
        assert!(tx.verify_signature());
        assert_eq!(
            validation::validate_transaction(&chain, &tx)
                .unwrap_err()
                .code,
            "E017"
        );
    });
}

#[test]
fn a_block_may_carry_a_chain_of_rotating_transactions_but_not_a_reused_key() {
    with_temp_datadir(|| {
        let mut chain = Blockchain::new();
        let (kp, from, to) = funded_sender(&mut chain, 1_000_000_000_000);
        let height = chain.height() + 1;

        let txs: Vec<Transaction> = (0..4u64).map(|n| wallet_tx(&kp, &from, &to, n)).collect();
        assert!(validation::validate_block_transactions(&mut chain, &txs, height).is_ok());

        // Same nonces, but the second transaction reuses key 0 instead of key 1.
        let bad = vec![
            wallet_tx(&kp, &from, &to, 0),
            forged_tx(&kp, &from, &to, 1, 0, 2),
        ];
        let err = validation::validate_block_transactions(&mut chain, &bad, height).unwrap_err();
        assert_eq!(err.code, "E017");
    });
}

#[test]
fn state_stores_the_rotation_and_encodes_it_compatibly() {
    with_temp_datadir(|| {
        let mut chain = Blockchain::new();
        let (kp, from, to) = funded_sender(&mut chain, 1_000_000_000_000);
        let next = address::pubkey_hash20(&kp.key_at(1).unwrap().public_key).unwrap();

        chain
            .state
            .apply_transaction_with_auth(&from, &to, 1_000, 1_000_000, 0, chain.height(), &next)
            .expect("apply with rotation");
        let acc = chain.state.get_account(&from).unwrap().expect("account");
        assert_eq!(acc.auth_hash, next.to_vec());
        assert_eq!(acc.nonce, 1);

        // An empty announcement (old style call) keeps the stored auth hash.
        chain
            .state
            .apply_transaction(&from, &to, 1_000, 1_000_000, 1, chain.height())
            .expect("apply without rotation");
        let acc = chain.state.get_account(&from).unwrap().expect("account");
        assert_eq!(acc.auth_hash, next.to_vec());
    });

    // RLP: no auth hash => the old 5-item encoding, with one => 6 items, both round-trip.
    let plain = Account {
        nonce: 3,
        balance: 9,
        immature_rewards: BTreeMap::new(),
        code: Vec::new(),
        storage: BTreeMap::new(),
        auth_hash: Vec::new(),
    };
    let rotated = Account {
        auth_hash: vec![5u8; AUTH_HASH_SIZE],
        ..plain.clone()
    };
    let plain_bytes = rlp::encode(&plain).to_vec();
    let rotated_bytes = rlp::encode(&rotated).to_vec();
    assert_eq!(rlp::Rlp::new(&plain_bytes).item_count().unwrap(), 5);
    assert_eq!(rlp::Rlp::new(&rotated_bytes).item_count().unwrap(), 6);
    assert_eq!(
        rlp::decode::<Account>(&plain_bytes).unwrap().auth_hash,
        Vec::<u8>::new()
    );
    assert_eq!(
        rlp::decode::<Account>(&rotated_bytes).unwrap().auth_hash,
        vec![5u8; AUTH_HASH_SIZE]
    );
    // A stored auth hash of the wrong size is refused.
    let broken = Account {
        auth_hash: vec![5u8; 7],
        ..plain
    };
    assert!(rlp::decode::<Account>(&rlp::encode(&broken)).is_err());
}
