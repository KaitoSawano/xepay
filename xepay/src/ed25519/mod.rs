// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Ed25519 signature primitives for XEPAY (algorithm id `0x01`).
//!
//! # Auto key-rotation
//!
//! A wallet keeps ONE 32-byte master seed. Key number `i` is derived from it
//! with a domain-separated hash, and the account address is the hash of
//! key number 0. The transaction with nonce `n` is signed with key number `n`
//! and announces (`next_auth_hash`) the hash of key number `n + 1`. A public
//! key therefore becomes useless as soon as the transaction that revealed it
//! is mined, which is what keeps the scheme safe against an attacker who can
//! derive a secret key from a public key.
//!
//! Falcon-512 (`0x02`) is reserved for a future hard fork; see
//! `docs/FALCON_HARDFORK.md`.

pub mod address;
pub mod keypair;
pub mod sign;
pub mod verify;

/// Signature algorithm id of Ed25519.
pub const ALGO_ED25519: u8 = 0x01;

/// Signature algorithm id reserved for Falcon-512 (not active yet).
pub const ALGO_FALCON_512: u8 = 0x02;

/// Size of an Ed25519 public key in bytes.
pub const PUBLIC_KEY_SIZE: usize = 32;

/// Size of an Ed25519 secret key (seed) in bytes.
pub const SECRET_KEY_SIZE: usize = 32;

/// Size of an Ed25519 signature in bytes.
pub const SIGNATURE_SIZE: usize = 64;

/// Size of an auth hash (and of the hash part of an address) in bytes.
pub const AUTH_HASH_SIZE: usize = 20;

/// Domain separator of the deterministic key derivation.
pub const KDF_DOMAIN: &[u8] = b"XEPAY_KDF_V1";

/// Overwrite `buf` with zeros in a way the compiler may not optimize away.
/// Used for every buffer that held a seed or a derived secret key.
pub(crate) fn wipe(buf: &mut [u8]) {
    for byte in buf.iter_mut() {
        // SAFETY: `byte` is a valid, aligned, exclusive reference to one u8.
        unsafe { std::ptr::write_volatile(byte, 0u8) };
    }
    // Keep later code from being reordered before the wipe.
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}
