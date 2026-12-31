// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Transactions and messages: `getrawtransaction`, `decoderawtransaction`, `testmempoolaccept`, `sendtoaddress`, `sendmessage`, `getmessages`.

use crate::blockchain;
use crate::consensus;
use crate::p2p::network::NetworkCommand;
use crate::rpc::{
    optional_u64_param, parse_amount, select_source_address, to_aldian, to_coin, RpcHandler,
    RpcRequest, RpcResponse,
};
use crate::transaction::Transaction;
use crate::utils::format_datetime;
use crate::utils::now_millis;
use crate::validation;
use crate::wallet::Wallet;
use serde_json::json;
use serde_json::Value;

impl RpcHandler {
    pub(in crate::rpc) fn m_getrawtransaction(&self, req: &RpcRequest) -> RpcResponse {
        let txid = match req.params.first().and_then(|v| v.as_str()) {
            Some(t) => t.to_string(),
            None => return RpcResponse::err("getrawtransaction requires a txid"),
        };

        let chain = self.state.chain.blocking_read();
        for block in &chain.chain {
            for tx in &block.transactions {
                if tx.txid == txid {
                    return RpcResponse::ok(json!({
                        "txid": tx.txid,
                        "from": tx.from,
                        "to": tx.to,
                        "amount_xepc": to_coin(tx.amount),
                        "amount_ald": to_aldian(tx.amount),
                        "fee_xepc": to_coin(tx.fee),
                        "fee_ald": to_aldian(tx.fee),
                        "fee_rate": blockchain::Blockchain::fee_rate(tx),
                        "nonce": tx.nonce,
                        "note": tx.note,
                        "is_message": tx.is_message_tx(),
                        "public_key": hex::encode(&tx.public_key),
                        "next_auth_hash": hex::encode(&tx.next_auth_hash),
                        "signature": hex::encode(&tx.signature),
                        "output_script": tx.output_script,
                        "in_mempool": false,
                        "block_hash": block.hash,
                        "block_height": block.index,
                        "block_mined_at": block.mined_at,
                    }));
                }
            }
            if block.coinbase_txid == txid {
                return RpcResponse::ok(json!({
                    "txid": block.coinbase_txid,
                    "from": "COINBASE",
                    "to": block.mined_for,
                    "amount_xepc": to_coin(block.reward),
                    "amount_ald": to_aldian(block.reward),
                    "subsidy_xepc": to_coin(block.subsidy),
                    "subsidy_ald": to_aldian(block.subsidy),
                    "total_fees_xepc": to_coin(block.total_fees),
                    "total_fees_ald": to_aldian(block.total_fees),
                    "fee_xepc": "0.00000000",
                    "in_mempool": false,
                    "block_hash": block.hash,
                    "block_height": block.index,
                    "block_mined_at": block.mined_at,
                    "is_coinbase": true,
                }));
            }
        }

        for tx in &chain.mempool {
            if tx.txid == txid {
                return RpcResponse::ok(json!({
                    "txid": tx.txid,
                    "from": tx.from,
                    "to": tx.to,
                    "amount_xepc": to_coin(tx.amount),
                    "amount_ald": to_aldian(tx.amount),
                    "fee_xepc": to_coin(tx.fee),
                    "fee_ald": to_aldian(tx.fee),
                    "fee_rate": blockchain::Blockchain::fee_rate(tx),
                    "nonce": tx.nonce,
                    "note": tx.note,
                    "is_message": tx.is_message_tx(),
                    "public_key": hex::encode(&tx.public_key),
                    "next_auth_hash": hex::encode(&tx.next_auth_hash),
                    "signature": hex::encode(&tx.signature),
                    "output_script": tx.output_script,
                    "in_mempool": true,
                }));
            }
        }

        RpcResponse::err("transaction not found")
    }

