// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! `addnode`: the list of manually added nodes (same rules as Bitcoin Core).

use std::time::Duration;
use xepay::config::Config;
use xepay::p2p::addnode::{self, normalize_node};
use xepay::p2p::peer::ConnectionType;
use xepay::p2p::peer_manager::PeerManager;

const PORT: u16 = 7555;

#[test]
fn nodes_are_normalized_to_host_and_port() {
    assert_eq!(
        normalize_node("203.0.113.10", PORT).unwrap(),
        "203.0.113.10:7555"
    );
    assert_eq!(
        normalize_node("203.0.113.10:9000", PORT).unwrap(),
        "203.0.113.10:9000"
    );
    assert_eq!(
        normalize_node("  Seed.Example.COM ", PORT).unwrap(),
        "seed.example.com:7555"
    );
    assert_eq!(
        normalize_node("seed.example.com:81", PORT).unwrap(),
        "seed.example.com:81"
    );
    assert_eq!(normalize_node("[::1]:9000", PORT).unwrap(), "[::1]:9000");
    assert_eq!(normalize_node("::1", PORT).unwrap(), "[::1]:7555");
    assert_eq!(
        normalize_node("[2001:db8::1]", PORT).unwrap(),
        "[2001:db8::1]:7555"
    );
}

#[test]
fn bad_nodes_are_refused() {
    for bad in [
        "",
        "   ",
        "a b",
        "host:0",
        "host:99999",
        "host:abc",
        "-host",
        ".host",
        "ho/st",
        "[::zz]",
        "http://x",
    ] {
        assert!(
            normalize_node(bad, PORT).is_err(),
            "{:?} must be refused",
            bad
        );
    }
}

#[test]
fn add_and_remove_follow_bitcoin_core() {
    let list = addnode::new_list();
    addnode::add(&list, "203.0.113.10", PORT).expect("first add");
    // Adding the same node again (also written differently) is an error.
    assert_eq!(
        addnode::add(&list, "203.0.113.10:7555", PORT).unwrap_err(),
        "Error: Node already added"
    );
    addnode::add(&list, "Seed.Example.com", PORT).expect("second node");
    assert_eq!(
        addnode::add(&list, "seed.example.com:7555", PORT).unwrap_err(),
        "Error: Node already added"
    );
    assert_eq!(
        addnode::snapshot(&list),
        vec!["203.0.113.10:7555", "seed.example.com:7555"]
    );

    // Removing a node that is not on the list is an error, removing a listed one works.
    assert_eq!(
        addnode::remove(&list, "198.51.100.1", PORT).unwrap_err(),
        "Error: Node could not be removed. It has not been added previously."
    );
    addnode::remove(&list, "203.0.113.10", PORT).expect("remove");
    assert_eq!(addnode::snapshot(&list), vec!["seed.example.com:7555"]);
    assert!(addnode::remove(&list, "203.0.113.10", PORT).is_err());
}

#[test]
fn the_config_file_can_list_addnode_lines() {
    let cfg = Config::parse("network=main\naddnode=203.0.113.10:7555\naddnode=seed.example.com\nbootstrap=198.51.100.1:7555\n");
    assert_eq!(cfg.addnode, vec!["203.0.113.10:7555", "seed.example.com"]);
    assert_eq!(cfg.bootstrap, vec!["198.51.100.1:7555"]);
}

#[test]
fn a_manual_connection_does_not_use_an_automatic_outbound_slot() {
    let mut pm = PeerManager::new(
        1, // one full relay slot
        1, // one block relay slot
        10,
        Duration::from_secs(30),
        Duration::from_secs(120),
        Duration::from_secs(30),
        Duration::from_secs(20),
    );
    assert!(pm.can_add_outbound_full_relay());
    let id = pm
        .add_peer(
            "203.0.113.10:7555".parse().unwrap(),
            ConnectionType::Manual,
            0,
        )
        .expect("manual peer");
    assert!(
        pm.get(id).unwrap().outbound,
        "a manual connection is an outbound one"
    );
    assert!(pm.can_add_outbound_full_relay(), "the slot is still free");
    assert!(pm.can_add_outbound_block_relay());
    pm.add_peer(
        "203.0.113.11:7555".parse().unwrap(),
        ConnectionType::OutboundFullRelay,
        0,
    )
    .expect("normal peer");
    assert!(
        !pm.can_add_outbound_full_relay(),
        "a normal peer does use the slot"
    );
}
