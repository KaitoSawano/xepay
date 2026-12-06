// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Unit tests of the whole core. Run with `cargo test -p xepay-core`.
//! (Panicking helpers such as `unwrap` are fine here: this is test code.)

use xepay_crypto::xephash::{Engine, Params as XParams}; // PoW engine, tiny regtest sizes

use crate::block::{compute_roots, Block, BlockHeader};
use crate::consensus::{
    validate_and_apply_block, validate_and_apply_tx, BlockContext, BlockSummary, ChainTip,
};
use crate::error::{BlockError, ConsensusError, WalletError};
use crate::mempool::{
    CommitTx, MempoolCommitPool, MAX_COMMIT_EXPIRY, MAX_READY_AGE, MAX_READY_PER_SENDER,
    MIN_COMMIT_DELAY,
};
use crate::params::{ConsensusParams, BLOCK_VERSION};
use crate::scheme::{self, ALGO_ED25519, ALGO_FALCON_512};
use crate::state::State;
use crate::types::{
    address_from_hash, address_from_pubkey, address_hash_part, AccountState, Address, Hash32,
    Transaction, TxCore, ZERO_HASH,
};
use crate::util::{
    bytes_to_hex, compute_merkle_root, ct_eq_32, hex_to_32, hex_to_bytes, secure_zero, xephash,
    EMPTY_MERKLE_ROOT,
};
use crate::wallet::Wallet;

// ---------------------------------------------------------------- helpers

/// Deterministic wallet for a test seed byte.
fn wallet(seed: u8) -> Wallet {
    Wallet::from_master_seed(&[seed; 32]).unwrap()
}

/// An easy PoW target: about half of all hashes pass.
fn easy_target() -> Hash32 {
    let mut t = [0xFFu8; 32];
    t[0] = 0x7F;
    t
}

/// A made-up but valid-looking address.
fn other_addr(n: u8) -> Address {
    address_from_hash(ALGO_ED25519, &[n; 32])
}

/// State with one funded account for `w`.
fn funded(w: &Wallet, balance: u128) -> State {
    let mut state = State::new();
    let mut account = AccountState::new(*w.address());
    account.balance = balance;
    state.insert(account);
    state
}

/// Current on-chain account of `w`.
fn acct(state: &State, w: &Wallet) -> AccountState {
    state.get(w.address()).unwrap().clone()
}

/// A valid payment from the first key of a funded wallet.
fn sample_tx(w: &Wallet, state: &State, params: &ConsensusParams) -> Transaction {
    w.create_transaction(&acct(state, w), other_addr(9), 500, 1, params.chain_id)
        .unwrap()
}

/// Small chain driver for block tests.
struct TestChain {
    params: ConsensusParams,
    engine: Engine,
    state: State,
    tip: ChainTip,
    expected_target: Hash32,
    now: u64,
    next_ts: u64,
}

impl TestChain {
    fn new() -> Self {
        TestChain {
            params: ConsensusParams::regtest(),
            engine: Engine::new(XParams::REGTEST).unwrap(),
            state: State::new(),
            tip: ChainTip::genesis_parent(),
            expected_target: easy_target(),
            now: 1_000_000,
            next_ts: 1_000,
        }
    }

    /// Assemble a block on top of the tip; mines it when `mine` is true.
    fn build(&mut self, miner: Address, txs: Vec<Transaction>, mine: bool) -> Block {
        let (tx_root, witness_root) = compute_roots(&txs).unwrap();
        let mut header = BlockHeader {
            version: BLOCK_VERSION,
            height: self.tip.next_height,
            prev_block_hash: self.tip.prev_hash,
            tx_root,
            witness_root,
            timestamp: self.next_ts,
            miner_address: miner,
            difficulty_target: self.expected_target,
            nonce_pow: 0,
        };
        self.next_ts += 1;
        if mine {
            header.mine(&self.engine, 10_000).unwrap();
        }
        Block {
            header,
            transactions: txs,
        }
    }

    /// Validate + apply a block; moves the tip only on success.
    fn apply(&mut self, block: &Block) -> Result<BlockSummary, BlockError> {
        let ctx = BlockContext {
            params: &self.params,
            engine: &self.engine,
            tip: self.tip,
            expected_target: self.expected_target,
            now: self.now,
        };
        let summary = validate_and_apply_block(&mut self.state, block, &ctx)?;
        self.tip = ChainTip::after(&block.header)?;
        Ok(summary)
    }
}

// ------------------------------------------------------------- utilities

#[test]
fn xephash_is_sha3_256_of_our_own_code() {
    // Known SHA3-256 test vectors prove the hash is wired correctly.
    assert_eq!(
        bytes_to_hex(&xephash(b"")),
        "a7ffc6f8bf1ed76651c14756a061d662f580ff4de43b49fa82d80a4b80f8434a"
    );
    assert_eq!(
        bytes_to_hex(&xephash(b"abc")),
        "3a985da74fe225b2045c172d6bd390bd855f086e3e9d525b46bfe24511431532"
    );
}

#[test]
fn ct_eq_32_detects_every_single_byte_difference() {
    let a = [7u8; 32];
    assert!(ct_eq_32(&a, &[7u8; 32]));
    for i in 0..32 {
        let mut b = a;
        b[i] ^= 0x01; // flip one bit at position i
        assert!(!ct_eq_32(&a, &b), "difference at byte {} not detected", i);
    }
}

#[test]
fn secure_zero_wipes_the_buffer() {
    let mut secret = vec![0xAAu8; 64];
    secure_zero(&mut secret);
    assert!(secret.iter().all(|b| *b == 0));
    let mut empty: [u8; 0] = [];
    secure_zero(&mut empty); // empty input must not panic
}

#[test]
fn hex_round_trip_and_rejects_bad_input() {
    let data = [0x00u8, 0x01, 0xAB, 0xFF, 0x7E];
    let hex = bytes_to_hex(&data);
    assert_eq!(hex, "0001abff7e");
    assert_eq!(hex_to_bytes(&hex).unwrap(), data.to_vec());
    assert_eq!(hex_to_bytes("0001ABFF7E").unwrap(), data.to_vec()); // upper case is accepted
    assert!(hex_to_bytes("abc").is_err()); // odd length
    assert!(hex_to_bytes("zz").is_err()); // bad characters
    assert!(hex_to_bytes("").unwrap().is_empty());
    assert!(hex_to_32("00").is_err()); // wrong size
    assert_eq!(hex_to_32(&bytes_to_hex(&[5u8; 32])).unwrap(), [5u8; 32]);
}