    pub(in crate::rpc) fn m_decoderawtransaction(&self, req: &RpcRequest) -> RpcResponse {
        let txid = match req.params.first().and_then(|v| v.as_str()) {
            Some(t) => t.to_string(),
            None => return RpcResponse::err("decoderawtransaction requires a txid"),
        };

        let chain = self.state.chain.blocking_read();
        for block in &chain.chain {
            for tx in &block.transactions {
                if tx.txid == txid {
                    return RpcResponse::ok(json!({
                        "txid": tx.txid,
                        "from": tx.from,
                        "to": tx.to,
                        "amount_xepc": to_coin(tx.amount),
                        "amount_ald": to_aldian(tx.amount),
                        "fee_xepc": to_coin(tx.fee),
                        "fee_ald": to_aldian(tx.fee),
                        "fee_rate": blockchain::Blockchain::fee_rate(tx),
                        "nonce": tx.nonce,
                        "note": tx.note,
                        "is_message": tx.is_message_tx(),
                        "public_key": hex::encode(&tx.public_key),
                        "next_auth_hash": hex::encode(&tx.next_auth_hash),
                        "signature": hex::encode(&tx.signature),
                        "block_hash": block.hash,
                        "block_height": block.index,
                    }));
                }
            }
        }

        for tx in &chain.mempool {
            if tx.txid == txid {
                return RpcResponse::ok(json!({
                    "txid": tx.txid,
                    "from": tx.from,
                    "to": tx.to,
                    "amount_xepc": to_coin(tx.amount),
                    "amount_ald": to_aldian(tx.amount),
                    "fee_xepc": to_coin(tx.fee),
                    "fee_ald": to_aldian(tx.fee),
                    "fee_rate": blockchain::Blockchain::fee_rate(tx),
                    "nonce": tx.nonce,
                    "note": tx.note,
                    "is_message": tx.is_message_tx(),
                    "public_key": hex::encode(&tx.public_key),
                    "next_auth_hash": hex::encode(&tx.next_auth_hash),
                    "signature": hex::encode(&tx.signature),
                    "in_mempool": true,
                }));
            }
        }

        RpcResponse::err("transaction not found")
    }

    pub(in crate::rpc) fn m_testmempoolaccept(&self, req: &RpcRequest) -> RpcResponse {
        let txid = match req.params.first().and_then(|v| v.as_str()) {
            Some(t) => t.to_string(),
            None => return RpcResponse::err("testmempoolaccept requires a txid"),
        };

        let chain = self.state.chain.blocking_read();

        let tx = match chain.mempool.iter().find(|t| t.txid == txid).cloned() {
            Some(t) => t,
            None => {
                return RpcResponse::ok(json!([{
                    "txid": txid,
                    "allowed": false,
                    "reject-reason": "transaction not found in mempool"
                }]));
            }
        };

        match validation::validate_transaction(&chain, &tx) {
            Ok(_) => {
                let fee_rate = blockchain::Blockchain::fee_rate(&tx);
                RpcResponse::ok(json!([{
                    "txid": txid,
                    "allowed": true,
                    "vsize": blockchain::Blockchain::tx_size_bytes(&tx),
                    "fees": {
                        "base_xepc": to_coin(tx.fee),
                        "base_ald": to_aldian(tx.fee),
                    },
                    "fee_rate": fee_rate,
                }]))
            }
            Err(e) => RpcResponse::ok(json!([{
                "txid": txid,
                "allowed": false,
                "reject-reason": e.message
            }])),
        }
    }

