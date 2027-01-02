// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Wallet management for XEPAY.
//!
//! - `wallet.rs`  (this file) the `Wallet` type
//! - `entry.rs`   one key of the wallet (`WalletEntry`)
//! - `accounts.rs` creating and finding addresses
//! - `file.rs`    reading and writing `wallet.dat`
//! - `encrypt.rs` encrypting and decrypting the keys
//!
//! The paths `xepay::wallet::Wallet` and `xepay::wallet::WalletEntry` are the
//! same as before the file was split.

use serde::{Deserialize, Serialize};

use crate::utils::now_millis;

#[path = "accounts.rs"]
mod accounts;
#[path = "encrypt.rs"]
mod encrypt;
#[path = "entry.rs"]
mod entry;
#[path = "file.rs"]
mod file;

pub use entry::WalletEntry;

#[derive(Clone, Serialize, Deserialize)]
pub struct Wallet {
    pub entries: Vec<WalletEntry>,
    pub created_at: u128,
    pub encrypted: bool,
    pub salt: String,
    pub nonce: String,
    /// The passphrase, kept in memory only. It is NEVER written to wallet.dat
    /// (`skip`): an older version serialized it, which stored the passphrase in
    /// plaintext next to the ciphertext.
    #[serde(skip)]
    pub cached_password: Option<String>,
}

impl Wallet {
    pub fn new() -> Self {
        Wallet {
            entries: Vec::new(),
            created_at: now_millis(),
            encrypted: false,
            salt: String::new(),
            nonce: String::new(),
            cached_password: None,
        }
    }
}

/// `Debug` never shows the passphrase (and the entries hide their secrets), so a `{:?}` cannot leak it.
impl std::fmt::Debug for Wallet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Wallet")
            .field("entries", &self.entries)
            .field("created_at", &self.created_at)
            .field("encrypted", &self.encrypted)
            .field("salt", &self.salt)
            .field("nonce", &self.nonce)
            .field(
                "cached_password",
                &self.cached_password.as_ref().map(|_| "<hidden>"),
            )
            .finish()
    }
}

impl Default for Wallet {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::Wallet;

    #[test]
    fn debug_output_hides_the_passphrase() {
        let mut w = Wallet::new();
        w.cached_password = Some("correct horse battery staple".to_string());
        let text = format!("{:?}", w);
        assert!(!text.contains("correct horse"));
        assert!(text.contains("<hidden>"));
    }
}