#[test]
fn merkle_root_rules() {
    let a = xephash(b"a");
    let b = xephash(b"b");
    let c = xephash(b"c");
    assert_eq!(compute_merkle_root(&[]), EMPTY_MERKLE_ROOT);
    let single = compute_merkle_root(&[a]);
    assert_ne!(single, a); // the leaf is domain-separated, not used raw
    assert_ne!(compute_merkle_root(&[a, b]), compute_merkle_root(&[b, a])); // order matters
                                                                            // An odd node is promoted, not duplicated: [a,b,c] != [a,b,c,c].
    assert_ne!(
        compute_merkle_root(&[a, b, c]),
        compute_merkle_root(&[a, b, c, c])
    );
    // Deterministic.
    assert_eq!(
        compute_merkle_root(&[a, b, c]),
        compute_merkle_root(&[a, b, c])
    );
}

// ------------------------------------------------- KDF, addresses, wallet

#[test]
fn kdf_is_deterministic_and_domain_separated() {
    let master = [9u8; 32];
    let s0 = scheme::kdf_seed(&master, ALGO_ED25519, 0);
    assert_eq!(s0, scheme::kdf_seed(&master, ALGO_ED25519, 0));
    assert_ne!(s0, scheme::kdf_seed(&master, ALGO_ED25519, 1)); // other index
    assert_ne!(s0, scheme::kdf_seed(&master, ALGO_FALCON_512, 0)); // other algorithm
    assert_ne!(s0, scheme::kdf_seed(&[8u8; 32], ALGO_ED25519, 0)); // other master seed
                                                                   // It must equal the documented formula.
    let mut input = Vec::new();
    input.extend_from_slice(b"XEPAY_KDF_V1");
    input.extend_from_slice(&master);
    input.push(ALGO_ED25519);
    input.extend_from_slice(&0u64.to_be_bytes());
    assert_eq!(s0, scheme::derive_seed_32(&input));
}

#[test]
fn wallet_address_is_derived_from_key_zero() {
    let w = wallet(1);
    let pk0 = w.derive_pubkey_at(0).unwrap();
    assert_eq!(pk0.len(), 32);
    assert_eq!(*w.address(), address_from_pubkey(ALGO_ED25519, &pk0));
    assert_eq!(w.address().first().copied(), Some(0x01));
    assert_eq!(address_hash_part(w.address()), xephash(&pk0));
    assert_ne!(
        w.derive_pubkey_at(0).unwrap(),
        w.derive_pubkey_at(1).unwrap()
    );
    assert_eq!(wallet(1).address(), w.address()); // same seed => same wallet
    assert_ne!(wallet(2).address(), w.address());
    assert!(format!("{:?}", w).contains("redacted")); // the seed is never printed
}

#[test]
fn wallet_refuses_unsafe_requests() {
    let params = ConsensusParams::regtest();
    let alice = wallet(1);
    let bob = wallet(2);
    let state = funded(&alice, 1_000_000);
    let alice_acct = acct(&state, &alice);
    // An account of another address is rejected.
    let bob_acct = AccountState::new(*bob.address());
    assert_eq!(
        alice
            .create_transaction(&bob_acct, other_addr(9), 1, 1, params.chain_id)
            .unwrap_err(),
        WalletError::AccountMismatch
    );
    // A future algorithm that is not implemented yet fails cleanly (no panic).
    let mut upgrading = wallet(1);
    upgrading.schedule_algo_switch(1);
    assert_eq!(upgrading.algo_at(0), ALGO_ED25519);
    assert_eq!(upgrading.algo_at(1), ALGO_FALCON_512);
    assert_eq!(
        upgrading
            .create_transaction(&alice_acct, other_addr(9), 1, 1, params.chain_id)
            .unwrap_err(),
        WalletError::UnsupportedAlgorithm(ALGO_FALCON_512)
    );
}

#[test]
fn wallet_sync_key_index_recovers_the_chain_position() {
    let params = ConsensusParams::regtest();
    let mut live = wallet(3);
    let mut state = funded(&live, 1_000_000);
    // Three payments rotate the key three times.
    for _ in 0..3 {
        let tx = live
            .create_transaction(&acct(&state, &live), other_addr(9), 10, 1, params.chain_id)
            .unwrap();
        validate_and_apply_tx(&mut state, &tx, &params, 1).unwrap();
        let hash = acct(&state, &live).active_auth_hash;
        live.sync_key_index(&hash, 10).unwrap();
    }
    assert_eq!(live.key_index(), 3);
    let on_chain = acct(&state, &live);
    assert_eq!(on_chain.nonce, 3);

    // A wallet restored from the seed starts at index 0 (drift).
    let mut restored = wallet(3);
    assert_eq!(restored.key_index(), 0);
    assert_eq!(
        restored
            .create_transaction(&on_chain, other_addr(9), 1, 1, params.chain_id)
            .unwrap_err(),
        WalletError::KeyIndexDrift
    );
    assert_eq!(
        restored
            .sync_key_index(&on_chain.active_auth_hash, 10)
            .unwrap(),
        3
    );
    assert!(restored
        .create_transaction(&on_chain, other_addr(9), 1, 1, params.chain_id)
        .is_ok());

    // The scan window is respected, and unknown hashes are reported.
    let mut small_window = wallet(3);
    assert_eq!(
        small_window.sync_key_index(&on_chain.active_auth_hash, 2),
        Err(WalletError::KeyIndexNotFound { scanned: 2 })
    );
    assert!(matches!(
        small_window.sync_key_index(&[9u8; 32], 5),
        Err(WalletError::KeyIndexNotFound { .. })
    ));
}

// ----------------------------------------------------------- serialization

