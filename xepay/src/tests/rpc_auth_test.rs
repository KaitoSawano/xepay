// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! RPC login with rpcuser / rpcpassword.

use xepay::rpc_auth::{base64_encode, basic_header, ct_eq, validate};

#[test]
fn base64_matches_the_rfc_4648_vectors() {
    assert_eq!(base64_encode(b""), "");
    assert_eq!(base64_encode(b"f"), "Zg==");
    assert_eq!(base64_encode(b"fo"), "Zm8=");
    assert_eq!(base64_encode(b"foo"), "Zm9v");
    assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
    assert_eq!(base64_encode(b"fooba"), "Zm9vYmE=");
    assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
}

#[test]
fn basic_header_is_the_standard_form() {
    // "Aladdin:open sesame" is the example of RFC 7617.
    assert_eq!(
        basic_header("Aladdin", "open sesame"),
        "Basic QWxhZGRpbjpvcGVuIHNlc2FtZQ=="
    );
}

#[test]
fn constant_time_compare_is_correct() {
    assert!(ct_eq(b"abc", b"abc"));
    assert!(ct_eq(b"", b""));
    assert!(!ct_eq(b"abc", b"abd"));
    assert!(!ct_eq(b"abc", b"abcd"));
    assert!(!ct_eq(b"abcd", b"abc"));
    assert!(!ct_eq(b"", b"a"));
}

#[test]
fn login_settings_are_validated() {
    assert!(validate("", "").is_ok()); // cookie only
    assert!(validate("alice", "s3cret").is_ok());
    assert!(validate("alice", "").is_err());
    assert!(validate("", "s3cret").is_err());
    assert!(validate("al:ice", "s3cret").is_err());
    assert!(validate("alice", "se\ncret").is_err());
    // A password may contain ':' (only the user name may not).
    assert!(validate("alice", "a:b").is_ok());
}
