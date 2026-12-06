// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Deterministic wallet with auto key-rotation.
//!
//! One 32-byte master seed produces an endless chain of key pairs
//! (`index = 0, 1, 2, ...`). The account address is fixed by key 0. Every
//! transaction is signed with the key of the wallet's current index and
//! commits (`next_auth_hash`) to the key of `index + 1`.

use crate::error::WalletError; // errors
use crate::scheme::{self, ALGO_ED25519}; // key derivation + signing
use crate::types::{
    address_from_pubkey, AccountState, Address, Hash32, Transaction, TxCore, TxWitness, ZERO_HASH,
}; // data types
use crate::util::{ct_eq_32, os_random_32, secure_zero, xephash}; // helpers

/// Wallet of one account.
pub struct Wallet {
    master_seed: [u8; 32],          // secret root of all keys (wiped on drop)
    address: Address,               // permanent account address (from key 0)
    key_index: u64,                 // index of the key that signs the next transaction
    algo_switch_index: Option<u64>, // first key index that uses the future algorithm
}

impl Wallet {
    /// Build a wallet from a master seed. The caller should wipe its own copy
    /// of the seed afterwards (`util::secure_zero`).
    pub fn from_master_seed(master_seed: &[u8; 32]) -> Result<Self, WalletError> {
        let pk0 = scheme::derive_pubkey(master_seed, ALGO_ED25519, 0)?; // public key 0
        Ok(Wallet {
            master_seed: *master_seed,
            address: address_from_pubkey(ALGO_ED25519, &pk0),
            key_index: 0,
            algo_switch_index: None,
        })
    }

    /// New wallet from operating-system randomness.
    pub fn generate() -> Result<Self, WalletError> {
        let mut seed = os_random_32().map_err(|e| WalletError::Randomness(e.to_string()))?;
        let wallet = Self::from_master_seed(&seed);
        secure_zero(&mut seed); // wipe the temporary copy
        wallet
    }

    /// The permanent address.
    pub fn address(&self) -> &Address {
        &self.address
    }

    /// Index of the key that will sign the next transaction.
    pub fn key_index(&self) -> u64 {
        self.key_index
    }

    /// Plan the hard-fork algorithm switch: keys with index >= `from_index`
    /// use `ALGO_FALCON_512` (derivation is rejected until the scheme is enabled).
    pub fn schedule_algo_switch(&mut self, from_index: u64) {
        self.algo_switch_index = Some(from_index);
    }

    /// Algorithm used by key number `index`.
    pub fn algo_at(&self, index: u64) -> u8 {
        match self.algo_switch_index {
            Some(switch) if index >= switch => scheme::ALGO_FALCON_512,
            _ => ALGO_ED25519,
        }
    }

    /// Public key number `index`.
    pub fn derive_pubkey_at(&self, index: u64) -> Result<Vec<u8>, WalletError> {
        scheme::derive_pubkey(&self.master_seed, self.algo_at(index), index)
    }

    /// `xephash(public key number index)`.
    pub fn auth_hash_at(&self, index: u64) -> Result<Hash32, WalletError> {
        Ok(xephash(&self.derive_pubkey_at(index)?))
    }

    /// Find which key the chain currently expects by scanning `0..=max_scan`
    /// and comparing `xephash(pubkey_i)` with `on_chain_active_auth_hash`
    /// (constant time). On success the wallet's index is updated and returned.
    pub fn sync_key_index(
        &mut self,
        on_chain_active_auth_hash: &Hash32,
        max_scan: u64,
    ) -> Result<u64, WalletError> {
        let mut index: u64 = 0;
        loop {
            let candidate = self.auth_hash_at(index)?;
            if ct_eq_32(&candidate, on_chain_active_auth_hash) {
                self.key_index = index; // found: the wallet is in sync again
                return Ok(index);
            }
            if index >= max_scan {
                return Err(WalletError::KeyIndexNotFound { scanned: max_scan });
            }
            index = index.checked_add(1).ok_or(WalletError::KeyIndexOverflow)?;
        }
    }

    /// Low-level: sign `core` with key number `index` (no safety checks; used
    /// by `create_transaction` and by tests that need to build bad transactions).
    pub fn sign_tx_core(&self, index: u64, core: TxCore) -> Result<Transaction, WalletError> {
        let algo_id = self.algo_at(index);
        let digest = core.signing_digest(algo_id); // domain-separated digest
        let (public_key, signature) =
            scheme::sign_digest(&self.master_seed, algo_id, index, &digest)?;
        Ok(Transaction {
            core,
            witness: TxWitness {
                algo_id,
                public_key,
                signature,
            },
        })
    }

    /// Build and sign a payment from `account` (the on-chain state of this wallet).
    ///
    /// The wallet never advances its own index here: call `sync_key_index`
    /// after the transaction was mined. Safety checks before signing:
    /// 1. the account is ours;
    /// 2. our current key matches the on-chain `active_auth_hash` (no drift);
    /// 3. `next_auth_hash = xephash(PubKey[index + 1])` is non-zero, differs
    ///    from the active hash, and equals a fresh re-derivation.
    pub fn create_transaction(
        &self,
        account: &AccountState,
        recipient_address: Address,
        amount: u128,
        fee: u128,
        chain_id: u64,
    ) -> Result<Transaction, WalletError> {
        if account.address != self.address {
            return Err(WalletError::AccountMismatch);
        }
        let index = self.key_index;
        // The key we are about to use must be the one the chain expects.
        if !ct_eq_32(&self.auth_hash_at(index)?, &account.active_auth_hash) {
            return Err(WalletError::KeyIndexDrift);
        }
        // Derive the NEXT key pair (index + 1) and commit to its hash.
        let next_index = index.checked_add(1).ok_or(WalletError::KeyIndexOverflow)?;
        let next_auth_hash = self.auth_hash_at(next_index)?;
        if ct_eq_32(&next_auth_hash, &ZERO_HASH)
            || ct_eq_32(&next_auth_hash, &account.active_auth_hash)
        {
            return Err(WalletError::NextAuthHashInvalid);
        }
        let core = TxCore {
            chain_id,
            sender_address: self.address,
            recipient_address,
            amount,
            fee,
            nonce: account.nonce,
            next_auth_hash,
        };
        // Re-derive PubKey[index + 1] independently and compare before signing.
        let verify_pubkey = self.derive_pubkey_at(next_index)?;
        if !ct_eq_32(&xephash(&verify_pubkey), &core.next_auth_hash) {
            return Err(WalletError::NextAuthHashInvalid);
        }
        self.sign_tx_core(index, core)
    }
}

impl Drop for Wallet {
    // Wipe the master seed when the wallet goes out of scope.
    fn drop(&mut self) {
        secure_zero(&mut self.master_seed);
    }
}

impl std::fmt::Debug for Wallet {
    // Never print the seed.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Wallet")
            .field("address", &self.address)
            .field("key_index", &self.key_index)
            .field("master_seed", &"<redacted>")
            .finish()
    }
}
