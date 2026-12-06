// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Hand-written error types (no `thiserror`): `ConsensusError`, `BlockError`
//! and `WalletError`, each with `Display` and `std::error::Error`.

use std::fmt; // Display implementations

/// Errors of transaction validation, binary decoding and the commit-reveal pool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConsensusError {
    /// The binary data is malformed (message says why).
    Malformed(&'static str),
    /// Extra bytes were found after the last field.
    TrailingBytes,
    /// The transaction was made for another chain.
    WrongChainId,
    /// The algorithm id is unknown or not active at this height.
    UnsupportedAlgorithm(u8),
    /// Public key length does not match the algorithm.
    BadKeyLength,
    /// Signature length does not match the algorithm.
    BadSignatureLength,
    /// The public key bytes are not a valid key.
    InvalidPublicKey,
    /// The signature is invalid (also covers non-canonical / small-order cases).
    InvalidSignature,
    /// `xephash(public_key)` is not the account's `active_auth_hash`.
    AuthHashMismatch,
    /// `next_auth_hash` is all zero or equal to the current `active_auth_hash`.
    InvalidNextAuthHash,
    /// The sender account does not exist.
    UnknownAccount,
    /// The transaction nonce is not the account nonce.
    BadNonce { expected: u64, got: u64 },
    /// The amount is zero.
    ZeroAmount,
    /// The fee is below the minimum fee.
    FeeTooLow,
    /// An address has an unknown algorithm prefix.
    InvalidAddress,
    /// The balance cannot pay amount + fee.
    InsufficientBalance,
    /// An addition overflowed `u128` / `u64` (amount + fee, nonce, ...).
    ArithmeticOverflow,
    /// Crediting the recipient would overflow its balance.
    BalanceOverflow,
    /// This commitment is already in the pool.
    CommitDuplicate,
    /// No commitment matches the revealed transaction + salt.
    CommitNotFound,
    /// The commit pool is full.
    CommitPoolFull,
    /// The ready queue is full (too many transactions, too many bytes, or too
    /// many from one sender).
    ReadyPoolFull,
    /// The same transaction is already waiting in the ready queue.
    DuplicateTransaction,
    /// The reveal came before `MIN_COMMIT_DELAY` blocks passed.
    RevealTooEarly,
    /// The reveal came after `MAX_COMMIT_EXPIRY` blocks.
    CommitExpired,
}

impl fmt::Display for ConsensusError {
    // Human readable text for logs and RPC answers.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConsensusError::Malformed(m) => write!(f, "malformed data: {}", m),
            ConsensusError::TrailingBytes => write!(f, "trailing bytes after last field"),
            ConsensusError::WrongChainId => write!(f, "wrong chain id"),
            ConsensusError::UnsupportedAlgorithm(a) => {
                write!(f, "unsupported or inactive algorithm id 0x{:02x}", a)
            }
            ConsensusError::BadKeyLength => write!(f, "bad public key length"),
            ConsensusError::BadSignatureLength => write!(f, "bad signature length"),
            ConsensusError::InvalidPublicKey => write!(f, "invalid public key"),
            ConsensusError::InvalidSignature => write!(f, "invalid signature"),
            ConsensusError::AuthHashMismatch => {
                write!(
                    f,
                    "public key does not match the account's active auth hash"
                )
            }
            ConsensusError::InvalidNextAuthHash => {
                write!(f, "next auth hash is zero or equal to the active auth hash")
            }
            ConsensusError::UnknownAccount => write!(f, "unknown sender account"),
            ConsensusError::BadNonce { expected, got } => {
                write!(f, "bad nonce: expected {}, got {}", expected, got)
            }
            ConsensusError::ZeroAmount => write!(f, "amount must be greater than zero"),
            ConsensusError::FeeTooLow => write!(f, "fee is below the minimum fee"),
            ConsensusError::InvalidAddress => write!(f, "invalid address"),
            ConsensusError::InsufficientBalance => write!(f, "insufficient balance"),
            ConsensusError::ArithmeticOverflow => write!(f, "arithmetic overflow"),
            ConsensusError::BalanceOverflow => write!(f, "recipient balance overflow"),
            ConsensusError::CommitDuplicate => write!(f, "commitment already in the pool"),
            ConsensusError::CommitNotFound => write!(f, "no matching commitment"),
            ConsensusError::CommitPoolFull => write!(f, "commit pool is full"),
            ConsensusError::ReadyPoolFull => write!(f, "ready queue is full"),
            ConsensusError::DuplicateTransaction => {
                write!(f, "transaction is already in the ready queue")
            }
            ConsensusError::RevealTooEarly => write!(f, "reveal came before the minimum delay"),
            ConsensusError::CommitExpired => write!(f, "commitment expired"),
        }
    }
}

impl std::error::Error for ConsensusError {}

