// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Flat key-value state database backed by the key-value store.
//!
//! Each account is stored under its address bytes. The value is the RLP
//! encoding of the account. On top of the flat store an in-memory Merkle
//! Patricia Trie (`trie.rs`) yields the Merkle-trie state root.
//!
//! Crash safety: a block is applied to an in-memory overlay
//! (`begin_block`), the post-state root is computed and verified, and
//! only then everything (accounts, undo data, tip marker) is written in
//! ONE synced write batch (`commit_block`). A crash therefore
//! leaves either the old state or the new one, never a mix.
//! Keys starting with 0x00 are metadata, never accounts.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;

use crate::storage::kv::{KvBatch as WriteBatch, KvDb};

use super::account::Account;
use super::trie::{Hash32, StateTrie};
use crate::consensus::rules;
use crate::storage::undo::UndoData;
use xepay_crypto::sha3_256;

/// Move every immature reward whose maturity height has been reached into
/// the spendable balance, and keep the rest in the map. This is the only
/// place where maturity is resolved, so the live path and any other
/// caller cannot disagree about when a reward becomes spendable.
fn settle_maturity(acc: &mut Account, current_height: u64, maturity: u64) -> Result<(), String> {
    let mut still_immature = BTreeMap::new();
    for (height, amount) in std::mem::take(&mut acc.immature_rewards) {
        if current_height >= height.saturating_add(maturity) {
            acc.balance = acc
                .balance
                .checked_add(amount)
                .ok_or_else(|| "balance overflow while maturing reward".to_string())?;
        } else {
            still_immature.insert(height, amount);
        }
    }
    acc.immature_rewards = still_immature;
    Ok(())
}

/// Apply a single transaction to an in-memory account.
///
/// The caller loads the account, calls this function, and stores the
/// result back into the database. The function performs no I/O and reads
/// no global state, so it is the single source of truth for the state
/// transition.
// The transition needs both accounts plus every transaction field, so the
// argument list is long on purpose (the function stays free of I/O).
#[allow(clippy::too_many_arguments)]
fn apply_tx_to_account(
    from_acc: &mut Account,
    to_acc: Option<&mut Account>,
    tx_from: &str,
    tx_to: &str,
    amount: u64,
    fee: u64,
    nonce: u64,
    current_height: u64,
) -> Result<(), String> {
    let maturity = rules::coinbase_maturity_at(current_height);

    settle_maturity(from_acc, current_height, maturity)?;

    if from_acc.nonce != nonce {
        return Err(format!(
            "invalid nonce: got {}, expected {}",
            nonce, from_acc.nonce
        ));
    }

    let total = amount
        .checked_add(fee)
        .ok_or_else(|| "amount + fee overflows u64".to_string())?;

    if from_acc.balance < total {
        return Err(format!(
            "insufficient mature balance: required {}, available {}",
            total, from_acc.balance
        ));
    }

    from_acc.balance = from_acc
        .balance
        .checked_sub(total)
        .ok_or_else(|| "underflow during deduction".to_string())?;

    from_acc.nonce = from_acc
        .nonce
        .checked_add(1)
        .ok_or_else(|| "sender nonce overflow".to_string())?;

    if tx_from != tx_to {
        let to = to_acc.ok_or_else(|| "recipient account is required".to_string())?;
        to.balance = to
            .balance
            .checked_add(amount)
            .ok_or_else(|| "recipient balance overflow".to_string())?;
    } else {
        from_acc.balance = from_acc
            .balance
            .checked_add(amount)
            .ok_or_else(|| "self-send refund overflow".to_string())?;
    }

    Ok(())
}

/// Record a block reward as an immature reward keyed by the block height.
/// It is moved into the spendable balance lazily by `settle_maturity`
/// when the account is next touched. Because the immature rewards are
/// stored in a `BTreeMap`, the encoding is deterministic.
fn credit_reward_to_account(
    acc: &mut Account,
    reward: u64,
    block_height: u64,
) -> Result<(), String> {
    let entry = acc.immature_rewards.entry(block_height).or_insert(0u64);
    *entry = entry
        .checked_add(reward)
        .ok_or_else(|| "immature reward overflow".to_string())?;
    Ok(())
}

const META_TIP: &[u8] = b"\x00tip";
const META_UNDO_PREFIX: &[u8] = b"\x00undo";
/// Prefix of the public-key registry entries (address -> public key).
const META_PK_PREFIX: &[u8] = b"\x00pk";

/// Database key of the registry entry of `address`.
fn pk_key(address: &str) -> Vec<u8> {
    let mut k = META_PK_PREFIX.to_vec();
    k.extend_from_slice(address.as_bytes());
    k
}

/// Trie key of a registry entry (separate namespace from accounts).
fn pk_leaf_key(address: &str) -> Hash32 {
    sha3_256(format!("pk|{}", address).as_bytes())
}

