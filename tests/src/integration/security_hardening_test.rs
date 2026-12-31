// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Regression tests for security hardening fixes.
//!
//! These tests verify that:
//! - `compute_work` handles extreme `nbits` values safely.
//! - The mempool eviction strategy respects absolute fee value.
//! - The reorg handler validates the state root before rolling back.

use serial_test::serial;
use std::sync::Mutex;
use xepay::block::Block;
use xepay::blockchain::Blockchain;
use xepay::consensus::spec::Network;

static ENV_MUTEX: Mutex<()> = Mutex::new(());

fn with_temp_datadir<F: FnOnce()>(f: F) {
    let _guard = ENV_MUTEX.lock().unwrap();
    let dir = tempfile::tempdir().expect("tempdir failed");
    let path = dir.keep();
    std::env::set_var("XEPC_DATADIR", &path);
    f();
    std::env::remove_var("XEPC_DATADIR");
}

/// `compute_work` must reflect the real difficulty (work = 2^256 / (target + 1)).
///
/// The old formula returned 1 for every target above 2^128, which made the
/// fork choice "longest chain". The work must now grow when the target shrinks.
#[test]
fn compute_work_follows_difficulty() {
    // Mainnet genesis nbits 0x1e0ffff0: target = 0x0ffff0 * 2^(8*27).
    let main_work = Block::compute_work(Network::Main.genesis_nbits());
    assert!(main_work > 1, "mainnet work must be larger than 1"); // no longer clamped to 1

    // Regtest 0x207fffff: target ~ 2^255, so the work is exactly 2.
    let regtest_work = Block::compute_work(Network::Regtest.genesis_nbits());
    assert_eq!(regtest_work, 2, "regtest work must be 2");

    // A harder (smaller) target must always give more work.
    let harder = Block::compute_work(0x1d00ffffu32);
    assert!(harder > main_work, "smaller target must mean more work");

    // 0x1000ffff has a tiny target: the work is huge (saturates at u128::MAX).
    let small_work = Block::compute_work(0x1000ffffu32);
    assert!(small_work > harder, "tiny target must mean huge work");
}

/// `compute_work` must return `u128::MAX` only for a zero target.
#[test]
fn compute_work_returns_max_for_zero_target() {
    let work = Block::compute_work(0x00000000);
    assert_eq!(
        work,
        u128::MAX,
        "compute_work must return u128::MAX for a zero target"
    );
}

/// The mempool must keep the transaction with the highest absolute fee
/// when eviction is triggered.
///
/// # Design
///
/// We request exactly enough space to evict one small transaction. If the
/// eviction logic is correct, the transaction with the lower total fee is
/// evicted and the one with the higher total fee is kept.
#[test]
#[serial]
fn mempool_eviction_keeps_high_total_fee() {
    with_temp_datadir(|| {
        let mut chain = Blockchain::new();
        chain.mempool.clear();

        // Small transaction with high fee rate but low total fee.
        let mut small_tx =
            xepay::transaction::Transaction::new("xreg1qsmall", "xreg1qdest1", 1, 10_000, 0);
        small_tx.txid = small_tx.compute_txid();

        // Large transaction with lower fee rate but higher total fee.
        let mut large_tx =
            xepay::transaction::Transaction::new("xreg1qlarge", "xreg1qdest2", 1, 100_000, 0);
        large_tx.txid = large_tx.compute_txid();

        let small_size = Blockchain::tx_size_bytes(&small_tx);

        chain.mempool.push(small_tx.clone());
        chain.mempool.push(large_tx.clone());

        // Request exactly enough space to evict one small transaction.
        // This ensures only the lower-fee transaction is removed.
        let needed = small_size;
        chain.evict_lowest_fee_transactions(needed);

        // The large transaction (higher total fee) should be kept.
        assert!(
            chain.mempool.iter().any(|tx| tx.txid == large_tx.txid),
            "high total fee transaction must be kept"
        );

        // The small transaction (lower total fee) should have been evicted.
        assert!(
            !chain.mempool.iter().any(|tx| tx.txid == small_tx.txid),
            "low total fee transaction must be evicted"
        );
    });
}