#[test]
fn transaction_round_trip_corruption_and_trailing_bytes() {
    let params = ConsensusParams::regtest();
    let w = wallet(1);
    let state = funded(&w, 1_000_000);
    let tx = sample_tx(&w, &state, &params);
    let bytes = tx.to_bytes().unwrap();

    // Round trip.
    assert_eq!(Transaction::from_bytes(&bytes).unwrap(), tx);
    assert_eq!(TxCore::from_bytes(&tx.core.to_bytes()).unwrap(), tx.core);
    // Layout: core (146) + algo (1) + 2+32 (key) + 2+64 (signature).
    assert_eq!(bytes.len(), TxCore::ENCODED_LEN + 1 + 2 + 32 + 2 + 64);

    // Every truncation fails with an error instead of a panic.
    for cut in 0..bytes.len() {
        assert!(
            Transaction::from_bytes(&bytes[..cut]).is_err(),
            "cut at {}",
            cut
        );
    }
    // Trailing garbage is rejected.
    let mut extra = bytes.clone();
    extra.push(0x00);
    assert_eq!(
        Transaction::from_bytes(&extra),
        Err(ConsensusError::TrailingBytes)
    );
    // A huge length prefix (public key length = 0xFFFF) is rejected.
    let mut huge = bytes.clone();
    huge[TxCore::ENCODED_LEN + 1] = 0xFF;
    huge[TxCore::ENCODED_LEN + 2] = 0xFF;
    assert!(Transaction::from_bytes(&huge).is_err());
}

#[test]
fn account_state_round_trip() {
    let mut a = AccountState::new(other_addr(4));
    a.balance = u128::MAX;
    a.nonce = u64::MAX;
    let bytes = a.to_bytes();
    assert_eq!(bytes.len(), AccountState::ENCODED_LEN);
    assert_eq!(AccountState::from_bytes(&bytes).unwrap(), a);
    assert!(AccountState::from_bytes(&bytes[..bytes.len() - 1]).is_err());
    let mut extra = bytes;
    extra.push(1);
    assert_eq!(
        AccountState::from_bytes(&extra),
        Err(ConsensusError::TrailingBytes)
    );
    // A new account's active key is key 0: the hash part of its address.
    let fresh = AccountState::new(other_addr(4));
    assert_eq!(fresh.active_auth_hash, address_hash_part(&other_addr(4)));
}

#[test]
fn block_header_round_trip_corruption_and_trailing_bytes() {
    let header = BlockHeader {
        version: BLOCK_VERSION,
        height: 42,
        prev_block_hash: [1u8; 32],
        tx_root: [2u8; 32],
        witness_root: [3u8; 32],
        timestamp: 1_700_000_000,
        miner_address: other_addr(5),
        difficulty_target: [0xFFu8; 32],
        nonce_pow: 99,
    };
    let bytes = header.to_bytes();
    assert_eq!(bytes.len(), BlockHeader::ENCODED_LEN);
    assert_eq!(BlockHeader::from_bytes(&bytes).unwrap(), header);
    for cut in 0..bytes.len() {
        assert!(
            BlockHeader::from_bytes(&bytes[..cut]).is_err(),
            "cut at {}",
            cut
        );
    }
    let mut extra = bytes.clone();
    extra.push(0);
    assert_eq!(
        BlockHeader::from_bytes(&extra),
        Err(ConsensusError::TrailingBytes)
    );
    // The seal hash ignores the nonce, the block hash does not.
    let mut other = header.clone();
    other.nonce_pow = 100;
    assert_eq!(header.seal_hash(), other.seal_hash());
    assert_ne!(header.hash(), other.hash());
}

#[test]
fn block_round_trip_and_bad_transaction_count() {
    let params = ConsensusParams::regtest();
    let w = wallet(1);
    let state = funded(&w, 1_000_000);
    let tx = sample_tx(&w, &state, &params);
    let mut chain = TestChain::new();
    let block = chain.build(other_addr(5), vec![tx], true);
    let bytes = block.to_bytes().unwrap();
    assert_eq!(Block::from_bytes(&bytes).unwrap(), block);
    for cut in 0..bytes.len() {
        assert!(Block::from_bytes(&bytes[..cut]).is_err(), "cut at {}", cut);
    }
    let mut extra = bytes.clone();
    extra.push(7);
    assert_eq!(
        Block::from_bytes(&extra),
        Err(ConsensusError::TrailingBytes)
    );
    // A transaction count far larger than the data is rejected before any allocation.
    let mut lying = bytes;
    let at = BlockHeader::ENCODED_LEN;
    lying[at..at + 4].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(Block::from_bytes(&lying).is_err());
}

// --------------------------------------------------------- the whole flow

#[test]
fn full_flow_mine_first_block_then_three_rotating_payments() {
    let mut chain = TestChain::new();
    let mut alice = wallet(1);
    let alice_addr = *alice.address();
    let bob = other_addr(88);
    let miner2 = other_addr(77);
    let chain_id = chain.params.chain_id;
    let reward = chain.params.block_reward(0);

    // 1. Mine the first PoW block: Alice is the miner and gets the reward.
    let first = chain.build(alice_addr, vec![], true);
    let summary = chain.apply(&first).unwrap();
    assert_eq!(summary.reward, reward);
    assert_eq!(summary.total_fees, 0);
    assert_eq!(chain.state.get(&alice_addr).unwrap().balance, reward);

    // 2. Three payments in a row: the address stays, the auth hash rotates.
    let mut seen = vec![chain.state.get(&alice_addr).unwrap().active_auth_hash];
    for round in 0..3u64 {
        let account = chain.state.get(&alice_addr).unwrap().clone();
        assert_eq!(account.nonce, round);
        let tx = alice
            .create_transaction(&account, bob, 1_000, 5, chain_id)
            .unwrap();
        let block = chain.build(miner2, vec![tx], true);
        let summary = chain.apply(&block).unwrap();
        assert_eq!(summary.total_fees, 5);

        let after = chain.state.get(&alice_addr).unwrap().clone();
        assert_eq!(after.address, alice_addr); // the address never changes
        assert_eq!(after.nonce, round + 1);
        assert!(!seen.contains(&after.active_auth_hash), "key was reused");
        assert_eq!(
            after.active_auth_hash,
            alice.auth_hash_at(round + 1).unwrap()
        );
        seen.push(after.active_auth_hash);
        assert_eq!(
            alice.sync_key_index(&after.active_auth_hash, 10).unwrap(),
            round + 1
        );
    }

    // 3. Final balances: nothing created or lost except the rewards.
    assert_eq!(
        chain.state.get(&alice_addr).unwrap().balance,
        reward - 3 * 1_005
    );
    assert_eq!(chain.state.get(&bob).unwrap().balance, 3_000);
    assert_eq!(chain.state.get(&miner2).unwrap().balance, 3 * reward + 15);
    assert_eq!(chain.state.total_supply().unwrap(), 4 * reward);
}

