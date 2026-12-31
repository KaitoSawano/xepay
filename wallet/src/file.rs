// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Reading and writing `wallet.dat`.
//!
//! An encrypted wallet is stored as ONE sealed file: after the 8 byte marker, a random salt (16
//! bytes) and a random nonce (12 bytes) come the AES-256-GCM ciphertext of the whole wallet (JSON),
//! under a key derived from the passphrase (PBKDF2, 600,000 rounds). Nothing readable is left in
//! the file: not the keys, not the addresses, not the labels. Reading it needs the passphrase,
//! which the node keeps in memory while the wallet is unlocked (`remember_passphrase`). A wallet
//! file of an older release (plain JSON, secrets encrypted entry by entry) still loads; it is
//! sealed the next time the wallet is unlocked.

use std::path::Path;
use std::sync::Mutex;

use super::Wallet;
use crate::datadir;
use xepay_crypto::encryption;

/// First bytes of a sealed wallet file. JSON never starts with them.
const SEALED_MAGIC: &[u8; 8] = b"XEPAYWL\x01";
const SEAL_SALT_LEN: usize = 16;
const SEAL_NONCE_LEN: usize = 12;
/// AES-GCM tag.
const SEAL_TAG_LEN: usize = 16;
/// A wallet file larger than this is not read (the file is local, the limit stops a wrong path).
const MAX_WALLET_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// The passphrase of the wallet while it is unlocked. Memory only, never written anywhere.
static UNLOCKED_PASSPHRASE: Mutex<Option<String>> = Mutex::new(None);

fn unlocked_passphrase() -> Option<String> {
    UNLOCKED_PASSPHRASE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
}

