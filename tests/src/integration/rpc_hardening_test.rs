// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! The RPC request head is read under size limits and refused when it is
//! malformed or ambiguous, and the number of active connections is capped.

use std::io::Cursor;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use xepay::config::{Config, DEFAULT_RPC_MAX_CONNECTIONS, MAX_RPC_MAX_CONNECTIONS};
use xepay::rpc::{
    is_loopback_rpc_addr, read_request_head, ConnectionSlot, HeadError, RequestHead, MAX_HTTP_HEAD,
    MAX_HTTP_HEADERS, MAX_HTTP_LINE,
};

fn parse(raw: &[u8]) -> Result<RequestHead, HeadError> {
    read_request_head(&mut Cursor::new(raw.to_vec()))
}

fn assert_bad(raw: &[u8], what: &str) {
    match parse(raw) {
        Err(HeadError::Bad(_)) => {}
        other => panic!("{}: expected a refused head, got {:?}", what, other),
    }
}

#[test]
fn a_normal_request_head_is_read() {
    let head = parse(
        b"POST / HTTP/1.1\r\nHost: 127.0.0.1:7554\r\nAuthorization: Basic abc\r\nContent-Length: 42\r\n\r\n",
    )
    .unwrap();
    assert_eq!(head.authorization, "Basic abc");
    assert_eq!(head.content_length, 42);
}

#[test]
fn header_names_are_case_insensitive_and_values_are_trimmed() {
    let head =
        parse(b"POST / HTTP/1.0\r\nauthorization:   tok \t\r\nCONTENT-LENGTH:\t7\r\n\r\n").unwrap();
    assert_eq!(head.authorization, "tok");
    assert_eq!(head.content_length, 7);
}

#[test]
fn missing_headers_give_empty_values() {
    let head = parse(b"POST / HTTP/1.1\r\n\r\n").unwrap();
    assert_eq!(head.authorization, "");
    assert_eq!(head.content_length, 0);
}

#[test]
fn malformed_request_lines_are_refused() {
    assert_bad(b"\r\n\r\n", "empty request line");
    assert_bad(b"POST /\r\n\r\n", "two parts");
    assert_bad(b"POST / HTTP/2.0\r\n\r\n", "unknown version");
    assert_bad(b"POST  / HTTP/1.1\r\n\r\n", "double space");
    assert_bad(b"PO ST / HTTP/1.1\r\n\r\n", "space in the method");
    assert_bad(b"POST / HTTP/1.1 extra\r\n\r\n", "four parts");
}

#[test]
fn malformed_header_lines_are_refused() {
    let line = |h: &str| format!("POST / HTTP/1.1\r\n{}\r\n\r\n", h).into_bytes();
    assert_bad(&line("NoColonHere"), "no colon");
    assert_bad(&line(": value"), "empty name");
    assert_bad(&line("Bad Name: v"), "space in the name");
    assert_bad(&line("Name : v"), "space before the colon");
    assert_bad(&line(" Folded: v"), "folded line");
    assert_bad(&line("\tFolded: v"), "folded line with a tab");
    assert_bad(b"POST / HTTP/1.1\r\nA: b\x00c\r\n\r\n", "NUL byte");
    assert_bad(b"POST / HTTP/1.1\r\nA: b\rc\r\n\r\n", "stray CR");
    assert_bad(b"POST / HTTP/1.1\r\nA: \xff\xfe\r\n\r\n", "invalid UTF-8");
}

#[test]
fn only_crlf_ends_a_line() {
    assert_bad(b"POST / HTTP/1.1\nHost: x\n\n", "bare LF");
    assert_bad(
        b"POST / HTTP/1.1\r\nHost: x\n\r\n",
        "bare LF inside the head",
    );
}

