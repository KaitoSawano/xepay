// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Ed25519 verification for XEPAY.

use ed25519_dalek::{Signature, VerifyingKey};

use super::{PUBLIC_KEY_SIZE, SIGNATURE_SIZE};

/// Verify an Ed25519 signature using only the public key.
///
/// Uses `verify_strict` (RFC 8032 strict rules): a non-canonical scalar
/// (S >= L, which would make a signature malleable) and small-order public
/// keys or nonce points are rejected.
pub fn verify(public_key: &[u8], message: &[u8], signature: &[u8]) -> bool {
    if public_key.len() != PUBLIC_KEY_SIZE {
        return false;
    }
    if signature.len() != SIGNATURE_SIZE {
        return false;
    }

    let pk_bytes: [u8; PUBLIC_KEY_SIZE] = match public_key.try_into() {
        Ok(v) => v,
        Err(_) => return false,
    };

    let verifying_key = match VerifyingKey::from_bytes(&pk_bytes) {
        Ok(v) => v,
        Err(_) => return false,
    };

    let sig_bytes: [u8; SIGNATURE_SIZE] = match signature.try_into() {
        Ok(s) => s,
        Err(_) => return false,
    };

    let sig = Signature::from_bytes(&sig_bytes);

    verifying_key.verify_strict(message, &sig).is_ok()
}