fn undo_key(height: u64) -> Vec<u8> {
    let mut k = META_UNDO_PREFIX.to_vec();
    k.extend_from_slice(&height.to_be_bytes());
    k
}

fn is_meta_key(k: &[u8]) -> bool {
    k.first() == Some(&0u8)
}

fn leaf_key(address: &str) -> Hash32 {
    sha3_256(address.as_bytes())
}

fn leaf_value(account: &Account) -> Hash32 {
    sha3_256(&rlp::encode(account))
}

/// Key of an account in the state trie (what a Merkle proof is asked for).
pub fn account_leaf_key(address: &str) -> Hash32 {
    leaf_key(address)
}

/// Value of an account in the state trie: SHA3-256 of its RLP encoding.
pub fn account_leaf_value(account: &Account) -> Hash32 {
    leaf_value(account)
}

/// The state root (hex) of a set of accounts and registered keys, computed in the same way as the
/// state database does. Used to verify a snapshot without opening a database.
pub fn root_of_entries(
    accounts: &BTreeMap<String, Account>,
    pubkeys: &BTreeMap<String, Vec<u8>>,
) -> String {
    let mut trie = StateTrie::new();
    for (address, account) in accounts {
        trie.set(leaf_key(address), leaf_value(account));
    }
    for (address, key) in pubkeys {
        trie.set(pk_leaf_key(address), sha3_256(key));
    }
    hex::encode(trie.root())
}

/// Last block whose state was committed atomically.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct StateTip {
    pub height: u64,
    pub hash: String,
    pub state_root: String,
}

pub struct StateDB {
    db: Mutex<KvDb>,
    trie: Mutex<StateTrie>,
    /// Pending writes of the block being applied. `None` = no open block.
    overlay: Option<BTreeMap<String, Account>>,
    /// Public keys registered by the block being applied.
    pk_overlay: BTreeMap<String, Vec<u8>>,
    /// The first read of the store that failed inside an accessor that has no error to return
    /// (`tip`, `get_pubkey`, `auth_hash_of`). Such a failure must never look like "not found":
    /// a missing key is treated as "never registered", a missing account as "never rotated its
    /// key". Once it is set, nothing is written (`check_fault`) and the node stops accepting
    /// blocks until it is restarted.
    read_fault: Mutex<Option<String>>,
}

impl StateDB {
    pub fn open(path: &Path) -> Result<Self, String> {
        let mut db = KvDb::open(path)?;

        // Rebuild the in-memory trie from the flat store.
        let mut trie = StateTrie::new();
        {
            for (key, value) in db.entries()? {
                if key.starts_with(META_PK_PREFIX) {
                    // Registry entry: goes into the trie under its own key.
                    let addr = String::from_utf8_lossy(&key[META_PK_PREFIX.len()..]).to_string();
                    trie.set(pk_leaf_key(&addr), sha3_256(&value));
                    continue;
                }
                if is_meta_key(&key) {
                    continue;
                }
                let account: Account =
                    rlp::decode(&value).map_err(|e| format!("corrupt account record: {}", e))?;
                let addr = String::from_utf8_lossy(&key).to_string();
                trie.set(leaf_key(&addr), leaf_value(&account));
            }
        }
        Ok(StateDB {
            db: Mutex::new(db),
            trie: Mutex::new(trie),
            overlay: None,
            pk_overlay: BTreeMap::new(),
            read_fault: Mutex::new(None),
        })
    }

    /// Remember that a read of the store failed (the first failure is kept) and say so in the log.
    fn note_fault(&self, what: &str, err: &str) {
        let text = format!("state database read failed ({}): {}", what, err);
        if let Ok(mut slot) = self.read_fault.lock() {
            if slot.is_none() {
                crate::datadir::append_debug_log(&format!("FAULT {}", text));
                eprintln!("[state] {}", text);
                *slot = Some(text);
            }
        }
    }

    /// The first failed read, if there was one. See `read_fault`.
    pub fn read_fault(&self) -> Option<String> {
        self.read_fault.lock().ok().and_then(|slot| slot.clone())
    }

    /// `Err` when a read failed earlier: the state can no longer be trusted, so no write is made.
    fn check_fault(&self) -> Result<(), String> {
        match self.read_fault() {
            Some(text) => Err(text),
            None => Ok(()),
        }
    }

