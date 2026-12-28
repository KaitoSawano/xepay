// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! The REAL wire decoder (`xepay::p2p::message`), not a copy: canonical
//! varints, exact consumption of fixed-layout messages and bounded counts.
//! Honest encoders (`Message::serialize`) are unaffected by these rules.

use serde_json::{json, Value};
use xepay::block::Block;
use xepay::consensus::rules::MAX_TX_PER_BLOCK_CEILING;
use xepay::consensus::spec;
use xepay::p2p::framing::{self, max_payload_for, MAX_PAYLOAD_LEN};
use xepay::p2p::message::{
    InvType, Inventory, Message, MAX_ADDR_ITEMS, MAX_HEADERS_ITEMS, MAX_INV_ITEMS,
};

fn inv(n: usize) -> Message {
    Message::Inv(
        (0..n)
            .map(|i| Inventory {
                inv_type: InvType::Block,
                hash: format!("{:064x}", i + 1),
            })
            .collect(),
    )
}

#[test]
fn what_the_encoder_writes_the_decoder_reads_back() {
    for m in [inv(0), inv(3), inv(300), Message::Ping(7), Message::Pong(9)] {
        let cmd = m.command();
        let bytes = m.serialize();
        let back = Message::deserialize(cmd, &bytes).expect(cmd);
        assert_eq!(back.serialize(), bytes, "{}", cmd);
    }
    assert!(Message::deserialize("verack", &[]).is_ok());
    assert!(Message::deserialize("getaddr", &[]).is_ok());
    assert!(Message::deserialize("sendheaders", &[]).is_ok());
}

#[test]
fn a_non_canonical_varint_is_refused() {
    // Count 0 written with the 3-byte form instead of the 1-byte form.
    assert!(Message::deserialize("inv", &[0xfd, 0x00, 0x00]).is_err());
    // Count 5 written with the 5-byte and the 9-byte form.
    assert!(Message::deserialize("inv", &[0xfe, 5, 0, 0, 0]).is_err());
    assert!(Message::deserialize("inv", &[0xff, 5, 0, 0, 0, 0, 0, 0, 0]).is_err());
    // The canonical form of the same count is understood (and then fails only
    // because the items are missing).
    let err = Message::deserialize("inv", &[0x05]).unwrap_err();
    assert!(err.contains("missing"), "{}", err);
    // Boundary values of the 3-byte form are canonical: 0xfd itself.
    let mut p = vec![0xfd, 0xfd, 0x00];
    let err = Message::deserialize("inv", &p).unwrap_err();
    assert!(!err.contains("canonical"), "{}", err);
    p[1] = 0xfc; // 0xfc must use the 1-byte form
    assert!(Message::deserialize("inv", &p)
        .unwrap_err()
        .contains("canonical"));
}

#[test]
fn trailing_bytes_after_a_fixed_layout_message_are_refused() {
    let mut ping = Message::Ping(1).serialize();
    ping.push(0);
    assert!(Message::deserialize("ping", &ping).is_err());
    let mut pong = Message::Pong(1).serialize();
    pong.extend_from_slice(&[1, 2, 3]);
    assert!(Message::deserialize("pong", &pong).is_err());

    let mut i = inv(2).serialize();
    i.push(0xaa);
    assert!(Message::deserialize("inv", &i).is_err());
    assert!(Message::deserialize("getdata", &i).is_err());

    assert!(Message::deserialize("verack", &[0]).is_err());
    assert!(Message::deserialize("getaddr", &[0]).is_err());
    assert!(Message::deserialize("sendheaders", &[0]).is_err());
}