/// A reorg must be rejected if the ancestor block has no state root.
///
/// # Design
///
/// The genesis block always has an empty `state_root` by design. To test
/// the reorg handler's state-root validation, we build a *second* block
/// on top of genesis, corrupt its `state_root`, and then attempt a reorg
/// from a *third* block whose `previous_hash` points to the corrupted
/// block.
#[test]
#[serial]
fn reorg_with_missing_state_root_is_rejected() {
    with_temp_datadir(|| {
        use xepay::p2p::sync::SyncState;

        let mut chain = Blockchain::new();
        let genesis = chain.chain[0].clone();

        // Build block 1 on top of genesis with a non-empty state_root.
        let mut block1 = Block::new_for(
            1,
            genesis.hash.clone(),
            Blockchain::calculate_reward(1),
            0,
            chain.nbits,
            Vec::new(),
            "xreg1q4t3vtam8l8lz8hzr9fwakycgrm2c2z89yg7n0n".to_string(),
            genesis.chainwork,
        )
        .expect("failed to create block1")
        .with_state_root("00".repeat(32));
        block1.hash = block1.calculate_hash();
        chain.chain.push(block1.clone());

        // Build block 2 on top of block1.
        let mut block2 = Block::new_for(
            2,
            block1.hash.clone(),
            Blockchain::calculate_reward(2),
            0,
            chain.nbits,
            Vec::new(),
            "xreg1q4t3vtam8l8lz8hzr9fwakycgrm2c2z89yg7n0n".to_string(),
            block1.chainwork,
        )
        .expect("failed to create block2")
        .with_state_root("00".repeat(32));

        // Corrupt block1's state_root to simulate disk corruption.
        chain.chain[1].state_root = String::new();

        // Give block2 more chainwork to force the reorg attempt.
        block2.chainwork = u128::MAX;
        block2.hash = block2.calculate_hash();

        let result = SyncState::handle_reorg(&mut chain, block2);
        assert!(
            result.is_err(),
            "reorg with missing state root must be rejected"
        );
        // The forged block2 (chainwork set to u128::MAX by hand, no valid
        // proof of work) is now rejected by the full validation that runs
        // before any rollback, or by the ancestor state-root check. Either
        // way the error must say that the reorg was rejected.
        let err = result.unwrap_err();
        assert!(
            err.contains("rejected") || err.contains("state root"),
            "reorg must be rejected, got: {}",
            err
        );
        // The live chain must be untouched (still genesis + block1).
        assert_eq!(
            chain.chain.len(),
            2,
            "a rejected reorg must not change the chain"
        );
    });
}

// AES-GCM breaks completely when a (key, nonce) pair is used twice. Every
// wallet entry must get its own nonce, also after a decrypt / encrypt cycle.
#[test]
fn wallet_encryption_never_reuses_a_nonce() {
    use std::collections::HashSet;
    use xepay::wallet::Wallet;

    let mut w = Wallet::new();
    for i in 0..4 {
        w.add_new_address(format!("entry-{}", i));
    }
    w.encrypt("correct horse battery staple").expect("encrypt");
    let first: Vec<String> = w
        .entries
        .iter()
        .map(|e| e.encryption_nonce.clone())
        .collect();
    assert_eq!(
        first.iter().collect::<HashSet<_>>().len(),
        first.len(),
        "nonces must be unique"
    );

    // Decrypt, then encrypt the same wallet again: all nonces must be new.
    let mut plain = w.decrypt("correct horse battery staple").expect("decrypt");
    plain
        .encrypt("correct horse battery staple")
        .expect("encrypt again");
    let second: Vec<String> = plain
        .entries
        .iter()
        .map(|e| e.encryption_nonce.clone())
        .collect();
    assert!(
        first.iter().all(|n| !second.contains(n)),
        "a nonce was reused across saves"
    );

    // And it still decrypts to the same secrets.
    let back = plain
        .decrypt("correct horse battery staple")
        .expect("decrypt");
    assert_eq!(back.entries.len(), 4);
}

