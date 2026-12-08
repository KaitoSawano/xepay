// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Ed25519 signing for XEPAY.

use ed25519_dalek::{Signer, SigningKey};

use super::{wipe, SECRET_KEY_SIZE};

/// Sign a message with the 32-byte seed of ONE Ed25519 key (the `secret_key`
/// of a pair returned by `KeyPair::key_at`).
pub fn sign(secret_key: &[u8], message: &[u8]) -> Result<Vec<u8>, String> {
    if secret_key.len() != SECRET_KEY_SIZE {
        return Err(format!(
            "secret key must be {} bytes, got {}",
            SECRET_KEY_SIZE,
            secret_key.len()
        ));
    }

    let mut seed: [u8; SECRET_KEY_SIZE] = secret_key
        .try_into()
        .map_err(|_| "secret key must be exactly 32 bytes".to_string())?;

    let signing_key = SigningKey::from_bytes(&seed);
    wipe(&mut seed); // the key object holds its own copy now
    let signature = signing_key.sign(message);

    Ok(signature.to_bytes().to_vec())
}