    /// Every account and every registered public key, for a snapshot
    /// (`storage/src/accounts/snapshot.rs`). Not allowed while a block is open.
    #[allow(clippy::type_complexity)]
    pub fn export_all(
        &self,
    ) -> Result<(BTreeMap<String, Account>, BTreeMap<String, Vec<u8>>), String> {
        if self.overlay.is_some() {
            return Err("a block is open: the state cannot be exported now".to_string());
        }
        let mut db = self
            .db
            .lock()
            .map_err(|_| "state database lock poisoned".to_string())?;
        let mut accounts = BTreeMap::new();
        let mut pubkeys = BTreeMap::new();
        for (key, value) in db.entries()? {
            if key.starts_with(META_PK_PREFIX) {
                let addr = String::from_utf8_lossy(&key[META_PK_PREFIX.len()..]).to_string();
                pubkeys.insert(addr, value);
                continue;
            }
            if is_meta_key(&key) {
                continue;
            }
            let account: Account =
                rlp::decode(&value).map_err(|e| format!("corrupt account record: {}", e))?;
            accounts.insert(String::from_utf8_lossy(&key).to_string(), account);
        }
        Ok((accounts, pubkeys))
    }

    /// Replace the whole state with the given accounts and keys. The tip marker is left at the
    /// "rebuilding" value that `reset` writes; the caller sets the real tip afterwards. Used only
    /// by the snapshot loader, after the snapshot has been verified.
    pub fn import_all(
        &mut self,
        accounts: &BTreeMap<String, Account>,
        pubkeys: &BTreeMap<String, Vec<u8>>,
    ) -> Result<(), String> {
        self.reset()?;
        for (address, account) in accounts {
            self.update_account(address, account)?;
        }
        for (address, key) in pubkeys {
            self.register_pubkey(address, key)?;
        }
        self.flush()
    }

    /// Committed state root (hex). Valid only when no block is open.
    pub fn state_root(&self) -> String {
        hex::encode(self.trie.lock().unwrap().root())
    }

    /// Merkle proof of `address` in the committed state: the nodes on the path from the
    /// state root to the account (`proof::verify` checks them). A path that ends elsewhere
    /// proves that the account does not exist. Not allowed while a block is open.
    pub fn prove_account(&self, address: &str) -> Result<Vec<Vec<u8>>, String> {
        if self.overlay.is_some() {
            return Err("a block is open: the state cannot be proven now".to_string());
        }
        self.check_fault()?;
        let mut trie = self
            .trie
            .lock()
            .map_err(|_| "state trie lock poisoned".to_string())?;
        Ok(trie.prove(&leaf_key(address)))
    }

    /// Tip marker written by the last atomic commit, if any.
    pub fn tip(&self) -> Option<StateTip> {
        let mut db = self.db.lock().unwrap();
        match db.get(META_TIP) {
            Ok(found) => found.and_then(|v| bincode::deserialize::<StateTip>(&v).ok()),
            Err(e) => {
                drop(db);
                self.note_fault("tip marker", &e);
                None
            }
        }
    }

    /// Write the tip marker directly (genesis / reindex / migration).
    pub fn set_tip(&mut self, tip: &StateTip) -> Result<(), String> {
        let mut db = self.db.lock().unwrap();
        let bytes = bincode::serialize(tip).map_err(|e| e.to_string())?;
        db.put(META_TIP, &bytes)?;
        db.flush()
    }

    /// Net change of the total money (balance + immature rewards) over all
    /// accounts the open batch touches. A valid block must change it by
    /// exactly its subsidy: transfers and fees only move value around.
    pub fn pending_supply_delta(&self) -> Result<i128, String> {
        // Balance plus immature rewards of one account, without wrapping.
        fn total(a: &Account) -> Result<i128, String> {
            let mut sum = a.balance as i128; // u64 -> i128 is lossless
            for v in a.immature_rewards.values() {
                sum = sum
                    .checked_add(*v as i128) // u64 -> i128 is lossless
                    .ok_or_else(|| "account total overflow".to_string())?;
            }
            Ok(sum)
        }
        let ov = self
            .overlay
            .as_ref()
            .ok_or_else(|| "no open block batch".to_string())?;
        let mut db = self.db.lock().unwrap();
        let mut delta: i128 = 0;
        for (addr, acc) in ov.iter() {
            let old = match db.get(&Self::address_key(addr))? {
                Some(v) => total(
                    &rlp::decode::<Account>(&v).map_err(|e| format!("RLP decode error: {}", e))?,
                )?,
                None => 0,
            };
            let change = total(acc)?
                .checked_sub(old)
                .ok_or_else(|| "supply delta overflow".to_string())?;
            delta = delta
                .checked_add(change)
                .ok_or_else(|| "supply delta overflow".to_string())?;
        }
        Ok(delta)
    }

    /// Open a block batch. All writes go to memory until `commit_block`.
    pub fn begin_block(&mut self) -> Result<(), String> {
        self.check_fault()?;
        if self.overlay.is_some() {
            return Err("a block batch is already open".to_string());
        }
        self.overlay = Some(BTreeMap::new());
        self.pk_overlay.clear();
        Ok(())
    }

