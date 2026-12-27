// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! One key of the wallet.

use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
pub struct WalletEntry {
    pub address: String,
    pub public_key: String,
    pub secret: String,
    pub label: String,
    pub created_at: u128,
    pub encryption_nonce: String,
}

/// `Debug` never shows the secret (the private key when the wallet is decrypted, the ciphertext
/// otherwise), so a `{:?}` in a log line or a failed `assert_eq!` cannot leak it.
impl std::fmt::Debug for WalletEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WalletEntry")
            .field("address", &self.address)
            .field("public_key", &self.public_key)
            .field("secret", &"<hidden>")
            .field("label", &self.label)
            .field("created_at", &self.created_at)
            .field("encryption_nonce", &self.encryption_nonce)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::WalletEntry;

    #[test]
    fn debug_output_hides_the_secret() {
        let entry = WalletEntry {
            address: "xepc1qexample".to_string(),
            public_key: "ab".repeat(32),
            secret: "SECRET-KEY-MATERIAL".to_string(),
            label: "main".to_string(),
            created_at: 1,
            encryption_nonce: String::new(),
        };
        let text = format!("{:?}", entry);
        assert!(!text.contains("SECRET-KEY-MATERIAL"));
        assert!(text.contains("xepc1qexample"));
    }
}
