// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! The wallet: creating, locking, keys, labels, backup, the wallet list.

use crate::blockchain::Blockchain;
use crate::datadir;
use crate::ed25519::address;
use crate::ed25519::keypair::KeyPair;
use crate::rpc::{to_aldian, to_coin, RpcHandler, RpcRequest, RpcResponse, MAX_UNLOCK_SECS};
use crate::utils::now_millis;
use crate::wallet::Wallet;
use crate::wallet::WalletEntry;
use serde_json::json;
use serde_json::Value;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::RwLock;

/// Only one RPC connection at a time may read, change and write `wallet.dat`. Every connection has
/// its own thread; without this, two `getnewaddress` calls at the same moment both load the same
/// wallet and the second save drops the key of the first. That address would already be handed out.
static WALLET_WRITE: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn wallet_write_guard() -> std::sync::MutexGuard<'static, ()> {
    // The lock protects no data, so a panic of an earlier holder leaves nothing to repair.
    WALLET_WRITE.lock().unwrap_or_else(|p| p.into_inner())
}

/// The wallet that a call is going to change and save. A new empty wallet is made ONLY when there
/// is no `wallet.dat`. A file that exists but cannot be read (damaged, permissions, a read error)
/// is an error: the save that follows would replace it with a wallet that has one key, and every
/// key that was in the file would be gone.
fn load_wallet_for_change() -> Result<Wallet, String> {
    let path = datadir::wallet_path();
    match path.try_exists() {
        Ok(false) => Ok(Wallet::new()),
        Ok(true) => Wallet::load_default().map_err(|e| {
            format!(
                "wallet.dat exists but cannot be read ({}); it was left unchanged",
                e
            )
        }),
        Err(e) => Err(format!(
            "cannot check wallet.dat ({}); it was left unchanged",
            e
        )),
    }
}

impl RpcHandler {
    pub(in crate::rpc) fn m_getcreatewallet(&mut self) -> RpcResponse {
        let _wallet_guard = wallet_write_guard();
        if let Err(e) = datadir::ensure_dirs() {
            return RpcResponse::err(&format!("failed to prepare datadir: {}", e));
        }

        let mut w = match load_wallet_for_change() {
            Ok(w) => w,
            Err(e) => return RpcResponse::err(&e),
        };

        if w.encrypted {
            let pass_opt = self.state.wallet_password.blocking_read().clone();
            match pass_opt {
                Some(pass) => match w.decrypt(&pass) {
                    Ok(decrypted) => w = decrypted,
                    Err(_) => {
                        return RpcResponse::err("wallet is locked. Run walletpassphrase first.")
                    }
                },
                None => return RpcResponse::err("wallet is locked. Run walletpassphrase first."),
            }
        }

        let addr = match w.try_add_new_address("default".to_string()) {
            Ok(a) => a,
            Err(e) => return RpcResponse::err(&format!("failed to create a key: {}", e)),
        };
        let entry = match w.get_entry(&addr) {
            Some(e) => e.clone(),
            None => return RpcResponse::err("the new address is missing from the wallet"),
        };

        match w.save_default() {
            Ok(_) => RpcResponse::ok(json!({
                "address": entry.address,
                "public_key": entry.public_key,
                "secret": entry.secret,
                "created_at": entry.created_at,
                "type": "legacy",
            })),
            Err(e) => RpcResponse::err(&format!("failed to save wallet: {}", e)),
        }
    }