#[test]
fn miner_receives_reward_plus_all_fees() {
    let mut chain = TestChain::new();
    let w = wallet(1);
    let mut account = AccountState::new(*w.address());
    account.balance = 1_000_000;
    chain.state.insert(account);
    let tx = sample_tx(&w, &chain.state, &chain.params);
    let miner = other_addr(5);
    let block = chain.build(miner, vec![tx], true);
    let summary = chain.apply(&block).unwrap();
    assert_eq!(summary.total_fees, 1);
    assert_eq!(
        chain.state.get(&miner).unwrap().balance,
        chain.params.block_reward(0) + 1
    );
    assert_eq!(summary.tx_count, 1);
    assert_eq!(summary.block_hash, block.header.hash());
}

// ------------------------------------------------------ attacks and rules

#[test]
fn replay_attack_is_rejected_and_state_is_untouched() {
    let params = ConsensusParams::regtest();
    let w = wallet(1);
    let mut state = funded(&w, 1_000_000);
    let tx = sample_tx(&w, &state, &params);
    validate_and_apply_tx(&mut state, &tx, &params, 1).unwrap();
    let snapshot = state.clone();
    // The same bytes again: the key was rotated away, so the replay fails.
    assert_eq!(
        validate_and_apply_tx(&mut state, &tx, &params, 1),
        Err(ConsensusError::AuthHashMismatch)
    );
    assert_eq!(state, snapshot);
}

#[test]
fn replay_on_another_chain_is_rejected() {
    let params = ConsensusParams::regtest();
    let w = wallet(1);
    let mut state = funded(&w, 1_000_000);
    let tx = w
        .create_transaction(&acct(&state, &w), other_addr(9), 5, 1, params.chain_id + 1)
        .unwrap();
    assert_eq!(
        validate_and_apply_tx(&mut state, &tx, &params, 1),
        Err(ConsensusError::WrongChainId)
    );
}

#[test]
fn nonce_must_match_exactly() {
    let params = ConsensusParams::regtest();
    let w = wallet(1);
    let mut state = funded(&w, 1_000_000);
    let core = TxCore {
        chain_id: params.chain_id,
        sender_address: *w.address(),
        recipient_address: other_addr(9),
        amount: 5,
        fee: 1,
        nonce: 5, // the account nonce is 0
        next_auth_hash: w.auth_hash_at(1).unwrap(),
    };
    let tx = w.sign_tx_core(0, core).unwrap();
    assert_eq!(
        validate_and_apply_tx(&mut state, &tx, &params, 1),
        Err(ConsensusError::BadNonce {
            expected: 0,
            got: 5
        })
    );
}

#[test]
fn old_key_cannot_be_used_after_rotation() {
    let params = ConsensusParams::regtest();
    let mut w = wallet(1);
    let mut state = funded(&w, 1_000_000);
    let tx1 = sample_tx(&w, &state, &params);
    validate_and_apply_tx(&mut state, &tx1, &params, 1).unwrap();
    let account = acct(&state, &w);
    assert_eq!(account.nonce, 1);

    // The attacker (or a buggy wallet) signs nonce 1 with the OLD key 0.
    let stale_core = TxCore {
        chain_id: params.chain_id,
        sender_address: *w.address(),
        recipient_address: other_addr(9),
        amount: 5,
        fee: 1,
        nonce: 1,
        next_auth_hash: w.auth_hash_at(2).unwrap(),
    };
    let stale = w.sign_tx_core(0, stale_core).unwrap();
    assert_eq!(
        validate_and_apply_tx(&mut state, &stale, &params, 2),
        Err(ConsensusError::AuthHashMismatch)
    );
    // The legitimate next transaction (key 1) still works.
    w.sync_key_index(&account.active_auth_hash, 5).unwrap();
    let good = w
        .create_transaction(&account, other_addr(9), 5, 1, params.chain_id)
        .unwrap();
    assert!(validate_and_apply_tx(&mut state, &good, &params, 2).is_ok());
}

#[test]
fn next_auth_hash_zero_or_equal_to_active_is_rejected() {
    let params = ConsensusParams::regtest();
    let w = wallet(1);
    let state = funded(&w, 1_000_000);
    let make = |next: Hash32| {
        let core = TxCore {
            chain_id: params.chain_id,
            sender_address: *w.address(),
            recipient_address: other_addr(9),
            amount: 5,
            fee: 1,
            nonce: 0,
            next_auth_hash: next,
        };
        w.sign_tx_core(0, core).unwrap()
    };
    // All-zero next hash would brick the account.
    let mut s1 = state.clone();
    assert_eq!(
        validate_and_apply_tx(&mut s1, &make(ZERO_HASH), &params, 1),
        Err(ConsensusError::InvalidNextAuthHash)
    );
    // Same as the current active hash: no rotation at all.
    let mut s2 = state.clone();
    let active = acct(&state, &w).active_auth_hash;
    assert_eq!(
        validate_and_apply_tx(&mut s2, &make(active), &params, 1),
        Err(ConsensusError::InvalidNextAuthHash)
    );
    assert_eq!(s1, state);
    assert_eq!(s2, state);
}