#[test]
fn counts_above_the_limit_are_refused_before_anything_is_allocated() {
    // A count of u64::MAX in canonical form, with no items behind it.
    let mut huge = vec![0xff];
    huge.extend_from_slice(&u64::MAX.to_le_bytes());
    for cmd in ["inv", "getdata", "notfound", "addr"] {
        let err = Message::deserialize(cmd, &huge).unwrap_err();
        assert!(err.contains("too many"), "{}: {}", cmd, err);
    }
    // One above the limit is refused, the limit itself is not a count error.
    // The count must be written in its canonical (shortest) form, or it is refused
    // for that reason instead: MAX_INV_ITEMS + 1 fits two bytes, so it is a 0xfd
    // count; a count that needs four bytes (0xfe) is a separate case.
    const _: () = assert!(MAX_INV_ITEMS < u16::MAX as usize);
    let mut over = vec![0xfd];
    over.extend_from_slice(&((MAX_INV_ITEMS + 1) as u16).to_le_bytes());
    assert!(Message::deserialize("inv", &over)
        .unwrap_err()
        .contains("too many"));
    let mut over = vec![0xfe];
    over.extend_from_slice(&0x0001_0000u32.to_le_bytes());
    assert!(Message::deserialize("inv", &over)
        .unwrap_err()
        .contains("too many"));
    let mut over = vec![0xfd];
    over.extend_from_slice(&((MAX_ADDR_ITEMS + 1) as u16).to_le_bytes());
    assert!(Message::deserialize("addr", &over)
        .unwrap_err()
        .contains("too many"));
}

#[test]
fn malformed_payloads_return_errors_and_never_panic() {
    for cmd in [
        "version",
        "inv",
        "getdata",
        "notfound",
        "getheaders",
        "headers",
        "block",
        "tx",
        "addr",
        "ping",
        "pong",
        "reject",
        "nonsense",
    ] {
        for len in 0..40usize {
            for fill in [0x00u8, 0xff, 0x7f] {
                let payload = vec![fill; len];
                let _ = Message::deserialize(cmd, &payload); // must not panic
            }
        }
    }
}

#[test]
fn addresses_learned_from_peers_must_be_public_unless_private_is_allowed() {
    use std::net::SocketAddr;
    use xepay::p2p::addr_book::is_acceptable_peer_addr as ok;
    let a = |s: &str| s.parse::<SocketAddr>().unwrap();

    for bad in [
        "0.0.0.0:7555",
        "127.0.0.1:7555",
        "224.0.0.1:7555",
        "255.255.255.255:7555",
        "169.254.1.1:7555",
        "[::]:7555",
        "[::1]:7555",
        "[ff02::1]:7555",
        "[fe80::1]:7555",
        "8.8.8.8:0",
        // IPv4 addresses written as IPv6 (a dual-stack socket dials the IPv4 address)
        "[::ffff:127.0.0.1]:7555",
        "[::ffff:0.0.0.0]:7555",
        "[::ffff:169.254.1.1]:7555",
        "[::ffff:224.0.0.1]:7555",
    ] {
        assert!(!ok(&a(bad), true), "{} must be refused", bad);
        assert!(!ok(&a(bad), false), "{} must be refused", bad);
    }
    for private in [
        "10.1.2.3:7555",
        "172.16.0.9:7555",
        "192.168.1.5:7555",
        "[fd00::5]:7555",
        "[::ffff:10.1.2.3]:7555",
        "[::ffff:192.168.1.5]:7555",
    ] {
        assert!(!ok(&a(private), false), "{} is private", private);
        assert!(ok(&a(private), true), "{} allowed on a LAN", private);
    }
    for public in [
        "8.8.8.8:7555",
        "93.184.216.34:7555",
        "[2606:4700::1]:7555",
        "[::ffff:8.8.8.8]:7555",
    ] {
        assert!(ok(&a(public), false), "{} is public", public);
    }
}

// ------------------------------------- JSON messages: shape before parsing

/// The JSON of a header-only block (what an honest `headers` entry looks like).
fn header_json() -> Value {
    let mut v = serde_json::to_value(Block::genesis()).unwrap();
    // The genesis block carries its coinbase; a header does not carry a body.
    v["transactions"] = json!([]);
    v["uncles"] = json!([]);
    v
}