    pub(in crate::rpc) fn m_sendtoaddress(&mut self, req: &RpcRequest) -> RpcResponse {
        if req.params.len() < 2 {
            return RpcResponse::err("sendtoaddress requires at least <amount> and <to_address>");
        }

        let is_sendall = req.params[0].as_str() == Some("sendall");

        let to = match req.params[1].as_str() {
            Some(a) => a.to_string(),
            None => return RpcResponse::err("invalid destination address"),
        };

        {
            let chain = self.state.chain.blocking_read();
            if !validation::is_valid_address(&to, &chain) {
                return RpcResponse::err("invalid destination address format");
            }
        }

        let mut wallet = match Wallet::load_default() {
            Ok(w) => w,
            Err(e) => return RpcResponse::err(&Wallet::open_error_message(&e)),
        };

        if wallet.encrypted {
            let pass_opt = self.state.wallet_password.blocking_read().clone();
            match pass_opt {
                Some(pass) => match wallet.decrypt(&pass) {
                    Ok(decrypted) => wallet = decrypted,
                    Err(_) => {
                        return RpcResponse::err("wallet is locked. Run walletpassphrase first.")
                    }
                },
                None => return RpcResponse::err("wallet is locked. Run walletpassphrase first."),
            }
        }

        // Estimate transaction size based on the new raw byte format.
        // 2 inputs (from/to) + amount + fee + nonce + signature + public key + overhead.
        let estimated_tx_size: u64 = blockchain::TYPICAL_TX_SIZE_BYTES;

        let custom_fee = match optional_u64_param(req.params.get(3), "fee") {
            Ok(v) => v,
            Err(e) => return RpcResponse::err(&e),
        };
        let fee: u64 = if let Some(custom) = custom_fee {
            if custom == 0 {
                return RpcResponse::err("fee must be greater than zero");
            }
            custom
        } else {
            // 0.01 XEPC by default; rises above it while the mempool has
            // a backlog of more than one block (fee market).
            let chain = self.state.chain.blocking_read();
            chain.suggested_fee(estimated_tx_size)
        };

        let amount_ald: u64 = if is_sendall {
            0
        } else {
            match req.params[0].as_str() {
                Some(s) => match parse_amount(s) {
                    Ok(v) => v,
                    Err(e) => return RpcResponse::err(&format!("invalid amount: {}", e)),
                },
                None => match req.params[0].as_f64() {
                    Some(v) => {
                        // `<= 0.0` plus the NaN test keeps rejecting NaN, as `!(v > 0.0)` did.
                        if v <= 0.0 || v.is_nan() {
                            return RpcResponse::err("amount must be greater than zero");
                        }
                        let s = format!("{:.8}", v);
                        match parse_amount(&s) {
                            Ok(v) => v,
                            Err(e) => return RpcResponse::err(&format!("invalid amount: {}", e)),
                        }
                    }
                    None => return RpcResponse::err("invalid amount"),
                },
            }
        };

        if !is_sendall && amount_ald == 0 {
            return RpcResponse::err("amount must be greater than zero");
        }
        if !is_sendall && amount_ald > consensus::max_supply() {
            return RpcResponse::err(&format!(
                "amount exceeds the maximum supply of {} ald",
                consensus::max_supply()
            ));
        }

        let need_for_selection: u64 = if is_sendall {
            fee
        } else {
            match amount_ald.checked_add(fee) {
                Some(v) => v,
                None => return RpcResponse::err("amount + fee overflows u64"),
            }
        };

        let explicit_from = if req.params.len() >= 3 {
            req.params[2].as_str().map(|s| s.to_string())
        } else {
            None
        };

        let from_address: String = {
            let chain = self.state.chain.blocking_read();
            match select_source_address(
                &wallet,
                &chain,
                &to,
                need_for_selection,
                explicit_from.as_deref(),
            ) {
                Ok(a) => a,
                Err(e) => return RpcResponse::err(&e),
            }
        };

        let amount_ald: u64 = if is_sendall {
            let chain = self.state.chain.blocking_read();
            let height = chain.height();
            let bal = chain.spendable_balance_at(&from_address, height); // mature balance minus pending spend

            // FIX: Use checked_sub to prevent underflow if bal <= fee
            match bal.checked_sub(fee) {
                Some(v) if v > 0 => v,
                _ => {
                    return RpcResponse::err(&format!(
                        "mature balance {} ald is too small to cover the fee of {} ald",
                        bal, fee
                    ));
                }
            }
        } else {
            amount_ald
        };

        if amount_ald == 0 {
            return RpcResponse::err("amount must be greater than zero");
        }

        let entry = match wallet.get_entry(&from_address) {
            Some(e) => e.clone(),
            None => {
                return RpcResponse::err(&format!(
                    "source address {} not found in wallet",
                    from_address
                ))
            }
        };

        if entry.address == to {
            return RpcResponse::err("sender and recipient addresses are identical");
        }

        // The nonce is chosen, the transaction is signed and it is put into the mempool under ONE
        // write lock. RPC calls run in parallel: with a separate lock for each step two calls from
        // the same address got the same nonce, and the second one was refused (or, with a fee 10%
        // higher, silently replaced the first, whose txid had already been reported as accepted).
        let mut chain = self.state.chain.blocking_write();
        let nonce = chain.next_nonce_for(&entry.address);

        let mut tx = Transaction::new(&entry.address, &to, amount_ald, fee, nonce);
        // With key rotation the registry is never active, so this is always
        // true: every transaction carries its own 32 byte public key.
        let include_key = {
            let next_h = chain.height().saturating_add(1);
            !(crate::consensus::rules::pubkey_registry_active(next_h)
                && chain.state.get_pubkey(&entry.address).is_some())
        };
        if let Err(e) = tx.sign_opt(&entry.secret, include_key) {
            return RpcResponse::err(&format!("failed to sign: {}", e));
        }
        let txid = tx.txid.clone();

        if let Err(reason) = chain.add_transaction_checked(tx.clone()) {
            return RpcResponse::err(&format!("transaction rejected by mempool: {}", reason));
            // say why it was refused
        }

        let now = now_millis();
        println!(
            "[mempool] {} Accepted transaction {} from {} to {} amount={} xepc fee={} xepc nonce={}",
            format_datetime(now),
            txid,
            entry.address,
            to,
            to_coin(amount_ald),
            to_coin(fee),
            nonce
        );

        // NOTE: Removed `storage::save_chain(&mut chain)` here.
        // The mempool is kept in RAM. It will be flushed to disk
        // automatically when a block is mined or when the node stops.
        // This keeps the journal of the storage engine from growing for nothing.

        let mempool_len = chain.mempool.len();
        drop(chain);

        let cmd_tx = self.state.network_cmd_tx.clone();
        let _ = cmd_tx.blocking_send(NetworkCommand::BroadcastTransaction(txid.clone()));

        RpcResponse::ok(json!({
            "txid": txid,
            "from": entry.address,
            "to": to,
            "amount_xepc": to_coin(amount_ald),
            "amount_ald": to_aldian(amount_ald),
            "fee_xepc": to_coin(fee),
            "fee_ald": to_aldian(fee),
            "fee_rate": fee / estimated_tx_size,
            "nonce": nonce,
            "sendall": is_sendall,
            "mempool_len": mempool_len,
        }))
    }

