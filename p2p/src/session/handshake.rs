// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Version and Verack handshaking for the XEPAY peer-to-peer network.

use std::net::SocketAddr;

use crate::blockchain::Blockchain;
use crate::p2p::message::{Message, NetAddr, VersionMessage, PROTOCOL_VERSION, USER_AGENT};
use crate::p2p::peer::{Peer, PeerState};

/// Marker that follows the version in the user agent: `[net=<16 hex>,rules=<16 hex>]`.
///
/// `net` is the start of the consensus (genesis) fingerprint; `rules` is the start of the
/// fingerprint of the rules in force at the height the sender announces. The text lives in the
/// user agent on purpose: a node of an older release reads the user agent as free text, while
/// it refuses a version message with extra bytes, so no new field could be added without
/// cutting the new nodes off from the old ones. A peer without the marker (an older release) is
/// accepted: nothing can be compared.
const TAG_OPEN: &str = "[net=";
const TAG_RULES: &str = ",rules=";
const TAG_HEX_LEN: usize = 16;

fn short(fingerprint: &str) -> String {
    fingerprint.chars().take(TAG_HEX_LEN).collect()
}

/// The user agent this node announces when its tip is at `height`.
pub fn announced_user_agent(height: u64) -> String {
    let network = crate::consensus::spec::current_network();
    format!(
        "{}{}{}{}{}]",
        USER_AGENT,
        TAG_OPEN,
        short(&crate::consensus::consensus_fingerprint_for(network)),
        TAG_RULES,
        short(&crate::consensus::rules_in_force_fingerprint_for(
            network, height
        ))
    )
}

/// `(net, rules)` of the marker at the end of `user_agent`, or `None` when there is no
/// well-formed marker (an older release, or text we cannot use).
pub fn parse_consensus_tag(user_agent: &str) -> Option<(&str, &str)> {
    let start = user_agent.rfind(TAG_OPEN)?;
    let body = user_agent[start + TAG_OPEN.len()..].strip_suffix(']')?;
    let (net, rules) = body.split_once(TAG_RULES)?;
    let well_formed = |s: &str| {
        s.len() == TAG_HEX_LEN && s.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
    };
    if well_formed(net) && well_formed(rules) {
        Some((net, rules))
    } else {
        None
    }
}

/// Compare the marker of a peer with this node. A peer on another network (other genesis
/// parameters under the same magic) or on other rules at its own height (it did not install the
/// release that is active there, or runs a modified build) would only desynchronize from us at
/// the first block that is judged differently. It is refused here instead.
fn check_consensus_tag(user_agent: &str, start_height: u64) -> Result<(), String> {
    let (net, rules) = match parse_consensus_tag(user_agent) {
        Some(t) => t,
        None => return Ok(()),
    };
    let network = crate::consensus::spec::current_network();
    if net != short(&crate::consensus::consensus_fingerprint_for(network)) {
        return Err("peer runs another network (consensus fingerprint differs)".into());
    }
    let ours = short(&crate::consensus::rules_in_force_fingerprint_for(
        network,
        start_height,
    ));
    if rules != ours {
        return Err(format!(
            "peer follows other consensus rules at height {} (install the current release)",
            start_height
        ));
    }
    Ok(())
}

pub fn build_version(chain: &Blockchain, peer: &Peer, local_addr: SocketAddr) -> Message {
    build_version_with_relay(chain, peer, local_addr, true)
}

pub fn build_version_with_relay(
    chain: &Blockchain,
    peer: &Peer,
    local_addr: SocketAddr,
    relay: bool,
) -> Message {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    Message::Version(VersionMessage {
        protocol_version: PROTOCOL_VERSION,
        // NODE_ENCRYPTED when this node can upgrade the connection (p2p/src/session/upgrade.rs)
        services: crate::p2p::upgrade::local_services(),
        timestamp: now,
        addr_recv: NetAddr::from_socket(peer.addr),
        addr_from: NetAddr::from_socket(local_addr),
        nonce: peer.local_nonce,
        user_agent: announced_user_agent(chain.height()),
        start_height: chain.height(),
        relay,
    })
}

