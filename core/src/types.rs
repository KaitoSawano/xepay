// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Account and transaction data structures with deterministic encodings.

use crate::codec::{Reader, Writer}; // binary encoder / decoder
use crate::error::ConsensusError; // errors
use crate::util::{xephash, xephash_concat}; // hashing

/// Length of an address: 1 algorithm byte + 32 hash bytes.
pub const ADDRESS_LEN: usize = 33;
/// Permanent account address: `[algo_id of key 0] || xephash(public_key_0)`.
pub type Address = [u8; ADDRESS_LEN];
/// 32-byte hash.
pub type Hash32 = [u8; 32];
/// The all-zero hash (never a valid `next_auth_hash`).
pub const ZERO_HASH: Hash32 = [0u8; 32];
/// Domain separator of the signed transaction digest.
pub const TX_SIGNING_DOMAIN: &[u8] = b"XEPAY_TX_V1";
/// Largest public key / signature accepted by the decoder (Falcon-512 fits).
pub const MAX_WITNESS_FIELD_LEN: usize = 2048;

/// Build an address from an algorithm id and a 32-byte hash.
pub fn address_from_hash(algo_id: u8, hash: &Hash32) -> Address {
    let mut out = [0u8; ADDRESS_LEN];
    // Copy `algo_id` followed by the hash into the array (no indexing needed).
    for (dst, src) in out
        .iter_mut()
        .zip(std::iter::once(algo_id).chain(hash.iter().copied()))
    {
        *dst = src;
    }
    out
}

/// Address of an account whose key number 0 is `public_key`.
pub fn address_from_pubkey(algo_id: u8, public_key: &[u8]) -> Address {
    address_from_hash(algo_id, &xephash(public_key))
}

/// Algorithm byte of an address.
pub fn address_algo(address: &Address) -> u8 {
    address.first().copied().unwrap_or(0)
}

/// The 32-byte hash part of an address (= `xephash(public_key_0)`).
pub fn address_hash_part(address: &Address) -> Hash32 {
    let mut out = [0u8; 32];
    for (dst, src) in out.iter_mut().zip(address.iter().skip(1)) {
        *dst = *src;
    }
    out
}

/// On-chain state of one account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountState {
    /// Permanent address (never changes).
    pub address: Address,
    /// `xephash` of the public key that may sign the NEXT transaction.
    pub active_auth_hash: Hash32,
    /// Spendable balance.
    pub balance: u128,
    /// Number of transactions already sent (the next valid nonce).
    pub nonce: u64,
}

impl AccountState {
    /// A fresh account: balance 0, nonce 0, active key = key number 0
    /// (its hash is the hash part of the address).
    pub fn new(address: Address) -> Self {
        AccountState {
            address,
            active_auth_hash: address_hash_part(&address),
            balance: 0,
            nonce: 0,
        }
    }

    /// Encoded size: 33 + 32 + 16 + 8.
    pub const ENCODED_LEN: usize = ADDRESS_LEN + 32 + 16 + 8;

    /// Deterministic encoding (for the database).
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut w = Writer::with_capacity(Self::ENCODED_LEN);
        w.put_raw(&self.address);
        w.put_raw(&self.active_auth_hash);
        w.put_u128(self.balance);
        w.put_u64(self.nonce);
        w.into_bytes()
    }

    /// Decode and reject trailing bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, ConsensusError> {
        let mut r = Reader::new(bytes);
        let acct = AccountState {
            address: r.array()?,
            active_auth_hash: r.array()?,
            balance: r.u128()?,
            nonce: r.u64()?,
        };
        r.finish()?; // no garbage after the last field
        Ok(acct)
    }
}

/// The signed part of a transaction ("what is paid").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxCore {
    pub chain_id: u64,
    pub sender_address: Address,
    pub recipient_address: Address,
    pub amount: u128,
    pub fee: u128,
    pub nonce: u64,
    /// Hash of the public key that will sign the sender's NEXT transaction.
    pub next_auth_hash: Hash32,
}

impl TxCore {
    /// Encoded size: 8 + 33 + 33 + 16 + 16 + 8 + 32.
    pub const ENCODED_LEN: usize = 8 + ADDRESS_LEN + ADDRESS_LEN + 16 + 16 + 8 + 32;

    /// Append the encoding to `w`.
    pub fn write(&self, w: &mut Writer) {
        w.put_u64(self.chain_id);
        w.put_raw(&self.sender_address);
        w.put_raw(&self.recipient_address);
        w.put_u128(self.amount);
        w.put_u128(self.fee);
        w.put_u64(self.nonce);
        w.put_raw(&self.next_auth_hash);
    }

    /// Read one core from `r`.
    pub fn read(r: &mut Reader<'_>) -> Result<Self, ConsensusError> {
        Ok(TxCore {
            chain_id: r.u64()?,
            sender_address: r.array()?,
            recipient_address: r.array()?,
            amount: r.u128()?,
            fee: r.u128()?,
            nonce: r.u64()?,
            next_auth_hash: r.array()?,
        })
    }

