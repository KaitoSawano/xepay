// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Account structure for the Merkle-trie state trie.

use rlp::{Decodable, DecoderError, Encodable, Rlp, RlpStream};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Account {
    pub nonce: u64,
    pub balance: u64,
    /// Immature rewards keyed by the height at which they were credited.
    /// A `BTreeMap` is used instead of a `Vec` so that the RLP encoding is
    /// deterministic regardless of the order in which rewards were
    /// credited, settled, or replayed. Two nodes that hold the same set of
    /// (height, amount) pairs therefore always produce the same state root.
    pub immature_rewards: BTreeMap<u64, u64>,
    pub code: Vec<u8>,
    // Changed from HashMap to BTreeMap for deterministic RLP encoding.
    pub storage: BTreeMap<[u8; 32], [u8; 32]>,
    /// Hash (20 bytes) of the public key that may sign the NEXT transaction
    /// of this account (auto key-rotation). Empty means "never rotated": the
    /// expected key is key number 0, whose hash is part of the address itself.
    #[serde(default)]
    pub auth_hash: Vec<u8>,
}

impl Encodable for Account {
    fn rlp_append(&self, s: &mut RlpStream) {
        // The auth hash is only encoded once it exists, so accounts that never
        // rotated keep exactly the same encoding (and state root) as before.
        s.begin_list(if self.auth_hash.is_empty() { 5 } else { 6 });
        s.append(&self.nonce);
        s.append(&self.balance);
        // The immature rewards are encoded as a list of (height, amount)
        // pairs in ascending height order because the backing container is
        // a `BTreeMap`. This keeps the encoding stable across runs.
        s.begin_list(self.immature_rewards.len());
        for (height, amount) in &self.immature_rewards {
            s.begin_list(2);
            s.append(height);
            s.append(amount);
        }
        s.append(&self.code);
        s.begin_list(self.storage.len());
        for (k, v) in &self.storage {
            s.begin_list(2);
            s.append(&k.to_vec());
            s.append(&v.to_vec());
        }
        if !self.auth_hash.is_empty() {
            s.append(&self.auth_hash);
        }
    }
}

impl Decodable for Account {
    fn decode(rlp: &Rlp) -> Result<Self, DecoderError> {
        let nonce: u64 = rlp.val_at(0)?;
        let balance: u64 = rlp.val_at(1)?;
        let immature_list = rlp.at(2)?;
        let mut immature_rewards = BTreeMap::new();
        for i in 0..immature_list.item_count()? {
            let item = immature_list.at(i)?;
            let height: u64 = item.val_at(0)?;
            let amount: u64 = item.val_at(1)?;
            // If two entries share the same height, the amounts are summed
            // so that the decoded account is independent of the order in
            // which the duplicates appeared on the wire.
            let entry = immature_rewards.entry(height).or_insert(0u64);
            *entry = entry.saturating_add(amount);
        }
        let code: Vec<u8> = rlp.val_at(3)?;
        let storage_list = rlp.at(4)?;
        let mut storage = BTreeMap::new();
        for i in 0..storage_list.item_count()? {
            let item = storage_list.at(i)?;
            let key_vec: Vec<u8> = item.val_at(0)?;
            let value_vec: Vec<u8> = item.val_at(1)?;

            // Prevent panic if data from disk is corrupted or length is wrong.
            if key_vec.len() != 32 || value_vec.len() != 32 {
                return Err(DecoderError::Custom("invalid storage key/value length"));
            }

            let mut key = [0u8; 32];
            let mut value = [0u8; 32];
            key.copy_from_slice(&key_vec);
            value.copy_from_slice(&value_vec);
            storage.insert(key, value);
        }
        // Optional sixth item: the auth hash (absent for accounts that never rotated).
        let auth_hash: Vec<u8> = if rlp.item_count()? > 5 {
            rlp.val_at(5)?
        } else {
            Vec::new()
        };
        if !auth_hash.is_empty() && auth_hash.len() != 20 {
            return Err(DecoderError::Custom("invalid auth hash length"));
        }
        Ok(Account {
            nonce,
            balance,
            immature_rewards,
            code,
            storage,
            auth_hash,
        })
    }
}