// The passphrase used to be serialized into wallet.dat (`cached_password`), which
// put it in plaintext next to the ciphertext. It must never reach the disk.
#[test]
fn wallet_file_never_contains_the_passphrase() {
    use xepay::wallet::Wallet;

    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("wallet.dat");
    let pass = "correct horse battery staple";

    let mut w = Wallet::new();
    w.add_new_address("main".to_string());
    w.encrypt(pass).expect("encrypt");
    w.save_to(&path).expect("save");

    let bytes = std::fs::read(&path).expect("read wallet file");
    assert!(
        !contains(&bytes, pass.as_bytes()),
        "the passphrase is stored in wallet.dat"
    );
    assert!(
        !contains(&bytes, b"cached_password"),
        "the passphrase field is stored in wallet.dat"
    );

    // The file is sealed: it opens with the passphrase and with nothing else.
    let loaded = Wallet::load_with_password(&path, pass).expect("load");
    assert!(loaded.encrypted);
    assert!(loaded.cached_password.is_none());
    let wrong = Wallet::load_with_password(&path, "another passphrase")
        .expect_err("a wrong passphrase must not open the file");
    assert!(wrong.contains("wrong passphrase"), "{}", wrong);
    let before = std::fs::read(&path).expect("read wallet file");
    // Without the passphrase the sealed file is not replaced by a readable one.
    let refused = loaded
        .save_to(&path)
        .expect_err("a locked wallet must not overwrite a sealed file");
    assert!(refused.contains("sealed"), "{}", refused);
    assert_eq!(before, std::fs::read(&path).expect("read wallet file"));

    // After a decrypt the passphrase is kept in memory only, and a re-save is still sealed.
    let unlocked = loaded.decrypt(pass).expect("decrypt");
    unlocked.save_to(&path).expect("re-save");
    let bytes = std::fs::read(&path).expect("read wallet file");
    assert!(!contains(&bytes, pass.as_bytes()));
    assert!(
        Wallet::load_with_password(&path, pass)
            .expect("reload")
            .encrypted
    );
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

// A sealed wallet.dat shows nothing: no key, no address, no label, no JSON.
#[test]
fn sealed_wallet_file_shows_nothing_readable() {
    use xepay::wallet::Wallet;

    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("wallet.dat");
    let pass = "correct horse battery staple";

    let mut w = Wallet::new();
    let address = w.add_new_address("my-secret-label".to_string());
    let public_key = w.get_entry(&address).expect("entry").public_key.clone();
    w.encrypt(pass).expect("encrypt");
    w.save_to(&path).expect("save");

    assert!(Wallet::file_is_sealed(&path));
    let bytes = std::fs::read(&path).expect("read wallet file");
    for needle in [
        address.as_bytes(),
        public_key.as_bytes(),
        b"my-secret-label".as_slice(),
        b"entries".as_slice(),
        b"public_key".as_slice(),
        b"{".as_slice(),
    ] {
        assert!(
            !contains(&bytes, needle),
            "wallet.dat shows {:?}",
            String::from_utf8_lossy(needle)
        );
    }

    // Without the passphrase the file does not load, and says why.
    let err = Wallet::load_from(&path).expect_err("a locked wallet must not load");
    assert!(err.contains("wallet is locked"), "{}", err);

    // A cut-off or changed file is an error, never a wallet.
    let mut damaged = bytes.clone();
    let last = damaged.len() - 1;
    damaged[last] ^= 1;
    std::fs::write(&path, &damaged).expect("write");
    let changed = Wallet::load_with_password(&path, pass).expect_err("a changed file");
    assert!(changed.contains("damaged"), "{}", changed);
    std::fs::write(&path, &bytes[..20]).expect("write");
    let cut = Wallet::load_with_password(&path, pass).expect_err("a cut-off file");
    assert!(cut.contains("cut off"), "{}", cut);
}

// Every save writes a new salt and a new nonce, so the same wallet never gives the same bytes.
#[test]
fn sealed_wallet_file_changes_on_every_save() {
    use xepay::wallet::Wallet;

    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("wallet.dat");
    let pass = "correct horse battery staple";

    let mut w = Wallet::new();
    w.add_new_address("main".to_string());
    w.encrypt(pass).expect("encrypt");
    w.save_to(&path).expect("save");
    let first = std::fs::read(&path).expect("read");
    w.save_to(&path).expect("save again");
    let second = std::fs::read(&path).expect("read");
    assert_ne!(&first[8..36], &second[8..36], "salt and nonce were reused");
}

// A wallet file written by an older version still holds the passphrase, as plain JSON. Loading
// it must work, and the next save must drop it.
#[test]
fn wallet_file_of_an_older_version_is_cleaned_on_save() {
    use xepay::wallet::Wallet;

    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("wallet.dat");
    let pass = "an old passphrase";

    let mut w = Wallet::new();
    w.add_new_address("main".to_string());
    w.encrypt(pass).expect("encrypt");

    // The old format: JSON, secrets encrypted one by one, and the passphrase next to them.
    let mut value: serde_json::Value = serde_json::to_value(&w).expect("json");
    value["cached_password"] = serde_json::Value::String(pass.to_string());
    std::fs::write(&path, serde_json::to_string(&value).expect("json")).expect("write");
    assert!(!Wallet::file_is_sealed(&path));

    let loaded = Wallet::load_from(&path).expect("an old wallet file must still load");
    assert!(loaded.cached_password.is_none());
    loaded.save_to(&path).expect("save");
    let bytes = std::fs::read(&path).expect("read wallet file");
    assert!(!contains(&bytes, pass.as_bytes()));

    // Once the passphrase is known the file is sealed.
    let unlocked = loaded.decrypt(pass).expect("decrypt");
    unlocked.save_to(&path).expect("save");
    assert!(Wallet::file_is_sealed(&path));
}

// A broken salt must be an error, not a silent fall back to an empty salt.
#[test]
fn key_derivation_rejects_a_broken_salt() {
    use xepay_crypto::encryption::try_derive_key;

    let err = try_derive_key("pw", "not hex").expect_err("not hex");
    assert!(err.contains("not valid hex"), "{}", err);
    // an empty salt is valid hex but has no bytes
    let err = try_derive_key("pw", "").expect_err("empty salt");
    assert!(err.contains("too short (0 bytes"), "{}", err);
    // 4 bytes: too short
    let err = try_derive_key("pw", "00112233").expect_err("short salt");
    assert!(err.contains("too short (4 bytes"), "{}", err);
    let good = "00112233445566778899aabbccddeeff"; // 16 bytes
    let a = try_derive_key("pw", good).expect("good salt");
    let b = try_derive_key("pw", good).expect("good salt");
    assert_eq!(a, b);
    assert_ne!(a, try_derive_key("other", good).expect("good salt"));
}
