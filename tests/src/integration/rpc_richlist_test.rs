// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! The rich list (`rpc/src/richlist.rs`, `docs/RICH_LIST.md`): the order, the sources of the
//! coins, and the check that the chain explains every coin.

use std::collections::BTreeMap;
use xepay::block::Block;
use xepay::consensus::spec::Network;
use xepay::rpc::richlist;
use xepay::storage::Account;
use xepay::transaction::Transaction;

fn acc(balance: u64) -> Account {
    Account {
        nonce: 0,
        balance,
        immature_rewards: BTreeMap::new(),
        code: Vec::new(),
        storage: BTreeMap::new(),
        auth_hash: Vec::new(),
    }
}

fn block(height: u64, miner: &str, subsidy: u64, reward: u64, txs: Vec<Transaction>) -> Block {
    let mut b = Block::genesis_unmined_for(Network::Regtest);
    b.index = height;
    b.mined_for = miner.to_string();
    b.subsidy = subsidy;
    b.reward = reward;
    b.transactions = txs;
    b.uncles = Vec::new();
    b
}

/// genesis pays 1500 to GENESIS; block 1: alice mines 1000; block 2: bob mines 3200 with one
/// uncle of carol (3200 / 32 = 100) and a fee of 10 (reward 3200 - 100 + 10), and alice pays bob
/// 300 + 10; block 3: alice mines 1000 and bob pays dave 500.
fn chain() -> (Vec<Block>, BTreeMap<String, Account>) {
    let genesis = block(0, "GENESIS", 1500, 1500, vec![]);
    let b1 = block(1, "alice", 1000, 1000, vec![]);
    let mut b2 = block(
        2,
        "bob",
        3200,
        3110,
        vec![Transaction::new("alice", "bob", 300, 10, 0)],
    );
    b2.uncles = vec![block(1, "carol", 3200, 3200, vec![])];
    let b3 = block(
        3,
        "alice",
        1000,
        1000,
        vec![Transaction::new("bob", "dave", 500, 0, 0)],
    );
    let mut accounts = BTreeMap::new();
    accounts.insert("GENESIS".to_string(), acc(1500));
    accounts.insert("alice".to_string(), acc(1000 - 310 + 1000));
    accounts.insert("bob".to_string(), acc(3110 + 300 - 500));
    accounts.insert("carol".to_string(), acc(100));
    accounts.insert("dave".to_string(), acc(500));
    accounts.insert("empty".to_string(), acc(0));
    (vec![genesis, b1, b2, b3], accounts)
}

fn rows(v: &serde_json::Value) -> &Vec<serde_json::Value> {
    v["rows"].as_array().expect("rows")
}

#[test]
fn the_list_is_ordered_and_every_coin_is_explained() {
    let (blocks, accounts) = chain();
    let v = richlist::answer(&accounts, &blocks, 6_000, 100);
    let r = rows(&v);
    let order: Vec<&str> = r.iter().map(|x| x["address"].as_str().unwrap()).collect();
    // bob 2910, alice 1690, GENESIS 1500, dave 500, carol 100; "empty" is not listed
    assert_eq!(order, vec!["bob", "alice", "GENESIS", "dave", "carol"]);
    assert_eq!(v["holders"], 5);
    for row in r {
        assert_eq!(row["unexplained_aldian"], "0", "{}", row["address"]);
        assert_eq!(row["consistent"], true, "{}", row["address"]);
    }
}

#[test]
fn the_sources_are_added_up_from_the_blocks() {
    let (blocks, accounts) = chain();
    let v = richlist::answer(&accounts, &blocks, 6_000, 100);
    let r = rows(&v);
    let bob = &r[0]["source"];
    assert_eq!(bob["mined_aldian"], "3110");
    assert_eq!(bob["received_aldian"], "300");
    assert_eq!(bob["sent_aldian"], "500");
    assert_eq!(bob["blocks_mined"], 1);
    let alice = &r[1]["source"];
    assert_eq!(alice["mined_aldian"], "2000");
    assert_eq!(alice["sent_aldian"], "310"); // amount and fee
    assert_eq!(alice["blocks_mined"], 2);
    assert_eq!(r[2]["source"]["genesis_aldian"], "1500");
    let carol = &r[4]["source"];
    assert_eq!(carol["uncle_aldian"], "100");
    assert_eq!(carol["uncles_mined"], 1);
    assert_eq!(carol["mined_aldian"], "0");
}

#[test]
fn the_profile_tells_mined_from_received() {
    let (blocks, accounts) = chain();
    let v = richlist::answer(&accounts, &blocks, 6_000, 100);
    let r = rows(&v);
    assert_eq!(r[0]["profile"], "miner"); // bob: 3110 of 3410 came in by mining (91 %)
    assert_eq!(r[1]["profile"], "miner");
    assert_eq!(r[2]["profile"], "genesis");
    assert_eq!(r[3]["profile"], "receiver"); // dave only received
    assert_eq!(r[4]["profile"], "miner"); // carol: uncle reward
    assert_eq!(r[3]["first_height"], 3);
}

#[test]
fn a_balance_the_chain_does_not_explain_is_shown() {
    let (blocks, mut accounts) = chain();
    accounts.insert("dave".to_string(), acc(501)); // one aldian too many
    let v = richlist::answer(&accounts, &blocks, 6_000, 100);
    let dave = rows(&v)
        .iter()
        .find(|x| x["address"] == "dave")
        .expect("dave is listed");
    assert_eq!(dave["unexplained_aldian"], "1");
    assert_eq!(dave["consistent"], false);
}

#[test]
fn the_limit_cuts_the_list_but_not_the_holder_count() {
    let (blocks, accounts) = chain();
    let v = richlist::answer(&accounts, &blocks, 6_000, 2);
    assert_eq!(rows(&v).len(), 2);
    assert_eq!(v["listed"], 2);
    assert_eq!(v["holders"], 5);
    // bob 2910 + alice 1690 of a supply of 6000 = 76.66 %
    assert_eq!(v["listed_share_of_supply_percent"], "76.66");
}

#[test]
fn immature_rewards_are_part_of_the_total() {
    let (blocks, mut accounts) = chain();
    let mut a = acc(690);
    a.immature_rewards.insert(3, 1000);
    accounts.insert("alice".to_string(), a);
    let v = richlist::answer(&accounts, &blocks, 6_000, 100);
    let alice = rows(&v)
        .iter()
        .find(|x| x["address"] == "alice")
        .expect("alice is listed");
    assert_eq!(alice["consistent"], true);
    assert_eq!(alice["total_aldian"], "1690");
}
