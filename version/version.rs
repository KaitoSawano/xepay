// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! The version of the XEPAY software: the one place where it is written down.
//!
//! This is the counterpart of `clientversion.h` in Bitcoin Core and of `version/version.go` in
//! go-ethereum. Everything that shows a version (`getinfo`, `getnetworkinfo`, `xepayd --version`,
//! the P2P handshake, the logs) reads it from here.
//!
//! * `VERSION` is the software version, `MAJOR.MINOR.PATCH` (semantic versioning, no suffix).
//! * It is **not** the protocol version and **not** a consensus rule. `PROTOCOL_VERSION` stays
//!   in `consensus/src/spec.rs`, and the rules that change with the height live in `consensus/src/rules.rs`.
//!   A new software version can therefore never change the chain by itself.
//! * To change the version, run `python3 scripts/src/bump-version.py <new version>`. It edits this
//!   file together with the other places that must agree (Cargo.toml files, packaging, man pages).
//!   Do not edit the number by hand.

/// The software version. `scripts/src/bump-version.py` rewrites this line.
pub const VERSION: &str = "0.3.0";

/// The three numbers of `VERSION`. A number that cannot be read is 0 (the unit test below makes
/// sure that does not happen for the real constant).
fn part(index: usize) -> u32 {
    VERSION
        .split('.')
        .nth(index)
        .and_then(|p| p.parse::<u32>().ok())
        .unwrap_or(0)
}

/// Major number: changes when something incompatible for users or operators is released.
pub fn major() -> u32 {
    part(0)
}

/// Minor number: new features that stay compatible.
pub fn minor() -> u32 {
    part(1)
}

/// Patch number: fixes only.
pub fn patch() -> u32 {
    part(2)
}

/// The user agent that this software announces in the P2P handshake: `/xepay:0.2.0/`.
/// (`p2p/src/wire/message.rs` has the same text as a constant; a test keeps them equal.)
pub fn user_agent() -> String {
    format!("/xepay:{}/", VERSION)
}

/// One line for `--version` and the start-up log: `XEPAY CHAIN v0.2.0 (protocol 2)`.
pub fn banner() -> String {
    format!(
        "{} v{} (protocol {})",
        crate::consensus::spec::COIN_NAME,
        VERSION,
        crate::consensus::spec::PROTOCOL_VERSION
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_three_numbers_make_up_the_version_string() {
        assert_eq!(format!("{}.{}.{}", major(), minor(), patch()), VERSION);
    }

    #[test]
    fn the_version_has_exactly_three_numbers() {
        assert_eq!(VERSION.split('.').count(), 3);
        assert!(VERSION.split('.').all(|p| p.parse::<u32>().is_ok()));
    }

    #[test]
    fn the_user_agent_matches_the_p2p_constant() {
        assert_eq!(user_agent(), crate::p2p::message::USER_AGENT);
    }

    #[test]
    fn cargo_and_this_file_agree() {
        // Cargo.toml is edited by scripts/src/bump-version.py together with this file.
        assert_eq!(env!("CARGO_PKG_VERSION"), VERSION);
    }

    #[test]
    fn the_spec_exports_the_same_version() {
        assert_eq!(crate::consensus::spec::VERSION, VERSION);
        assert_eq!(crate::consensus::version(), VERSION);
    }

    #[test]
    fn the_banner_names_the_coin_and_both_versions() {
        let b = banner();
        assert!(b.contains(VERSION));
        assert!(b.contains(&format!(
            "protocol {}",
            crate::consensus::spec::PROTOCOL_VERSION
        )));
    }
}
