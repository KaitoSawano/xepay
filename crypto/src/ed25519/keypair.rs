// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Ed25519 key pairs and the deterministic key chain of a wallet.

use crate::sha3_256;
use ed25519_dalek::SigningKey;
use rand::rngs::OsRng;
use rand::RngCore;

use super::{wipe, ALGO_ED25519, KDF_DOMAIN, PUBLIC_KEY_SIZE, SECRET_KEY_SIZE};

/// A key pair.
///
/// * For a pair returned by `generate` / `from_secret` this is the WALLET key:
///   `secret_key` is the 32-byte master seed and `public_key` is the public key
///   of key number 0 (the key the account address is made from).
/// * For a pair returned by `key_at` it is a plain Ed25519 pair: `secret_key`
///   is the seed of that single key and can be passed to `sign::sign`.
#[derive(Clone)]
pub struct KeyPair {
    pub public_key: Vec<u8>,
    pub secret_key: Vec<u8>,
}

/// `seed_i = sha3_256(KDF_DOMAIN || master_seed || [algo_id] || index_be)`.
/// `Debug` never shows the secret key, so a `{:?}` in a log line or a failed `assert_eq!` cannot leak it.
impl std::fmt::Debug for KeyPair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyPair")
            .field("public_key", &hex::encode(&self.public_key))
            .field("secret_key", &"<hidden>")
            .finish()
    }
}

fn derive_seed(master: &[u8; SECRET_KEY_SIZE], index: u64) -> [u8; 32] {
    let mut buf: Vec<u8> = Vec::with_capacity(KDF_DOMAIN.len() + SECRET_KEY_SIZE + 1 + 8);
    buf.extend_from_slice(KDF_DOMAIN); // domain separation
    buf.extend_from_slice(master); // secret input
    buf.push(ALGO_ED25519); // keys of another algorithm never collide
    buf.extend_from_slice(&index.to_be_bytes()); // key number, big-endian
    let seed = sha3_256(&buf); // derive
    wipe(&mut buf); // the buffer held the master seed
    seed
}

/// Plain Ed25519 pair of key number `index` of `master`.
fn key_from_master(master: &[u8; SECRET_KEY_SIZE], index: u64) -> KeyPair {
    let mut seed = derive_seed(master, index); // seed of this key
    let signing_key = SigningKey::from_bytes(&seed); // key from seed
    let public_key = signing_key.verifying_key().to_bytes().to_vec();
    let secret_key = seed.to_vec();
    wipe(&mut seed); // wipe the stack copy
    KeyPair {
        public_key,
        secret_key,
    }
}

impl KeyPair {
    /// Generate a new wallet key using the operating system random number generator.
    pub fn generate() -> Result<Self, String> {
        let mut seed = [0u8; SECRET_KEY_SIZE];
        OsRng
            .try_fill_bytes(&mut seed)
            .map_err(|e| format!("operating system randomness failed: {}", e))?;
        let result = Self::from_secret(&seed);
        wipe(&mut seed); // wipe the temporary copy
        result
    }

    /// Rebuild the wallet key from its 32-byte master seed.
    pub fn from_secret(secret_bytes: &[u8]) -> Result<Self, String> {
        if secret_bytes.len() != SECRET_KEY_SIZE {
            return Err(format!(
                "secret key must be {} bytes, got {}",
                SECRET_KEY_SIZE,
                secret_bytes.len()
            ));
        }
        let mut master: [u8; SECRET_KEY_SIZE] = secret_bytes
            .try_into()
            .map_err(|_| "secret key must be exactly 32 bytes".to_string())?;
        let key0 = key_from_master(&master, 0); // address key
        let mut key0_secret = key0.secret_key; // not needed: only the public key is kept
        wipe(&mut key0_secret);
        wipe(&mut master);
        Ok(KeyPair {
            public_key: key0.public_key,
            secret_key: secret_bytes.to_vec(),
        })
    }

    /// Plain Ed25519 pair of key number `index` (this pair must be a wallet key).
    pub fn key_at(&self, index: u64) -> Result<KeyPair, String> {
        let mut master: [u8; SECRET_KEY_SIZE] = self
            .secret_key
            .as_slice()
            .try_into()
            .map_err(|_| "wallet secret must be exactly 32 bytes".to_string())?;
        let key = key_from_master(&master, index);
        wipe(&mut master);
        if key.public_key.len() != PUBLIC_KEY_SIZE {
            return Err("derived public key has an unexpected size".to_string());
        }
        Ok(key)
    }

    /// Find which key number `index <= max_scan` hashes to `expected_auth_hash`
    /// (used to re-synchronise a wallet with the chain). `hint` is tried first,
    /// because for wallet-made transactions the key number equals the nonce.
    pub fn find_key_index(
        &self,
        expected_auth_hash: &[u8],
        hint: u64,
        max_scan: u64,
    ) -> Result<Option<u64>, String> {
        let matches = |index: u64| -> Result<bool, String> {
            let key = self.key_at(index)?;
            let hash = super::address::pubkey_hash20(&key.public_key)?;
            Ok(hash.as_slice() == expected_auth_hash)
        };
        if hint <= max_scan && matches(hint)? {
            return Ok(Some(hint));
        }
        let mut index: u64 = 0;
        while index <= max_scan {
            if matches(index)? {
                return Ok(Some(index));
            }
            index = match index.checked_add(1) {
                Some(v) => v,
                None => break,
            };
        }
        Ok(None)
    }

    pub fn public_key_hex(&self) -> String {
        hex::encode(&self.public_key)
    }

    pub fn secret_key_hex(&self) -> String {
        hex::encode(&self.secret_key)
    }
}

#[cfg(test)]
mod debug_tests {
    use super::KeyPair;

    #[test]
    fn debug_output_hides_the_secret_key() {
        let kp = KeyPair::generate().expect("keypair");
        let secret_hex = kp.secret_key_hex();
        let text = format!("{:?}", kp);
        assert!(!text.contains(&secret_hex));
        assert!(text.contains("<hidden>"));
    }
}
