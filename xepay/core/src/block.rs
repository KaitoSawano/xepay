// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Block header, block, Merkle roots and the proof-of-work check.
//!
//! PoW rule: the header (without `nonce_pow`) is hashed to a 32-byte *seal
//! hash*; the memory-hard Xephash engine of `xepay-crypto` then evaluates
//! `(height, seal_hash, nonce_pow)` and the 32-byte result must be `<=` the
//! header's `difficulty_target` (big-endian comparison). This is the same rule
//! the node's `pow.rs` uses.

use xepay_crypto::xephash::{meets_target, Engine}; // memory-hard PoW engine

use crate::codec::{Reader, Writer}; // binary encoder / decoder
use crate::error::{BlockError, ConsensusError}; // errors
use crate::types::{Address, Hash32, Transaction, ADDRESS_LEN}; // data types
use crate::util::{compute_merkle_root, xephash}; // hashing + Merkle tree

/// Block header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockHeader {
    /// Header format version (`params::BLOCK_VERSION`).
    pub version: u32,
    /// Height of this block (genesis = 0).
    pub height: u64,
    /// Hash of the previous header.
    pub prev_block_hash: Hash32,
    /// Merkle root over the `TxCore` hashes.
    pub tx_root: Hash32,
    /// Merkle root over the `TxWitness` hashes.
    pub witness_root: Hash32,
    /// Unix time in seconds.
    pub timestamp: u64,
    /// Account that receives reward + fees.
    pub miner_address: Address,
    /// Target the PoW result must not exceed.
    pub difficulty_target: Hash32,
    /// PoW nonce.
    pub nonce_pow: u64,
}

impl BlockHeader {
    /// Encoded size of the header without `nonce_pow`.
    pub const ENCODED_LEN_WITHOUT_NONCE: usize = 4 + 8 + 32 + 32 + 32 + 8 + ADDRESS_LEN + 32;
    /// Encoded size of the full header.
    pub const ENCODED_LEN: usize = Self::ENCODED_LEN_WITHOUT_NONCE + 8;

    /// Append every field except the nonce.
    fn write_without_nonce(&self, w: &mut Writer) {
        w.put_u32(self.version);
        w.put_u64(self.height);
        w.put_raw(&self.prev_block_hash);
        w.put_raw(&self.tx_root);
        w.put_raw(&self.witness_root);
        w.put_u64(self.timestamp);
        w.put_raw(&self.miner_address);
        w.put_raw(&self.difficulty_target);
    }

    /// Encoding without the nonce (input of the seal hash).
    pub fn to_bytes_without_nonce(&self) -> Vec<u8> {
        let mut w = Writer::with_capacity(Self::ENCODED_LEN_WITHOUT_NONCE);
        self.write_without_nonce(&mut w);
        w.into_bytes()
    }

    /// Full deterministic encoding.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut w = Writer::with_capacity(Self::ENCODED_LEN);
        self.write_without_nonce(&mut w);
        w.put_u64(self.nonce_pow);
        w.into_bytes()
    }

    /// Read one header from `r`.
    pub fn read(r: &mut Reader<'_>) -> Result<Self, ConsensusError> {
        Ok(BlockHeader {
            version: r.u32()?,
            height: r.u64()?,
            prev_block_hash: r.array()?,
            tx_root: r.array()?,
            witness_root: r.array()?,
            timestamp: r.u64()?,
            miner_address: r.array()?,
            difficulty_target: r.array()?,
            nonce_pow: r.u64()?,
        })
    }

    /// Decode and reject trailing bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, ConsensusError> {
        let mut r = Reader::new(bytes);
        let header = Self::read(&mut r)?;
        r.finish()?;
        Ok(header)
    }

    /// Block id: hash of the full header.
    pub fn hash(&self) -> Hash32 {
        xephash(&self.to_bytes())
    }

    /// Hash of the header without the nonce (the PoW "header hash").
    pub fn seal_hash(&self) -> Hash32 {
        xephash(&self.to_bytes_without_nonce())
    }

    /// The 32-byte PoW result of this header.
    pub fn pow_result(&self, engine: &Engine) -> Result<Hash32, BlockError> {
        engine
            .verify(self.height, &self.seal_hash(), self.nonce_pow)
            .map(|out| out.result)
            .map_err(|e| BlockError::PowBackend(e.to_string()))
    }

    /// True when the PoW result is not above the header target.
    pub fn meets_pow(&self, engine: &Engine) -> Result<bool, BlockError> {
        let result = self.pow_result(engine)?;
        Ok(meets_target(&result, &self.difficulty_target))
    }

    /// Search a nonce (light mode, single thread: fine for tests and tools; a
    /// production miner uses the full dataset). Returns the number of failed
    /// tries.
    pub fn mine(&mut self, engine: &Engine, max_tries: u64) -> Result<u64, BlockError> {
        let mut tries: u64 = 0;
        while tries < max_tries {
            if self.meets_pow(engine)? {
                return Ok(tries); // current nonce is a valid proof
            }
            self.nonce_pow = self
                .nonce_pow
                .checked_add(1)
                .ok_or(BlockError::NonceExhausted)?;
            tries = tries.checked_add(1).ok_or(BlockError::NonceExhausted)?;
        }
        Err(BlockError::MiningFailed)
    }
}

/// Header + transactions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub header: BlockHeader,
    pub transactions: Vec<Transaction>,
}

impl Block {
    /// Deterministic encoding: header, `u32` transaction count, transactions.
    pub fn to_bytes(&self) -> Result<Vec<u8>, ConsensusError> {
        let count = u32::try_from(self.transactions.len())
            .map_err(|_| ConsensusError::Malformed("too many transactions to encode"))?;
        let mut w = Writer::with_capacity(BlockHeader::ENCODED_LEN);
        w.put_raw(&self.header.to_bytes());
        w.put_u32(count);
        for tx in &self.transactions {
            tx.write(&mut w)?;
        }
        Ok(w.into_bytes())
    }

    /// Decode and reject trailing bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, ConsensusError> {
        let mut r = Reader::new(bytes);
        let header = BlockHeader::read(&mut r)?;
        let count = usize::try_from(r.u32()?)
            .map_err(|_| ConsensusError::Malformed("transaction count too large"))?;
        // A count that cannot fit in the remaining bytes is corrupt; checking
        // it first also bounds the allocation below by the input size.
        let max_possible = r
            .remaining()
            .checked_div(Transaction::MIN_ENCODED_LEN)
            .unwrap_or(0);
        if count > max_possible {
            return Err(ConsensusError::Malformed("transaction count exceeds data"));
        }
        let mut transactions = Vec::with_capacity(count);
        for _ in 0..count {
            transactions.push(Transaction::read(&mut r)?);
        }
        r.finish()?;
        Ok(Block {
            header,
            transactions,
        })
    }
}

/// `(tx_root, witness_root)` of a transaction list.
pub fn compute_roots(transactions: &[Transaction]) -> Result<(Hash32, Hash32), ConsensusError> {
    let mut tx_leaves: Vec<Hash32> = Vec::with_capacity(transactions.len());
    let mut witness_leaves: Vec<Hash32> = Vec::with_capacity(transactions.len());
    for tx in transactions {
        tx_leaves.push(tx.core.leaf_hash()); // hash of the TxCore
        witness_leaves.push(tx.witness.leaf_hash()?); // hash of the TxWitness
    }
    Ok((
        compute_merkle_root(&tx_leaves),
        compute_merkle_root(&witness_leaves),
    ))
}