    /// Discard the open batch. Nothing was written to disk.
    pub fn abort_block(&mut self) {
        self.overlay = None;
        self.pk_overlay.clear();
    }

    /// Public key registered for `address`, if any (open batch first).
    pub fn get_pubkey(&self, address: &str) -> Option<Vec<u8>> {
        if let Some(pk) = self.pk_overlay.get(address) {
            return Some(pk.clone());
        }
        let mut db = self.db.lock().unwrap();
        match db.get(&pk_key(address)) {
            Ok(found) => found,
            Err(e) => {
                drop(db);
                self.note_fault("public key registry", &e);
                None
            }
        }
    }

    /// Remember the public key of `address` (no-op if already registered).
    /// Inside a block batch the entry is committed with the block.
    pub fn register_pubkey(&mut self, address: &str, pk: &[u8]) -> Result<(), String> {
        if pk.is_empty() || self.get_pubkey(address).is_some() {
            return Ok(());
        }
        self.check_fault()?;
        if self.overlay.is_some() {
            self.pk_overlay.insert(address.to_string(), pk.to_vec());
            return Ok(());
        }
        let mut db = self.db.lock().unwrap();
        db.put(&pk_key(address), pk)?;
        drop(db);
        self.trie
            .lock()
            .unwrap()
            .set(pk_leaf_key(address), sha3_256(pk));
        Ok(())
    }

    /// The auth hash the next transaction of `address` must present: the
    /// stored one after a rotation, otherwise the hash the address was made
    /// from (key number 0). `None` when the address cannot be decoded.
    /// The open block batch is read first, so a transaction that was already
    /// applied in the same block is taken into account.
    pub fn auth_hash_of(&self, address: &str) -> Option<Vec<u8>> {
        match self.get_account(address) {
            Ok(Some(acc)) if !acc.auth_hash.is_empty() => return Some(acc.auth_hash),
            Ok(_) => {}
            Err(e) => self.note_fault("account", &e),
        }
        crate::ed25519::address::address_hash20(address).map(|h| h.to_vec())
    }

    pub fn has_open_block(&self) -> bool {
        self.overlay.is_some()
    }

    /// State root as it would be after the open batch (hex).
    pub fn pending_root(&mut self) -> Result<String, String> {
        let overlay = self
            .overlay
            .as_ref()
            .ok_or_else(|| "no open block batch".to_string())?;
        let mut trie = self.trie.lock().unwrap();
        let mut undo: Vec<(Hash32, Option<Hash32>)> = Vec::with_capacity(overlay.len());
        for (addr, acc) in overlay.iter() {
            let k = leaf_key(addr);
            let old = trie.set(k, leaf_value(acc));
            undo.push((k, old));
        }
        for (addr, pk) in self.pk_overlay.iter() {
            let k = pk_leaf_key(addr);
            let old = trie.set(k, sha3_256(pk));
            undo.push((k, old));
        }
        let root = trie.root();
        for (k, old) in undo.into_iter().rev() {
            match old {
                Some(v) => {
                    trie.set(k, v);
                }
                None => {
                    trie.remove(&k);
                }
            }
        }
        Ok(hex::encode(root))
    }

    /// Atomically persist the open batch together with its undo data and
    /// the new tip marker (one synced WriteBatch).
    pub fn commit_block(
        &mut self,
        height: u64,
        hash: &str,
        state_root: &str,
    ) -> Result<(), String> {
        self.check_fault()?;
        let overlay = self
            .overlay
            .take()
            .ok_or_else(|| "no open block batch".to_string())?;

        let mut db = self.db.lock().unwrap();
        let mut undo = UndoData::new(height);
        let mut batch = WriteBatch::new();
        for (addr, acc) in overlay.iter() {
            let key = Self::address_key(addr);
            let old = match db.get(&key)? {
                Some(v) => Some(
                    rlp::decode::<Account>(&v).map_err(|e| format!("RLP decode error: {}", e))?,
                ),
                None => None,
            };
            undo.record(addr, old);
            batch.put(&key, &rlp::encode(acc));
        }
        for (addr, pk) in self.pk_overlay.iter() {
            batch.put(&pk_key(addr), pk);
            undo.registered.push(addr.clone());
        }
        let undo_bytes = bincode::serialize(&undo).map_err(|e| e.to_string())?;
        batch.put(&undo_key(height), &undo_bytes);
        if height > rules::UNDO_RETENTION {
            batch.delete(&undo_key(height - rules::UNDO_RETENTION));
        }
        let tip = StateTip {
            height,
            hash: hash.to_string(),
            state_root: state_root.to_string(),
        };
        batch.put(
            META_TIP,
            &bincode::serialize(&tip).map_err(|e| e.to_string())?,
        );
        db.write(batch, true)?;
        drop(db);

        let mut trie = self.trie.lock().unwrap();
        for (addr, acc) in overlay.iter() {
            trie.set(leaf_key(addr), leaf_value(acc));
        }
        for (addr, pk) in self.pk_overlay.iter() {
            trie.set(pk_leaf_key(addr), sha3_256(pk));
        }
        self.pk_overlay.clear();
        Ok(())
    }