pub fn handle_version(peer: &mut Peer, msg: &VersionMessage) -> Result<(), String> {
    if peer.state != PeerState::Handshaking {
        return Err("version received in the wrong state".into());
    }

    // One version message per connection: a second one would change what the peer told us
    // (nonce, user agent, height) and make us answer with another verack.
    if peer.protocol_version != 0 {
        return Err("duplicate version message".into());
    }

    if msg.protocol_version < PROTOCOL_VERSION {
        return Err(format!(
            "peer protocol version {} is below the minimum {}",
            msg.protocol_version, PROTOCOL_VERSION
        ));
    }

    if msg.nonce == peer.local_nonce {
        return Err("self-connection detected".into());
    }

    check_consensus_tag(&msg.user_agent, msg.start_height)?;

    peer.protocol_version = msg.protocol_version;
    peer.user_agent = msg.user_agent.clone();
    peer.start_height = msg.start_height;
    peer.remote_nonce = msg.nonce;

    Ok(())
}

pub fn handle_verack(peer: &mut Peer) -> Result<bool, String> {
    if peer.state != PeerState::Handshaking {
        return Err("verack received in the wrong state".into());
    }
    if peer.protocol_version == 0 {
        return Err("verack received before version".into());
    }
    peer.state = PeerState::Connected;
    Ok(true)
}

