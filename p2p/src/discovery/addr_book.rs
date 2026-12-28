// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Address book for the XEPAY peer-to-peer network.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

/// May this address, learned from another peer, enter the address book?
///
/// Addresses that can never be a public node are refused: the unspecified
/// address, loopback, multicast, broadcast and link-local ranges. Private
/// ranges (RFC 1918, IPv6 unique-local) are refused too unless `allow_private`
/// is set (test networks run on a LAN). Without this a peer could fill the
/// book with `127.0.0.1` / LAN addresses and make the node dial into its own
/// machine or network. Addresses given by the operator (`addnode`,
/// `connect`) do not pass through here.
pub fn is_acceptable_peer_addr(addr: &SocketAddr, allow_private: bool) -> bool {
    use std::net::IpAddr;
    if addr.port() == 0 {
        return false;
    }
    match addr.ip() {
        IpAddr::V4(ip) => {
            if ip.is_unspecified()
                || ip.is_loopback()
                || ip.is_multicast()
                || ip.is_broadcast()
                || ip.is_link_local()
            {
                return false;
            }
            allow_private || !ip.is_private()
        }
        IpAddr::V6(ip) => {
            // `::ffff:127.0.0.1` is the IPv4 address 127.0.0.1 in another notation, and a dual-stack
            // socket dials it as such. It gets the rules of the IPv4 address it stands for.
            if let Some(v4) = ip.to_ipv4_mapped() {
                return is_acceptable_peer_addr(
                    &SocketAddr::new(IpAddr::V4(v4), addr.port()),
                    allow_private,
                );
            }
            let first = ip.segments()[0];
            if ip.is_unspecified()
                || ip.is_loopback()
                || ip.is_multicast()
                || (first & 0xffc0) == 0xfe80
            {
                return false;
            }
            allow_private || (first & 0xfe00) != 0xfc00
        }
    }
}

/// A single address book entry.
#[derive(Debug, Clone)]
pub struct AddrEntry {
    pub addr: SocketAddr,
    pub last_seen: Instant,
    pub last_try: Option<Instant>,
    pub attempts: u32,
    pub failures: u32,
}

/// The address book.
#[derive(Debug, Default)]
pub struct AddrBook {
    entries: HashMap<SocketAddr, AddrEntry>,
    max_entries: usize,
}

impl AddrBook {
    pub fn new(max_entries: usize) -> Self {
        AddrBook {
            entries: HashMap::new(),
            max_entries,
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Add an address. Return `true` if the address is new.
    pub fn add(&mut self, addr: SocketAddr) -> bool {
        if self.entries.contains_key(&addr) {
            if let Some(entry) = self.entries.get_mut(&addr) {
                entry.last_seen = Instant::now();
            }
            return false;
        }

        if self.entries.len() >= self.max_entries {
            self.evict_oldest();
        }

        self.entries.insert(
            addr,
            AddrEntry {
                addr,
                last_seen: Instant::now(),
                last_try: None,
                attempts: 0,
                failures: 0,
            },
        );
        true
    }

    /// Add multiple addresses. Return the number of new addresses.
    pub fn add_many(&mut self, addrs: &[SocketAddr]) -> usize {
        let mut added = 0;
        for addr in addrs {
            if self.add(*addr) {
                added += 1;
            }
        }
        added
    }

    /// Mark an address as attempted.
    pub fn mark_tried(&mut self, addr: &SocketAddr) {
        if let Some(entry) = self.entries.get_mut(addr) {
            entry.last_try = Some(Instant::now());
            entry.attempts = entry.attempts.saturating_add(1);
        }
    }

    /// Mark an address as failed. Return `true` if the address should be removed.
    pub fn mark_failed(&mut self, addr: &SocketAddr) -> bool {
        if let Some(entry) = self.entries.get_mut(addr) {
            entry.failures = entry.failures.saturating_add(1);
            if entry.failures >= 3 {
                return true;
            }
        }
        false
    }

    /// Reset the last_try time so the address can be tried again immediately.
    pub fn reset_try(&mut self, addr: SocketAddr) {
        if let Some(entry) = self.entries.get_mut(&addr) {
            entry.last_try = None;
            entry.failures = 0;
        }
    }

    /// Reset the failure counter and last_try time for every address in
    /// the book.
    ///
    /// This is used as a last resort when the node has no connected peers
    /// and no candidate addresses: instead of staying isolated forever,
    /// every address becomes eligible for a connection attempt again.
    /// The `attempts` counter is left untouched so that long-lived
    /// statistics are preserved.
    pub fn reset_all_failures(&mut self) {
        for entry in self.entries.values_mut() {
            entry.failures = 0;
            entry.last_try = None;
        }
    }

    /// Return candidate addresses that have not been attempted recently.
    pub fn candidates(&self, min_interval: Duration, limit: usize) -> Vec<SocketAddr> {
        let now = Instant::now();
        let mut out: Vec<SocketAddr> = self
            .entries
            .values()
            .filter(|e| {
                if e.failures >= 3 {
                    return false;
                }
                match e.last_try {
                    None => true,
                    Some(t) => now.duration_since(t) > min_interval,
                }
            })
            .map(|e| e.addr)
            .collect();

        out.sort_by_key(|addr| {
            self.entries
                .get(addr)
                .and_then(|e| e.last_try)
                .map(|t| now.duration_since(t))
                .unwrap_or(Duration::MAX)
        });

        out.truncate(limit);
        out
    }

    /// Remove entries that have not been seen for longer than `max_age`.
    pub fn prune(&mut self, max_age: Duration) {
        let now = Instant::now();
        self.entries
            .retain(|_, e| now.duration_since(e.last_seen) <= max_age);
    }

    /// Make room: the oldest entry goes, but an address we reached before (tried, no failure
    /// since) goes last. Otherwise a peer that sends a thousand new addresses would replace the
    /// whole book, good addresses included, and the node would only know the addresses of that
    /// peer the next time it needs an outbound connection.
    fn evict_oldest(&mut self) {
        if let Some(oldest) = self
            .entries
            .iter()
            .min_by_key(|(_, e)| (e.attempts > 0 && e.failures == 0, e.last_seen))
            .map(|(addr, _)| *addr)
        {
            self.entries.remove(&oldest);
        }
    }

    pub fn all_addrs(&self) -> Vec<SocketAddr> {
        self.entries.keys().copied().collect()
    }
}