#[test]
fn a_head_that_ends_early_is_an_io_error_not_a_request() {
    match parse(b"POST / HTTP/1.1\r\nHost: x\r\n") {
        Err(HeadError::Io(e)) => assert_eq!(e.kind(), std::io::ErrorKind::UnexpectedEof),
        other => panic!("expected an I/O error, got {:?}", other),
    }
    assert!(matches!(parse(b""), Err(HeadError::Io(_))));
}

#[test]
fn content_length_must_be_a_plain_number() {
    let cl = |v: &str| parse(format!("POST / HTTP/1.1\r\nContent-Length:{}\r\n\r\n", v).as_bytes());
    assert_eq!(cl("0").unwrap().content_length, 0);
    assert_eq!(cl(" 123 ").unwrap().content_length, 123);
    for bad in ["", " ", "-1", "+5", "1 2", "0x10", "12abc", "1.5", "１２"] {
        assert!(
            matches!(cl(bad), Err(HeadError::Bad(_))),
            "Content-Length {:?} must be refused",
            bad
        );
    }
    // Larger than usize: refused, not wrapped around.
    assert!(matches!(
        cl("99999999999999999999999999999999"),
        Err(HeadError::Bad(_))
    ));
    // A big but valid number is returned as it is; the server compares it
    // with its body limit after the login.
    assert_eq!(cl("4294967296").unwrap().content_length, 4_294_967_296);
}

#[test]
fn duplicate_or_ambiguous_headers_are_refused() {
    assert_bad(
        b"POST / HTTP/1.1\r\nContent-Length: 5\r\nContent-Length: 5\r\n\r\n",
        "same Content-Length twice",
    );
    assert_bad(
        b"POST / HTTP/1.1\r\nContent-Length: 5\r\ncontent-length: 6\r\n\r\n",
        "different Content-Length",
    );
    assert_bad(
        b"POST / HTTP/1.1\r\nAuthorization: a\r\nAuthorization: b\r\n\r\n",
        "Authorization twice",
    );
    assert_bad(
        b"POST / HTTP/1.1\r\nAuthorization: a\r\nauthorization: a\r\n\r\n",
        "Authorization twice, other case",
    );
    assert_bad(
        b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\nContent-Length: 5\r\n\r\n",
        "Transfer-Encoding",
    );
}

#[test]
fn line_length_total_size_and_header_count_are_limited() {
    // One line longer than the limit, and with no line end at all.
    let mut long = b"POST / HTTP/1.1\r\nX: ".to_vec();
    long.resize(long.len() + MAX_HTTP_LINE + 10, b'a');
    assert_bad(&long, "overlong line without a line end");
    long.extend_from_slice(b"\r\n\r\n");
    assert_bad(&long, "overlong line with a line end");

    // A line exactly at the limit is fine.
    let mut at_limit = b"POST / HTTP/1.1\r\nX: ".to_vec();
    let room = MAX_HTTP_LINE - "X: ".len() - 2;
    at_limit.resize(at_limit.len() + room, b'a');
    at_limit.extend_from_slice(b"\r\n\r\n");
    assert!(parse(&at_limit).is_ok());

    // Many lines that are each fine but together too big.
    let mut big = b"POST / HTTP/1.1\r\n".to_vec();
    let line = format!("X: {}\r\n", "a".repeat(1000));
    while big.len() <= MAX_HTTP_HEAD + 2000 {
        big.extend_from_slice(line.as_bytes());
    }
    big.extend_from_slice(b"\r\n");
    assert_bad(&big, "head larger than the total limit");

    // Too many header lines (each one small).
    let mut many = b"POST / HTTP/1.1\r\n".to_vec();
    for i in 0..=MAX_HTTP_HEADERS {
        many.extend_from_slice(format!("H{}: v\r\n", i).as_bytes());
    }
    many.extend_from_slice(b"\r\n");
    assert_bad(&many, "too many headers");

    // Exactly the allowed number of headers is fine.
    let mut ok = b"POST / HTTP/1.1\r\n".to_vec();
    for i in 0..MAX_HTTP_HEADERS {
        ok.extend_from_slice(format!("H{}: v\r\n", i).as_bytes());
    }
    ok.extend_from_slice(b"\r\n");
    assert!(parse(&ok).is_ok());
}

