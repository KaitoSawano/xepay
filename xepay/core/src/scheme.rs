// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Signature-algorithm registry.
//!
//! This is the ONE place that knows about concrete signature schemes. Adding
//! Falcon-512 at a hard fork means filling the `ALGO_FALCON_512` arms below
//! (see `docs/FALCON_HARDFORK.md`); nothing else in the crate changes.

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey}; // the one external crate

use crate::error::{ConsensusError, WalletError}; // error types
use crate::types::Hash32; // 32-byte hash alias
use crate::util::{secure_zero, xephash}; // wipe + hash

/// Ed25519 (RFC 8032): public key 32 bytes, signature 64 bytes.
pub const ALGO_ED25519: u8 = 0x01;
/// Falcon-512 / FN-DSA: reserved for a future hard fork.
pub const ALGO_FALCON_512: u8 = 0x02;

/// Ed25519 public key length.
pub const ED25519_PUBLIC_KEY_LEN: usize = 32;
/// Ed25519 signature length.
pub const ED25519_SIGNATURE_LEN: usize = 64;
/// Falcon-512 public key length (reserved).
pub const FALCON_512_PUBLIC_KEY_LEN: usize = 897;
/// Falcon-512 signature length (reserved).
pub const FALCON_512_SIGNATURE_LEN: usize = 666;

/// Domain separator of the deterministic key derivation.
pub const KDF_DOMAIN: &[u8] = b"XEPAY_KDF_V1";

/// `(public_key_len, signature_len)` of an algorithm, `None` when unknown.
pub fn expected_lengths(algo_id: u8) -> Option<(usize, usize)> {
    match algo_id {
        ALGO_ED25519 => Some((ED25519_PUBLIC_KEY_LEN, ED25519_SIGNATURE_LEN)),
        ALGO_FALCON_512 => Some((FALCON_512_PUBLIC_KEY_LEN, FALCON_512_SIGNATURE_LEN)),
        _ => None,
    }
}

/// Verify `signature` over `digest` with the scheme named by `algo_id`.
pub fn verify_signature(
    algo_id: u8,
    public_key: &[u8],
    digest: &Hash32,
    signature: &[u8],
) -> Result<(), ConsensusError> {
    match algo_id {
        ALGO_ED25519 => verify_ed25519(public_key, digest, signature),
        // HARD FORK HOOK: call the Falcon-512 verifier here (see the guide).
        ALGO_FALCON_512 => Err(ConsensusError::UnsupportedAlgorithm(ALGO_FALCON_512)),
        other => Err(ConsensusError::UnsupportedAlgorithm(other)),
    }
}

/// Strict Ed25519 verification (RFC 8032 strict rules).
fn verify_ed25519(
    public_key: &[u8],
    digest: &Hash32,
    signature: &[u8],
) -> Result<(), ConsensusError> {
    // Exact lengths first; try_into fails (never panics) on any other size.
    let pk_bytes: [u8; ED25519_PUBLIC_KEY_LEN] = public_key
        .try_into()
        .map_err(|_| ConsensusError::BadKeyLength)?;
    let sig_bytes: [u8; ED25519_SIGNATURE_LEN] = signature
        .try_into()
        .map_err(|_| ConsensusError::BadSignatureLength)?;
    // Decode the point; invalid encodings are rejected here.
    let verifying_key =
        VerifyingKey::from_bytes(&pk_bytes).map_err(|_| ConsensusError::InvalidPublicKey)?;
    let sig = Signature::from_bytes(&sig_bytes); // raw R || S, no checks yet
                                                 // verify_strict rejects non-canonical S (S >= L, malleability) and
                                                 // small-order / identity keys and R values.
    verifying_key
        .verify_strict(digest, &sig)
        .map_err(|_| ConsensusError::InvalidSignature)
}

/// `derive_seed_32(input)`: the 32-byte KDF output (our own SHA3-256 based hash).
pub fn derive_seed_32(input: &[u8]) -> Hash32 {
    xephash(input)
}

/// `seed_i = derive_seed_32(KDF_DOMAIN || master_seed || [algo_id] || index_be)`.
pub fn kdf_seed(master_seed: &[u8; 32], algo_id: u8, index: u64) -> Hash32 {
    let mut buf: Vec<u8> = Vec::with_capacity(KDF_DOMAIN.len().saturating_add(41));
    buf.extend_from_slice(KDF_DOMAIN); // domain separation
    buf.extend_from_slice(master_seed); // secret input
    buf.push(algo_id); // key of another algorithm never collides
    buf.extend_from_slice(&index.to_be_bytes()); // key index
    let seed = derive_seed_32(&buf); // derive
    secure_zero(&mut buf); // the buffer held the master seed: wipe it
    seed
}

/// Public key of key number `index` of this wallet seed.
pub fn derive_pubkey(
    master_seed: &[u8; 32],
    algo_id: u8,
    index: u64,
) -> Result<Vec<u8>, WalletError> {
    match algo_id {
        ALGO_ED25519 => {
            let mut seed = kdf_seed(master_seed, algo_id, index); // seed_i
            let signing_key = SigningKey::from_bytes(&seed); // key from seed
            secure_zero(&mut seed); // wipe seed_i right away
            Ok(signing_key.verifying_key().to_bytes().to_vec())
        }
        // HARD FORK HOOK: derive the Falcon-512 public key from `kdf_seed(..)` here.
        other => Err(WalletError::UnsupportedAlgorithm(other)),
    }
}

/// Sign `digest` with key number `index`; returns `(public_key, signature)`.
pub fn sign_digest(
    master_seed: &[u8; 32],
    algo_id: u8,
    index: u64,
    digest: &Hash32,
) -> Result<(Vec<u8>, Vec<u8>), WalletError> {
    match algo_id {
        ALGO_ED25519 => {
            let mut seed = kdf_seed(master_seed, algo_id, index); // seed_i
            let signing_key = SigningKey::from_bytes(&seed); // key from seed
            secure_zero(&mut seed); // wipe seed_i right away
            let public_key = signing_key.verifying_key().to_bytes().to_vec();
            let signature = signing_key.sign(digest).to_bytes().to_vec(); // 64 bytes
            Ok((public_key, signature))
        }
        // HARD FORK HOOK: sign with Falcon-512 here.
        other => Err(WalletError::UnsupportedAlgorithm(other)),
    }
}
