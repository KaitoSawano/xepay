// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Deterministic binary encoding (no serde / bincode).
//!
//! * Every integer is big-endian (`to_be_bytes`).
//! * Dynamic byte strings carry a `u16` big-endian length prefix.
//! * `Reader` never panics: every read is bounds-checked and returns an error.
//! * Callers finish with `Reader::finish()` to reject trailing garbage.

use crate::error::ConsensusError; // decode errors

/// Growing output buffer.
#[derive(Debug, Default)]
pub struct Writer {
    buf: Vec<u8>, // bytes written so far
}

impl Writer {
    /// Empty writer with room for `n` bytes.
    pub fn with_capacity(n: usize) -> Self {
        Writer {
            buf: Vec::with_capacity(n),
        }
    }

    /// Append one byte.
    pub fn put_u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    /// Append a big-endian u16.
    pub fn put_u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_be_bytes());
    }

    /// Append a big-endian u32.
    pub fn put_u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_be_bytes());
    }

    /// Append a big-endian u64.
    pub fn put_u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_be_bytes());
    }

    /// Append a big-endian u128.
    pub fn put_u128(&mut self, v: u128) {
        self.buf.extend_from_slice(&v.to_be_bytes());
    }

    /// Append raw bytes without a length prefix (fixed-size fields).
    pub fn put_raw(&mut self, b: &[u8]) {
        self.buf.extend_from_slice(b);
    }

    /// Append bytes with a `u16` big-endian length prefix.
    pub fn put_var_u16(&mut self, b: &[u8]) -> Result<(), ConsensusError> {
        // A field longer than 65535 bytes cannot be encoded; never truncate silently.
        let len = u16::try_from(b.len())
            .map_err(|_| ConsensusError::Malformed("field longer than u16 length prefix"))?;
        self.put_u16(len); // length first
        self.put_raw(b); // then the bytes
        Ok(())
    }

    /// Take the finished bytes.
    pub fn into_bytes(self) -> Vec<u8> {
        self.buf
    }
}

/// Bounds-checked cursor over a byte slice.
#[derive(Debug)]
pub struct Reader<'a> {
    buf: &'a [u8], // all input bytes
    pos: usize,    // next unread position
}

impl<'a> Reader<'a> {
    /// Start reading at the beginning of `buf`.
    pub fn new(buf: &'a [u8]) -> Self {
        Reader { buf, pos: 0 }
    }

    /// Number of unread bytes.
    pub fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    /// Take the next `n` bytes.
    pub fn take(&mut self, n: usize) -> Result<&'a [u8], ConsensusError> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or(ConsensusError::Malformed("length overflow"))?;
        let slice = self
            .buf
            .get(self.pos..end)
            .ok_or(ConsensusError::Malformed("unexpected end of data"))?;
        self.pos = end; // advance only after a successful read
        Ok(slice)
    }

    /// Read a fixed-size array.
    pub fn array<const N: usize>(&mut self) -> Result<[u8; N], ConsensusError> {
        let slice = self.take(N)?;
        <[u8; N]>::try_from(slice).map_err(|_| ConsensusError::Malformed("bad array length"))
    }

    /// Read one byte.
    pub fn u8(&mut self) -> Result<u8, ConsensusError> {
        let a: [u8; 1] = self.array()?;
        Ok(u8::from_be_bytes(a))
    }

    /// Read a big-endian u16.
    pub fn u16(&mut self) -> Result<u16, ConsensusError> {
        Ok(u16::from_be_bytes(self.array()?))
    }

    /// Read a big-endian u32.
    pub fn u32(&mut self) -> Result<u32, ConsensusError> {
        Ok(u32::from_be_bytes(self.array()?))
    }

    /// Read a big-endian u64.
    pub fn u64(&mut self) -> Result<u64, ConsensusError> {
        Ok(u64::from_be_bytes(self.array()?))
    }

    /// Read a big-endian u128.
    pub fn u128(&mut self) -> Result<u128, ConsensusError> {
        Ok(u128::from_be_bytes(self.array()?))
    }

    /// Read a `u16`-length-prefixed byte string no longer than `max_len`.
    pub fn var_u16(&mut self, max_len: usize) -> Result<Vec<u8>, ConsensusError> {
        let len = usize::from(self.u16()?); // declared length
        if len > max_len {
            return Err(ConsensusError::Malformed("variable field too long"));
        }
        Ok(self.take(len)?.to_vec()) // bounded copy
    }

    /// Succeed only when every byte was consumed (rejects trailing garbage).
    pub fn finish(self) -> Result<(), ConsensusError> {
        if self.pos == self.buf.len() {
            Ok(())
        } else {
            Err(ConsensusError::TrailingBytes)
        }
    }
}