/// Errors of block validation and mining.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockError {
    /// A consensus-level error that is not tied to one transaction.
    Consensus(ConsensusError),
    /// Transaction number `index` of the block is invalid.
    InvalidTransaction {
        index: usize,
        source: ConsensusError,
    },
    /// Unknown header version.
    BadVersion,
    /// The height is not the next height of the chain.
    BadHeight { expected: u64, got: u64 },
    /// `prev_block_hash` is not the hash of the chain tip.
    BadPrevHash,
    /// The timestamp is not after the parent timestamp.
    TimestampNotAfterParent,
    /// The timestamp is too far in the future.
    TimestampTooFarInFuture,
    /// The header target differs from the expected target.
    BadTarget,
    /// More transactions than the block limit.
    TooManyTransactions,
    /// The miner address has an unknown algorithm prefix.
    InvalidMinerAddress,
    /// `tx_root` does not match the transactions.
    TxRootMismatch,
    /// `witness_root` does not match the witnesses.
    WitnessRootMismatch,
    /// The proof-of-work result is above the target.
    InsufficientPow,
    /// The PoW engine failed (bad parameters, out of memory, ...).
    PowBackend(String),
    /// The 64-bit nonce space is exhausted.
    NonceExhausted,
    /// No valid nonce found within the allowed number of tries.
    MiningFailed,
    /// Block reward + fees overflow `u128`, or the miner balance would overflow.
    RewardOverflow,
}

impl fmt::Display for BlockError {
    // Human readable text for logs and RPC answers.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BlockError::Consensus(e) => write!(f, "consensus error: {}", e),
            BlockError::InvalidTransaction { index, source } => {
                write!(f, "transaction {} is invalid: {}", index, source)
            }
            BlockError::BadVersion => write!(f, "unknown block version"),
            BlockError::BadHeight { expected, got } => {
                write!(f, "bad height: expected {}, got {}", expected, got)
            }
            BlockError::BadPrevHash => write!(f, "previous block hash mismatch"),
            BlockError::TimestampNotAfterParent => write!(f, "timestamp not after parent"),
            BlockError::TimestampTooFarInFuture => write!(f, "timestamp too far in the future"),
            BlockError::BadTarget => write!(f, "difficulty target is not the expected one"),
            BlockError::TooManyTransactions => write!(f, "too many transactions in block"),
            BlockError::InvalidMinerAddress => write!(f, "invalid miner address"),
            BlockError::TxRootMismatch => write!(f, "tx_root mismatch"),
            BlockError::WitnessRootMismatch => write!(f, "witness_root mismatch"),
            BlockError::InsufficientPow => write!(f, "proof of work does not meet the target"),
            BlockError::PowBackend(m) => write!(f, "pow engine error: {}", m),
            BlockError::NonceExhausted => write!(f, "nonce space exhausted"),
            BlockError::MiningFailed => write!(f, "no valid nonce found"),
            BlockError::RewardOverflow => write!(f, "block reward overflow"),
        }
    }
}

impl std::error::Error for BlockError {}

impl From<ConsensusError> for BlockError {
    // Lets `?` turn a consensus error into a block error.
    fn from(e: ConsensusError) -> Self {
        BlockError::Consensus(e)
    }
}

/// Errors of the wallet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WalletError {
    /// The algorithm is unknown or its implementation is not enabled yet.
    UnsupportedAlgorithm(u8),
    /// The key index would overflow `u64`.
    KeyIndexOverflow,
    /// The wallet key index does not match the on-chain `active_auth_hash`.
    KeyIndexDrift,
    /// `sync_key_index` scanned `0..=scanned` without finding the key.
    KeyIndexNotFound { scanned: u64 },
    /// The next auth hash would be zero, equal to the active one, or does not
    /// match the re-derived next public key.
    NextAuthHashInvalid,
    /// The account belongs to another address than this wallet.
    AccountMismatch,
    /// The operating system could not provide random bytes.
    Randomness(String),
    /// A transaction could not be encoded.
    Encoding(ConsensusError),
}

impl fmt::Display for WalletError {
    // Human readable text for logs and RPC answers.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WalletError::UnsupportedAlgorithm(a) => {
                write!(f, "unsupported algorithm id 0x{:02x}", a)
            }
            WalletError::KeyIndexOverflow => write!(f, "key index overflow"),
            WalletError::KeyIndexDrift => {
                write!(f, "wallet key index is out of sync; call sync_key_index")
            }
            WalletError::KeyIndexNotFound { scanned } => {
                write!(f, "active key not found in indices 0..={}", scanned)
            }
            WalletError::NextAuthHashInvalid => write!(f, "next auth hash is invalid"),
            WalletError::AccountMismatch => write!(f, "account does not belong to this wallet"),
            WalletError::Randomness(m) => write!(f, "randomness error: {}", m),
            WalletError::Encoding(e) => write!(f, "encoding error: {}", e),
        }
    }
}

impl std::error::Error for WalletError {}

impl From<ConsensusError> for WalletError {
    // Lets `?` turn an encoding error into a wallet error.
    fn from(e: ConsensusError) -> Self {
        WalletError::Encoding(e)
    }
}