    /// Atomically undo the block at `height` using the undo data stored
    /// with it. Returns Ok(false) when no undo data exists (the caller
    /// must then rebuild the state from the block history).
    pub fn rollback_block(&mut self, height: u64, new_tip: &StateTip) -> Result<bool, String> {
        self.check_fault()?;
        if self.overlay.is_some() {
            return Err("cannot roll back while a block batch is open".to_string());
        }
        let mut db = self.db.lock().unwrap();
        let undo: UndoData = match db.get(&undo_key(height))? {
            Some(v) => bincode::deserialize(&v).map_err(|e| e.to_string())?,
            None => return Ok(false),
        };
        // The record must be the one written for this height. A record that
        // claims another height is not used (the caller rebuilds the state).
        if undo.height != height {
            return Ok(false);
        }
        let mut batch = WriteBatch::new();
        for e in &undo.entries {
            let key = Self::address_key(&e.address);
            match &e.account {
                Some(a) => batch.put(&key, &rlp::encode(a)),
                None => batch.delete(&key),
            }
        }
        for addr in &undo.registered {
            batch.delete(&pk_key(addr));
        }
        batch.delete(&undo_key(height));
        batch.put(
            META_TIP,
            &bincode::serialize(new_tip).map_err(|e| e.to_string())?,
        );
        db.write(batch, true)?;
        drop(db);

        let mut trie = self.trie.lock().unwrap();
        for e in &undo.entries {
            let k = leaf_key(&e.address);
            match &e.account {
                Some(a) => {
                    trie.set(k, leaf_value(a));
                }
                None => {
                    trie.remove(&k);
                }
            }
        }
        for addr in &undo.registered {
            trie.remove(&pk_leaf_key(addr));
        }
        Ok(true)
    }

    /// Like `rollback_block`, but only when the tip marker of the state says
    /// that the state is exactly after block `hash` at `height`. Undo data is
    /// stored by height, not by block hash: after a branch switch the record
    /// at a height can belong to another block than the one being disconnected.
    /// If the state is not at that block nothing is changed and `Ok(false)` is
    /// returned, which makes the caller rebuild the state from the block
    /// history instead of applying an undo record that does not fit.
    pub fn rollback_block_checked(
        &mut self,
        height: u64,
        hash: &str,
        new_tip: &StateTip,
    ) -> Result<bool, String> {
        match self.tip() {
            Some(t) if t.height == height && t.hash == hash => {}
            _ => return Ok(false),
        }
        self.rollback_block(height, new_tip)
    }

    fn address_key(address: &str) -> Vec<u8> {
        address.as_bytes().to_vec()
    }

    pub fn update_account(&mut self, address: &str, account: &Account) -> Result<(), String> {
        // Keys starting with 0x00 are reserved for metadata.
        if address.as_bytes().first() == Some(&0u8) {
            return Err("invalid address: reserved prefix".to_string());
        }
        self.check_fault()?;
        if let Some(ov) = self.overlay.as_mut() {
            ov.insert(address.to_string(), account.clone());
            return Ok(());
        }
        let key = Self::address_key(address);
        let value = rlp::encode(account).to_vec();
        let mut db = self.db.lock().unwrap();
        db.put(&key, &value)?;
        drop(db);
        self.trie
            .lock()
            .unwrap()
            .set(leaf_key(address), leaf_value(account));
        Ok(())
    }

    pub fn get_account(&self, address: &str) -> Result<Option<Account>, String> {
        if let Some(ov) = self.overlay.as_ref() {
            if let Some(a) = ov.get(address) {
                return Ok(Some(a.clone()));
            }
        }
        let key = Self::address_key(address);
        let mut db = self.db.lock().unwrap();
        match db.get(&key)? {
            Some(value) => {
                let account: Account =
                    rlp::decode(&value).map_err(|e| format!("RLP decode error: {}", e))?;
                Ok(Some(account))
            }
            None => Ok(None),
        }
    }