    pub(in crate::rpc) fn m_getcreatewalletbech32(&mut self) -> RpcResponse {
        let _wallet_guard = wallet_write_guard();
        if let Err(e) = datadir::ensure_dirs() {
            return RpcResponse::err(&format!("failed to prepare datadir: {}", e));
        }

        let mut w = match load_wallet_for_change() {
            Ok(w) => w,
            Err(e) => return RpcResponse::err(&e),
        };

        if w.encrypted {
            let pass_opt = self.state.wallet_password.blocking_read().clone();
            match pass_opt {
                Some(pass) => match w.decrypt(&pass) {
                    Ok(decrypted) => w = decrypted,
                    Err(_) => {
                        return RpcResponse::err("wallet is locked. Run walletpassphrase first.")
                    }
                },
                None => return RpcResponse::err("wallet is locked. Run walletpassphrase first."),
            }
        }

        let kp = match KeyPair::generate() {
            Ok(k) => k,
            Err(e) => return RpcResponse::err(&format!("failed to create a key: {}", e)),
        };
        let address = match address::address_from_public_key_bech32(&kp.public_key) {
            Ok(a) => a,
            Err(e) => return RpcResponse::err(&format!("failed to create an address: {}", e)),
        };

        let entry = WalletEntry {
            address: address.clone(),
            public_key: kp.public_key_hex(),
            secret: kp.secret_key_hex(),
            label: "bech32".to_string(),
            created_at: now_millis(),
            encryption_nonce: String::new(),
        };
        w.entries.push(entry);

        match w.save_default() {
            Ok(_) => RpcResponse::ok(json!({
                "address": address,
                "public_key": kp.public_key_hex(),
                "secret": kp.secret_key_hex(),
                "type": "bech32",
            })),
            Err(e) => RpcResponse::err(&format!("failed to save wallet: {}", e)),
        }
    }

    pub(in crate::rpc) fn m_walletpassphrase(&mut self, req: &RpcRequest) -> RpcResponse {
        let pass = match req.params.first().and_then(|v| v.as_str()) {
            Some(p) => p.to_string(),
            None => return RpcResponse::err("walletpassphrase requires a password"),
        };

        // One reader and writer of wallet.dat at a time: the first unlock of a wallet file of an
        // older release rewrites it as a sealed file.
        let _wallet_guard = wallet_write_guard();

        // A sealed wallet file needs the passphrase to be opened at all.
        let w = match Wallet::load_default_with_password(&pass) {
            Ok(w) => w,
            Err(e) => {
                return if datadir::wallet_path().exists() {
                    RpcResponse::err(&format!("failed to decrypt wallet: {}", e))
                } else {
                    RpcResponse::err("wallet not found")
                };
            }
        };

        // Optional second parameter: seconds until the wallet locks again.
        // Without it the wallet stays unlocked
        // until `walletlock` or a restart.
        let timeout_secs = match req.params.get(1) {
            None | Some(Value::Null) => None,
            Some(v) => match v.as_u64() {
                Some(s) if s > 0 && s <= MAX_UNLOCK_SECS => Some(s),
                _ => {
                    return RpcResponse::err(&format!(
                        "the timeout must be a whole number of seconds between 1 and {}",
                        MAX_UNLOCK_SECS
                    ))
                }
            },
        };

        match w.decrypt(&pass) {
            Ok(_) => {
                // The wallet file reader of this process opens a sealed file with it.
                Wallet::remember_passphrase(Some(pass.clone()));
                // A wallet file of an older release is plain JSON: seal it now.
                if w.encrypted && !Wallet::file_is_sealed(&datadir::wallet_path()) {
                    if let Err(e) = w.save_default() {
                        eprintln!("[wallet] could not seal wallet.dat: {}", e);
                    }
                }
                {
                    let mut lock = self.state.wallet_password.blocking_write();
                    *lock = Some(pass);
                }
                let generation = self
                    .state
                    .wallet_unlock_generation
                    .fetch_add(1, Ordering::SeqCst)
                    + 1;
                if let Some(secs) = timeout_secs {
                    let password = Arc::clone(&self.state.wallet_password);
                    let counter = Arc::clone(&self.state.wallet_unlock_generation);
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_secs(secs));
                        // A newer unlock (or an explicit lock) owns the state now.
                        if counter.load(Ordering::SeqCst) == generation {
                            *password.blocking_write() = None;
                            Wallet::remember_passphrase(None);
                        }
                    });
                }
                RpcResponse::ok(json!({
                    "message": "wallet decrypted successfully",
                    "addresses": w.entries.len(),
                    "locks_in_seconds": timeout_secs,
                }))
            }
            Err(e) => RpcResponse::err(&format!("failed to decrypt wallet: {}", e)),
        }
    }

    /// Forget the passphrase held in memory (the wallet is locked again).
    pub(in crate::rpc) fn m_walletlock(&mut self) -> RpcResponse {
        self.state
            .wallet_unlock_generation
            .fetch_add(1, Ordering::SeqCst);
        *self.state.wallet_password.blocking_write() = None;
        Wallet::remember_passphrase(None);
        RpcResponse::ok(json!({ "message": "wallet locked" }))
    }

    pub(in crate::rpc) fn m_dumpprivkey(&self, req: &RpcRequest) -> RpcResponse {
        let target = match req.params.first().and_then(|v| v.as_str()) {
            Some(a) => a.to_string(),
            None => return RpcResponse::err("dumpprivkey requires an address"),
        };

        let mut w = match Wallet::load_default() {
            Ok(w) => w,
            Err(e) => return RpcResponse::err(&Wallet::open_error_message(&e)),
        };

        if w.encrypted {
            let pass_opt = self.state.wallet_password.blocking_read().clone();
            match pass_opt {
                Some(pass) => match w.decrypt(&pass) {
                    Ok(decrypted) => w = decrypted,
                    Err(_) => {
                        return RpcResponse::err("wallet is locked. Run walletpassphrase first.")
                    }
                },
                None => return RpcResponse::err("wallet is locked. Run walletpassphrase first."),
            }
        }

        let entry = match w.get_entry(&target) {
            Some(e) => e,
            None => return RpcResponse::err("address not found in wallet"),
        };

        RpcResponse::ok(json!({
            "address": entry.address,
            "privkey": entry.secret,
        }))
    }

    pub(in crate::rpc) fn m_dumpwallet(&self) -> RpcResponse {
        let mut w = match Wallet::load_default() {
            Ok(w) => w,
            Err(e) => return RpcResponse::err(&Wallet::open_error_message(&e)),
        };

        if w.encrypted {
            let pass_opt = self.state.wallet_password.blocking_read().clone();
            match pass_opt {
                Some(pass) => match w.decrypt(&pass) {
                    Ok(decrypted) => w = decrypted,
                    Err(_) => {
                        return RpcResponse::err("wallet is locked. Run walletpassphrase first.")
                    }
                },
                None => return RpcResponse::err("wallet is locked. Run walletpassphrase first."),
            }
        }

        let mut addresses = Vec::new();
        for entry in &w.entries {
            addresses.push(json!({
                "address": entry.address,
                "public_key": entry.public_key,
                "secret": entry.secret,
                "label": entry.label,
            }));
        }

        RpcResponse::ok(json!({
            "count": addresses.len(),
            "addresses": addresses,
            "message": "wallet dumped successfully. Keep this data secure.",
        }))
    }
}