    /// Deterministic encoding.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut w = Writer::with_capacity(Self::ENCODED_LEN);
        self.write(&mut w);
        w.into_bytes()
    }

    /// Decode and reject trailing bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, ConsensusError> {
        let mut r = Reader::new(bytes);
        let core = Self::read(&mut r)?;
        r.finish()?;
        Ok(core)
    }

    /// Hash of the core: also the transaction id (it does not cover the
    /// witness, so a re-encoded signature cannot change the txid).
    pub fn leaf_hash(&self) -> Hash32 {
        xephash(&self.to_bytes())
    }

    /// The digest that is signed:
    /// `xephash("XEPAY_TX_V1" || chain_id || [algo_id] || sender || recipient
    ///           || amount || fee || nonce || next_auth_hash)`.
    pub fn signing_digest(&self, algo_id: u8) -> Hash32 {
        // Fixed-size big-endian pieces are bound to locals so that every slice
        // below is a plain borrow with an explicit `&[u8]` element type.
        let chain_id = self.chain_id.to_be_bytes(); // 8 bytes
        let algo = [algo_id]; // 1 byte
        let amount = self.amount.to_be_bytes(); // 16 bytes
        let fee = self.fee.to_be_bytes(); // 16 bytes
        let nonce = self.nonce.to_be_bytes(); // 8 bytes
        let parts: [&[u8]; 9] = [
            TX_SIGNING_DOMAIN,
            &chain_id,
            &algo,
            &self.sender_address,
            &self.recipient_address,
            &amount,
            &fee,
            &nonce,
            &self.next_auth_hash,
        ];
        xephash_concat(&parts)
    }
}

/// The proof of authorization ("who may pay"), kept apart from `TxCore`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxWitness {
    /// Signature algorithm (`0x01` Ed25519, `0x02` Falcon-512 after the fork).
    pub algo_id: u8,
    /// Public key (u16 length prefix on the wire).
    pub public_key: Vec<u8>,
    /// Signature (u16 length prefix on the wire).
    pub signature: Vec<u8>,
}

impl TxWitness {
    /// Append the encoding to `w`.
    pub fn write(&self, w: &mut Writer) -> Result<(), ConsensusError> {
        w.put_u8(self.algo_id);
        w.put_var_u16(&self.public_key)?;
        w.put_var_u16(&self.signature)?;
        Ok(())
    }

    /// Read one witness from `r`.
    pub fn read(r: &mut Reader<'_>) -> Result<Self, ConsensusError> {
        Ok(TxWitness {
            algo_id: r.u8()?,
            public_key: r.var_u16(MAX_WITNESS_FIELD_LEN)?,
            signature: r.var_u16(MAX_WITNESS_FIELD_LEN)?,
        })
    }

    /// Deterministic encoding.
    pub fn to_bytes(&self) -> Result<Vec<u8>, ConsensusError> {
        let mut w = Writer::with_capacity(
            self.public_key
                .len()
                .saturating_add(self.signature.len())
                .saturating_add(5),
        );
        self.write(&mut w)?;
        Ok(w.into_bytes())
    }

    /// Decode and reject trailing bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, ConsensusError> {
        let mut r = Reader::new(bytes);
        let witness = Self::read(&mut r)?;
        r.finish()?;
        Ok(witness)
    }

    /// Hash used as the leaf of the witness Merkle tree.
    pub fn leaf_hash(&self) -> Result<Hash32, ConsensusError> {
        Ok(xephash(&self.to_bytes()?))
    }
}

/// A full transaction: core + witness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transaction {
    pub core: TxCore,
    pub witness: TxWitness,
}

impl Transaction {
    /// Smallest possible encoding: core + algo byte + two empty length prefixes.
    pub const MIN_ENCODED_LEN: usize = TxCore::ENCODED_LEN + 1 + 2 + 2;

    /// Append the encoding to `w`.
    pub fn write(&self, w: &mut Writer) -> Result<(), ConsensusError> {
        self.core.write(w);
        self.witness.write(w)
    }

    /// Read one transaction from `r` (used by the block decoder too).
    pub fn read(r: &mut Reader<'_>) -> Result<Self, ConsensusError> {
        let core = TxCore::read(r)?;
        let witness = TxWitness::read(r)?;
        Ok(Transaction { core, witness })
    }

    /// Deterministic encoding.
    pub fn to_bytes(&self) -> Result<Vec<u8>, ConsensusError> {
        let mut w = Writer::with_capacity(
            TxCore::ENCODED_LEN
                .saturating_add(self.witness.public_key.len())
                .saturating_add(self.witness.signature.len())
                .saturating_add(5),
        );
        self.write(&mut w)?;
        Ok(w.into_bytes())
    }

    /// Decode and reject trailing bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, ConsensusError> {
        let mut r = Reader::new(bytes);
        let tx = Self::read(&mut r)?;
        r.finish()?;
        Ok(tx)
    }

    /// Transaction id (hash of the core only).
    pub fn txid(&self) -> Hash32 {
        self.core.leaf_hash()
    }
}