    pub(in crate::rpc) fn m_sendmessage(&mut self, req: &RpcRequest) -> RpcResponse {
        if req.params.is_empty() {
            return RpcResponse::err("sendmessage requires <message> [from_address] [fee_ald]");
        }

        let message = match req.params[0].as_str() {
            Some(m) => m.to_string(),
            None => return RpcResponse::err("invalid message"),
        };

        if message.is_empty() {
            return RpcResponse::err("message must not be empty");
        }
        if message.len() > crate::consensus::rules::max_message_len_latest() {
            return RpcResponse::err(&format!(
                "message exceeds {} bytes",
                crate::consensus::rules::max_message_len_latest()
            ));
        }

        let mut wallet = match Wallet::load_default() {
            Ok(w) => w,
            Err(e) => return RpcResponse::err(&Wallet::open_error_message(&e)),
        };

        if wallet.encrypted {
            let pass_opt = self.state.wallet_password.blocking_read().clone();
            match pass_opt {
                Some(pass) => match wallet.decrypt(&pass) {
                    Ok(decrypted) => wallet = decrypted,
                    Err(_) => {
                        return RpcResponse::err("wallet is locked. Run walletpassphrase first.")
                    }
                },
                None => return RpcResponse::err("wallet is locked. Run walletpassphrase first."),
            }
        }

        // No from address, or JSON null (so that a fee can be given without one): the default one.
        let from_address: String = match req.params.get(1) {
            None | Some(Value::Null) => match wallet.default_address() {
                Some(e) => e.address.clone(),
                None => return RpcResponse::err("wallet has no addresses"),
            },
            Some(v) => match v.as_str() {
                Some(a) => a.to_string(),
                None => return RpcResponse::err("invalid from address"),
            },
        };

        let custom_fee = match optional_u64_param(req.params.get(2), "fee") {
            Ok(v) => v,
            Err(e) => return RpcResponse::err(&e),
        };
        let fee: u64 = if let Some(custom) = custom_fee {
            if custom == 0 {
                return RpcResponse::err("fee must be greater than zero");
            }
            custom
        } else {
            let chain = self.state.chain.blocking_read();
            let estimated_size =
                blockchain::TYPICAL_TX_SIZE_BYTES.saturating_add(message.len() as u64);
            chain.suggested_fee(estimated_size)
        };

        let entry = match wallet.get_entry(&from_address) {
            Some(e) => e.clone(),
            None => {
                return RpcResponse::err(&format!(
                    "source address {} not found in wallet",
                    from_address
                ))
            }
        };

        // One write lock for the nonce, the signature and the mempool (see `m_sendtoaddress`).
        let mut chain = self.state.chain.blocking_write();
        let nonce = chain.next_nonce_for(&entry.address);

        let mut tx = match Transaction::new_message(&entry.address, fee, nonce, &message) {
            Ok(tx) => tx,
            Err(e) => return RpcResponse::err(&format!("failed to build message tx: {}", e)),
        };

        // With key rotation the registry is never active, so this is always
        // true: every transaction carries its own 32 byte public key.
        let include_key = {
            let next_h = chain.height().saturating_add(1);
            !(crate::consensus::rules::pubkey_registry_active(next_h)
                && chain.state.get_pubkey(&entry.address).is_some())
        };
        if let Err(e) = tx.sign_opt(&entry.secret, include_key) {
            return RpcResponse::err(&format!("failed to sign: {}", e));
        }
        let txid = tx.txid.clone();

        if let Err(reason) = chain.add_transaction_checked(tx.clone()) {
            return RpcResponse::err(&format!("transaction rejected by mempool: {}", reason));
            // say why it was refused
        }

        let now = now_millis();
        println!(
            "[mempool] {} Accepted message tx {} from {} fee={} xepc len={} bytes",
            format_datetime(now),
            txid,
            entry.address,
            to_coin(fee),
            message.len()
        );

        let mempool_len = chain.mempool.len();
        drop(chain);

        let cmd_tx = self.state.network_cmd_tx.clone();
        let _ = cmd_tx.blocking_send(NetworkCommand::BroadcastTransaction(txid.clone()));

        RpcResponse::ok(json!({
            "txid": txid,
            "from": entry.address,
            "to": entry.address,
            "amount_ald": crate::consensus::rules::min_message_amount_latest(),
            "fee_xepc": to_coin(fee),
            "fee_ald": to_aldian(fee),
            "nonce": nonce,
            "message_hex": hex::encode(message.as_bytes()),
            "message_len": message.len(),
            "mempool_len": mempool_len,
        }))
    }