#[test]
fn signature_malleability_and_small_order_keys_are_rejected() {
    let params = ConsensusParams::regtest();
    let w = wallet(1);
    let state = funded(&w, 1_000_000);
    let tx = sample_tx(&w, &state, &params);
    // Sanity: the untouched transaction is valid.
    assert!(validate_and_apply_tx(&mut state.clone(), &tx, &params, 1).is_ok());

    // Malleated signature: S' = S + L encodes the same point but is non-canonical.
    let mut order = [0u8; 32]; // group order L of the curve, little-endian
    order[..16].copy_from_slice(&[
        0xed, 0xd3, 0xf5, 0x5c, 0x1a, 0x63, 0x12, 0x58, 0xd6, 0x9c, 0xf7, 0xa2, 0xde, 0xf9, 0xde,
        0x14,
    ]);
    order[31] = 0x10;
    let mut malleated = tx.clone();
    let mut carry: u16 = 0;
    for (i, o) in order.iter().enumerate() {
        let sum = malleated.witness.signature[32 + i] as u16 + *o as u16 + carry;
        malleated.witness.signature[32 + i] = (sum & 0xff) as u8;
        carry = sum >> 8;
    }
    assert_eq!(carry, 0); // S + L still fits in 32 bytes
    assert_ne!(malleated.witness.signature, tx.witness.signature);
    assert_eq!(
        validate_and_apply_tx(&mut state.clone(), &malleated, &params, 1),
        Err(ConsensusError::InvalidSignature)
    );

    // A flipped bit anywhere in the signature is rejected too.
    let mut flipped = tx.clone();
    flipped.witness.signature[0] ^= 0x01;
    assert_eq!(
        validate_and_apply_tx(&mut state.clone(), &flipped, &params, 1),
        Err(ConsensusError::InvalidSignature)
    );

    // Small-order key: the identity point with R = identity, S = 0 would pass a
    // non-strict check for any message; verify_strict must refuse it.
    let mut identity_key = [0u8; 32];
    identity_key[0] = 0x01;
    let mut identity_sig = [0u8; 64];
    identity_sig[0] = 0x01;
    assert!(
        scheme::verify_signature(ALGO_ED25519, &identity_key, &[5u8; 32], &identity_sig).is_err()
    );

    // Wrong sizes are reported, not panicked on.
    assert_eq!(
        scheme::verify_signature(ALGO_ED25519, &[0u8; 31], &[5u8; 32], &[0u8; 64]),
        Err(ConsensusError::BadKeyLength)
    );
    assert_eq!(
        scheme::verify_signature(ALGO_ED25519, &[0u8; 32], &[5u8; 32], &[0u8; 63]),
        Err(ConsensusError::BadSignatureLength)
    );
}

#[test]
fn u128_and_u64_overflow_paths_are_safe() {
    let params = ConsensusParams::regtest();
    let w = wallet(1);

    // (a) amount + fee overflows u128.
    let mut state = funded(&w, u128::MAX);
    let core = TxCore {
        chain_id: params.chain_id,
        sender_address: *w.address(),
        recipient_address: other_addr(9),
        amount: u128::MAX,
        fee: 1,
        nonce: 0,
        next_auth_hash: w.auth_hash_at(1).unwrap(),
    };
    let tx = w.sign_tx_core(0, core).unwrap();
    assert_eq!(
        validate_and_apply_tx(&mut state, &tx, &params, 1),
        Err(ConsensusError::ArithmeticOverflow)
    );

    // (b) the sender cannot pay amount + fee.
    let mut poor = funded(&w, 10);
    let core = TxCore {
        chain_id: params.chain_id,
        sender_address: *w.address(),
        recipient_address: other_addr(9),
        amount: 10,
        fee: 1,
        nonce: 0,
        next_auth_hash: w.auth_hash_at(1).unwrap(),
    };
    let tx = w.sign_tx_core(0, core).unwrap();
    assert_eq!(
        validate_and_apply_tx(&mut poor, &tx, &params, 1),
        Err(ConsensusError::InsufficientBalance)
    );

    // (c) crediting the recipient would overflow: nothing may change (atomicity).
    let mut state = funded(&w, 10_000);
    let mut rich = AccountState::new(other_addr(9));
    rich.balance = u128::MAX;
    state.insert(rich);
    let tx = sample_tx(&w, &state, &params); // pays 500 to other_addr(9)
    let snapshot = state.clone();
    assert_eq!(
        validate_and_apply_tx(&mut state, &tx, &params, 1),
        Err(ConsensusError::BalanceOverflow)
    );
    assert_eq!(state, snapshot);

    // (d) the nonce itself would overflow u64.
    let mut state = State::new();
    let mut account = AccountState::new(*w.address());
    account.balance = 1_000;
    account.nonce = u64::MAX;
    state.insert(account);
    let core = TxCore {
        chain_id: params.chain_id,
        sender_address: *w.address(),
        recipient_address: other_addr(9),
        amount: 5,
        fee: 1,
        nonce: u64::MAX,
        next_auth_hash: w.auth_hash_at(1).unwrap(),
    };
    let tx = w.sign_tx_core(0, core).unwrap();
    assert_eq!(
        validate_and_apply_tx(&mut state, &tx, &params, 1),
        Err(ConsensusError::ArithmeticOverflow)
    );
}

#[test]
fn zero_amount_low_fee_unknown_sender_and_bad_addresses() {
    let params = ConsensusParams::regtest();
    let w = wallet(1);
    let state = funded(&w, 1_000_000);
    let base = TxCore {
        chain_id: params.chain_id,
        sender_address: *w.address(),
        recipient_address: other_addr(9),
        amount: 5,
        fee: 1,
        nonce: 0,
        next_auth_hash: w.auth_hash_at(1).unwrap(),
    };
    let check = |core: TxCore| {
        let tx = w.sign_tx_core(0, core).unwrap();
        validate_and_apply_tx(&mut state.clone(), &tx, &params, 1)
    };
    assert_eq!(
        check(TxCore {
            amount: 0,
            ..base.clone()
        }),
        Err(ConsensusError::ZeroAmount)
    );
    assert_eq!(
        check(TxCore {
            fee: 0,
            ..base.clone()
        }),
        Err(ConsensusError::FeeTooLow)
    );
    let mut bad_prefix = other_addr(9);
    bad_prefix[0] = 0x7F; // unknown algorithm byte
    assert_eq!(
        check(TxCore {
            recipient_address: bad_prefix,
            ..base.clone()
        }),
        Err(ConsensusError::InvalidAddress)
    );
    assert_eq!(
        check(TxCore {
            sender_address: other_addr(3),
            ..base.clone()
        }),
        Err(ConsensusError::UnknownAccount)
    );
    // A payment to oneself is allowed and keeps the money (minus the fee).
    let mut state2 = state.clone();
    let self_tx = w
        .sign_tx_core(
            0,
            TxCore {
                recipient_address: *w.address(),
                ..base.clone()
            },
        )
        .unwrap();
    validate_and_apply_tx(&mut state2, &self_tx, &params, 1).unwrap();
    assert_eq!(acct(&state2, &w).balance, 1_000_000 - 1);
}

