// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! RPC amounts: XEPC by default, or the smallest unit (Aldian / ALD).

use xepay::rpc::parse_amount;

#[test]
fn a_bare_number_is_xepc() {
    assert_eq!(parse_amount("1"), Ok(100_000_000));
    assert_eq!(parse_amount("1.5"), Ok(150_000_000));
    assert_eq!(parse_amount("0.00000001"), Ok(1));
}

#[test]
fn units_work_in_any_letter_case() {
    for s in [
        "150000000 aldian",
        "150000000 Aldian",
        "150000000 ALDIAN",
        "150000000ald",
        "150000000 Ald",
        "150000000 ALD",
    ] {
        assert_eq!(parse_amount(s), Ok(150_000_000), "{}", s);
    }
    for s in ["1.5 xepc", "1.5XEPC", "1.5 Xepc"] {
        assert_eq!(parse_amount(s), Ok(150_000_000), "{}", s);
    }
}

#[test]
fn bad_amounts_are_refused() {
    assert!(parse_amount("1.5 ald").is_err()); // smallest unit is whole numbers only
    assert!(parse_amount("ald").is_err());
    assert!(parse_amount("5 btc").is_err());
    assert!(parse_amount("-1 ald").is_err());
    assert!(parse_amount("99999999999999999999 ald").is_err()); // overflows u64
    assert!(parse_amount("").is_err());
}