pub fn validate_magic(_peer: &Peer) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::p2p::peer::Peer;

    fn dummy_peer() -> Peer {
        let addr: SocketAddr = "127.0.0.1:8333".parse().unwrap();
        // The `mapped_as` parameter is set to 0 for tests.
        Peer::new(1, addr, crate::p2p::peer::ConnectionType::Inbound, 0)
    }

    #[test]
    fn valid_version() {
        let mut peer = dummy_peer();
        let msg = VersionMessage {
            protocol_version: PROTOCOL_VERSION,
            services: 0,
            timestamp: 0,
            addr_recv: NetAddr::from_socket(peer.addr),
            addr_from: NetAddr::from_socket(peer.addr),
            nonce: peer.local_nonce.wrapping_add(1),
            user_agent: "/test/".into(),
            start_height: 0,
            relay: true,
        };
        assert!(handle_version(&mut peer, &msg).is_ok());
        assert_eq!(peer.protocol_version, PROTOCOL_VERSION);
    }

    #[test]
    fn self_connection_is_rejected() {
        let mut peer = dummy_peer();
        let nonce = peer.local_nonce;
        let msg = VersionMessage {
            protocol_version: PROTOCOL_VERSION,
            services: 0,
            timestamp: 0,
            addr_recv: NetAddr::from_socket(peer.addr),
            addr_from: NetAddr::from_socket(peer.addr),
            nonce,
            user_agent: "/test/".into(),
            start_height: 0,
            relay: true,
        };
        assert!(handle_version(&mut peer, &msg).is_err());
    }

    #[test]
    fn verack_after_version() {
        let mut peer = dummy_peer();
        let msg = VersionMessage {
            protocol_version: PROTOCOL_VERSION,
            services: 0,
            timestamp: 0,
            addr_recv: NetAddr::from_socket(peer.addr),
            addr_from: NetAddr::from_socket(peer.addr),
            nonce: peer.local_nonce.wrapping_add(1),
            user_agent: "/test/".into(),
            start_height: 0,
            relay: true,
        };
        handle_version(&mut peer, &msg).unwrap();
        assert!(handle_verack(&mut peer).unwrap());
        assert_eq!(peer.state, PeerState::Connected);
    }

    #[test]
    fn a_second_version_message_is_rejected() {
        let mut peer = dummy_peer();
        let msg = VersionMessage {
            protocol_version: PROTOCOL_VERSION,
            services: 0,
            timestamp: 0,
            addr_recv: NetAddr::from_socket(peer.addr),
            addr_from: NetAddr::from_socket(peer.addr),
            nonce: peer.local_nonce.wrapping_add(1),
            user_agent: "/test/".into(),
            start_height: 0,
            relay: true,
        };
        handle_version(&mut peer, &msg).unwrap();
        let mut again = msg.clone();
        again.user_agent = "/changed/".into();
        assert!(handle_version(&mut peer, &again).is_err());
        assert_eq!(peer.user_agent, "/test/");
    }

    fn version_with_agent(peer: &Peer, user_agent: String, start_height: u64) -> VersionMessage {
        VersionMessage {
            protocol_version: PROTOCOL_VERSION,
            services: 0,
            timestamp: 0,
            addr_recv: NetAddr::from_socket(peer.addr),
            addr_from: NetAddr::from_socket(peer.addr),
            nonce: peer.local_nonce.wrapping_add(1),
            user_agent,
            start_height,
            relay: true,
        }
    }

    #[test]
    fn the_announced_user_agent_carries_a_marker_that_parses_back() {
        let ua = announced_user_agent(123);
        assert!(ua.starts_with(USER_AGENT));
        let (net, rules) = parse_consensus_tag(&ua).expect("marker");
        assert_eq!(net.len(), TAG_HEX_LEN);
        assert_eq!(rules.len(), TAG_HEX_LEN);
        assert!(ua.len() < crate::p2p::message::MAX_WIRE_STRING_LEN);
    }

    #[test]
    fn a_peer_with_the_same_marker_is_accepted() {
        let mut peer = dummy_peer();
        let msg = version_with_agent(&peer, announced_user_agent(77), 77);
        assert!(handle_version(&mut peer, &msg).is_ok());
    }

    #[test]
    fn a_peer_without_a_marker_is_accepted() {
        // An older release does not send one.
        let mut peer = dummy_peer();
        let msg = version_with_agent(&peer, "/xepay:0.3.0/".into(), 77);
        assert!(handle_version(&mut peer, &msg).is_ok());
    }

    #[test]
    fn a_malformed_marker_counts_as_no_marker() {
        for bad in [
            "/x/[net=zz,rules=yy]",
            "/x/[net=0123456789abcdef,rules=0123456789abcdeg]",
            "/x/[net=0123456789abcdef,rules=0123456789abcdef",
            "/x/[net=0123456789abcdef]",
            "[net=",
        ] {
            assert!(parse_consensus_tag(bad).is_none(), "{}", bad);
            let mut peer = dummy_peer();
            let msg = version_with_agent(&peer, bad.to_string(), 0);
            assert!(handle_version(&mut peer, &msg).is_ok(), "{}", bad);
        }
    }

    #[test]
    fn a_peer_on_another_network_is_refused() {
        let mut peer = dummy_peer();
        let ua = format!("/x/[net={},rules={}]", "0".repeat(16), "0".repeat(16));
        let msg = version_with_agent(&peer, ua, 5);
        let err = handle_version(&mut peer, &msg).unwrap_err();
        assert!(err.contains("another network"), "{}", err);
        assert_eq!(
            peer.protocol_version, 0,
            "a refused peer must not be recorded"
        );
    }

    #[test]
    fn a_peer_on_other_rules_is_refused() {
        let mut peer = dummy_peer();
        let (net, _) = {
            let ua = announced_user_agent(5);
            let (n, r) = parse_consensus_tag(&ua).unwrap();
            (n.to_string(), r.to_string())
        };
        let ua = format!("/x/[net={},rules={}]", net, "f".repeat(16));
        let msg = version_with_agent(&peer, ua, 5);
        let err = handle_version(&mut peer, &msg).unwrap_err();
        assert!(err.contains("other consensus rules"), "{}", err);
    }

    #[test]
    fn rules_that_have_not_activated_yet_do_not_change_the_marker() {
        // Up to the first activation height the rules in force are the base rules, whatever
        // the schedule holds for later (an activation height is never 0).
        let before_first = crate::consensus::rules::rule_schedule()
            .first()
            .map(|era| era.activation_height - 1)
            .unwrap_or(u64::MAX);
        assert_eq!(
            crate::consensus::rules_in_force_fingerprint(0),
            crate::consensus::rules_in_force_fingerprint(before_first)
        );
    }

    #[test]
    fn verack_without_version_is_rejected() {
        let mut peer = dummy_peer();
        assert!(handle_verack(&mut peer).is_err());
    }
}
