// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! `getblock` shows a block in hex, not as raw text (`rpc/src/render.rs`).

use xepay::block::Block;
use xepay::consensus::spec::Network;
use xepay::rpc::render::{block_hex, block_json, text_hex, tx_json};
use xepay::transaction::Transaction;

fn sample_tx() -> Transaction {
    let mut t =
        Transaction::new_with_note("alice", "bob", 150_000_000, 1_000, 7, "hello XEPAY".into());
    t.public_key = vec![1, 2, 3, 0xab];
    t.signature = vec![9, 8, 7];
    t.next_auth_hash = vec![0xff, 0x00];
    t.output_script = "OP_RETURN note".into();
    t
}

fn block_with(tx: Transaction) -> Block {
    let mut b = Block::genesis_unmined_for(Network::Regtest);
    b.transactions = vec![tx];
    b
}

#[test]
fn text_is_shown_as_the_hex_of_its_utf8_bytes() {
    assert_eq!(text_hex("hi"), "6869");
    assert_eq!(text_hex(""), "");
    assert_eq!(text_hex("é"), "c3a9");
}

#[test]
fn a_transaction_has_hex_and_no_raw_text_by_default() {
    let t = sample_tx();
    let v = tx_json(&t, false);
    assert_eq!(v["txid"], t.txid);
    assert_eq!(v["public_key"], "010203ab");
    assert_eq!(v["signature"], "090807");
    assert_eq!(v["next_auth_hash"], "ff00");
    assert_eq!(v["note_hex"], text_hex("hello XEPAY"));
    assert_eq!(v["output_script_hex"], text_hex("OP_RETURN note"));
    assert!(v.get("note").is_none(), "raw note text must not be shown");
    assert!(
        v.get("output_script").is_none(),
        "raw script text must not be shown"
    );
    // `hex` is the serialization of the transaction and `size` is its length.
    let raw = hex::decode(v["hex"].as_str().unwrap()).unwrap();
    assert_eq!(v["size"].as_u64().unwrap() as usize, raw.len());
    let back: Transaction = bincode::deserialize(&raw).unwrap();
    assert_eq!(back.txid, t.txid);
    assert_eq!(back.note, t.note);
    assert_eq!(back.signature, t.signature);
    assert_eq!(v["amount_ald"], "150000000");
    assert_eq!(v["fee_ald"], "1000");
}

#[test]
fn verbosity_three_adds_the_readable_text() {
    let v = tx_json(&sample_tx(), true);
    assert_eq!(v["note"], "hello XEPAY");
    assert_eq!(v["output_script"], "OP_RETURN note");
    assert_eq!(v["note_hex"], text_hex("hello XEPAY"));
}

#[test]
fn block_levels_differ_in_detail() {
    let t = sample_tx();
    let b = block_with(t.clone());
    let one = block_json(&b, b.index, None, 1);
    assert_eq!(one["transactions"][0], t.txid);
    let two = block_json(&b, b.index, None, 2);
    assert!(two["transactions"][0]["hex"].is_string());
    assert!(two.get("genesis_output_script").is_none());
    assert!(two["transactions"][0].get("note").is_none());
    let three = block_json(&b, b.index, None, 3);
    assert_eq!(three["transactions"][0]["note"], "hello XEPAY");
    assert_eq!(three["genesis_output_script"], b.genesis_output_script);
    assert_eq!(
        two["genesis_output_script_hex"],
        text_hex(&b.genesis_output_script)
    );
}

#[test]
fn block_header_fields_and_confirmations() {
    let b = block_with(sample_tx());
    let v = block_json(&b, b.index + 4, Some("abcd"), 2);
    assert_eq!(v["hash"], b.hash);
    assert_eq!(v["confirmations"], 5);
    assert_eq!(v["height"], b.index);
    assert_eq!(v["nextblockhash"], "abcd");
    assert_eq!(v["version_hex"], format!("{:08x}", b.nversion));
    assert_eq!(v["bits_hex"], format!("{:08x}", b.nbits));
    assert_eq!(v["state_root"], b.state_root);
    assert_eq!(v["transaction_root"], b.transaction_root);
    assert_eq!(v["receipt_root"], b.receipt_root);
    assert_eq!(v["uncles_hash"], b.uncles_hash);
    let size = bincode::serialize(&b).unwrap().len();
    assert_eq!(v["size"].as_u64().unwrap() as usize, size);
    // The tip has one confirmation, and a tip below the block cannot underflow.
    assert_eq!(block_json(&b, b.index, None, 2)["confirmations"], 1);
    assert!(block_json(&b, 0, None, 2)["nextblockhash"].is_null());
}

#[test]
fn verbosity_zero_is_the_whole_block_as_hex() {
    let b = block_with(sample_tx());
    let h = block_hex(&b).unwrap();
    let back = Block::from_bincode(&hex::decode(&h).unwrap()).unwrap();
    assert_eq!(back.hash, b.hash);
    assert_eq!(back.transactions.len(), 1);
    assert_eq!(back.transactions[0].txid, b.transactions[0].txid);
}