#[test]
fn falcon_512_is_reserved_until_the_hard_fork() {
    let mut params = ConsensusParams::regtest();
    let w = wallet(1);
    let state = funded(&w, 1_000_000);
    let mut tx = sample_tx(&w, &state, &params);
    tx.witness.algo_id = ALGO_FALCON_512;
    // Before activation the algorithm is simply not valid.
    assert_eq!(
        validate_and_apply_tx(&mut state.clone(), &tx, &params, 10),
        Err(ConsensusError::UnsupportedAlgorithm(ALGO_FALCON_512))
    );
    // After activation the sizes are checked first (an Ed25519-sized key is wrong).
    params.falcon_activation_height = Some(5);
    assert_eq!(
        validate_and_apply_tx(&mut state.clone(), &tx, &params, 10),
        Err(ConsensusError::BadKeyLength)
    );
    // Unknown algorithm ids never validate.
    tx.witness.algo_id = 0x55;
    assert_eq!(
        validate_and_apply_tx(&mut state.clone(), &tx, &params, 10),
        Err(ConsensusError::UnsupportedAlgorithm(0x55))
    );
}

// ------------------------------------------------------------ block rules

#[test]
fn pow_target_failure_is_rejected() {
    let mut chain = TestChain::new();
    chain.expected_target = [0u8; 32]; // nothing can be <= 0 in practice
    let block = chain.build(other_addr(3), vec![], false);
    assert_eq!(chain.apply(&block), Err(BlockError::InsufficientPow));
    assert!(chain.state.is_empty());
    // The miner also gives up cleanly instead of looping forever.
    let mut header = block.header.clone();
    assert_eq!(header.mine(&chain.engine, 3), Err(BlockError::MiningFailed));
}

#[test]
fn header_rules_are_enforced() {
    let mut chain = TestChain::new();
    let miner = other_addr(3);
    let good = chain.build(miner, vec![], true);

    let mut b = good.clone();
    b.header.version = 2;
    assert_eq!(chain.apply(&b), Err(BlockError::BadVersion));
    let mut b = good.clone();
    b.header.height = 1;
    assert_eq!(
        chain.apply(&b),
        Err(BlockError::BadHeight {
            expected: 0,
            got: 1
        })
    );
    let mut b = good.clone();
    b.header.prev_block_hash[0] ^= 1;
    assert_eq!(chain.apply(&b), Err(BlockError::BadPrevHash));
    let mut b = good.clone();
    b.header.timestamp = 0; // not after the parent (genesis parent time is 0)
    assert_eq!(chain.apply(&b), Err(BlockError::TimestampNotAfterParent));
    let mut b = good.clone();
    b.header.timestamp = chain.now + chain.params.max_future_drift_secs + 1;
    assert_eq!(chain.apply(&b), Err(BlockError::TimestampTooFarInFuture));
    let mut b = good.clone();
    b.header.difficulty_target[0] = 0x7E;
    assert_eq!(chain.apply(&b), Err(BlockError::BadTarget));
    let mut b = good.clone();
    b.header.miner_address[0] = 0x05;
    assert_eq!(chain.apply(&b), Err(BlockError::InvalidMinerAddress));
    assert!(chain.state.is_empty()); // every rejection left the state untouched

    // The untouched block is fine, and the next block must build on it.
    chain.apply(&good).unwrap();
    let mut stale = chain.build(miner, vec![], true);
    stale.header.timestamp = chain.tip.prev_timestamp; // equal to the parent: too old
    assert_eq!(
        chain.apply(&stale),
        Err(BlockError::TimestampNotAfterParent)
    );
}

#[test]
fn too_many_transactions_are_rejected() {
    let mut chain = TestChain::new();
    let w = wallet(1);
    let state = funded(&w, 1_000);
    let tx = sample_tx(&w, &state, &chain.params);
    chain.params.max_txs_per_block = 0;
    let block = chain.build(other_addr(3), vec![tx], false);
    assert_eq!(chain.apply(&block), Err(BlockError::TooManyTransactions));
}

#[test]
fn tampered_roots_are_rejected() {
    let mut chain = TestChain::new();
    let w = wallet(1);
    let mut account = AccountState::new(*w.address());
    account.balance = 1_000_000;
    chain.state.insert(account);
    let tx = sample_tx(&w, &chain.state, &chain.params);
    let block = chain.build(other_addr(5), vec![tx], true);

    // Changing only the witness (signature) breaks witness_root.
    let mut b = block.clone();
    b.transactions[0].witness.signature[0] ^= 1;
    assert_eq!(chain.apply(&b), Err(BlockError::WitnessRootMismatch));
    // Changing the payment breaks tx_root.
    let mut b = block.clone();
    b.transactions[0].core.amount += 1;
    assert_eq!(chain.apply(&b), Err(BlockError::TxRootMismatch));
    // The original block is still accepted.
    chain.apply(&block).unwrap();
}

