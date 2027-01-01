// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! AES-256-GCM encryption and PBKDF2 key derivation for wallet security.

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use pbkdf2::pbkdf2_hmac;
use sha2::Sha256;

/// Smallest salt accepted by `try_derive_key` (the wallet writes 16 random bytes).
pub const MIN_SALT_LEN: usize = 16;

/// Like `derive_key`, but refuses a salt that is not valid hex or is shorter than
/// `MIN_SALT_LEN` bytes. `derive_key` silently falls back to an EMPTY salt for a
/// broken one, which would turn a damaged or tampered wallet file into an
/// unsalted key. The wallet uses this function.
pub fn try_derive_key(password: &str, salt_hex: &str) -> Result<[u8; 32], String> {
    let salt = hex::decode(salt_hex).map_err(|_| "wallet salt is not valid hex".to_string())?;
    if salt.len() < MIN_SALT_LEN {
        return Err(format!(
            "wallet salt is too short ({} bytes, at least {} are required)",
            salt.len(),
            MIN_SALT_LEN
        ));
    }
    let mut key = [0u8; 32];
    pbkdf2_hmac::<Sha256>(password.as_bytes(), &salt, 600_000, &mut key);
    Ok(key)
}

/// Derive a 32-byte key from a password and salt using PBKDF2-HMAC-SHA256.
/// The iteration count is set to 600,000 as recommended by OWASP for 2023.
/// Prefer `try_derive_key`, which rejects a broken salt instead of ignoring it.
pub fn derive_key(password: &str, salt_hex: &str) -> [u8; 32] {
    let salt = hex::decode(salt_hex).unwrap_or_default();
    let mut key = [0u8; 32];
    pbkdf2_hmac::<Sha256>(password.as_bytes(), &salt, 600_000, &mut key);
    key
}

/// Encrypt a string using AES-256-GCM. Returns base64 ciphertext.
pub fn aes_encrypt(key: &[u8; 32], nonce_bytes: &[u8], plaintext: &str) -> Result<String, String> {
    // `Nonce::from_slice` panics on a wrong length; return an error instead.
    if nonce_bytes.len() != 12 {
        return Err("nonce must be exactly 12 bytes".to_string());
    }
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    let nonce = Nonce::from_slice(nonce_bytes);
    let ciphertext = cipher
        .encrypt(nonce, plaintext.as_bytes())
        .map_err(|e| format!("encryption failed: {}", e))?;
    Ok(base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        &ciphertext,
    ))
}

/// Decrypt a base64 ciphertext using AES-256-GCM.
pub fn aes_decrypt(
    key: &[u8; 32],
    nonce_bytes: &[u8],
    ciphertext_b64: &str,
) -> Result<String, String> {
    if nonce_bytes.len() != 12 {
        return Err("nonce must be exactly 12 bytes".to_string());
    }
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    let nonce = Nonce::from_slice(nonce_bytes);
    let ciphertext =
        base64::Engine::decode(&base64::engine::general_purpose::STANDARD, ciphertext_b64)
            .map_err(|e| format!("base64 decode failed: {}", e))?;
    let plaintext = cipher
        .decrypt(nonce, ciphertext.as_ref())
        .map_err(|e| format!("decryption failed: {}", e))?;
    String::from_utf8(plaintext).map_err(|e| e.to_string())
}

/// Encrypt bytes with AES-256-GCM. Returns the raw ciphertext (the 16 byte tag is at the end).
/// The caller must never use one (key, nonce) pair twice.
pub fn aes_encrypt_bytes(
    key: &[u8; 32],
    nonce_bytes: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>, String> {
    if nonce_bytes.len() != 12 {
        return Err("nonce must be exactly 12 bytes".to_string());
    }
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    let nonce = Nonce::from_slice(nonce_bytes);
    cipher
        .encrypt(nonce, plaintext)
        .map_err(|e| format!("encryption failed: {}", e))
}

/// Decrypt raw AES-256-GCM ciphertext. A wrong key or a changed byte is an error.
pub fn aes_decrypt_bytes(
    key: &[u8; 32],
    nonce_bytes: &[u8],
    ciphertext: &[u8],
) -> Result<Vec<u8>, String> {
    if nonce_bytes.len() != 12 {
        return Err("nonce must be exactly 12 bytes".to_string());
    }
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    let nonce = Nonce::from_slice(nonce_bytes);
    cipher
        .decrypt(nonce, ciphertext)
        .map_err(|e| format!("decryption failed: {}", e))
}

/// Like `aes_encrypt_bytes`, with associated data: the data is not stored, but the ciphertext
/// only opens with the same data, so a ciphertext cannot be moved to another place.
pub fn aes_encrypt_aad(
    key: &[u8; 32],
    nonce_bytes: &[u8],
    plaintext: &[u8],
    aad: &[u8],
) -> Result<Vec<u8>, String> {
    use aes_gcm::aead::Payload;
    if nonce_bytes.len() != 12 {
        return Err("nonce must be exactly 12 bytes".to_string());
    }
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    let nonce = Nonce::from_slice(nonce_bytes);
    cipher
        .encrypt(
            nonce,
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|e| format!("encryption failed: {}", e))
}

/// Open a ciphertext made by `aes_encrypt_aad`. Other associated data, a wrong key or a changed
/// byte is an error.
pub fn aes_decrypt_aad(
    key: &[u8; 32],
    nonce_bytes: &[u8],
    ciphertext: &[u8],
    aad: &[u8],
) -> Result<Vec<u8>, String> {
    use aes_gcm::aead::Payload;
    if nonce_bytes.len() != 12 {
        return Err("nonce must be exactly 12 bytes".to_string());
    }
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    let nonce = Nonce::from_slice(nonce_bytes);
    cipher
        .decrypt(
            nonce,
            Payload {
                msg: ciphertext,
                aad,
            },
        )
        .map_err(|e| format!("decryption failed: {}", e))
}

