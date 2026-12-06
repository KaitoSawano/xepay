// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! RPC login with `rpcuser` / `rpcpassword` (HTTP Basic authentication), next
//! to the cookie file. Both are accepted by the node; the client sends the
//! login when `rpcpassword` is set and the cookie otherwise.

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard Base64 (RFC 4648) with padding.
pub fn base64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            B64[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            B64[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// The `Authorization` header value for `user` and `password`.
pub fn basic_header(user: &str, password: &str) -> String {
    format!(
        "Basic {}",
        base64_encode(format!("{}:{}", user, password).as_bytes())
    )
}

/// Comparison whose time does not depend on where the inputs differ.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = (a.len() ^ b.len()) as u64;
    let n = a.len().max(b.len());
    for i in 0..n {
        diff |= (*a.get(i).unwrap_or(&0) ^ *b.get(i).unwrap_or(&0)) as u64;
    }
    diff == 0
}

/// Check the login settings. An empty password means "cookie only".
pub fn validate(user: &str, password: &str) -> Result<(), String> {
    if password.is_empty() {
        if !user.is_empty() {
            return Err("rpcuser is set without rpcpassword".to_string());
        }
        return Ok(());
    }
    if user.is_empty() {
        return Err("rpcpassword is set without rpcuser".to_string());
    }
    if user.contains(':') {
        return Err("rpcuser must not contain ':'".to_string());
    }
    if user.chars().any(|c| c.is_control()) || password.chars().any(|c| c.is_control()) {
        return Err("rpcuser and rpcpassword must not contain control characters".to_string());
    }
    Ok(())
}