#[test]
fn a_block_with_one_bad_transaction_changes_nothing() {
    let mut chain = TestChain::new();
    let w = wallet(1);
    let mut account = AccountState::new(*w.address());
    account.balance = 1_000_000;
    chain.state.insert(account);

    let tx1 = sample_tx(&w, &chain.state, &chain.params); // valid, uses key 0
    let stale_core = TxCore {
        chain_id: chain.params.chain_id,
        sender_address: *w.address(),
        recipient_address: other_addr(9),
        amount: 5,
        fee: 1,
        nonce: 1,
        next_auth_hash: w.auth_hash_at(2).unwrap(),
    };
    let tx2 = w.sign_tx_core(0, stale_core).unwrap(); // key 0 is rotated away after tx1
    let block = chain.build(other_addr(5), vec![tx1, tx2], true);
    let before = chain.state.clone();
    match chain.apply(&block) {
        Err(BlockError::InvalidTransaction {
            index: 1,
            source: ConsensusError::AuthHashMismatch,
        }) => {}
        other => panic!("unexpected result: {:?}", other),
    }
    assert_eq!(chain.state, before); // tx1 was NOT applied either
}

#[test]
fn reward_overflow_leaves_state_untouched() {
    let mut chain = TestChain::new();
    let miner = other_addr(5);
    let mut account = AccountState::new(miner);
    account.balance = u128::MAX;
    chain.state.insert(account);
    let block = chain.build(miner, vec![], true);
    let before = chain.state.clone();
    assert_eq!(chain.apply(&block), Err(BlockError::RewardOverflow));
    assert_eq!(chain.state, before);
}

#[test]
fn block_reward_halves_and_ends_safely() {
    let params = ConsensusParams::regtest();
    let r = params.initial_reward;
    assert_eq!(params.block_reward(0), r);
    assert_eq!(params.block_reward(149), r);
    assert_eq!(params.block_reward(150), r / 2);
    assert_eq!(params.block_reward(300), r / 4);
    assert_eq!(params.block_reward(150 * 128), 0); // shifted away completely
    assert_eq!(params.block_reward(u64::MAX), 0); // no panic on huge heights
    let mut never = params.clone();
    never.halving_interval = 0; // misconfiguration must not divide by zero
    assert_eq!(never.block_reward(5), 0);
}

// ------------------------------------------------------- commit / reveal

#[test]
fn commit_reveal_two_stage_flow() {
    let params = ConsensusParams::regtest();
    let w = wallet(1);
    let state = funded(&w, 1_000_000);
    let tx = sample_tx(&w, &state, &params);
    let salt = [7u8; 32];
    let commit = CommitTx::new(&tx, &salt).unwrap();
    assert_eq!(CommitTx::from_bytes(&commit.to_bytes()).unwrap(), commit);
    assert!(CommitTx::from_bytes(&[0u8; 31]).is_err());

    let mut pool = MempoolCommitPool::new();
    pool.submit_commit(&commit, 10).unwrap();
    assert_eq!(
        pool.submit_commit(&commit, 10),
        Err(ConsensusError::CommitDuplicate)
    );
    assert_eq!(pool.pending_commits(), 1);

    // Stage 2 too early (same block, and one block short of the delay).
    assert_eq!(
        pool.reveal(&state, &params, tx.clone(), &salt, 10),
        Err(ConsensusError::RevealTooEarly)
    );
    assert_eq!(
        pool.reveal(
            &state,
            &params,
            tx.clone(),
            &salt,
            10 + MIN_COMMIT_DELAY - 1
        ),
        Err(ConsensusError::RevealTooEarly)
    );
    // A height that moved backwards is treated as too early, not as a panic.
    assert_eq!(
        pool.reveal(&state, &params, tx.clone(), &salt, 5),
        Err(ConsensusError::RevealTooEarly)
    );
    // Wrong salt does not match any commitment.
    assert_eq!(
        pool.reveal(
            &state,
            &params,
            tx.clone(),
            &[8u8; 32],
            10 + MIN_COMMIT_DELAY
        ),
        Err(ConsensusError::CommitNotFound)
    );
    // A tampered transaction does not match either.
    let mut tampered = tx.clone();
    tampered.core.amount += 1;
    assert_eq!(
        pool.reveal(&state, &params, tampered, &salt, 10 + MIN_COMMIT_DELAY),
        Err(ConsensusError::CommitNotFound)
    );
    // Correct reveal after the delay.
    let txid = pool
        .reveal(&state, &params, tx.clone(), &salt, 10 + MIN_COMMIT_DELAY)
        .unwrap();
    assert_eq!(txid, tx.txid());
    assert_eq!(pool.ready_count(), 1);
    assert_eq!(pool.pending_commits(), 0);
    // The commitment is consumed: a second reveal fails.
    assert_eq!(
        pool.reveal(&state, &params, tx.clone(), &salt, 10 + MIN_COMMIT_DELAY),
        Err(ConsensusError::CommitNotFound)
    );
    assert_eq!(pool.drain_ready(10), vec![tx.clone()]);
    assert_eq!(pool.ready_count(), 0);

    // Expiry: revealing after MAX_COMMIT_EXPIRY blocks fails and drops the commitment.
    pool.submit_commit(&commit, 100).unwrap();
    assert_eq!(
        pool.reveal(
            &state,
            &params,
            tx.clone(),
            &salt,
            100 + MAX_COMMIT_EXPIRY + 1
        ),
        Err(ConsensusError::CommitExpired)
    );
    assert_eq!(pool.pending_commits(), 0);

    // Purging removes old commitments only.
    pool.submit_commit(&commit, 0).unwrap();
    assert_eq!(pool.purge_expired(MAX_COMMIT_EXPIRY), 0); // exactly at the limit: kept
    assert_eq!(pool.purge_expired(MAX_COMMIT_EXPIRY + 1), 1);
}

#[test]
fn reveal_of_an_invalid_transaction_is_not_accepted() {
    let params = ConsensusParams::regtest();
    let w = wallet(1);
    let state = funded(&w, 1_000_000);
    // Built for another chain, so it can never be valid here.
    let bad = w
        .create_transaction(&acct(&state, &w), other_addr(9), 5, 1, params.chain_id + 1)
        .unwrap();
    let salt = [3u8; 32];
    let mut pool = MempoolCommitPool::new();
    pool.submit_commit(&CommitTx::new(&bad, &salt).unwrap(), 1)
        .unwrap();
    assert_eq!(
        pool.reveal(&state, &params, bad, &salt, 1 + MIN_COMMIT_DELAY),
        Err(ConsensusError::WrongChainId)
    );
    assert_eq!(pool.ready_count(), 0); // nothing invalid enters the ready list
}