fn bytes_of(v: &Value) -> Vec<u8> {
    serde_json::to_vec(v).unwrap()
}

fn error_of(command: &str, payload: &[u8]) -> String {
    match Message::deserialize(command, payload) {
        Err(e) => e,
        Ok(_) => panic!("{} was accepted, it must be refused", command),
    }
}

#[test]
fn an_honest_headers_message_is_accepted() {
    let headers = Value::Array(vec![header_json(); 3]);
    match Message::deserialize("headers", &bytes_of(&headers)) {
        Ok(Message::Headers(h)) => assert_eq!(h.len(), 3),
        other => panic!("honest headers refused: {:?}", other.err()),
    }
    // An empty list is a normal answer too.
    assert!(Message::deserialize("headers", b"[]").is_ok());
}

#[test]
fn headers_with_a_body_are_refused_by_the_shape_check() {
    let mut h = header_json();
    h["transactions"] = json!([null]); // one entry is enough: the shape check counts
    let err = error_of("headers", &bytes_of(&Value::Array(vec![h])));
    assert!(err.starts_with("headers:"), "{}", err);

    let mut h = header_json();
    h["uncles"] = json!([header_json()]);
    let err = error_of("headers", &bytes_of(&Value::Array(vec![h])));
    assert!(err.starts_with("headers:"), "{}", err);
}

#[test]
fn more_than_the_allowed_number_of_headers_is_refused() {
    let one = serde_json::to_string(&header_json()).unwrap();
    let over = MAX_HEADERS_ITEMS + 1;
    let payload = format!("[{}]", vec![one.as_str(); over].join(","));
    assert!(payload.len() <= max_payload_for("headers"));
    let err = error_of("headers", payload.as_bytes());
    assert!(err.contains("more than"), "{}", err);
}

#[test]
fn a_block_with_too_many_transactions_or_uncles_is_refused() {
    // The entries are not even valid transactions: the count alone refuses it,
    // before any transaction is built.
    let mut b = header_json();
    b["transactions"] = Value::Array(vec![Value::Null; MAX_TX_PER_BLOCK_CEILING + 1]);
    let err = error_of("block", &bytes_of(&b));
    assert!(
        err.starts_with("block:") && err.contains("more than"),
        "{}",
        err
    );

    let mut b = header_json();
    b["uncles"] = Value::Array(vec![header_json(); spec::UNCLE_REWARD_DIVISOR as usize + 1]);
    let err = error_of("block", &bytes_of(&b));
    assert!(err.contains("uncles"), "{}", err);

    // An uncle is header-only: it must not carry a body of its own.
    let mut uncle = header_json();
    uncle["transactions"] = json!([null]);
    let mut b = header_json();
    b["uncles"] = json!([uncle]);
    assert!(error_of("block", &bytes_of(&b)).starts_with("block:"));
}

#[test]
fn an_honest_block_and_a_deeply_nested_payload_are_handled() {
    let honest = bytes_of(&header_json());
    assert!(matches!(
        Message::deserialize("block", &honest),
        Ok(Message::Block(_))
    ));

    // Nesting far beyond what the JSON parser accepts is an error, not a crash.
    let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    assert!(Message::deserialize("headers", deep.as_bytes()).is_err());
    assert!(Message::deserialize("block", deep.as_bytes()).is_err());
    let deep_obj = format!("{}1{}", "{\"a\":".repeat(100_000), "}".repeat(100_000));
    assert!(Message::deserialize("block", deep_obj.as_bytes()).is_err());
}

#[test]
fn trailing_data_after_the_json_value_is_refused() {
    let mut payload = bytes_of(&header_json());
    payload.extend_from_slice(b" garbage");
    assert!(Message::deserialize("block", &payload).is_err());
    assert!(Message::deserialize("headers", b"[] x").is_err());
}

// ------------------------------------------------ per-command size limits