    /// Drop every account from the live state and start from an empty
    /// database. This is used by the reorg path to rebuild the state from
    /// the block history after a rollback, because the block header no
    /// longer commits to a state root and there is no shorter way to
    /// undo a state transition.
    pub fn reset(&mut self) -> Result<(), String> {
        let mut db = self.db.lock().unwrap();
        // The crash marker goes in FIRST and is flushed: if the process dies in
        // the middle of the deletion, the next start finds an impossible tip and
        // rebuilds, instead of trusting a half-emptied state with an old tip.
        let marker = StateTip {
            height: u64::MAX,
            hash: "rebuilding".to_string(),
            state_root: String::new(),
        };
        let marker_bytes = bincode::serialize(&marker).map_err(|e| e.to_string())?;
        db.put(META_TIP, &marker_bytes)?;
        db.flush()?;
        let keys = collect_keys(&mut db)?;
        for key in keys {
            if key.as_slice() == META_TIP {
                continue; // keeps the marker until the rebuild writes the real tip
            }
            db.delete(&key)?;
        }
        db.flush()?;
        drop(db);
        self.overlay = None;
        self.pk_overlay.clear();
        self.trie.lock().unwrap().clear();
        // The state was emptied and is rebuilt from the blocks: an earlier failed read no longer
        // says anything about it.
        if let Ok(mut slot) = self.read_fault.lock() {
            *slot = None;
        }
        Ok(())
    }

    /// Return the number of accounts currently stored in the database.
    /// This is used by the node to decide whether the state database is
    /// empty and needs to be rebuilt from the block history.
    pub fn account_count(&self) -> usize {
        let mut db = self.db.lock().unwrap();
        match collect_keys(&mut db) {
            Ok(keys) => keys.iter().filter(|k| !is_meta_key(k)).count(),
            Err(_) => 0,
        }
    }

    /// Return the total balance of an address.
    ///
    /// Total balance = `acc.balance` (mature) + sum of all
    /// `immature_rewards` (whether mature or not). This is the amount
    /// that would be available if all immature rewards were mature.
    pub fn balance_of(&self, address: &str) -> u64 {
        match self.get_account(address) {
            Ok(Some(acc)) => {
                let immature: u64 = acc
                    .immature_rewards
                    .values()
                    .copied()
                    .fold(0u64, |acc, x| acc.saturating_add(x));
                acc.balance.saturating_add(immature)
            }
            Ok(None) => 0,
            Err(e) => {
                self.note_fault("account", &e);
                0
            }
        }
    }

    /// Return the mature balance of an address at the given height.
    ///
    /// Mature balance = `acc.balance` + sum of `immature_rewards` whose
    /// maturity height has been reached. Rewards that are still immature
    /// are NOT included.
    pub fn mature_balance_at(&self, address: &str, current_height: u64) -> u64 {
        match self.get_account(address) {
            Ok(Some(acc)) => {
                let maturity = crate::consensus::rules::coinbase_maturity_at(current_height);
                let mut mature = acc.balance;
                for (height, amount) in &acc.immature_rewards {
                    if current_height >= height.saturating_add(maturity) {
                        mature = mature.saturating_add(*amount);
                    }
                }
                mature
            }
            Ok(None) => 0,
            // A failed read is not "no balance": it makes the state untrusted (see `note_fault`),
            // so a valid block is not refused for a read error without any trace.
            Err(e) => {
                self.note_fault("account", &e);
                0
            }
        }
    }

    /// Return the mature balance of an address using the given height.
    pub fn mature_balance_of(&self, address: &str, current_height: u64) -> u64 {
        self.mature_balance_at(address, current_height)
    }

    /// Return the immature balance of an address at the given height.
    ///
    /// Immature balance = sum of `immature_rewards` whose maturity
    /// height has NOT been reached yet.
    pub fn immature_balance_of(&self, address: &str, current_height: u64) -> u64 {
        match self.get_account(address) {
            Ok(Some(acc)) => {
                let maturity = crate::consensus::rules::coinbase_maturity_at(current_height);
                acc.immature_rewards
                    .iter()
                    .filter(|(height, _)| current_height < height.saturating_add(maturity))
                    .map(|(_, amount)| *amount)
                    // Same fold as `balance_of`: a plain `sum()` panics in a debug
                    // build and wraps (reports too little) in a release build.
                    .fold(0u64, |acc, x| acc.saturating_add(x))
            }
            Ok(None) => 0,
            Err(e) => {
                self.note_fault("account", &e);
                0
            }
        }
    }

    pub fn nonce_of(&self, address: &str) -> u64 {
        match self.get_account(address) {
            Ok(Some(acc)) => acc.nonce,
            Ok(None) => 0,
            Err(e) => {
                self.note_fault("account", &e);
                0
            }
        }
    }

    pub fn get_code(&self, address: &str) -> Vec<u8> {
        match self.get_account(address) {
            Ok(Some(acc)) => acc.code.clone(),
            _ => Vec::new(),
        }
    }

    pub fn get_storage(&self, address: &str) -> BTreeMap<[u8; 32], [u8; 32]> {
        match self.get_account(address) {
            Ok(Some(acc)) => acc.storage.clone(),
            _ => BTreeMap::new(),
        }
    }