pub(in crate::rpc) fn m_getlistwallet(chain_arc: Arc<RwLock<Blockchain>>) -> RpcResponse {
    let w = match Wallet::load_default() {
        Ok(w) => w,
        Err(e) => return RpcResponse::err(&Wallet::open_error_message(&e)),
    };

    let chain = chain_arc.blocking_read();
    let current_height = chain.height();

    let mut addresses = Vec::new();
    let mut total_balance: u64 = 0;

    for entry in &w.entries {
        let balance = chain.balance_of(&entry.address);
        let mature = chain.mature_balance_at(&entry.address, current_height);
        let immature = chain.immature_balance_of(&entry.address);
        total_balance = total_balance.saturating_add(balance);

        addresses.push(json!({
            "address": entry.address,
            "public_key": entry.public_key,
            "label": entry.label,
            "created_at": entry.created_at,
            "balance_xepc": to_coin(balance),
            "balance_ald": to_aldian(balance),
            "mature_balance_xepc": to_coin(mature),
            "mature_balance_ald": to_aldian(mature),
            "immature_balance_xepc": to_coin(immature),
            "immature_balance_ald": to_aldian(immature),
            "nonce": chain.nonce_of(&entry.address),
        }));
    }

    RpcResponse::ok(json!({
        "addresses": addresses,
        "count": w.entries.len(),
        "wallet_total_balance_xepc": to_coin(total_balance),
        "wallet_total_balance_ald": to_aldian(total_balance),
        "blockchain_height": current_height,
    }))
}

