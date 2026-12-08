// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! The list of manually added nodes (`addnode`).
//!
//! It works like the Bitcoin Core `addnode` RPC:
//!
//! * `add`    puts the node on the list. The node keeps trying to stay connected to
//!   every listed node (it reconnects after a disconnect).
//! * `remove` takes the node off the list. An existing connection is NOT closed
//!   (use `disconnectnode` for that).
//! * `onetry` tries ONE connection now and does not put the node on the list.
//!
//! A node is `host`, `host:port`, `a.b.c.d`, `a.b.c.d:port`, `[v6]` or `[v6]:port`;
//! without a port the default P2P port of the network is used. The list is kept
//! in memory only (like Bitcoin Core, the `addnode=` lines of the configuration
//! file put the nodes back after a restart). Manually added connections do not
//! use up one of the automatic outbound slots.

use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};

/// Shared list of added nodes, in the normalized `host:port` form.
pub type AddedNodeList = Arc<Mutex<Vec<String>>>;

/// New empty list.
pub fn new_list() -> AddedNodeList {
    Arc::new(Mutex::new(Vec::new()))
}

/// Bring a node string into the `host:port` form (IPv6 in brackets). Returns an
/// error text for anything that cannot be a host name or an IP address.
pub fn normalize_node(input: &str, default_port: u16) -> Result<String, String> {
    let s = input.trim();
    if s.is_empty() {
        return Err("Error: node address is empty".to_string());
    }
    // Complete socket address (v4:port or [v6]:port).
    if let Ok(sa) = s.parse::<SocketAddr>() {
        return Ok(sa.to_string());
    }
    // Bare IP address (v4, or v6 without brackets).
    if let Ok(ip) = s.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, default_port).to_string());
    }
    // "[v6]" in brackets without a port.
    if s.starts_with('[') && s.ends_with(']') {
        if let Ok(ip) = s[1..s.len() - 1].parse::<std::net::Ipv6Addr>() {
            return Ok(SocketAddr::new(IpAddr::V6(ip), default_port).to_string());
        }
        return Err(format!("Error: invalid node address: {}", input));
    }
    // host or host:port
    let (host, port) = match s.rsplit_once(':') {
        Some((h, p)) => {
            let port: u16 = p
                .parse()
                .map_err(|_| format!("Error: invalid port in node address: {}", input))?;
            if port == 0 {
                return Err(format!("Error: invalid port in node address: {}", input));
            }
            (h, port)
        }
        None => (s, default_port),
    };
    let valid_host = !host.is_empty()
        && host.len() <= 253
        && !host.starts_with('.')
        && !host.starts_with('-')
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_');
    if !valid_host {
        return Err(format!("Error: invalid node address: {}", input));
    }
    Ok(format!("{}:{}", host.to_ascii_lowercase(), port))
}

/// `addnode add`: error when the node is already on the list.
pub fn add(list: &AddedNodeList, node: &str, default_port: u16) -> Result<String, String> {
    let n = normalize_node(node, default_port)?;
    let mut guard = list
        .lock()
        .map_err(|_| "Error: node list is locked".to_string())?;
    if guard.iter().any(|x| x.eq_ignore_ascii_case(&n)) {
        return Err("Error: Node already added".to_string());
    }
    guard.push(n.clone());
    Ok(n)
}

/// `addnode remove`: error when the node was never added.
pub fn remove(list: &AddedNodeList, node: &str, default_port: u16) -> Result<String, String> {
    let n = normalize_node(node, default_port)?;
    let mut guard = list
        .lock()
        .map_err(|_| "Error: node list is locked".to_string())?;
    match guard.iter().position(|x| x.eq_ignore_ascii_case(&n)) {
        Some(i) => {
            guard.remove(i);
            Ok(n)
        }
        None => {
            Err("Error: Node could not be removed. It has not been added previously.".to_string())
        }
    }
}

/// Copy of the list (the lock is never held across a network call).
pub fn snapshot(list: &AddedNodeList) -> Vec<String> {
    list.lock().map(|g| g.clone()).unwrap_or_default()
}

/// Resolve a normalized node string to socket addresses (blocking; used by the
/// RPC side, the network loop uses the asynchronous lookup).
pub fn resolve_blocking(node: &str) -> Vec<SocketAddr> {
    use std::net::ToSocketAddrs;
    node.to_socket_addrs()
        .map(|i| i.collect())
        .unwrap_or_default()
}
