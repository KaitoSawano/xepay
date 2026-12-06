// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Peer-to-peer message types for XEPAY, serialized manually.
//!
//! Integers are encoded in little-endian byte order, array and string
//! lengths use a varint encoding, and hashes are encoded as 32 raw bytes.

use crate::block::Block;
use crate::consensus::{rules, spec};
use crate::transaction::Transaction;
use serde::de::{self, DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use std::fmt;

// Hard fork to Ed25519 + key rotation: peers that speak version 1 are refused in the handshake.
pub const PROTOCOL_VERSION: u32 = 2;
pub const USER_AGENT: &str = "/xepay:0.1.0/";

pub const MAX_PAYLOAD_LEN: usize = 32 * 1024 * 1024;

// FIX BUG AZ: Define reasonable limits for array lengths to prevent OOM.
pub const MAX_INV_ITEMS: usize = 50_000;
pub const MAX_ADDR_ITEMS: usize = 1_000;
pub const MAX_HEADERS_ITEMS: usize = 5_000;

/// SECURITY FIX: maximum byte length of any string read from the wire
/// (user agent, reject command, reject reason). Before, a peer could force a
/// copy of up to 32 MB per string.
pub const MAX_WIRE_STRING_LEN: usize = 1_024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum InvType {
    Transaction = 1,
    Block = 2,
}

impl InvType {
    pub fn from_u32(v: u32) -> Option<Self> {
        match v {
            1 => Some(InvType::Transaction),
            2 => Some(InvType::Block),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Inventory {
    pub inv_type: InvType,
    pub hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetAddr {
    pub services: u64,
    pub ip: [u8; 16],
    pub port: u16,
}

impl NetAddr {
    pub fn from_socket(addr: std::net::SocketAddr) -> Self {
        let ip = match addr.ip() {
            std::net::IpAddr::V4(v4) => v4.to_ipv6_mapped().octets(),
            std::net::IpAddr::V6(v6) => v6.octets(),
        };
        NetAddr {
            services: 0,
            ip,
            port: addr.port(),
        }
    }

    pub fn to_socket(&self) -> std::net::SocketAddr {
        let ip = std::net::Ipv6Addr::from(self.ip);
        if let Some(v4) = ip.to_ipv4_mapped() {
            std::net::SocketAddr::new(std::net::IpAddr::V4(v4), self.port)
        } else {
            std::net::SocketAddr::new(std::net::IpAddr::V6(ip), self.port)
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VersionMessage {
    pub protocol_version: u32,
    pub services: u64,
    pub timestamp: i64,
    pub addr_recv: NetAddr,
    pub addr_from: NetAddr,
    pub nonce: u64,
    pub user_agent: String,
    pub start_height: u64,
    pub relay: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlockLocator {
    pub version: u32,
    pub locator_hashes: Vec<String>,
    pub hash_stop: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Message {
    Version(VersionMessage),
    Verack,
    Inv(Vec<Inventory>),
    GetData(Vec<Inventory>),
    NotFound(Vec<Inventory>),
    GetHeaders(BlockLocator),
    Headers(Vec<Block>),
    // Boxed: a block is much larger than every other message, and an unboxed
    // variant would make every `Message` as large as a block.
    Block(Box<Block>),
    Tx(Transaction),
    Addr(Vec<NetAddr>),
    GetAddr,
    Ping(u64),
    Pong(u64),
    Reject {
        command: String,
        code: u8,
        reason: String,
    },
    SendHeaders,
}

impl Message {
    pub fn command(&self) -> &'static str {
        match self {
            Message::Version(_) => "version",
            Message::Verack => "verack",
            Message::Inv(_) => "inv",
            Message::GetData(_) => "getdata",
            Message::NotFound(_) => "notfound",
            Message::GetHeaders(_) => "getheaders",
            Message::Headers(_) => "headers",
            Message::Block(_) => "block",
            Message::Tx(_) => "tx",
            Message::Addr(_) => "addr",
            Message::GetAddr => "getaddr",
            Message::Ping(_) => "ping",
            Message::Pong(_) => "pong",
            Message::Reject { .. } => "reject",
            Message::SendHeaders => "sendheaders",
        }
    }
}

fn write_varint(out: &mut Vec<u8>, n: u64) {
    if n < 0xfd {
        out.push(n as u8);
    } else if n <= 0xffff {
        out.push(0xfd);
        out.extend_from_slice(&(n as u16).to_le_bytes());
    } else if n <= 0xffff_ffff {
        out.push(0xfe);
        out.extend_from_slice(&(n as u32).to_le_bytes());
    } else {
        out.push(0xff);
        out.extend_from_slice(&n.to_le_bytes());
    }
}

fn read_varint(input: &mut &[u8]) -> Result<u64, String> {
    if input.is_empty() {
        return Err("varint: input is empty".into());
    }
    let first = input[0];
    *input = &input[1..];
    match first {
        0xfd => {
            if input.len() < 2 {
                return Err("varint: missing 2 bytes".into());
            }
            let v = u16::from_le_bytes([input[0], input[1]]) as u64;
            *input = &input[2..];
            if v < 0xfd {
                return Err("varint: not canonical".into());
            }
            Ok(v)
        }
        0xfe => {
            if input.len() < 4 {
                return Err("varint: missing 4 bytes".into());
            }
            let v = u32::from_le_bytes([input[0], input[1], input[2], input[3]]) as u64;
            *input = &input[4..];
            if v <= 0xffff {
                return Err("varint: not canonical".into());
            }
            Ok(v)
        }
        0xff => {
            if input.len() < 8 {
                return Err("varint: missing 8 bytes".into());
            }
            let mut b = [0u8; 8];
            b.copy_from_slice(&input[..8]);
            *input = &input[8..];
            let v = u64::from_le_bytes(b);
            if v <= 0xffff_ffff {
                return Err("varint: not canonical".into());
            }
            Ok(v)
        }
        v => Ok(v as u64),
    }
}

/// Read an element count and refuse it when it is above `max`. The check is
/// done on the `u64` BEFORE it is converted to `usize`, so a huge value can
/// neither wrap on a 32-bit target nor reach an allocation.
fn read_count(input: &mut &[u8], max: usize, what: &str) -> Result<usize, String> {
    let n = read_varint(input)?;
    if n > max as u64 {
        return Err(format!("{}: too many items ({})", what, n));
    }
    Ok(n as usize)
}

/// A message with a fixed layout must be consumed exactly: bytes after the
/// last field are refused (an honest peer never sends them).
fn expect_end(input: &[u8], what: &str) -> Result<(), String> {
    if !input.is_empty() {
        return Err(format!("{}: {} unused trailing byte(s)", what, input.len()));
    }
    Ok(())
}

fn write_string(out: &mut Vec<u8>, s: &str) {
    write_varint(out, s.len() as u64);
    out.extend_from_slice(s.as_bytes());
}

fn read_string(input: &mut &[u8]) -> Result<String, String> {
    let len = read_varint(input)?;
    if len > MAX_WIRE_STRING_LEN as u64 {
        return Err(format!("string: too long ({} bytes)", len)); // SECURITY FIX: cap the length
    }
    let len = len as usize;
    if input.len() < len {
        return Err("string: not enough bytes".into());
    }
    let s = String::from_utf8(input[..len].to_vec()).map_err(|e| format!("string: {}", e))?;
    *input = &input[len..];
    Ok(s)
}

fn write_netaddr(out: &mut Vec<u8>, addr: &NetAddr) {
    out.extend_from_slice(&addr.services.to_le_bytes());
    out.extend_from_slice(&addr.ip);
    out.extend_from_slice(&addr.port.to_be_bytes());
}

fn read_netaddr(input: &mut &[u8]) -> Result<NetAddr, String> {
    if input.len() < 8 + 16 + 2 {
        return Err("netaddr: not enough bytes".into());
    }
    let services = u64::from_le_bytes(input[..8].try_into().unwrap());
    let mut ip = [0u8; 16];
    ip.copy_from_slice(&input[8..24]);
    let port = u16::from_be_bytes([input[24], input[25]]);
    *input = &input[26..];
    Ok(NetAddr { services, ip, port })
}

// ---------------------------------------------------------------------------
// Shape check for the JSON messages (`headers`, `block`)
//
// `serde_json` builds the whole value as it reads. Counting after
// `from_slice` therefore comes too late: the memory is already spent. These
// seeds walk the payload once, build NOTHING (every skipped value is
// `IgnoredAny`, which allocates nothing) and fail as soon as a limit is
// crossed. Only a payload that passes is then parsed into `Block`s.
// The JSON recursion limit of `serde_json` (128) bounds the nesting.
// ---------------------------------------------------------------------------

/// A JSON array that is skipped, with at most `max` elements.
struct SkipSeq {
    max: usize,
}

impl<'de> DeserializeSeed<'de> for SkipSeq {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for SkipSeq {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "an array of at most {} items", self.max)
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        let mut n = 0usize;
        while seq.next_element::<IgnoredAny>()?.is_some() {
            n += 1;
            if n > self.max {
                return Err(de::Error::custom(format!("more than {} items", self.max)));
            }
        }
        Ok(())
    }
}

/// The `uncles` array: at most `max` elements, each a header-only block.
struct UnclesShape {
    max: usize,
}

impl<'de> DeserializeSeed<'de> for UnclesShape {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for UnclesShape {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "an array of at most {} header-only blocks", self.max)
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        let mut n = 0usize;
        while seq
            .next_element_seed(BlockShape {
                max_txs: 0,
                max_uncles: 0,
            })?
            .is_some()
        {
            n += 1;
            if n > self.max {
                return Err(de::Error::custom(format!("more than {} uncles", self.max)));
            }
        }
        Ok(())
    }
}

/// One block object: at most `max_txs` transactions and `max_uncles` uncles.
/// Every other field is skipped.
struct BlockShape {
    max_txs: usize,
    max_uncles: usize,
}

impl<'de> DeserializeSeed<'de> for BlockShape {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for BlockShape {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "a block object")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "transactions" => map.next_value_seed(SkipSeq { max: self.max_txs })?,
                "uncles" => map.next_value_seed(UnclesShape {
                    max: self.max_uncles,
                })?,
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(())
    }
}

/// The `headers` array: at most `MAX_HEADERS_ITEMS` header-only blocks.
struct HeadersShape;

impl<'de> DeserializeSeed<'de> for HeadersShape {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for HeadersShape {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "an array of at most {} headers", MAX_HEADERS_ITEMS)
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        let mut n = 0usize;
        while seq
            .next_element_seed(BlockShape {
                max_txs: 0,
                max_uncles: 0,
            })?
            .is_some()
        {
            n += 1;
            if n > MAX_HEADERS_ITEMS {
                return Err(de::Error::custom(format!(
                    "more than {} headers",
                    MAX_HEADERS_ITEMS
                )));
            }
        }
        Ok(())
    }
}

/// Walk `payload` once with `seed` (nothing is built) and require that nothing
/// but whitespace follows the value.
fn check_shape<S>(payload: &[u8], seed: S) -> Result<(), String>
where
    S: for<'de> DeserializeSeed<'de, Value = ()>,
{
    let mut de = serde_json::Deserializer::from_slice(payload);
    seed.deserialize(&mut de).map_err(|e| e.to_string())?;
    de.end().map_err(|e| e.to_string())
}

impl Message {
    pub fn serialize(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Message::Version(v) => {
                out.extend_from_slice(&v.protocol_version.to_le_bytes());
                out.extend_from_slice(&v.services.to_le_bytes());
                out.extend_from_slice(&v.timestamp.to_le_bytes());
                write_netaddr(&mut out, &v.addr_recv);
                write_netaddr(&mut out, &v.addr_from);
                out.extend_from_slice(&v.nonce.to_le_bytes());
                write_string(&mut out, &v.user_agent);
                out.extend_from_slice(&v.start_height.to_le_bytes());
                out.push(if v.relay { 1 } else { 0 });
            }
            Message::Verack => {}
            Message::Inv(items) | Message::GetData(items) | Message::NotFound(items) => {
                write_varint(&mut out, items.len() as u64);
                for inv in items {
                    out.extend_from_slice(&(inv.inv_type as u32).to_le_bytes());
                    let hash_bytes = hex::decode(&inv.hash).unwrap_or_else(|_| vec![0u8; 32]);
                    out.extend_from_slice(&hash_bytes);
                }
            }
            Message::GetHeaders(loc) => {
                out.extend_from_slice(&loc.version.to_le_bytes());
                write_varint(&mut out, loc.locator_hashes.len() as u64);
                for h in &loc.locator_hashes {
                    let b = hex::decode(h).unwrap_or_else(|_| vec![0u8; 32]);
                    out.extend_from_slice(&b);
                }
                let b = hex::decode(&loc.hash_stop).unwrap_or_else(|_| vec![0u8; 32]);
                out.extend_from_slice(&b);
            }
            Message::Headers(headers) => {
                // The headers are serialized with `serde_json`, the same
                // way full blocks and transactions are serialized. The
                // previous manual encoding did not carry the state root,
                // the chainwork, the coinbase txid, or the blockchain
                // size, so a header decoded from the wire could never
                // match its own hash. Using `serde_json` keeps every
                // field of the header intact and makes the round trip
                // exact.
                out.extend_from_slice(&serde_json::to_vec(headers).unwrap_or_default());
            }
            Message::Block(b) => {
                out.extend_from_slice(&serde_json::to_vec(b).unwrap_or_default());
            }
            Message::Tx(tx) => {
                out.extend_from_slice(&serde_json::to_vec(tx).unwrap_or_default());
            }
            Message::Addr(addrs) => {
                write_varint(&mut out, addrs.len() as u64);
                for a in addrs {
                    write_netaddr(&mut out, a);
                }
            }
            Message::GetAddr => {}
            Message::Ping(nonce) | Message::Pong(nonce) => {
                out.extend_from_slice(&nonce.to_le_bytes());
            }
            Message::Reject {
                command,
                code,
                reason,
            } => {
                write_string(&mut out, command);
                out.push(*code);
                write_string(&mut out, reason);
            }
            Message::SendHeaders => {}
        }
        out
    }

    pub fn deserialize(command: &str, payload: &[u8]) -> Result<Self, String> {
        // Each command has its own size limit (the framing layer applies it
        // before the payload is buffered; this keeps the decoder safe on its own).
        let limit = crate::p2p::framing::max_payload_for(command);
        if payload.len() > limit {
            return Err(format!(
                "{}: payload of {} bytes exceeds the limit of {}",
                command,
                payload.len(),
                limit
            ));
        }
        let mut input = payload;
        match command {
            "version" => {
                if input.len() < 4 + 8 + 8 + 26 + 26 + 8 {
                    return Err("version: payload too short".into());
                }
                let protocol_version = u32::from_le_bytes(input[..4].try_into().unwrap());
                input = &input[4..];
                let services = u64::from_le_bytes(input[..8].try_into().unwrap());
                input = &input[8..];
                let timestamp = i64::from_le_bytes(input[..8].try_into().unwrap());
                input = &input[8..];
                let addr_recv = read_netaddr(&mut input)?;
                let addr_from = read_netaddr(&mut input)?;
                let nonce = u64::from_le_bytes(input[..8].try_into().unwrap());
                input = &input[8..];
                let user_agent = read_string(&mut input)?;
                if input.len() < 8 {
                    return Err("version: start_height missing".into());
                }
                let start_height = u64::from_le_bytes(input[..8].try_into().unwrap());
                input = &input[8..];
                // The relay flag is optional (one byte); nothing may follow it.
                if input.len() > 1 {
                    return Err(format!(
                        "version: {} unused trailing byte(s)",
                        input.len() - 1
                    ));
                }
                let relay = input.first().map(|&b| b != 0).unwrap_or(false);
                Ok(Message::Version(VersionMessage {
                    protocol_version,
                    services,
                    timestamp,
                    addr_recv,
                    addr_from,
                    nonce,
                    user_agent,
                    start_height,
                    relay,
                }))
            }
            "verack" => expect_end(input, "verack").map(|_| Message::Verack),
            "sendheaders" => expect_end(input, "sendheaders").map(|_| Message::SendHeaders),
            "inv" | "getdata" | "notfound" => {
                // FIX BUG AZ: Enforce a maximum count to prevent OOM panic.
                let count = read_count(&mut input, MAX_INV_ITEMS, "inv")?;
                let mut items = Vec::with_capacity(count);
                for _ in 0..count {
                    if input.len() < 4 + 32 {
                        return Err("inv: item missing bytes".into());
                    }
                    let t = u32::from_le_bytes(input[..4].try_into().unwrap());
                    input = &input[4..];
                    let inv_type = InvType::from_u32(t).ok_or("inv: unknown type")?;
                    let hash = hex::encode(&input[..32]);
                    input = &input[32..];
                    items.push(Inventory { inv_type, hash });
                }
                expect_end(input, command)?;
                match command {
                    "inv" => Ok(Message::Inv(items)),
                    "getdata" => Ok(Message::GetData(items)),
                    "notfound" => Ok(Message::NotFound(items)),
                    _ => unreachable!(),
                }
            }
            "getheaders" => {
                if input.len() < 4 {
                    return Err("getheaders: version missing".into());
                }
                let version = u32::from_le_bytes(input[..4].try_into().unwrap());
                input = &input[4..];
                let count = read_count(&mut input, MAX_HEADERS_ITEMS, "getheaders")?;
                let mut locator_hashes = Vec::with_capacity(count);
                for _ in 0..count {
                    if input.len() < 32 {
                        return Err("getheaders: locator missing".into());
                    }
                    locator_hashes.push(hex::encode(&input[..32]));
                    input = &input[32..];
                }
                if input.len() < 32 {
                    return Err("getheaders: hash_stop missing".into());
                }
                let hash_stop = hex::encode(&input[..32]);
                expect_end(&input[32..], "getheaders")?;
                Ok(Message::GetHeaders(BlockLocator {
                    version,
                    locator_hashes,
                    hash_stop,
                }))
            }
            "headers" => {
                // The headers are deserialized with `serde_json`, the
                // same way full blocks and transactions are deserialized.
                // This keeps every field of the header intact, so the
                // previous hash of each header matches the hash of the
                // previous header exactly and the sequential check in the
                // network layer never fails on a valid header chain.
                //
                // The SHAPE is checked first, without building any object: the
                // number of headers, and that no header carries transactions or
                // uncles. Only a payload that passes is parsed into blocks, so
                // nothing large is allocated for a message that is refused.
                check_shape(payload, HeadersShape).map_err(|e| format!("headers: {}", e))?;
                let headers: Vec<Block> =
                    serde_json::from_slice(payload).map_err(|e| format!("headers: {}", e))?;
                if headers.len() > MAX_HEADERS_ITEMS {
                    return Err(format!("headers: too many headers ({})", headers.len()));
                }
                // SECURITY FIX: honest nodes always send headers WITHOUT
                // transactions. A header that carries a body is only a way to
                // push megabytes through the cheap header path.
                if headers.iter().any(|h| !h.transactions.is_empty()) {
                    return Err("headers: header contains transactions".into());
                }
                Ok(Message::Headers(headers))
            }
            "block" => {
                // Shape first (see "headers"): bounded transaction and uncle
                // counts, and uncles that are header-only.
                let shape = BlockShape {
                    max_txs: rules::MAX_TX_PER_BLOCK_CEILING,
                    max_uncles: spec::UNCLE_REWARD_DIVISOR as usize,
                };
                check_shape(payload, shape).map_err(|e| format!("block: {}", e))?;
                let b: Block =
                    serde_json::from_slice(payload).map_err(|e| format!("block: {}", e))?;
                Ok(Message::Block(Box::new(b)))
            }
            "tx" => {
                let tx: Transaction =
                    serde_json::from_slice(payload).map_err(|e| format!("tx: {}", e))?;
                Ok(Message::Tx(tx))
            }
            "addr" => {
                // FIX BUG AZ: Enforce a maximum count to prevent OOM panic.
                let count = read_count(&mut input, MAX_ADDR_ITEMS, "addr")?;
                let mut addrs = Vec::with_capacity(count);
                for _ in 0..count {
                    addrs.push(read_netaddr(&mut input)?);
                }
                expect_end(input, "addr")?;
                Ok(Message::Addr(addrs))
            }
            "getaddr" => expect_end(input, "getaddr").map(|_| Message::GetAddr),
            "ping" => {
                if input.len() < 8 {
                    return Err("ping: nonce missing".into());
                }
                expect_end(&input[8..], "ping")?;
                Ok(Message::Ping(u64::from_le_bytes(
                    input[..8].try_into().unwrap(),
                )))
            }
            "pong" => {
                if input.len() < 8 {
                    return Err("pong: nonce missing".into());
                }
                expect_end(&input[8..], "pong")?;
                Ok(Message::Pong(u64::from_le_bytes(
                    input[..8].try_into().unwrap(),
                )))
            }
            "reject" => {
                let command = read_string(&mut input)?;
                if input.is_empty() {
                    return Err("reject: code missing".into());
                }
                let code = input[0];
                input = &input[1..];
                let reason = read_string(&mut input)?;
                expect_end(input, "reject")?;
                Ok(Message::Reject {
                    command,
                    code,
                    reason,
                })
            }
            other => Err(format!("unknown command: {}", other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_roundtrip() {
        let v = VersionMessage {
            protocol_version: PROTOCOL_VERSION,
            services: 0,
            timestamp: 1_792_012_800,
            addr_recv: NetAddr {
                services: 0,
                ip: [0u8; 16],
                port: 7555,
            },
            addr_from: NetAddr {
                services: 0,
                ip: [0u8; 16],
                port: 7555,
            },
            nonce: 42,
            user_agent: USER_AGENT.to_string(),
            start_height: 0,
            relay: true,
        };
        let msg = Message::Version(v);
        let bytes = msg.serialize();
        let decoded = Message::deserialize("version", &bytes).unwrap();
        match decoded {
            Message::Version(v2) => {
                assert_eq!(v2.protocol_version, PROTOCOL_VERSION);
                assert_eq!(v2.nonce, 42);
                assert_eq!(v2.user_agent, USER_AGENT);
                assert!(v2.relay);
            }
            _ => panic!("expected a Version message"),
        }
    }

    #[test]
    fn inv_roundtrip() {
        let items = vec![
            Inventory {
                inv_type: InvType::Block,
                hash: "aa".repeat(32),
            },
            Inventory {
                inv_type: InvType::Transaction,
                hash: "bb".repeat(32),
            },
        ];
        let msg = Message::Inv(items.clone());
        let bytes = msg.serialize();
        let decoded = Message::deserialize("inv", &bytes).unwrap();
        match decoded {
            Message::Inv(items2) => assert_eq!(items2, items),
            _ => panic!("expected an Inv message"),
        }
    }

    #[test]
    fn notfound_roundtrip() {
        let items = vec![Inventory {
            inv_type: InvType::Block,
            hash: "cc".repeat(32),
        }];
        let msg = Message::NotFound(items.clone());
        let bytes = msg.serialize();
        let decoded = Message::deserialize("notfound", &bytes).unwrap();
        match decoded {
            Message::NotFound(items2) => assert_eq!(items2, items),
            _ => panic!("expected a NotFound message"),
        }
    }

    #[test]
    fn ping_roundtrip() {
        let msg = Message::Ping(12345);
        let bytes = msg.serialize();
        let decoded = Message::deserialize("ping", &bytes).unwrap();
        match decoded {
            Message::Ping(n) => assert_eq!(n, 12345),
            _ => panic!("expected a Ping message"),
        }
    }

    #[test]
    fn sendheaders_roundtrip() {
        let msg = Message::SendHeaders;
        let bytes = msg.serialize();
        assert!(bytes.is_empty());
        let decoded = Message::deserialize("sendheaders", &bytes).unwrap();
        assert!(matches!(decoded, Message::SendHeaders));
    }

    #[test]
    fn varint_boundaries() {
        for n in [
            0u64,
            1,
            0xfc,
            0xfd,
            0xffff,
            0x1_0000,
            u32::MAX as u64,
            u64::MAX,
        ] {
            let mut buf = Vec::new();
            write_varint(&mut buf, n);
            let mut slice = buf.as_slice();
            assert_eq!(read_varint(&mut slice).unwrap(), n);
        }
    }
}