    pub(in crate::rpc) fn m_getmessages(&self, req: &RpcRequest) -> RpcResponse {
        let filter_addr = req
            .params
            .first()
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let start_height = match optional_u64_param(req.params.get(1), "start height") {
            Ok(v) => v.unwrap_or(0),
            Err(e) => return RpcResponse::err(&e),
        };
        let end_height = match optional_u64_param(req.params.get(2), "end height") {
            Ok(v) => v,
            Err(e) => return RpcResponse::err(&e),
        };

        let chain = self.state.chain.blocking_read();
        let mut messages: Vec<Value> = Vec::new();

        for block in &chain.chain {
            if block.index < start_height {
                continue;
            }
            if let Some(end) = end_height {
                if block.index > end {
                    continue;
                }
            }
            for tx in &block.transactions {
                if !tx.is_message_tx() {
                    continue;
                }
                if let Some(addr) = &filter_addr {
                    if &tx.from != addr {
                        continue;
                    }
                }
                let msg = match tx.extract_message() {
                    Some(m) => m,
                    None => continue,
                };
                messages.push(json!({
                    "txid": tx.txid,
                    "from": tx.from,
                    "to": tx.to,
                    "message": msg,
                    "message_hex": hex::encode(msg.as_bytes()),
                    "amount_ald": to_aldian(tx.amount),
                    "fee_ald": to_aldian(tx.fee),
                    "nonce": tx.nonce,
                    "block_height": block.index,
                    "block_hash": block.hash,
                    "block_timestamp": block.timestamp,
                    "block_mined_at": block.mined_at,
                }));
            }
        }

        for tx in &chain.mempool {
            if !tx.is_message_tx() {
                continue;
            }
            if let Some(addr) = &filter_addr {
                if &tx.from != addr {
                    continue;
                }
            }
            let msg = match tx.extract_message() {
                Some(m) => m,
                None => continue,
            };
            messages.push(json!({
                "txid": tx.txid,
                "from": tx.from,
                "to": tx.to,
                "message": msg,
                "message_hex": hex::encode(msg.as_bytes()),
                "amount_ald": to_aldian(tx.amount),
                "fee_ald": to_aldian(tx.fee),
                "nonce": tx.nonce,
                "in_mempool": true,
            }));
        }

        RpcResponse::ok(json!({
            "count": messages.len(),
            "messages": messages,
        }))
    }
}