/// Encrypt the text of a wallet into the sealed file format.
fn seal(json: &str, password: &str) -> Result<Vec<u8>, String> {
    let salt_hex = crate::utils::random_hex(SEAL_SALT_LEN);
    let salt = hex::decode(&salt_hex).map_err(|e| e.to_string())?;
    let nonce = hex::decode(crate::utils::random_hex(SEAL_NONCE_LEN)).map_err(|e| e.to_string())?;
    let key = encryption::try_derive_key(password, &salt_hex)?;
    let ciphertext = encryption::aes_encrypt_bytes(&key, &nonce, json.as_bytes())?;
    let mut out = Vec::with_capacity(
        SEALED_MAGIC.len() + SEAL_SALT_LEN + SEAL_NONCE_LEN + ciphertext.len(),
    );
    out.extend_from_slice(SEALED_MAGIC);
    out.extend_from_slice(&salt);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

/// Decrypt a sealed wallet file into the text of the wallet.
fn unseal(bytes: &[u8], password: &str) -> Result<String, String> {
    let header = SEALED_MAGIC.len() + SEAL_SALT_LEN + SEAL_NONCE_LEN;
    if bytes.len() < header + SEAL_TAG_LEN {
        return Err("the wallet file is cut off".to_string());
    }
    let salt = &bytes[SEALED_MAGIC.len()..SEALED_MAGIC.len() + SEAL_SALT_LEN];
    let nonce = &bytes[SEALED_MAGIC.len() + SEAL_SALT_LEN..header];
    let key = encryption::try_derive_key(password, &hex::encode(salt))?;
    let plain = encryption::aes_decrypt_bytes(&key, nonce, &bytes[header..])
        .map_err(|_| "wrong passphrase, or the wallet file is damaged".to_string())?;
    String::from_utf8(plain).map_err(|_| "the wallet file holds no text".to_string())
}

fn is_sealed(bytes: &[u8]) -> bool {
    bytes.starts_with(SEALED_MAGIC)
}

/// Read a wallet file, at most `MAX_WALLET_FILE_BYTES`.
fn read_wallet_file(path: &Path) -> Result<Vec<u8>, String> {
    let len = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if len > MAX_WALLET_FILE_BYTES {
        return Err(format!("the wallet file is too large ({} bytes)", len));
    }
    std::fs::read(path).map_err(|e| e.to_string())
}

impl Wallet {
    pub fn load_default() -> Result<Self, String> {
        let path = datadir::wallet_path();
        Self::load_from(&path)
    }

    /// Load the wallet with the unlock passphrase that the node holds (see `remember_passphrase`).
    /// A sealed file that cannot be opened because the wallet is locked is an error.
    pub fn load_from(path: &Path) -> Result<Self, String> {
        let password = unlocked_passphrase();
        Self::read_from(path, password.as_deref())
    }

    /// Load `wallet.dat` with an explicit passphrase (for `walletpassphrase`).
    pub fn load_default_with_password(password: &str) -> Result<Self, String> {
        Self::read_from(&datadir::wallet_path(), Some(password))
    }

    /// Load a wallet file with an explicit passphrase.
    pub fn load_with_password(path: &Path, password: &str) -> Result<Self, String> {
        Self::read_from(path, Some(password))
    }

    /// Keep (`Some`) or forget (`None`) the passphrase of the unlocked wallet. The node calls this
    /// when the wallet is unlocked and when it locks again. Memory only.
    pub fn remember_passphrase(password: Option<String>) {
        *UNLOCKED_PASSPHRASE
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = password;
    }

    /// The text an RPC call answers when the wallet could not be opened: the lock message when
    /// the file is sealed and the wallet is locked, else "wallet not found".
    pub fn open_error_message(error: &str) -> String {
        if error.contains("wallet is locked") {
            error.to_string()
        } else {
            "wallet not found".to_string()
        }
    }

    /// True when the file at `path` is a sealed wallet file.
    pub fn file_is_sealed(path: &Path) -> bool {
        use std::io::Read;
        let mut head = [0u8; 8];
        match std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut head)) {
            Ok(()) => head == *SEALED_MAGIC,
            Err(_) => false,
        }
    }

    fn read_from(path: &Path, password: Option<&str>) -> Result<Self, String> {
        let bytes = read_wallet_file(path)?;
        let data = if is_sealed(&bytes) {
            let password = password
                .ok_or_else(|| "the wallet is locked. Run walletpassphrase first.".to_string())?;
            unseal(&bytes, password)?
        } else {
            String::from_utf8(bytes).map_err(|_| "wallet.dat is not a wallet file".to_string())?
        };
        let wallet: Wallet = serde_json::from_str(&data).map_err(|e| e.to_string())?;
        // Warn once per process, not on every RPC call that reloads the wallet.
        static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let legacy = wallet.legacy_entry_count();
        if legacy > 0 && !WARNED.swap(true, std::sync::atomic::Ordering::SeqCst) {
            eprintln!(
                "[wallet] WARNING: {} wallet entr(y/ies) do not hold a 32 byte Ed25519 public key.",
                legacy
            );
            eprintln!("[wallet] They cannot sign transactions. Keep a backup of this file and create new addresses.");
        }
        Ok(wallet)
    }

    /// Number of entries whose public key is not a 32 byte Ed25519 key (64 hex
    /// characters). Such entries are not usable.
    pub fn legacy_entry_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| !e.public_key.is_empty() && e.public_key.len() != 64)
            .count()
    }

    pub fn save_default(&self) -> Result<(), String> {
        let path = datadir::wallet_path();
        self.save_to(&path)
    }

    /// Persist the wallet to disk.
    ///
    /// The wallet is always written in encrypted form (a sealed file) when a password is
    /// available, either because the wallet is already encrypted or
    /// because the caller decrypted it and kept the password in
    /// `cached_password`. Writing the decrypted form back to disk would
    /// leak every private key in plaintext, which is exactly the bug this
    /// function used to have. A wallet that was never encrypted and has
    /// no cached password is written as-is so that the normal
    /// unencrypted development workflow keeps working.
    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        // The passphrase of this wallet object (after a decrypt or an encrypt), else the one the
        // node holds while the wallet is unlocked.
        let password = self.cached_password.clone().or_else(unlocked_passphrase);
        let data: Vec<u8> = if self.encrypted {
            // Already encrypted: the passphrase is not a part of the file (`cached_password` is
            // skipped by serde).
            let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
            match &password {
                Some(p) => seal(&json, p)?,
                None => {
                    // Without a passphrase the file can only be written in the readable form.
                    // That must never replace a sealed file.
                    if Self::file_is_sealed(path) {
                        return Err(
                            "the wallet file is sealed and the wallet is locked; unlock it to save"
                                .to_string(),
                        );
                    }
                    json.into_bytes()
                }
            }
        } else if let Some(password) = &self.cached_password {
            let encrypted = self.to_encrypted(password)?;
            let json = serde_json::to_string_pretty(&encrypted).map_err(|e| e.to_string())?;
            seal(&json, password)?
        } else {
            // A wallet that was never encrypted must not replace a sealed file: the keys in it
            // would be gone.
            if Self::file_is_sealed(path) {
                return Err(
                    "the wallet file is sealed; an unencrypted wallet will not replace it"
                        .to_string(),
                );
            }
            serde_json::to_string_pretty(self)
                .map_err(|e| e.to_string())?
                .into_bytes()
        };
        // Atomic + owner-only (0600): a crash while saving must never
        // truncate wallet.dat, and other local users must not read it.
        datadir::write_atomic(path, &data, true).map_err(|e| e.to_string())
    }
}