// ------------------------------------------------- ready queue (mempool)

/// Commit `tx` at height 1 and reveal it at the first allowed height.
fn commit_and_reveal(
    pool: &mut MempoolCommitPool,
    state: &State,
    params: &ConsensusParams,
    tx: &Transaction,
    salt: u8,
) -> Result<Hash32, ConsensusError> {
    let salt = [salt; 32];
    pool.submit_commit(&CommitTx::new(tx, &salt).unwrap(), 1)
        .unwrap();
    pool.reveal(state, params, tx.clone(), &salt, 1 + MIN_COMMIT_DELAY)
}

#[test]
fn two_ready_transactions_with_the_same_sender_and_nonce_are_not_both_accepted() {
    let params = ConsensusParams::regtest();
    let w = wallet(5);
    let state = funded(&w, 1_000_000);
    // Both are valid on their own against `state`: same account, nonce 0.
    let a = w
        .create_transaction(&acct(&state, &w), other_addr(9), 500, 1, params.chain_id)
        .unwrap();
    let b = w
        .create_transaction(&acct(&state, &w), other_addr(8), 700, 1, params.chain_id)
        .unwrap();
    assert_ne!(a.txid(), b.txid());

    let mut pool = MempoolCommitPool::new();
    commit_and_reveal(&mut pool, &state, &params, &a, 1).unwrap();
    // The second one conflicts: the account nonce is already used by `a`.
    assert_eq!(
        commit_and_reveal(&mut pool, &state, &params, &b, 2),
        Err(ConsensusError::BadNonce {
            expected: 1,
            got: 0
        })
    );
    // The refused reveal changed nothing: one ready transaction, and the
    // commitment of `b` is still pending until it expires.
    assert_eq!(pool.ready_count(), 1);
    assert_eq!(pool.pending_commits(), 1);
    assert_eq!(pool.drain_ready(10), vec![a]);
}

#[test]
fn the_same_transaction_cannot_enter_the_ready_queue_twice() {
    let params = ConsensusParams::regtest();
    let w = wallet(5);
    let state = funded(&w, 1_000_000);
    let tx = sample_tx(&w, &state, &params);
    let mut pool = MempoolCommitPool::new();
    commit_and_reveal(&mut pool, &state, &params, &tx, 1).unwrap();
    // Committed again under another salt: a different commitment, same txid.
    assert_eq!(
        commit_and_reveal(&mut pool, &state, &params, &tx, 2),
        Err(ConsensusError::DuplicateTransaction)
    );
    assert_eq!(pool.ready_count(), 1);
    assert_eq!(pool.pending_commits(), 1); // the refused commitment stays
}

#[test]
fn a_correct_follow_up_of_the_same_sender_is_accepted_and_the_queue_is_bounded() {
    let params = ConsensusParams::regtest();
    let mut w = wallet(6);
    let state = funded(&w, 1_000_000);
    let mut next_state = state.clone(); // the state after the transactions queued so far
    let mut pool = MempoolCommitPool::new();

    for i in 0..MAX_READY_PER_SENDER {
        let tx = w
            .create_transaction(
                &acct(&next_state, &w),
                other_addr(9),
                500,
                1,
                params.chain_id,
            )
            .unwrap();
        commit_and_reveal(&mut pool, &state, &params, &tx, i as u8)
            .unwrap_or_else(|e| panic!("transaction {} was refused: {}", i, e));
        validate_and_apply_tx(&mut next_state, &tx, &params, 1).unwrap();
        let hash = acct(&next_state, &w).active_auth_hash;
        w.sync_key_index(&hash, 200).unwrap();
    }
    assert_eq!(pool.ready_count(), MAX_READY_PER_SENDER);
    assert!(pool.ready_bytes() > 0);

    // One more from the same sender is refused: the per-sender limit.
    let extra = w
        .create_transaction(
            &acct(&next_state, &w),
            other_addr(9),
            500,
            1,
            params.chain_id,
        )
        .unwrap();
    assert_eq!(
        commit_and_reveal(&mut pool, &state, &params, &extra, 200),
        Err(ConsensusError::ReadyPoolFull)
    );
    assert_eq!(pool.ready_count(), MAX_READY_PER_SENDER);

    // Draining keeps the byte counter exact.
    let drained = pool.drain_ready(MAX_READY_PER_SENDER);
    assert_eq!(drained.len(), MAX_READY_PER_SENDER);
    assert_eq!(pool.ready_count(), 0);
    assert_eq!(pool.ready_bytes(), 0);
}

#[test]
fn ready_transactions_expire_and_stale_ones_are_pruned() {
    let params = ConsensusParams::regtest();
    let w = wallet(7);
    let state = funded(&w, 1_000_000);
    let tx = sample_tx(&w, &state, &params);
    let mut pool = MempoolCommitPool::new();
    commit_and_reveal(&mut pool, &state, &params, &tx, 1).unwrap();
    let revealed_at = 1 + MIN_COMMIT_DELAY;

    // Still valid on the unchanged state: nothing to prune.
    assert_eq!(pool.prune_ready(&state, &params, revealed_at), 0);
    assert_eq!(pool.ready_count(), 1);

    // The chain moved on: `tx` is now part of the state (its nonce is used).
    let mut moved = state.clone();
    validate_and_apply_tx(&mut moved, &tx, &params, revealed_at).unwrap();
    assert_eq!(pool.prune_ready(&moved, &params, revealed_at + 1), 1);
    assert_eq!(pool.ready_count(), 0);
    assert_eq!(pool.ready_bytes(), 0);

    // Age: an unmined transaction is dropped by `purge_expired`.
    let tx2 = sample_tx(&w, &state, &params);
    commit_and_reveal(&mut pool, &state, &params, &tx2, 2).unwrap();
    pool.purge_expired(revealed_at + MAX_READY_AGE); // exactly at the limit: kept
    assert_eq!(pool.ready_count(), 1);
    pool.purge_expired(revealed_at + MAX_READY_AGE + 1);
    assert_eq!(pool.ready_count(), 0);
    assert_eq!(pool.ready_bytes(), 0);
}
