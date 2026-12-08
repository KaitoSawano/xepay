// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Address and auth-hash derivation for XEPAY using Ed25519 public keys.
//!
//! The 20-byte hash of a public key is used twice:
//! * the address of an account is the encoding of the hash of key number 0
//!   (the address never changes), and
//! * the auth hash of an account is the hash of the key that may sign its
//!   next transaction (it changes after every transaction).

use xepay_crypto::sha3_256;

use crate::base58;
use crate::bech32;
use crate::blockchain;

use super::{AUTH_HASH_SIZE, PUBLIC_KEY_SIZE};

/// The 20-byte hash of a public key (`sha3_256(public_key || "addr")[..20]`).
pub fn pubkey_hash20(public_key: &[u8]) -> Result<[u8; AUTH_HASH_SIZE], String> {
    if public_key.len() != PUBLIC_KEY_SIZE {
        return Err(format!(
            "public key must be {} bytes, got {}",
            PUBLIC_KEY_SIZE,
            public_key.len()
        ));
    }

    // key bytes followed by the domain tag (explicit buffer, no mixed array types)
    let mut payload: Vec<u8> = Vec::with_capacity(public_key.len() + 4);
    payload.extend_from_slice(public_key);
    payload.extend_from_slice(b"addr");
    let digest = sha3_256(&payload);
    digest
        .get(..AUTH_HASH_SIZE)
        .and_then(|h| <[u8; AUTH_HASH_SIZE]>::try_from(h).ok())
        .ok_or_else(|| "hash is shorter than the auth hash size".to_string())
}

pub fn address_from_public_key(public_key: &[u8]) -> Result<String, String> {
    let hash20 = pubkey_hash20(public_key)?;

    let prefix = blockchain::legacy_prefix_byte();
    let mut body = vec![prefix];
    body.extend_from_slice(&hash20);

    Ok(base58::encode(&body))
}

pub fn verify_legacy_address(address: &str) -> bool {
    let payload = match base58::decode(address) {
        Some(p) => p,
        None => return false,
    };
    if payload.len() != 21 {
        return false;
    }
    let expected_prefix = blockchain::legacy_prefix_byte();
    payload[0] == expected_prefix
}

pub fn address_from_public_key_bech32(public_key: &[u8]) -> Result<String, String> {
    let hash20 = pubkey_hash20(public_key)?;

    let hrp = blockchain::bech32_hrp();
    bech32::encode(hrp, &hash20)
}

pub fn verify_bech32_address(address: &str) -> bool {
    let hrp = blockchain::bech32_hrp();
    match bech32::decode(address) {
        // SECURITY FIX: also require the 20-byte hash length, otherwise
        // addresses with arbitrary payload sizes created junk accounts.
        Some((decoded_hrp, data)) => decoded_hrp == hrp && data.len() == 20,
        None => false,
    }
}

/// The 20-byte hash that an address (either format) was made from. A brand
/// new account has not rotated yet, so this is also its first auth hash.
pub fn address_hash20(address: &str) -> Option<[u8; AUTH_HASH_SIZE]> {
    let hrp = blockchain::bech32_hrp();
    if let Some((decoded_hrp, data)) = bech32::decode(address) {
        if decoded_hrp == hrp && data.len() == AUTH_HASH_SIZE {
            return <[u8; AUTH_HASH_SIZE]>::try_from(data.as_slice()).ok();
        }
    }
    if let Some(payload) = base58::decode(address) {
        if payload.len() == AUTH_HASH_SIZE + 1
            && payload.first() == Some(&blockchain::legacy_prefix_byte())
        {
            return payload
                .get(1..)
                .and_then(|h| <[u8; AUTH_HASH_SIZE]>::try_from(h).ok());
        }
    }
    None
}