#[test]
fn the_head_reader_does_not_read_past_the_head() {
    // The body follows the empty line and must stay in the reader.
    let mut input = Cursor::new(b"POST / HTTP/1.1\r\nContent-Length: 4\r\n\r\nBODY".to_vec());
    let head = read_request_head(&mut input).unwrap();
    assert_eq!(head.content_length, 4);
    let pos = input.position() as usize;
    assert_eq!(&input.get_ref()[pos..], b"BODY");
}

#[test]
fn connection_slots_are_capped_and_freed_on_drop() {
    let active = Arc::new(AtomicUsize::new(0));
    let a = ConnectionSlot::acquire(&active, 2).expect("first slot");
    let b = ConnectionSlot::acquire(&active, 2).expect("second slot");
    assert_eq!(active.load(Ordering::SeqCst), 2);
    assert!(ConnectionSlot::acquire(&active, 2).is_none(), "cap reached");
    assert_eq!(active.load(Ordering::SeqCst), 2); // a refusal takes nothing

    drop(a);
    assert_eq!(active.load(Ordering::SeqCst), 1);
    let c = ConnectionSlot::acquire(&active, 2).expect("a freed slot is reusable");
    assert!(ConnectionSlot::acquire(&active, 2).is_none());
    drop(b);
    drop(c);
    assert_eq!(active.load(Ordering::SeqCst), 0);
}

#[test]
fn a_panicking_connection_still_frees_its_slot() {
    let active = Arc::new(AtomicUsize::new(0));
    let slot = ConnectionSlot::acquire(&active, 1).unwrap();
    let handle = std::thread::spawn(move || {
        let _slot = slot;
        panic!("connection handler failed");
    });
    assert!(handle.join().is_err());
    assert_eq!(active.load(Ordering::SeqCst), 0);
    assert!(ConnectionSlot::acquire(&active, 1).is_some());
}

#[test]
fn rpcmaxconnections_has_a_safe_default_and_rejects_bad_values() {
    let mut cfg = Config::new();
    assert_eq!(cfg.rpc_max_connections, DEFAULT_RPC_MAX_CONNECTIONS);
    cfg.apply_key("rpcmaxconnections", "16");
    assert_eq!(cfg.rpc_max_connections, 16);
    for bad in ["0", "-3", "abc", "", "1025", "99999999999999999999"] {
        cfg.apply_key("rpcmaxconnections", bad);
        assert_eq!(cfg.rpc_max_connections, 16, "{:?} must be ignored", bad);
    }
    cfg.apply_key("rpcmaxconnections", &MAX_RPC_MAX_CONNECTIONS.to_string());
    assert_eq!(cfg.rpc_max_connections, MAX_RPC_MAX_CONNECTIONS);
}

#[test]
fn the_default_rpc_bind_address_stays_local() {
    let cfg = Config::new();
    assert!(cfg.rpc_addr.starts_with("127.0.0.1:"));
}

#[test]
fn only_a_real_loopback_address_counts_as_local() {
    for ok in [
        "127.0.0.1:7554",
        "127.0.0.2:7554",
        "[::1]:7554",
        "localhost:7554",
        "LOCALHOST:7554",
    ] {
        assert!(is_loopback_rpc_addr(ok), "{} is local", ok);
    }
    for bad in [
        "0.0.0.0:7554",
        "10.0.0.5:7554",
        "8.8.8.8:7554",
        "localhost.example.com:7554",
        "127.0.0.1.example.com:7554",
        "127.0.0.1",
        "localhost",
        "localhost:",
        "",
        "[::]:7554",
    ] {
        assert!(!is_loopback_rpc_addr(bad), "{} is not local", bad);
    }
}