pub(in crate::rpc) fn m_importprivkey(req: &RpcRequest) -> RpcResponse {
    let _wallet_guard = wallet_write_guard();
    let secret = match req.params.first().and_then(|v| v.as_str()) {
        Some(s) => s.to_string(),
        None => return RpcResponse::err("importprivkey requires a private key"),
    };

    // One key, one address by default (the same format `getnewaddress` makes).
    // The address format is a choice of the wallet, not a second wallet: both
    // formats come from the same key, but they are two separate accounts in the
    // state, so a second address is made only when it is asked for.
    let (want_legacy, want_bech32) = match req.params.get(1).and_then(|v| v.as_str()) {
        None | Some("bech32") => (false, true),
        Some("legacy") => (true, false),
        Some("both") => (true, true),
        Some(other) => {
            return RpcResponse::err(&format!(
                "unknown address type \"{}\" (use bech32, legacy or both)",
                other
            ))
        }
    };

    if secret.len() != 64 || !secret.chars().all(|c| c.is_ascii_hexdigit()) {
        return RpcResponse::err("private key must be 64 hexadecimal characters");
    }

    let mut w = match load_wallet_for_change() {
        Ok(w) => w,
        Err(e) => return RpcResponse::err(&e),
    };

    if w.encrypted {
        return RpcResponse::err("wallet is encrypted. Use walletpassphrase to unlock it first.");
    }

    let bytes = match hex::decode(&secret) {
        Ok(b) => b,
        Err(e) => return RpcResponse::err(&format!("invalid hex: {}", e)),
    };

    let kp = match KeyPair::from_secret(&bytes) {
        Ok(k) => k,
        Err(e) => return RpcResponse::err(&format!("invalid private key: {}", e)),
    };

    let legacy_addr = match address::address_from_public_key(&kp.public_key) {
        Ok(a) => a,
        Err(e) => return RpcResponse::err(&format!("failed to generate legacy address: {}", e)),
    };

    let bech32_addr = match address::address_from_public_key_bech32(&kp.public_key) {
        Ok(a) => a,
        Err(e) => return RpcResponse::err(&format!("failed to generate bech32 address: {}", e)),
    };

    let public_key_hex = kp.public_key_hex();
    let secret_key_hex = kp.secret_key_hex();

    if want_legacy && w.get_entry(&legacy_addr).is_none() {
        let entry = WalletEntry {
            address: legacy_addr.clone(),
            public_key: public_key_hex.clone(),
            secret: secret_key_hex.clone(),
            label: "imported-legacy".to_string(),
            created_at: now_millis(),
            encryption_nonce: String::new(),
        };
        w.entries.push(entry);
    }

    if want_bech32 && w.get_entry(&bech32_addr).is_none() {
        let entry = WalletEntry {
            address: bech32_addr.clone(),
            public_key: public_key_hex.clone(),
            secret: secret_key_hex.clone(),
            label: "imported-bech32".to_string(),
            created_at: now_millis(),
            encryption_nonce: String::new(),
        };
        w.entries.push(entry);
    }

    match w.save_default() {
        Ok(_) => {
            let mut out = json!({ "public_key": public_key_hex });
            if want_bech32 {
                out["bech32_address"] = json!(bech32_addr);
            }
            if want_legacy {
                out["legacy_address"] = json!(legacy_addr);
            }
            out["address"] = json!(if want_bech32 {
                bech32_addr
            } else {
                legacy_addr
            });
            RpcResponse::ok(out)
        }
        Err(e) => RpcResponse::err(&format!("failed to save wallet: {}", e)),
    }
}

pub(in crate::rpc) fn m_encryptwallet(req: &RpcRequest) -> RpcResponse {
    let _wallet_guard = wallet_write_guard();
    let pass = match req.params.first().and_then(|v| v.as_str()) {
        Some(p) => p.to_string(),
        None => return RpcResponse::err("encryptwallet requires a password"),
    };

    if pass.is_empty() {
        return RpcResponse::err("the password must not be empty");
    }

    let mut w = match Wallet::load_default() {
        Ok(w) => w,
        Err(e) => return RpcResponse::err(&Wallet::open_error_message(&e)),
    };

    if w.encrypted {
        return RpcResponse::err("wallet is already encrypted");
    }

    match w.encrypt(&pass) {
        Ok(_) => match w.save_default() {
            Ok(_) => RpcResponse::ok(json!({
                "message": "wallet encrypted successfully",
            })),
            Err(e) => RpcResponse::err(&format!("failed to save encrypted wallet: {}", e)),
        },
        Err(e) => RpcResponse::err(&format!("encryption failed: {}", e)),
    }
}