    pub fn set_storage(
        &mut self,
        address: &str,
        storage: BTreeMap<[u8; 32], [u8; 32]>,
    ) -> Result<(), String> {
        let mut acc = self.get_account(address)?.unwrap_or_else(empty_account);
        acc.storage = storage;
        self.update_account(address, &acc)
    }

    pub fn apply_transaction(
        &mut self,
        from: &str,
        to: &str,
        amount: u64,
        fee: u64,
        nonce: u64,
        current_height: u64,
    ) -> Result<(), String> {
        // No key rotation: the sender keeps its current auth hash.
        self.apply_transaction_with_auth(from, to, amount, fee, nonce, current_height, &[])
    }

    /// Like `apply_transaction`, and in the SAME account write also stores
    /// `next_auth_hash` as the new auth hash of the sender (auto key-rotation).
    /// An empty `next_auth_hash` leaves the auth hash untouched.
    #[allow(clippy::too_many_arguments)] // apply_transaction plus the next key announcement
    pub fn apply_transaction_with_auth(
        &mut self,
        from: &str,
        to: &str,
        amount: u64,
        fee: u64,
        nonce: u64,
        current_height: u64,
        next_auth_hash: &[u8],
    ) -> Result<(), String> {
        if from == to && amount != rules::min_message_amount_at(current_height) {
            return Err("self-transfer is only allowed for message transactions".to_string());
        }

        if amount == 0 {
            return Err("amount must be greater than zero".to_string());
        }

        let mut from_acc = self.get_account(from)?.unwrap_or_else(empty_account);

        if from == to {
            apply_tx_to_account(
                &mut from_acc,
                None,
                from,
                to,
                amount,
                fee,
                nonce,
                current_height,
            )?;
            if !next_auth_hash.is_empty() {
                from_acc.auth_hash = next_auth_hash.to_vec(); // rotate the key
            }
            self.update_account(from, &from_acc)?;
        } else {
            let mut to_acc = self.get_account(to)?.unwrap_or_else(empty_account);
            apply_tx_to_account(
                &mut from_acc,
                Some(&mut to_acc),
                from,
                to,
                amount,
                fee,
                nonce,
                current_height,
            )?;
            if !next_auth_hash.is_empty() {
                from_acc.auth_hash = next_auth_hash.to_vec(); // rotate the key
            }
            self.update_account(to, &to_acc)?;
            self.update_account(from, &from_acc)?;
        }

        Ok(())
    }

    /// Credit a block reward to the miner account.
    ///
    /// The reward is added to `immature_rewards` and stays there until
    /// it matures. Maturity is resolved lazily by `settle_maturity`,
    /// which is called here before the new reward is pushed so that the
    /// live path resolves maturity at the same point every time. This
    /// keeps `acc.balance` and `acc.immature_rewards` consistent.
    pub fn credit_reward(
        &mut self,
        miner: &str,
        reward: u64,
        block_height: u64,
    ) -> Result<(), String> {
        let mut acc = self.get_account(miner)?.unwrap_or_else(empty_account);
        settle_maturity(
            &mut acc,
            block_height,
            rules::coinbase_maturity_at(block_height),
        )?;
        credit_reward_to_account(&mut acc, reward, block_height)?;
        self.update_account(miner, &acc)
    }

    pub fn flush(&mut self) -> Result<(), String> {
        let mut db = self.db.lock().unwrap();
        db.flush()
    }
}

impl std::fmt::Debug for StateDB {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StateDB").finish()
    }
}

fn empty_account() -> Account {
    Account {
        nonce: 0,
        balance: 0,
        immature_rewards: BTreeMap::new(),
        code: Vec::new(),
        storage: BTreeMap::new(),
        auth_hash: Vec::new(),
    }
}

/// Collect every key currently stored in the database.
///
/// `KvDb::keys` always starts at the first entry (the iterator of the
/// engine under it does not do that by itself, the store takes care of it),
/// which the previous version of `reset` got wrong and so left stale
/// accounts in the database.
fn collect_keys(db: &mut KvDb) -> Result<Vec<Vec<u8>>, String> {
    db.keys()
}

// Arithmetic safety of the account transition: every failure is an `Err` (never
// a panic, never a wrapped value). The caller works on copies of the accounts
// and writes them back only after `Ok`, so an `Err` leaves the stored accounts
// untouched.
#[cfg(test)]
mod arithmetic_tests {
    use super::*;

    fn account(balance: u64, nonce: u64) -> Account {
        let mut a = empty_account();
        a.balance = balance;
        a.nonce = nonce;
        a
    }

