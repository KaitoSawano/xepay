// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Small utilities written from scratch with `std` only.
//!
//! * `xephash` / `xephash_concat`: the XEPAY 32-byte hash (SHA3-256 from the
//!   `xepay-crypto` crate; the memory-hard PoW layer lives in
//!   `xepay_crypto::xephash::Engine` and is used by `block.rs`).
//! * `ct_eq_32`: constant-time comparison of two 32-byte values.
//! * `secure_zero`: wipe secrets from memory.
//! * hex encoder / decoder and the Merkle tree.

use crate::error::ConsensusError; // decode errors
use xepay_crypto::sha3::{sha3_256, Sha3_256}; // our own SHA3-256 code

/// The XEPAY 32-byte hash of `data` (SHA3-256 implemented in `xepay-crypto`).
pub fn xephash(data: &[u8]) -> [u8; 32] {
    sha3_256(data) // one-shot hash
}

/// Hash the concatenation of several byte strings without building one buffer.
pub fn xephash_concat(parts: &[&[u8]]) -> [u8; 32] {
    let mut hasher = Sha3_256::new(); // streaming hasher
    for part in parts {
        hasher.update(part); // absorb each part in order
    }
    hasher.finalize() // 32-byte digest
}

/// Constant-time equality of two 32-byte values (no early exit on the first
/// differing byte, so timing does not leak how many bytes matched).
pub fn ct_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff: u8 = 0; // accumulates every difference
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= *x ^ *y; // any differing bit makes diff non-zero
    }
    // black_box stops the optimizer from turning this into an early-exit compare.
    std::hint::black_box(diff) == 0
}

/// Overwrite `buf` with zeros in a way the compiler may not optimize away.
#[allow(unsafe_code)] // the only unsafe block of the crate
pub fn secure_zero(buf: &mut [u8]) {
    for byte in buf.iter_mut() {
        // SAFETY: `byte` is a valid, aligned, exclusive reference to one u8.
        unsafe { std::ptr::write_volatile(byte, 0u8) };
    }
    // Forbid the compiler from reordering later code before the wipe.
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// 32 random bytes from the operating system (used for new wallets and salts).
#[cfg(unix)]
pub fn os_random_32() -> Result<[u8; 32], std::io::Error> {
    use std::io::Read; // read_exact
    let mut file = std::fs::File::open("/dev/urandom")?; // kernel CSPRNG
    let mut out = [0u8; 32]; // output buffer
    file.read_exact(&mut out)?; // fill it completely
    Ok(out)
}

/// Non-unix targets have no `/dev/urandom`; the caller must supply the bytes.
#[cfg(not(unix))]
pub fn os_random_32() -> Result<[u8; 32], std::io::Error> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "no OS randomness source on this platform",
    ))
}

/// Lowercase hexadecimal digits.
const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";

/// Map a value 0..=15 to its hex character.
fn nibble_char(n: u8) -> char {
    HEX_DIGITS
        .get(usize::from(n & 0x0f)) // safe lookup, never panics
        .map(|c| char::from(*c))
        .unwrap_or('0') // unreachable: index is always < 16
}

/// Encode bytes as a lowercase hex string.
pub fn bytes_to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().saturating_mul(2)); // 2 chars per byte
    for b in bytes {
        out.push(nibble_char(*b >> 4)); // high nibble
        out.push(nibble_char(*b & 0x0f)); // low nibble
    }
    out
}

/// Value of one hex character (upper or lower case).
fn nibble_value(c: u8) -> Result<u8, ConsensusError> {
    match c {
        b'0'..=b'9' => Ok(c.wrapping_sub(b'0')),
        b'a'..=b'f' => Ok(c.wrapping_sub(b'a').wrapping_add(10)),
        b'A'..=b'F' => Ok(c.wrapping_sub(b'A').wrapping_add(10)),
        _ => Err(ConsensusError::Malformed("invalid hex character")),
    }
}

/// Decode a hex string (even length, characters 0-9 a-f A-F) into bytes.
pub fn hex_to_bytes(s: &str) -> Result<Vec<u8>, ConsensusError> {
    let raw = s.as_bytes(); // work on bytes, not chars
    if raw.len() & 1 != 0 {
        return Err(ConsensusError::Malformed("odd hex length"));
    }
    let mut out = Vec::with_capacity(raw.len() / 2); // one byte per pair
    for pair in raw.chunks_exact(2) {
        match pair {
            [hi, lo] => {
                let h = nibble_value(*hi)?; // high nibble
                let l = nibble_value(*lo)?; // low nibble
                out.push((h << 4) | l); // combine
            }
            _ => return Err(ConsensusError::Malformed("odd hex length")), // unreachable
        }
    }
    Ok(out)
}

/// Decode exactly 64 hex characters into a 32-byte value.
pub fn hex_to_32(s: &str) -> Result<[u8; 32], ConsensusError> {
    let bytes = hex_to_bytes(s)?; // decode first
    <[u8; 32]>::try_from(bytes.as_slice()) // then check the length
        .map_err(|_| ConsensusError::Malformed("expected 32 bytes of hex"))
}

/// Merkle root of an empty list.
pub const EMPTY_MERKLE_ROOT: [u8; 32] = [0u8; 32];

/// Leaf hash: domain prefix 0x00 so a leaf can never be mistaken for a node.
fn merkle_leaf(item: &[u8; 32]) -> [u8; 32] {
    let prefix = [0x00u8]; // leaf domain byte
    let parts: [&[u8]; 2] = [&prefix, item];
    xephash_concat(&parts)
}

/// Inner node hash: domain prefix 0x01.
fn merkle_node(left: &[u8; 32], right: &[u8; 32]) -> [u8; 32] {
    let prefix = [0x01u8]; // inner-node domain byte
    let parts: [&[u8]; 3] = [&prefix, left, right];
    xephash_concat(&parts)
}

/// Merkle root over already-hashed items.
///
/// An odd node is promoted unchanged to the next level (it is NOT duplicated),
/// so `[a, b, c]` and `[a, b, c, c]` have different roots.
pub fn compute_merkle_root(leaves: &[[u8; 32]]) -> [u8; 32] {
    if leaves.is_empty() {
        return EMPTY_MERKLE_ROOT; // defined root of an empty list
    }
    let mut level: Vec<[u8; 32]> = leaves.iter().map(merkle_leaf).collect(); // hash the leaves
    while level.len() > 1 {
        let mut next: Vec<[u8; 32]> = Vec::new(); // the parent level
        for pair in level.chunks(2) {
            match pair {
                [a, b] => next.push(merkle_node(a, b)), // full pair
                [a] => next.push(*a),                   // odd one out: promote
                _ => {}                                 // chunks(2) never yields other sizes
            }
        }
        level = next; // go one level up (strictly shorter, so the loop ends)
    }
    level.first().copied().unwrap_or(EMPTY_MERKLE_ROOT)
}