#[test]
fn each_command_has_its_own_payload_limit() {
    assert_eq!(max_payload_for("verack"), 0);
    assert_eq!(max_payload_for("getaddr"), 0);
    assert_eq!(max_payload_for("ping"), 8);
    assert_eq!(max_payload_for("pong"), 8);
    assert_eq!(max_payload_for("block"), MAX_PAYLOAD_LEN);
    assert!(max_payload_for("tx") < MAX_PAYLOAD_LEN);
    assert!(max_payload_for("headers") < MAX_PAYLOAD_LEN);
    assert!(max_payload_for("whatever-unknown") < MAX_PAYLOAD_LEN);
    // The honest encoders always fit their own limit.
    for m in [inv(MAX_INV_ITEMS), Message::Ping(1), Message::Pong(2)] {
        assert!(
            m.serialize().len() <= max_payload_for(m.command()),
            "{}",
            m.command()
        );
    }
}

#[test]
fn the_decoder_applies_the_command_limit_on_its_own() {
    assert!(Message::deserialize("ping", &[0u8; 9]).is_err());
    assert!(Message::deserialize("verack", &[0u8; 1]).is_err());
    let big = vec![b' '; max_payload_for("tx") + 1];
    assert!(error_of("tx", &big).contains("exceeds the limit"));
}

/// A frame header (magic, command, length, checksum) and nothing else.
fn frame_header(command: &str, length: u32) -> Vec<u8> {
    let mut h = Vec::new();
    h.extend_from_slice(&spec::current_network().magic());
    let mut name = [0u8; framing::COMMAND_LEN];
    name[..command.len()].copy_from_slice(command.as_bytes());
    h.extend_from_slice(&name);
    h.extend_from_slice(&length.to_le_bytes());
    h.extend_from_slice(&[0u8; 4]); // checksum: never reached for these frames
    h
}

#[test]
fn an_oversized_frame_is_refused_before_its_payload_is_read() {
    // Only the 24 byte header is available. If the node tried to read the
    // announced payload it would fail with UnexpectedEof; the limit check has
    // to answer first with InvalidData.
    for (command, length) in [
        ("ping", 1024 * 1024u32),
        ("verack", 1),
        ("inv", 4 * 1024 * 1024),
        ("tx", 1024 * 1024),
        ("headers", 64 * 1024 * 1024),
        ("block", MAX_PAYLOAD_LEN as u32 + 1),
        ("nonsense", 1024 * 1024),
    ] {
        let header = frame_header(command, length);
        let err = framing::read_message(&mut std::io::Cursor::new(header)).expect_err(command);
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData, "{}", command);
    }
}

#[test]
fn a_frame_at_the_limit_is_still_read() {
    let mut out = Vec::new();
    framing::write_message(&mut out, "ping", &7u64.to_le_bytes()).unwrap();
    let (command, payload) = framing::read_message(&mut std::io::Cursor::new(out)).unwrap();
    assert_eq!(command, "ping");
    assert_eq!(payload.len(), 8);
    assert_eq!(
        framing::command_of_header(&frame_header("block", 0)),
        "block"
    );
}

#[test]
fn new_addresses_do_not_push_out_an_address_that_was_reached() {
    use xepay::p2p::addr_book::AddrBook;
    let a = |n: u8| -> std::net::SocketAddr { format!("8.8.8.{}:7555", n).parse().unwrap() };
    let mut book = AddrBook::new(3);
    assert!(book.add(a(1)));
    // 8.8.8.1 was tried and did not fail: it is the oldest, but it must stay
    book.mark_tried(&a(1));
    assert!(book.add(a(2)));
    assert!(book.add(a(3)));
    for n in 4..40 {
        assert!(book.add(a(n)));
    }
    assert_eq!(book.len(), 3);
    assert!(book.all_addrs().contains(&a(1)));
    // an address that failed is no longer protected
    book.mark_failed(&a(1));
    assert!(book.add(a(100)));
    assert!(!book.all_addrs().contains(&a(1)));
}
