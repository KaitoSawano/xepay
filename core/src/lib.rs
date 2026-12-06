// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! XEPAY account / consensus core.
//!
//! * Signatures: Ed25519 today (`algo_id = 0x01`), Falcon-512 reserved (`0x02`).
//! * Accounts: permanent 33-byte address + rotating `active_auth_hash`
//!   (auto key-rotation: every transaction commits to the NEXT key).
//! * Mempool: two-stage commit-reveal.
//! * Everything except `ed25519-dalek` is written with `std` and the XEPAY
//!   hash code in the `xepay-crypto` crate.

// No unsafe code anywhere except the single volatile wipe in `util::secure_zero`.
#![deny(unsafe_code)]
// Consensus-path code must never panic: these lints are enforced by `cargo clippy`
// for non-test code (unwrap / expect / slice indexing / panic! are all forbidden).
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic
    )
)]

pub mod block; // block header, block, Merkle roots and the PoW check
pub mod codec; // deterministic big-endian binary reader / writer
pub mod consensus; // validate_and_apply_tx / validate_and_apply_block
pub mod error; // ConsensusError, BlockError, WalletError
pub mod mempool; // CommitTx and MempoolCommitPool
pub mod params; // chain parameters (chain id, reward, fork heights)
pub mod scheme; // signature-algorithm registry, KDF, sign / verify dispatch
pub mod state; // account state database and the atomic overlay
pub mod types; // AccountState, TxCore, TxWitness, Transaction
pub mod util; // ct_eq_32, secure_zero, hex, Merkle tree, hash helpers
pub mod wallet; // deterministic wallet with key-index recovery

#[cfg(test)]
mod tests;