pub(in crate::rpc) fn m_getaddressinfo(req: &RpcRequest) -> RpcResponse {
    let addr = match req.params.first().and_then(|v| v.as_str()) {
        Some(a) => a.to_string(),
        None => return RpcResponse::err("getaddressinfo requires an address"),
    };

    let w = match Wallet::load_default() {
        Ok(w) => w,
        Err(e) => return RpcResponse::err(&Wallet::open_error_message(&e)),
    };

    match w.get_entry(&addr) {
        Some(entry) => RpcResponse::ok(json!({
            "address": entry.address,
            "public_key": entry.public_key,
            "label": entry.label,
            "created_at": entry.created_at,
            "in_wallet": true,
        })),
        None => RpcResponse::ok(json!({
            "address": addr,
            "in_wallet": false,
        })),
    }
}

pub(in crate::rpc) fn m_setlabel(req: &RpcRequest) -> RpcResponse {
    let _wallet_guard = wallet_write_guard();
    let addr = match req.params.first().and_then(|v| v.as_str()) {
        Some(a) => a.to_string(),
        None => return RpcResponse::err("setlabel requires an address"),
    };
    let label = match req.params.get(1).and_then(|v| v.as_str()) {
        Some(l) => l.to_string(),
        None => return RpcResponse::err("setlabel requires a label"),
    };

    let mut w = match Wallet::load_default() {
        Ok(w) => w,
        Err(e) => return RpcResponse::err(&Wallet::open_error_message(&e)),
    };

    if w.encrypted {
        return RpcResponse::err("wallet is encrypted. Use walletpassphrase to unlock it first.");
    }

    match w.get_entry_mut(&addr) {
        Some(entry) => {
            entry.label = label.clone();
            match w.save_default() {
                Ok(_) => RpcResponse::ok(json!({
                    "address": addr,
                    "label": label,
                })),
                Err(e) => RpcResponse::err(&format!("failed to save wallet: {}", e)),
            }
        }
        None => RpcResponse::err("address not found in wallet"),
    }
}

pub(in crate::rpc) fn m_backupwallet(req: &RpcRequest) -> RpcResponse {
    let dest = match req.params.first().and_then(|v| v.as_str()) {
        Some(d) => d.to_string(),
        None => return RpcResponse::err("backupwallet requires a destination path"),
    };

    let src = datadir::wallet_path();
    if !src.exists() {
        return RpcResponse::err("wallet file does not exist");
    }

    // SECURITY: the standard file copy function opens the destination with truncation. A destination that is
    // the wallet itself (same path, a relative path or a symlink to it) would empty the
    // wallet, and any other existing file would be overwritten. The backup is therefore
    // written with `create_new` (O_EXCL: it fails if the name exists and never follows a
    // symlink) and, on Unix, with the mode 0600 like the wallet.
    let copy = || -> std::io::Result<()> {
        let mut input = std::fs::File::open(&src)?;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut output = opts.open(&dest)?;
        let result = std::io::copy(&mut input, &mut output).and_then(|_| output.sync_all());
        if result.is_err() {
            drop(output);
            let _ = std::fs::remove_file(&dest);
        }
        result
    };
    match copy() {
        Ok(()) => RpcResponse::ok(json!({
            "source": datadir::as_str(&src),
            "destination": dest,
        })),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            RpcResponse::err("backup destination already exists; choose a new file name")
        }
        Err(e) => RpcResponse::err(&format!("backup failed: {}", e)),
    }
}

pub(in crate::rpc) fn m_getaddtowallet() -> RpcResponse {
    let w = match Wallet::load_default() {
        Ok(w) => w,
        Err(e) => return RpcResponse::err(&Wallet::open_error_message(&e)),
    };

    match w.default_address() {
        Some(entry) => RpcResponse::ok(json!({
            "address": entry.address,
            "label": entry.label,
        })),
        None => RpcResponse::err("wallet has no addresses"),
    }
}

pub(in crate::rpc) fn m_getaddtoaddress(req: &RpcRequest) -> RpcResponse {
    let addr = match req.params.first().and_then(|v| v.as_str()) {
        Some(a) => a.to_string(),
        None => return RpcResponse::err("getaddtoaddress requires an address"),
    };

    RpcResponse::ok(json!({
        "mining_address": addr,
    }))
}