    #[test]
    fn a_balance_that_covers_amount_and_fee_exactly_is_enough() {
        let mut from = account(1_000 + 10, 7);
        let mut to = account(5, 0);
        apply_tx_to_account(&mut from, Some(&mut to), "a", "b", 1_000, 10, 7, 1)
            .expect("exact fit");
        assert_eq!(from.balance, 0);
        assert_eq!(from.nonce, 8);
        assert_eq!(to.balance, 1_005);
    }

    #[test]
    fn one_unit_too_little_is_an_insufficient_balance_error() {
        let mut from = account(1_000 + 10 - 1, 0);
        let mut to = account(0, 0);
        let e =
            apply_tx_to_account(&mut from, Some(&mut to), "a", "b", 1_000, 10, 0, 1).unwrap_err();
        assert!(e.contains("insufficient"), "{}", e);
    }

    #[test]
    fn amount_plus_fee_that_overflows_is_an_error() {
        let mut from = account(u64::MAX, 0);
        let mut to = account(0, 0);
        let e =
            apply_tx_to_account(&mut from, Some(&mut to), "a", "b", u64::MAX, 1, 0, 1).unwrap_err();
        assert!(e.contains("overflow"), "{}", e);
    }

    #[test]
    fn a_nonce_at_the_maximum_cannot_be_incremented() {
        let mut from = account(100, u64::MAX);
        let mut to = account(0, 0);
        let e =
            apply_tx_to_account(&mut from, Some(&mut to), "a", "b", 1, 0, u64::MAX, 1).unwrap_err();
        assert!(e.contains("nonce overflow"), "{}", e);
    }

    #[test]
    fn a_wrong_nonce_is_an_error() {
        let mut from = account(100, 3);
        let mut to = account(0, 0);
        assert!(apply_tx_to_account(&mut from, Some(&mut to), "a", "b", 1, 0, 4, 1).is_err());
        assert!(apply_tx_to_account(&mut from, Some(&mut to), "a", "b", 1, 0, 2, 1).is_err());
    }

    #[test]
    fn a_recipient_balance_that_would_overflow_is_an_error() {
        let mut from = account(100, 0);
        let mut to = account(u64::MAX, 0);
        let e = apply_tx_to_account(&mut from, Some(&mut to), "a", "b", 1, 0, 0, 1).unwrap_err();
        assert!(e.contains("recipient balance overflow"), "{}", e);
    }

    #[test]
    fn a_reward_that_would_overflow_the_immature_entry_is_an_error() {
        let mut acc = empty_account();
        credit_reward_to_account(&mut acc, u64::MAX, 5).expect("first credit");
        let e = credit_reward_to_account(&mut acc, 1, 5).unwrap_err();
        assert!(e.contains("overflow"), "{}", e);
        // Another height is a separate entry.
        credit_reward_to_account(&mut acc, 1, 6).expect("other height");
    }

    // ---- maturity: the one place where `balance` and `immature_rewards` meet

    #[test]
    fn only_matured_rewards_move_into_the_balance() {
        let m = rules::coinbase_maturity_at(100);
        assert!(m > 0, "rewards must take time to mature");
        let now = 100 + m;
        let mut acc = account(10, 0);
        acc.immature_rewards.insert(100, 5); // matured exactly now
        acc.immature_rewards.insert(now, 7); // minted now: still immature
        settle_maturity(&mut acc, now, m).expect("settle");
        assert_eq!(acc.balance, 15);
        assert_eq!(acc.immature_rewards.len(), 1);
        assert_eq!(acc.immature_rewards.get(&now), Some(&7));
    }

    #[test]
    fn a_balance_at_the_supply_cap_settles_exactly() {
        let m = rules::coinbase_maturity_at(100);
        let reward = crate::consensus::spec::MAX_SUPPLY / 2;
        let mut acc = account(crate::consensus::spec::MAX_SUPPLY - reward, 0);
        acc.immature_rewards.insert(100, reward);
        settle_maturity(&mut acc, 100 + m, m).expect("the largest valid balance fits");
        assert_eq!(acc.balance, crate::consensus::spec::MAX_SUPPLY);
        assert!(acc.immature_rewards.is_empty());
    }

    #[test]
    fn a_matured_reward_that_would_overflow_the_balance_is_an_error() {
        let m = rules::coinbase_maturity_at(100);
        let mut acc = account(u64::MAX, 0);
        acc.immature_rewards.insert(100, 1);
        let e = settle_maturity(&mut acc, 100 + m, m).unwrap_err();
        assert!(e.contains("overflow"), "{}", e);
        // The same failure stops a transfer: the sender's account is settled
        // first, so the transaction is refused (the caller drops its copies).
        let mut from = account(u64::MAX, 0);
        from.immature_rewards.insert(100, 1);
        let mut to = account(0, 0);
        assert!(apply_tx_to_account(&mut from, Some(&mut to), "a", "b", 1, 0, 0, 100 + m).is_err());
    }
}
