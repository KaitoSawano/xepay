// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Main network loop for the XEPAY peer-to-peer layer.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, RwLock};

use crate::block::Block;
use crate::blockchain::Blockchain;
use crate::node::log;
use crate::node::metrics::{metrics, Metrics};
use crate::p2p::addnode::{self, AddedNodeList};
use crate::p2p::addr_book::AddrBook;
use crate::p2p::anchors::{self, Anchor, MAX_BLOCK_RELAY_ONLY_ANCHORS};
use crate::p2p::banman::BanMan;
use crate::p2p::dns_seed;
use crate::p2p::framing::{read_message, write_message, HEADER_LEN, MAX_PAYLOAD_LEN};
use crate::p2p::handshake;
use crate::p2p::header_tree::Admit;
use crate::p2p::inv::InventoryManager;
use crate::p2p::message::{BlockLocator, InvType, Inventory, Message};
use crate::p2p::peer::{ConnectionType, PeerState};
use crate::p2p::peer_manager::{PeerEvent, PeerManager};
use crate::p2p::peer_score::{PeerScores, Verdict};
use crate::p2p::sync::{
    BlockOutcome, SyncState, MAX_BLOCKS_IN_TRANSIT_PER_PEER, MAX_HEADERS_RESULTS,
};
use crate::p2p::upgrade::{self, EncState};
use crate::txpool::Placement;
use crate::utils::{format_datetime, now_millis};
use crate::validation;

const ASMAP_JSON: &str = include_str!("asmap.json");

const MAX_WRITE_BUFFER: usize = 16 * 1024 * 1024;
/// How long a node without any peer waits before it asks the DNS seeds again.
const SEED_REQUERY_INTERVAL: Duration = Duration::from_secs(120);
const MAX_TX_PER_SECOND: u32 = 50;
/// Most transactions from ALL peers together that are checked per second. Each one takes the chain
/// write lock and scans the mempool (up to 20,000 entries) several times before its signature is
/// even looked at; the limit of 50 per connection allows 115 inbound peers 5,750 a second, which
/// would keep the single network loop and the lock busy. The chain can mine about 67 transactions a
/// second (1,000 per block, 15 s), so an honest node sees far fewer. A transaction over the budget
/// is dropped without a punishment; its sender announces it again.
const MAX_PEER_TX_PER_SECOND_TOTAL: u32 = 150;
/// Most mempool passes per second for all peers together. An `inv` or `getdata` message that
/// mentions a transaction reads the whole mempool (up to 20,000 entries) once; 100 messages a
/// second from each of 115 peers, with made-up transaction ids, would keep the single network loop
/// busy. Over the budget an `inv` is treated as "not in the mempool" (the transaction is asked for
/// and a duplicate is refused cheaply) and a `getdata` for a transaction is answered with `notfound`.
const MAX_MEMPOOL_SCANS_PER_SECOND: u32 = 200;
const MAX_INV_PER_SECOND: u32 = 100;
const MAX_HEADERS_PER_SECOND: u32 = 20;
/// Most blocks one peer may have sent to it per second in answer to `getdata`. One message may ask
/// for 1,000 blocks and 100 messages per second are allowed, so without this a peer that reads fast
/// could make the single network loop copy and encode 100,000 blocks a second. A node that is
/// catching up asks for a window of about a thousand blocks at a time and stays far below this.
const MAX_BLOCKS_SERVED_PER_SECOND: u32 = 4_000;
/// Most headers one peer may have sent to it per second in answer to `getheaders`. A full answer is
/// 2,000 headers of several KB each, copied and encoded in the single network loop; 20 requests per
/// second would be tens of MB per second of that work for one peer. Three full answers per second is far
/// more than a node that catches up asks for.
const MAX_HEADERS_SERVED_PER_SECOND: u32 = 6_000;
/// Most addresses taken from the `addr` messages of one connection, for its whole life. The address
/// book holds 1,024 entries; without a limit one peer could fill it with its own addresses in one
/// message (the rest of the connection's addresses are ignored, not punished).
const MAX_ADDRS_PER_CONNECTION: u32 = 1_000;
/// Longest wait for an outbound TCP connection to be established. The connection attempt runs in
/// the single network loop: without a limit an address that never answers (a filtered port, or
/// an address an attacker put into the address book with an `addr` message) stops the whole loop,
/// blocks and peers included, for the time the operating system waits (about two minutes on Linux).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// Most items accepted in one `inv`, `getdata` or `notfound` message. An
/// honest node announces one item per `inv` and asks for at most
/// `MAX_BLOCKS_IN_TRANSIT_PER_PEER` blocks plus a few transactions. The wire
/// decoder allows 50,000 items; handling that many cost one lookup, and for
/// `getdata` one cloned block, per item.
const MAX_ITEMS_PER_INV_MESSAGE: usize = 1_000;
/// Upper bound on the in-memory header chain (memory DoS guard).
const MAX_HEADER_CHAIN: usize = 400_000;
const RATE_LIMIT_WINDOW_SECS: u64 = 1;

/// Base timeout before considering a block download peer unresponsive.
/// FIX (sync stall): the base value is now 20 seconds instead of 2. With 2
/// seconds a node that was still receiving a large message (or whose peer was
/// busy mining/saving) was declared "stalling" over and over and never synced.
const BASE_BLOCK_STALLING_TIMEOUT: Duration = Duration::from_secs(20);

/// Maximum stalling timeout after repeated stalls (the timeout doubles on each one).
const MAX_BLOCK_STALLING_TIMEOUT: Duration = Duration::from_secs(120);

/// FIX (sync stall): size of one socket read. It used to be 4096 bytes per
/// pass of the main loop (about 80 KB/s), so a headers message of a few MB
/// took minutes to arrive and blocked every block behind it.
/// How long one pass of the main loop waits for data on ONE connection. The connections are
/// polled one after the other, so an idle connection costs this whole time: with 115 idle
/// inbound sockets (anybody can open them) a wait of 100 ms made one pass last about 11 s and
/// delayed every honest peer, block and transaction by that much. 2 ms keeps a pass short
/// (about 0.25 s for 123 connections) and the data of a busy peer is still read at once.
/// A peer that accepts no byte of its queued data for this long is disconnected.
const WRITE_STALL_TIMEOUT: Duration = Duration::from_secs(60);

const IDLE_READ_POLL: Duration = Duration::from_millis(2);

const READ_CHUNK: usize = 64 * 1024;

/// FIX (sync stall): upper bound of bytes read from one peer in one pass, so
/// a single busy peer cannot starve the other connections.
const MAX_READ_PER_PASS: usize = 4 * 1024 * 1024;

/// Upper bound for the bytes received but not yet parsed, summed over ALL
/// connections. One frame is at most `MAX_PAYLOAD_LEN` (32 MiB, and only for
/// `block`; every other command has a far smaller limit), so without a total a
/// full set of peers could each hold a large unfinished frame. When the total
/// is crossed, the connection with the most unparsed bytes is dropped.
const MAX_TOTAL_READ_BUFFER: usize = 512 * 1024 * 1024;

/// FIX (sync stall): minimum time between two automatic `getheaders`
/// requests to the same peer while the header chain is still empty. It used
/// to be re-sent on every 500 ms tick, so the peer answered the same
/// thousands of headers again and again (the repeated "received N headers"
/// lines) and those answers queued up in front of the block data.
const HEADERS_RETRY_INTERVAL: Duration = Duration::from_secs(15);

/// FIX (sync stall): soft limit for the size of one `headers` response. The
/// headers carry the miner public key and signature, so 2000 headers can be
/// larger than the 16 MB write buffer. The limit keeps every response small
/// enough; the requester simply asks again from the last header it got.
const MAX_HEADERS_RESPONSE_BYTES: usize = 6 * 1024 * 1024;

/// Validation error codes that indicate a state mismatch rather than
/// misbehavior. A block that fails one of these checks is dropped but
/// the peer that sent it is not disconnected. The codes are:
/// - E021: insufficient mature balance
/// - E022: invalid nonce
/// - E017: public key is not the account's active auth hash (key rotation
///   state, which differs between forks just like the nonce)
/// - E900: reorganization failed (for example, the side branch is not
///   consistent with the state that would be rolled back to)
/// - E901: the block follows a difficulty adjustment boundary and the part of
///   its branch that the difficulty depends on is not known here yet. That is
///   a gap on this node (the blocks may never have been sent or may have left
///   the side pool), not a rule broken by the sender.
const STATE_MISMATCH_CODES: &[&str] = &["E021", "E022", "E017", "E900", "E901"];

/// Return true when orphan-related debug logging is enabled. The
/// default is off, matching the reference node's behaviour where
/// orphan events are logged at the debug level and therefore do not
/// appear in the normal node output.
fn orphan_debug_enabled() -> bool {
    std::env::var("XEPAY_DEBUG_ORPHANS").is_ok()
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct PeerInfo {
    pub id: u64,
    pub addr: String,
    pub outbound: bool,
    pub conn_type: String,
    pub mapped_as: u32,
    pub state: String,
}

pub type PeerRegistry = Arc<Mutex<Vec<PeerInfo>>>;

/// Lock the peer registry. The registry is a plain list that is rewritten as a
/// whole, so a lock that was poisoned by a panic elsewhere is still safe to
/// use: take the data instead of panicking in every later caller.
pub fn lock_registry(registry: &PeerRegistry) -> std::sync::MutexGuard<'_, Vec<PeerInfo>> {
    registry.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Debug, Clone)]
pub enum NetworkCommand {
    BroadcastBlock(String),
    BroadcastTransaction(String),
    /// `addnode <node> onetry`: one connection attempt to the node string (`host:port`).
    ConnectOnce(String),
    /// `disconnectnode <address>`: close the connection to this `ip:port`.
    DisconnectAddress(String),
    /// `disconnectnode <nodeid>`: close the connection with this peer id.
    DisconnectId(u64),
    Shutdown,
}

#[derive(Debug, Clone)]
pub struct NetworkConfig {
    pub listen_addr: SocketAddr,
    pub bootstrap: Vec<SocketAddr>,
    pub max_outbound_full_relay: usize,
    pub max_outbound_block_relay: usize,
    pub max_inbound: usize,
    pub handshake_timeout: Duration,
    pub idle_timeout: Duration,
    pub ping_interval: Duration,
    pub ping_timeout: Duration,
    pub connect_interval: Duration,
    pub feeler_interval: Duration,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        NetworkConfig {
            listen_addr: "0.0.0.0:7555".parse().unwrap(),
            bootstrap: Vec::new(),
            max_outbound_full_relay: 8,
            max_outbound_block_relay: 2,
            max_inbound: 115,
            handshake_timeout: Duration::from_secs(30),
            idle_timeout: Duration::from_secs(120),
            ping_interval: Duration::from_secs(30),
            ping_timeout: Duration::from_secs(60),
            connect_interval: Duration::from_secs(2),
            feeler_interval: Duration::from_secs(120),
        }
    }
}

struct Connection {
    stream: TcpStream,
    addr: SocketAddr,
    read_buf: Vec<u8>,
    write_buf: Vec<u8>,
    tx_count: u32,
    inv_count: u32,
    headers_count: u32,
    /// Blocks sent in answer to `getdata` in the current second (see `MAX_BLOCKS_SERVED_PER_SECOND`).
    blocks_served: u32,
    blocks_served_since: Instant,
    /// Headers sent in answer to `getheaders` in the current second (see `MAX_HEADERS_SERVED_PER_SECOND`).
    headers_served: u32,
    headers_served_since: Instant,
    /// Addresses taken from `addr` messages of this connection (see `MAX_ADDRS_PER_CONNECTION`).
    addrs_accepted: u32,
    /// `getaddr` is answered once per connection (see the handler).
    addr_sent: bool,
    last_reset: Instant,
    /// Last time the queued data shrank (or the queue was empty). A peer that never reads
    /// is dropped when this is older than `WRITE_STALL_TIMEOUT`.
    last_write_progress: Instant,
    /// Set when a message could not be queued (write buffer limit or transport error): the
    /// connection is closed in the next pass. The buffers are NOT cleared, because a frame that
    /// was already partly sent would leave the stream out of step.
    close_requested: bool,
    /// State of the upgrade to the encrypted transport (`p2p/src/session/upgrade.rs`).
    enc: EncState,
    /// Set when the receive side just switched to encryption: bytes that were waiting in
    /// `read_buf` have been decrypted and must be parsed in another pass.
    redrain: bool,
}

impl Connection {
    /// Take bytes that came from the socket: decrypt them once the receive side is encrypted.
    fn ingest(&mut self, raw: &[u8]) -> Result<(), String> {
        if self.enc.recv_encrypted() {
            let plain = self.enc.decrypt_incoming(raw)?;
            self.read_buf.extend_from_slice(&plain);
        } else {
            self.read_buf.extend_from_slice(raw);
        }
        Ok(())
    }

    /// Queue a frame for sending (plain before our side has switched, encrypted after).
    fn push_frame(&mut self, cmd: &str, payload: &[u8]) -> Result<(), String> {
        let mut buf = Vec::new();
        write_message(&mut buf, cmd, payload).map_err(|e| e.to_string())?;
        let wire = self.enc.encrypt_outgoing(&buf)?;
        if self.write_buf.len() + wire.len() > MAX_WRITE_BUFFER {
            return Err("write buffer limit reached".to_string());
        }
        self.write_buf.extend_from_slice(&wire);
        Ok(())
    }

    /// Switch our sending side to encryption and send the confirmation record right away.
    fn start_encrypted_sending(&mut self) -> Result<(), String> {
        self.enc.begin_send()?;
        let confirm = self.enc.encrypt_outgoing(&[])?;
        self.write_buf.extend_from_slice(&confirm);
        Ok(())
    }

    /// Switch the receive side to encryption: what is already waiting in `read_buf` came after
    /// the marker message, so it is ciphertext.
    fn start_encrypted_receiving(&mut self) -> Result<(), String> {
        let rest = std::mem::take(&mut self.read_buf);
        let plain = self.enc.begin_recv(&rest)?;
        self.read_buf.extend_from_slice(&plain);
        self.redrain = true;
        Ok(())
    }

    /// `encinit` (responder): answer with `encack`, then send encrypted.
    fn on_encinit(&mut self, payload: &[u8]) -> Result<(), String> {
        let public = self.enc.on_encinit(payload)?;
        self.push_frame(upgrade::ENC_ACK, &public)?;
        self.start_encrypted_sending()
    }

    /// `encack` (initiator): send `encgo`, then send encrypted and read encrypted.
    fn on_encack(&mut self, payload: &[u8]) -> Result<(), String> {
        self.enc.on_encack(payload)?;
        self.push_frame(upgrade::ENC_GO, &[])?;
        self.start_encrypted_sending()?;
        self.start_encrypted_receiving()
    }

    /// `encgo` (responder): from the next byte on the initiator sends encrypted.
    fn on_encgo(&mut self) -> Result<(), String> {
        self.enc.expect_go()?;
        self.start_encrypted_receiving()
    }
}

pub struct Network {
    config: NetworkConfig,
    chain: Arc<RwLock<Blockchain>>,
    peer_manager: PeerManager,
    addr_book: AddrBook,
    inv: InventoryManager,
    connections: HashMap<u64, Connection>,
    listener: Option<TcpListener>,
    local_addr: Option<SocketAddr>,
    next_connect_at: Instant,
    next_feeler_at: Instant,
    peer_registry: PeerRegistry,
    command_rx: mpsc::Receiver<NetworkCommand>,
    asmap: HashMap<String, u32>,
    banman: BanMan,
    /// Points of misbehaving peers, per IP address (`session/peer_score.rs`).
    peer_scores: PeerScores,
    /// Earliest time the DNS seeds are asked again when the node has no peer at all.
    next_seed_query_at: Instant,
    anchors: Vec<Anchor>,
    block_relay_peers: Vec<SocketAddr>,
    sync_state: SyncState,
    /// Every validated header, as a tree. The branch the downloader follows is
    /// its best CONNECTED path (see `header_tree`).
    header_tree: crate::p2p::header_tree::HeaderTree,
    /// Adaptive stalling timeout. Doubled on each stall,
    /// halved back to the base value whenever a block is accepted.
    stalling_timeout: Duration,
    /// FIX (sync stall): when the last `getheaders` was sent to each peer.
    /// Used to avoid sending the same request on every tick.
    headers_requested_at: HashMap<u64, Instant>,
    /// Set when a headers batch was cut because the header tree was full: the
    /// chain height at that moment. Peers have more headers than we hold, and
    /// nothing asks for them again by itself, so `on_tick` resumes the header
    /// sync once enough blocks were downloaded to free room (see
    /// `resume_header_sync`).
    headers_full_at: Option<u64>,
    /// Nodes added with `addnode add` (shared with the RPC server). The network
    /// loop keeps a connection open to each of them.
    added_nodes: AddedNodeList,
    /// When the added nodes are checked next.
    next_added_at: Instant,
    /// Start of the current one-second window of `MAX_PEER_TX_PER_SECOND_TOTAL` and the number of
    /// peer transactions checked in it.
    tx_window_start: Instant,
    tx_window_count: u32,
    /// Same for `MAX_MEMPOOL_SCANS_PER_SECOND`.
    scan_window_start: Instant,
    scan_window_count: u32,
}

impl Network {
    /// Use `list` as the list of added nodes (the RPC server edits the same list).
    pub fn with_added_nodes(mut self, list: AddedNodeList) -> Self {
        self.added_nodes = list;
        self
    }

    pub fn new(
        config: NetworkConfig,
        chain: Arc<RwLock<Blockchain>>,
        peer_registry: PeerRegistry,
        command_rx: mpsc::Receiver<NetworkCommand>,
    ) -> Self {
        let peer_manager = PeerManager::new(
            config.max_outbound_full_relay,
            config.max_outbound_block_relay,
            config.max_inbound,
            config.handshake_timeout,
            config.idle_timeout,
            config.ping_interval,
            config.ping_timeout,
        );

        let asmap: HashMap<String, u32> = serde_json::from_str(ASMAP_JSON).unwrap_or_else(|e| {
            eprintln!("[p2p] WARNING: failed to parse asmap.json: {}", e);
            HashMap::new()
        });
        println!("[p2p] loaded custom ASMap with {} entries", asmap.len());

        let anchors = anchors::load_anchors();
        if !anchors.is_empty() {
            println!(
                "[p2p] loaded {} anchor(s) from {}",
                anchors.len(),
                anchors::ANCHORS_DATABASE_FILENAME
            );
        }
        anchors::delete_anchors_file();

        Network {
            config,
            chain,
            peer_manager,
            addr_book: AddrBook::new(1024),
            inv: InventoryManager::new(),
            connections: HashMap::new(),
            listener: None,
            local_addr: None,
            next_connect_at: Instant::now(),
            next_feeler_at: Instant::now() + Duration::from_secs(10),
            peer_registry,
            command_rx,
            asmap,
            banman: BanMan::new(),
            peer_scores: PeerScores::new(),
            next_seed_query_at: Instant::now() + SEED_REQUERY_INTERVAL,
            anchors,
            block_relay_peers: Vec::new(),
            sync_state: SyncState::new(),
            header_tree: crate::p2p::header_tree::HeaderTree::new(),
            stalling_timeout: BASE_BLOCK_STALLING_TIMEOUT,
            headers_requested_at: HashMap::new(),
            headers_full_at: None,
            added_nodes: addnode::new_list(),
            next_added_at: Instant::now() + Duration::from_secs(1),
            tx_window_start: Instant::now(),
            tx_window_count: 0,
            scan_window_start: Instant::now(),
            scan_window_count: 0,
        }
    }

    pub async fn run(&mut self) -> Result<(), String> {
        let listener = TcpListener::bind(self.config.listen_addr)
            .await
            .map_err(|e| format!("failed to bind {}: {}", self.config.listen_addr, e))?;
        let local = listener
            .local_addr()
            .map_err(|e| format!("failed to get local address: {}", e))?;
        self.local_addr = Some(local);
        self.listener = Some(listener);
        println!("[p2p] listening on {}", local);

        // Opt-in port forwarding through the router (XEPAY_NATPMP, see p2p/src/discovery/natpmp.rs).
        match crate::p2p::natpmp::setting_from_env() {
            Ok(crate::p2p::natpmp::Setting::Off) => {}
            Ok(setting) => {
                tokio::spawn(crate::p2p::natpmp::run(setting, local.port()));
            }
            Err(e) => eprintln!("[p2p] {}", e),
        }

        for addr in &self.config.bootstrap {
            self.addr_book.add(*addr);
        }

        if self.addr_book.is_empty() {
            let seeds = dns_seed::resolve_seeds().await;
            let n = self.addr_book.add_many(&seeds);
            if n > 0 {
                println!("[p2p] {} peers discovered from DNS seeds", n);
            }
        }

        let anchors_to_connect: Vec<Anchor> = self.anchors.clone();
        for anchor in &anchors_to_connect {
            if !self.banman.is_banned(&anchor.addr) {
                let asn = self.ip_to_asn(anchor.addr.ip());
                println!("[p2p] connecting to anchor {}", anchor.addr);
                self.attempt_connect(anchor.addr, ConnectionType::OutboundBlockRelayOnly, asn)
                    .await;
            }
        }

        let tick_interval = Duration::from_millis(500);
        let mut last_tick = Instant::now();

        loop {
            let now = Instant::now();
            if now.duration_since(last_tick) >= tick_interval {
                self.on_tick().await;
                last_tick = now;
            }

            self.try_added_nodes().await;
            self.try_connect().await;
            self.try_feeler().await;

            let has_listener = self.listener.is_some();
            tokio::select! {
                accept = async {
                    if let Some(l) = &self.listener {
                        l.accept().await
                    } else {
                        std::future::pending().await
                    }
                }, if has_listener => {
                    match accept {
                        Ok((stream, addr)) => {
                            self.on_inbound(stream, addr).await;
                        }
                        Err(e) => {
                            eprintln!("[p2p] accept failed: {}", e);
                        }
                    }
                }
                cmd = self.command_rx.recv() => {
                    match cmd {
                        Some(NetworkCommand::Shutdown) => {
                            println!("[p2p] shutdown requested");
                            break;
                        }
                        Some(cmd) => self.handle_command(cmd).await,
                        None => break,
                    }
                }
                _ = tokio::time::sleep(Duration::from_millis(50)) => {}
            }

            self.process_connections().await;
            self.process_events().await;
            self.update_registry();
        }

        self.save_anchors_on_shutdown();
        if let Err(e) = self.banman.dump_banlist() {
            eprintln!("[p2p] failed to dump banlist: {}", e);
        }

        Ok(())
    }

    fn save_anchors_on_shutdown(&self) {
        let anchors: Vec<Anchor> = self
            .block_relay_peers
            .iter()
            .take(MAX_BLOCK_RELAY_ONLY_ANCHORS)
            .map(|addr| Anchor { addr: *addr })
            .collect();
        if let Err(e) = anchors::save_anchors(&anchors) {
            eprintln!("[p2p] failed to save anchors: {}", e);
        } else if !anchors.is_empty() {
            println!("[p2p] saved {} anchor(s)", anchors.len());
        }
    }

    async fn handle_command(&mut self, cmd: NetworkCommand) {
        match cmd {
            NetworkCommand::BroadcastBlock(hash) => {
                self.inv.add_block(&hash);
                println!("[p2p] broadcasting block {}", hash);
                self.broadcast_block_announcement(&hash);
                self.announce_promoted_transactions();
            }
            NetworkCommand::BroadcastTransaction(txid) => {
                self.inv.add_tx(&txid);
                self.broadcast_inv_to_full_relay(&[Inventory {
                    inv_type: InvType::Transaction,
                    hash: txid,
                }]);
            }
            NetworkCommand::ConnectOnce(node) => {
                self.connect_manual(&node).await;
            }
            NetworkCommand::DisconnectAddress(text) => {
                let id = self.peer_manager.all_peers().iter().find_map(|p| {
                    if p.addr.to_string().eq_ignore_ascii_case(&text) {
                        Some(p.id)
                    } else {
                        None
                    }
                });
                if let Some(id) = id {
                    self.disconnect(id, "disconnectnode").await;
                }
            }
            NetworkCommand::DisconnectId(id) => {
                if self.peer_manager.get(id).is_some() {
                    self.disconnect(id, "disconnectnode").await;
                }
            }
            NetworkCommand::Shutdown => {}
        }
    }

    /// Resolve `node` (`host:port`) and try one connection to the first address
    /// that is not connected yet. A manual connection does not use an automatic
    /// outbound slot, and the attempt is cut off after 10 seconds so a dead host
    /// can never hold up the network loop.
    async fn connect_manual(&mut self, node: &str) {
        let resolved =
            match tokio::time::timeout(Duration::from_secs(5), dns_seed::resolve_one(node)).await {
                Ok(v) => v,
                Err(_) => {
                    eprintln!("[p2p] addnode: resolving {} timed out", node);
                    return;
                }
            };
        let connected: HashSet<SocketAddr> = self
            .peer_manager
            .all_peers()
            .iter()
            .filter(|p| p.state != PeerState::Disconnected && p.state != PeerState::Banned)
            .map(|p| p.addr)
            .collect();
        let target = match resolved.iter().find(|a| !connected.contains(a)) {
            Some(a) => *a,
            None => return, // nothing to resolve to, or already connected
        };
        let asn = self.ip_to_asn(target.ip());
        println!("[p2p] addnode: connecting to {} ({})", node, target);
        if tokio::time::timeout(
            Duration::from_secs(10),
            self.attempt_connect(target, ConnectionType::Manual, asn),
        )
        .await
        .is_err()
        {
            eprintln!("[p2p] addnode: connection attempt to {} timed out", target);
        }
    }

    /// Keep a connection open to every node on the `addnode` list: a node that
    /// is not connected is tried again every 15 seconds.
    async fn try_added_nodes(&mut self) {
        if Instant::now() < self.next_added_at {
            return;
        }
        self.next_added_at = Instant::now() + Duration::from_secs(15);
        for node in addnode::snapshot(&self.added_nodes) {
            self.connect_manual(&node).await;
        }
    }

    /// Announce a new block to every connected peer.
    ///
    /// The announcement is sent as an `inv` message. Peers that have
    /// sent `sendheaders` have the `prefers_headers` flag set, and a
    /// follow-up version of this helper will send them the header
    /// directly, which saves the `inv` -> `getdata` round trip. The
    /// negotiation itself is already in place: the flag is set when the
    /// `sendheaders` message is received, so switching the announcement
    /// to `headers` only requires reading the block from the chain and
    /// sending it to the peers whose flag is set.
    /// A block that was made or submitted on this node (RPC, miner) can release queued
    /// transactions too. Tell the peers about them, like `handle_block` does for a block
    /// from the network. `try_write`: when the chain is busy the txids stay noted and go out
    /// with the next block, so this task never waits for the lock of an RPC thread.
    fn announce_promoted_transactions(&mut self) {
        let promoted = match self.chain.try_write() {
            Ok(mut chain) => chain.take_promoted_for_relay(),
            Err(_) => return,
        };
        if promoted.is_empty() {
            return;
        }
        let mut items = Vec::with_capacity(promoted.len());
        for txid in promoted {
            self.inv.add_tx(&txid);
            items.push(Inventory {
                inv_type: InvType::Transaction,
                hash: txid,
            });
        }
        self.broadcast_inv_to_full_relay(&items);
    }

    fn broadcast_block_announcement(&mut self, hash: &str) {
        // the headers-announcement protocol: peers that sent `sendheaders` get the new header
        // directly. Only used when the header alone proves the block
        // (hash recomputable, i.e. from the state-root activation
        // height); otherwise, or if the chain is busy, fall back to inv.
        let header: Option<Block> = match self.chain.try_read() {
            Ok(chain) => chain
                .chain
                .iter()
                .rev()
                .take(16)
                .find(|b| b.hash == hash)
                .filter(|b| b.hash_is_header_only())
                .map(|b| b.header_only()),
            Err(_) => None,
        };

        let targets: Vec<(u64, bool)> = self
            .peer_manager
            .all_peers()
            .iter()
            .filter(|p| {
                p.is_connected()
                    && (p.conn_type == ConnectionType::OutboundFullRelay
                        || p.conn_type == ConnectionType::Manual
                        || p.conn_type == ConnectionType::Inbound)
            })
            .filter(|p| self.connections.contains_key(&p.id))
            .map(|p| (p.id, p.prefers_headers))
            .collect();

        let inv_msg = Message::Inv(vec![Inventory {
            inv_type: InvType::Block,
            hash: hash.to_string(),
        }]);
        for (id, prefers_headers) in targets {
            match (&header, prefers_headers) {
                (Some(h), true) => self.queue_message(id, &Message::Headers(vec![h.clone()])),
                _ => self.queue_message(id, &inv_msg),
            };
        }
    }

    fn update_registry(&self) {
        let mut reg = lock_registry(&self.peer_registry);
        reg.clear();
        for peer in self.peer_manager.all_peers() {
            if peer.state == PeerState::Disconnected || peer.state == PeerState::Banned {
                continue;
            }
            let conn_type_str = match peer.conn_type {
                ConnectionType::OutboundFullRelay => "outbound-full-relay",
                ConnectionType::OutboundBlockRelayOnly => "block-relay-only",
                ConnectionType::Inbound => "inbound",
                ConnectionType::Feeler => "feeler",
                ConnectionType::Manual => "manual",
            };
            reg.push(PeerInfo {
                id: peer.id,
                addr: peer.addr.to_string(),
                outbound: peer.outbound,
                conn_type: conn_type_str.to_string(),
                mapped_as: peer.mapped_as,
                state: format!("{:?}", peer.state),
            });
        }
    }

    async fn on_tick(&mut self) {
        self.peer_manager.tick();
        self.addr_book.prune(Duration::from_secs(3600));
        self.peer_scores.prune(Instant::now());
        self.requery_seeds_if_isolated().await;
        self.sync_state.expire_requests();
        self.process_due_future_blocks().await;

        let stalling_peers = self.sync_state.check_stalling_peers(self.stalling_timeout);
        for peer_id in stalling_peers {
            // Do not disconnect a stalling peer. The peer may be slow, or
            // it may need to fetch the requested blocks itself before it
            // can serve them. Dropping the in-flight requests keeps the
            // connection open and lets the peer announce blocks later
            // through a fresh `inv` message.
            println!(
                "[p2p] peer {} is stalling; dropping in-flight block requests but keeping the connection",
                peer_id
            );
            self.sync_state.give_up_on_stalling_peer(peer_id);
            // FIX (sync stall): the comment above `stalling_timeout` says it
            // doubles on every stall, but that only happened on a disconnect
            // (which never occurs now). Double it here, capped at the maximum.
            let doubled = self.stalling_timeout * 2;
            self.stalling_timeout = doubled.min(MAX_BLOCK_STALLING_TIMEOUT);
        }

        // If the local header chain is empty, request headers from every
        // connected peer. This is what makes the node start a header
        // sync as soon as it connects, instead of waiting for the first
        // `inv` message and then trying to apply a block whose parent
        // it does not have yet.
        if self.header_tree.path_is_empty() {
            let connected: Vec<u64> = self
                .peer_manager
                .all_peers()
                .iter()
                .filter(|p| p.is_connected())
                .filter(|p| self.connections.contains_key(&p.id))
                .map(|p| p.id)
                .collect();
            for id in connected {
                // FIX (sync stall): do not repeat the request while the
                // answer to the previous one may still be on its way.
                let due = match self.headers_requested_at.get(&id) {
                    Some(t) => t.elapsed() >= HEADERS_RETRY_INTERVAL,
                    None => true,
                };
                if due {
                    self.send_getheaders(id).await;
                }
            }
        } else {
            self.resume_header_sync().await;
            self.request_blocks_from_peers().await;
        }

        // Flush any messages queued during block requests.
        // The main loop only flushes a connection after it has read data,
        // so messages queued from a timer tick would otherwise sit in the
        // write buffer until the peer sends something.
        let ids: Vec<u64> = self.connections.keys().copied().collect();
        for id in ids {
            self.flush_write(id).await;
        }
    }

    /// After a headers batch was cut because the tree was full: once at least
    /// one batch of blocks was downloaded since, the headers of those blocks are
    /// not needed any more. Drop them and, when a whole batch fits again, ask
    /// the peers for the headers that were left out.
    async fn resume_header_sync(&mut self) {
        let full_at = match self.headers_full_at {
            Some(h) => h,
            None => return,
        };
        let height = self.chain.read().await.height();
        if height < full_at.saturating_add(MAX_HEADERS_RESULTS) {
            return; // not enough room can have been freed yet
        }
        {
            let chain = self.chain.read().await;
            let in_chain =
                |h: u64, hash: &str| chain.chain.get(h as usize).is_some_and(|b| b.hash == hash);
            self.header_tree.drop_chain_headers(&in_chain);
        }
        if self.header_tree.len() + MAX_HEADERS_RESULTS as usize > MAX_HEADER_CHAIN {
            self.headers_full_at = Some(height); // look again later
            return;
        }
        self.headers_full_at = None;
        let connected: Vec<u64> = self
            .peer_manager
            .all_peers()
            .iter()
            .filter(|p| p.is_connected())
            .filter(|p| self.connections.contains_key(&p.id))
            .map(|p| p.id)
            .collect();
        for id in connected {
            let due = match self.headers_requested_at.get(&id) {
                Some(t) => t.elapsed() >= HEADERS_RETRY_INTERVAL,
                None => true,
            };
            if due {
                self.send_getheaders(id).await;
            }
        }
    }

    /// Request blocks from all available peers based on the current download window.
    ///
    /// The block hash is taken from the local header chain, not from the
    /// applied chain. The applied chain does not contain the blocks that
    /// are still being downloaded, so looking them up there would return
    /// nothing and synchronization would stall.
    async fn request_blocks_from_peers(&mut self) {
        let chain = self.chain.read().await;
        let (mut window_start, mut window_end) = self.sync_state.download_window(&chain);
        // A branch that leaves our chain below our tip (a competing branch with
        // more work) is downloaded from its first block that we do not hold,
        // not from our height + 1: its lower blocks are needed to connect it.
        let in_chain =
            |h: u64, hash: &str| chain.chain.get(h as usize).is_some_and(|b| b.hash == hash);
        if let Some(fork_start) = self.header_tree.first_missing_height(&in_chain) {
            if fork_start < window_start {
                (window_start, window_end) = self.sync_state.download_window_from(fork_start);
            }
        }
        // The blocks of our own chain inside the window (by hash).
        let held: HashMap<u64, String> = (window_start..window_end)
            .filter_map(|h| chain.chain.get(h as usize).map(|b| (h, b.hash.clone())))
            .collect();
        let our_work = chain.chain.last().map(|b| b.chainwork).unwrap_or(0);
        drop(chain);

        if window_start >= window_end {
            return;
        }

        // Follow the header branch only when it has more cumulative work than
        // our own chain; a lighter branch is never downloaded.
        match self.header_tree.path_tip() {
            Some(tip) if tip.chainwork > our_work => {}
            _ => return,
        }

        let connected_peers: Vec<u64> = self
            .peer_manager
            .all_peers()
            .iter()
            .filter(|p| p.is_connected() && p.conn_type != ConnectionType::OutboundBlockRelayOnly)
            .filter(|p| self.connections.contains_key(&p.id))
            .map(|p| p.id)
            .collect();

        if connected_peers.is_empty() {
            return;
        }

        let mut requests: HashMap<u64, Vec<Inventory>> = HashMap::new();

        for peer_id in &connected_peers {
            self.sync_state.register_peer(*peer_id);

            let peer_state = match self.sync_state.peer_states.get(peer_id) {
                Some(s) => s,
                None => continue,
            };

            if !peer_state.can_request() {
                continue;
            }

            let available_slots =
                MAX_BLOCKS_IN_TRANSIT_PER_PEER.saturating_sub(peer_state.in_flight.len());
            let mut peer_requests = Vec::new();

            for height in window_start..window_end {
                if peer_requests.len() >= available_slots {
                    break;
                }

                // FIX (sync stall): only the hash is needed here. Cloning the
                // whole header (with its signature) for up to 1024 heights on
                // every call was a lot of wasted work.
                let header_hash = match self.header_ref_at_height(height) {
                    Some(h) => h.hash.clone(),
                    None => continue,
                };

                // Not the heights, the hashes decide: a block of our own chain
                // is not downloaded again, a block of a competing branch at a
                // height we already have is.
                if held.get(&height) == Some(&header_hash) {
                    continue;
                }

                if self.sync_state.blocks_requested.contains(&header_hash) {
                    continue;
                }

                if self.sync_state.blocks_received.contains(&header_hash) {
                    // FIX (sync stall): a block that is marked as received but
                    // is neither in the orphan pool nor in the side chain pool
                    // was dropped (for example pruned from the orphan pool).
                    // It must be downloaded again instead of being skipped
                    // forever.
                    if self.sync_state.orphan_pool.contains_key(&header_hash)
                        || self.sync_state.side_chain_pool.contains_key(&header_hash)
                    {
                        continue;
                    }
                    self.sync_state.blocks_received.remove(&header_hash);
                }

                if self.sync_state.request_block(*peer_id, &header_hash) {
                    peer_requests.push(Inventory {
                        inv_type: InvType::Block,
                        hash: header_hash.clone(),
                    });
                }
            }

            if !peer_requests.is_empty() {
                requests.insert(*peer_id, peer_requests);
            }
        }

        for (peer_id, items) in requests {
            self.queue_message(peer_id, &Message::GetData(items));
        }
    }

    /// FIX (sync stall): the best branch is a path with one header per height,
    /// so the position follows from the height (no scan).
    fn header_ref_at_height(&self, height: u64) -> Option<&Block> {
        self.header_tree.path_at_height(height)
    }

    #[allow(dead_code)]
    fn header_at_height(&self, height: u64) -> Option<Block> {
        self.header_ref_at_height(height).cloned()
    }

    /// A node with no peer and no address left to try asks the DNS seeds again (at most once per
    /// `SEED_REQUERY_INTERVAL`). Without this a node whose book emptied stayed alone until restart.
    /// `bootstrap` entries replace the DNS seeds, so with them nothing is asked.
    async fn requery_seeds_if_isolated(&mut self) {
        if Instant::now() < self.next_seed_query_at
            || !self.config.bootstrap.is_empty()
            || !self.peer_manager.connected_peers().is_empty()
            || !self
                .addr_book
                .candidates(Duration::from_secs(60), 1)
                .is_empty()
        {
            return;
        }
        self.next_seed_query_at = Instant::now() + SEED_REQUERY_INTERVAL;
        let seeds = dns_seed::resolve_seeds().await;
        let n = self.addr_book.add_many(&seeds);
        println!(
            "[p2p] no peers: asked the DNS seeds again, {} new address(es)",
            n
        );
    }

    async fn try_connect(&mut self) {
        if Instant::now() < self.next_connect_at {
            return;
        }

        let mut connected_asns = HashSet::new();
        for peer in self.peer_manager.all_peers() {
            if peer.is_connected() {
                connected_asns.insert(peer.mapped_as);
            }
        }

        if self.peer_manager.can_add_outbound_full_relay() {
            let candidates = self.addr_book.candidates(Duration::from_secs(60), 10);
            if candidates.is_empty() && self.peer_manager.connected_peers().is_empty() {
                self.addr_book.reset_all_failures();
            }
            if let Some(addr) = self
                .addr_book
                .candidates(Duration::from_secs(60), 10)
                .iter()
                .find(|addr| {
                    if self.banman.is_banned(addr) || self.banman.is_discouraged(&addr.ip()) {
                        return false;
                    }
                    let is_local = match addr.ip() {
                        IpAddr::V4(ip) => ip.is_loopback() || ip.is_private(),
                        IpAddr::V6(ip) => ip.is_loopback(),
                    };
                    if is_local {
                        return true;
                    }
                    let asn = self.ip_to_asn(addr.ip());
                    !connected_asns.contains(&asn)
                })
            {
                let asn = self.ip_to_asn(addr.ip());
                self.attempt_connect(*addr, ConnectionType::OutboundFullRelay, asn)
                    .await;
            }
        }

        if self.peer_manager.can_add_outbound_block_relay() {
            if let Some(addr) = self
                .addr_book
                .candidates(Duration::from_secs(60), 10)
                .iter()
                .find(|addr| {
                    if self.banman.is_banned(addr) || self.banman.is_discouraged(&addr.ip()) {
                        return false;
                    }
                    let is_local = match addr.ip() {
                        IpAddr::V4(ip) => ip.is_loopback() || ip.is_private(),
                        IpAddr::V6(ip) => ip.is_loopback(),
                    };
                    if is_local {
                        return true;
                    }
                    let asn = self.ip_to_asn(addr.ip());
                    !connected_asns.contains(&asn)
                })
            {
                let asn = self.ip_to_asn(addr.ip());
                self.attempt_connect(*addr, ConnectionType::OutboundBlockRelayOnly, asn)
                    .await;
            }
        }

        self.next_connect_at = Instant::now() + self.config.connect_interval;
    }

    async fn try_feeler(&mut self) {
        if Instant::now() < self.next_feeler_at {
            return;
        }
        let connected_addrs: HashSet<SocketAddr> = self
            .peer_manager
            .all_peers()
            .iter()
            .filter(|p| p.is_connected())
            .map(|p| p.addr)
            .collect();

        if let Some(addr) = self
            .addr_book
            .candidates(Duration::from_secs(120), 1)
            .first()
        {
            if self.banman.is_banned(addr) || self.banman.is_discouraged(&addr.ip()) {
                self.next_feeler_at = Instant::now() + self.config.feeler_interval;
                return;
            }
            if let Some(local) = self.local_addr {
                if local.ip().is_unspecified() {
                    if addr.port() == local.port()
                        && (addr.ip().is_loopback() || addr.ip().is_unspecified())
                    {
                        self.next_feeler_at = Instant::now() + self.config.feeler_interval;
                        return;
                    }
                } else if addr.ip() == local.ip() && addr.port() == local.port() {
                    self.next_feeler_at = Instant::now() + self.config.feeler_interval;
                    return;
                }
            }
            if connected_addrs.contains(addr) {
                self.next_feeler_at = Instant::now() + self.config.feeler_interval;
                return;
            }
            let asn = self.ip_to_asn(addr.ip());
            println!("[p2p] feeler connection to {} (AS{})", addr, asn);
            self.attempt_connect(*addr, ConnectionType::Feeler, asn)
                .await;
        }
        self.next_feeler_at = Instant::now() + self.config.feeler_interval;
    }

    async fn attempt_connect(
        &mut self,
        addr: SocketAddr,
        conn_type: ConnectionType,
        mapped_as: u32,
    ) {
        if self.banman.is_banned(&addr) {
            return;
        }
        // Skip if we already have a peer for this address in any state
        // other than Disconnected or Banned. This mirrors the reference
        // node's rule that outbound connections never target an address
        // that is already connected, regardless of the handshake state.
        for peer in self.peer_manager.all_peers() {
            if peer.addr == addr
                && peer.state != PeerState::Disconnected
                && peer.state != PeerState::Banned
                && peer.conn_type != ConnectionType::Inbound
            {
                return;
            }
        }
        if let Some(local) = self.local_addr {
            if local.ip().is_unspecified() {
                // BUG FIX: a listener on 0.0.0.0:<port> must only refuse to dial
                // ITSELF (loopback or unspecified target on its own port). It used to
                // refuse EVERY remote peer on the default port, so a default node could
                // never connect out to a seed or an added node on that port.
                if addr.port() == local.port()
                    && (addr.ip().is_loopback() || addr.ip().is_unspecified())
                {
                    return;
                }
            } else if addr.ip() == local.ip() && addr.port() == local.port() {
                return;
            }
        }

        self.addr_book.mark_tried(&addr);
        let connected = match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(addr)).await
        {
            Ok(result) => result,
            Err(_) => Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "connection attempt timed out",
            )),
        };
        match connected {
            Ok(stream) => {
                let _ = stream.set_nodelay(true);
                let id = match self.peer_manager.add_peer(addr, conn_type, mapped_as) {
                    Some(id) => id,
                    None => {
                        eprintln!("[p2p] refusing to connect to banned peer {}", addr);
                        return;
                    }
                };
                self.connections.insert(
                    id,
                    Connection {
                        stream,
                        addr,
                        read_buf: Vec::new(),
                        write_buf: Vec::new(),
                        tx_count: 0,
                        inv_count: 0,
                        headers_count: 0,
                        blocks_served: 0,
                        blocks_served_since: Instant::now(),
                        headers_served: 0,
                        headers_served_since: Instant::now(),
                        addrs_accepted: 0,
                        addr_sent: false,
                        last_reset: Instant::now(),
                        last_write_progress: Instant::now(),
                        close_requested: false,
                        enc: EncState::new(true),
                        redrain: false,
                    },
                );

                if let Some(peer) = self.peer_manager.get_mut(id) {
                    peer.state = PeerState::Handshaking;
                }

                if conn_type == ConnectionType::OutboundBlockRelayOnly {
                    self.block_relay_peers.push(addr);
                    if self.block_relay_peers.len() > MAX_BLOCK_RELAY_ONLY_ANCHORS {
                        self.block_relay_peers.remove(0);
                    }
                }

                self.send_version(id).await;
            }
            Err(e) => {
                eprintln!("[p2p] failed to connect to {}: {}", addr, e);
                let _ = self.addr_book.mark_failed(&addr);
            }
        }
    }

    async fn on_inbound(&mut self, stream: TcpStream, addr: SocketAddr) {
        if self.banman.is_banned(&addr) {
            eprintln!("[p2p] rejecting inbound from banned address {}", addr);
            return;
        }
        if !self.peer_manager.can_accept_inbound() {
            eprintln!("[p2p] rejecting inbound {}: peer limit reached", addr);
            return;
        }
        let _ = stream.set_nodelay(true);
        let asn = self.ip_to_asn(addr.ip());
        let id = match self
            .peer_manager
            .add_peer(addr, ConnectionType::Inbound, asn)
        {
            Some(id) => id,
            None => {
                eprintln!("[p2p] rejecting banned inbound {}", addr);
                return;
            }
        };
        self.connections.insert(
            id,
            Connection {
                stream,
                addr,
                read_buf: Vec::new(),
                write_buf: Vec::new(),
                tx_count: 0,
                inv_count: 0,
                headers_count: 0,
                blocks_served: 0,
                blocks_served_since: Instant::now(),
                headers_served: 0,
                headers_served_since: Instant::now(),
                addrs_accepted: 0,
                addr_sent: false,
                last_reset: Instant::now(),
                last_write_progress: Instant::now(),
                close_requested: false,
                enc: EncState::new(false),
                redrain: false,
            },
        );
        println!("[p2p] inbound connection from {} (AS{})", addr, asn);

        if let Some(peer) = self.peer_manager.get_mut(id) {
            peer.state = PeerState::Handshaking;
        }

        self.send_version(id).await;
    }

    async fn send_version(&mut self, id: u64) {
        let peer = match self.peer_manager.get(id) {
            Some(p) => p.clone(),
            None => return,
        };
        let local = match self.local_addr {
            Some(a) => a,
            None => return,
        };
        let chain = self.chain.read().await;

        let relay = !matches!(
            peer.conn_type,
            ConnectionType::OutboundBlockRelayOnly | ConnectionType::Feeler
        );

        let msg = handshake::build_version_with_relay(&chain, &peer, local, relay);
        drop(chain);
        self.queue_message(id, &msg);
    }

    /// True when one more pass over the mempool may be made in this second (see
    /// `MAX_MEMPOOL_SCANS_PER_SECOND`).
    fn take_mempool_scan(&mut self) -> bool {
        if self.scan_window_start.elapsed().as_secs() >= RATE_LIMIT_WINDOW_SECS {
            self.scan_window_start = Instant::now();
            self.scan_window_count = 0;
        }
        if self.scan_window_count >= MAX_MEMPOOL_SCANS_PER_SECOND {
            return false;
        }
        self.scan_window_count += 1;
        true
    }

    fn queue_message(&mut self, id: u64, msg: &Message) -> bool {
        let payload = msg.serialize();
        let cmd = msg.command();
        if let Some(conn) = self.connections.get_mut(&id) {
            if conn.push_frame(cmd, &payload).is_err() {
                eprintln!(
                    "[p2p] cannot queue '{}' for peer {} (buffer limit or transport error), dropping connection",
                    cmd, id
                );
                conn.close_requested = true;
                return false;
            }
            return true;
        }
        false
    }

    async fn process_connections(&mut self) {
        let ids: Vec<u64> = self.connections.keys().copied().collect();
        for id in ids {
            self.process_one(id).await;
        }
    }

    async fn process_one(&mut self, id: u64) {
        if self
            .connections
            .get(&id)
            .map(|c| c.close_requested)
            .unwrap_or(false)
        {
            self.disconnect(id, "output buffer limit").await;
            return;
        }
        let (read_result, has_write) = {
            let conn = match self.connections.get_mut(&id) {
                Some(c) => c,
                None => return,
            };

            // FIX (sync stall): 64 KB buffer on the heap instead of 4 KB.
            let mut buf = vec![0u8; READ_CHUNK];
            let read_fut = conn.stream.read(&mut buf);
            let read_result = tokio::time::timeout(IDLE_READ_POLL, read_fut).await;

            match read_result {
                Ok(Ok(0)) => (Err("peer closed the connection".to_string()), false),
                Ok(Ok(n)) => {
                    let mut transport_error: Option<String> = conn.ingest(&buf[..n]).err();
                    // FIX (sync stall): keep reading whatever is already
                    // waiting in the socket without sleeping, so a large
                    // message is received in one pass of the main loop.
                    let mut total = n;
                    while transport_error.is_none() && total < MAX_READ_PER_PASS {
                        match conn.stream.try_read(&mut buf) {
                            // Closed: the next blocking read reports it.
                            Ok(0) => break,
                            Ok(m) => {
                                transport_error = conn.ingest(&buf[..m]).err();
                                total += m;
                            }
                            // WouldBlock (nothing more to read) or any other error.
                            Err(_) => break,
                        }
                    }
                    match transport_error {
                        Some(e) => (Err(format!("encrypted transport: {}", e)), false),
                        None => (Ok(total), !conn.write_buf.is_empty()),
                    }
                }
                Ok(Err(e)) => (Err(format!("read error: {}", e)), false),
                Err(_) => (Ok(0), !conn.write_buf.is_empty()),
            }
        };

        match read_result {
            Ok(n) if n > 0 => {
                // FIX (sync stall): bytes arrived, so the peer is alive and
                // busy delivering data. Reset its silence timers.
                self.sync_state.note_peer_activity(id);
                if let Some(peer) = self.peer_manager.get_mut(id) {
                    peer.last_recv = Instant::now();
                }
                let buffered: usize = self.connections.values().map(|c| c.read_buf.len()).sum();
                if buffered > MAX_TOTAL_READ_BUFFER {
                    let worst = self
                        .connections
                        .iter()
                        .max_by_key(|(_, c)| c.read_buf.len())
                        .map(|(conn_id, _)| *conn_id);
                    if let Some(worst) = worst {
                        self.disconnect(worst, "global receive buffer limit").await;
                        if worst == id {
                            return;
                        }
                    }
                }
                self.drain_read_buffer(id).await;
                // The receive side may just have switched to encryption: the bytes that were
                // waiting are decrypted now and must be parsed too.
                let mut rounds = 0;
                while rounds < 4
                    && self
                        .connections
                        .get_mut(&id)
                        .map(|c| std::mem::take(&mut c.redrain))
                        .unwrap_or(false)
                {
                    self.drain_read_buffer(id).await;
                    rounds += 1;
                }
            }
            Ok(_) => {}
            Err(reason) => {
                self.disconnect(id, &reason).await;
                return;
            }
        }

        if has_write {
            self.flush_write(id).await;
        }
    }

    async fn flush_write(&mut self, id: u64) {
        let conn = match self.connections.get_mut(&id) {
            Some(c) => c,
            None => return,
        };
        if conn.write_buf.is_empty() {
            conn.last_write_progress = Instant::now();
            return;
        }
        // SECURITY: all connections are served by this one task. The old code used
        // a blocking write that waits until the peer has taken ALL the data. A peer
        // that completes the handshake, asks for a lot of blocks and never reads would
        // freeze the whole node (every other peer, the miner and the timeouts) for good.
        // Now only what the socket accepts right now is written (`try_write`), the rest
        // stays in `write_buf` (bounded by MAX_WRITE_BUFFER) for the next pass, and a peer
        // that takes nothing for WRITE_STALL_TIMEOUT is disconnected.
        let mut failure: Option<std::io::Error> = None;
        while !conn.write_buf.is_empty() {
            match conn.stream.try_write(&conn.write_buf) {
                Ok(0) => break,
                Ok(n) => {
                    conn.write_buf.drain(..n);
                    conn.last_write_progress = Instant::now();
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    failure = Some(e);
                    break;
                }
            }
        }
        if conn.write_buf.is_empty() {
            conn.last_write_progress = Instant::now();
        }
        let stalled =
            !conn.write_buf.is_empty() && conn.last_write_progress.elapsed() > WRITE_STALL_TIMEOUT;
        if let Some(e) = failure {
            eprintln!("[p2p] write failed to {}: {}", conn.addr, e);
            self.disconnect(id, "write error").await;
        } else if stalled {
            eprintln!(
                "[p2p] peer {} does not read its data, disconnecting",
                conn.addr
            );
            self.disconnect(id, "peer does not read").await;
        }
    }

    async fn drain_read_buffer(&mut self, id: u64) {
        // All complete frames are cut out of the buffer first and removed with
        // ONE `drain`. Removing each frame at once moved the rest of the
        // buffer (up to 4 MiB) for every message, so a peer that sent a burst
        // of tiny messages (a `ping` is 32 bytes) made the cost grow with the
        // square of the burst and froze the task that serves all peers.
        let mut frames: Vec<(String, Vec<u8>)> = Vec::new();
        let mut framing_error: Option<String> = None;
        {
            let conn = match self.connections.get_mut(&id) {
                Some(c) => c,
                None => return,
            };
            let expected_magic = crate::consensus::spec::current_network().magic();
            let mut offset = 0usize;
            loop {
                let rest = &conn.read_buf[offset..];
                // FIX (sync stall): do not try to parse a frame that has not
                // fully arrived. `read_message` copies the whole partial
                // payload on every attempt, which made receiving a large
                // message quadratic in its size.
                if rest.len() < HEADER_LEN {
                    break;
                }
                let declared_len =
                    u32::from_le_bytes([rest[16], rest[17], rest[18], rest[19]]) as usize;
                // A wrong network magic is left to `read_message`, which rejects it
                // right away. Otherwise a garbage stream could make us wait for
                // up to MAX_PAYLOAD_LEN bytes before it is noticed.
                let magic_ok = rest[0..4] == expected_magic;
                // An oversized length is left to `read_message`, which rejects it.
                // The limit of the command in the header is applied the same way:
                // a frame that is too large for its command is not waited for,
                // `read_message` refuses it at once.
                let command_limit = crate::p2p::framing::max_payload_for(
                    &crate::p2p::framing::command_of_header(&rest[..HEADER_LEN]),
                );
                if magic_ok
                    && declared_len <= MAX_PAYLOAD_LEN
                    && declared_len <= command_limit
                    && rest.len() < HEADER_LEN + declared_len
                {
                    break;
                }
                let mut cursor = std::io::Cursor::new(rest);
                match read_message(&mut cursor) {
                    Ok((cmd, payload)) => {
                        offset += cursor.position() as usize;
                        // After `encack` and `encgo` the rest of the buffer is ciphertext: it is
                        // not parsed as frames here, the handler decrypts it first.
                        let marker = cmd == upgrade::ENC_ACK || cmd == upgrade::ENC_GO;
                        frames.push((cmd, payload));
                        if marker {
                            break;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
                    Err(e) => {
                        framing_error =
                            Some(format!("[p2p] framing error from {}: {}", conn.addr, e));
                        break;
                    }
                }
            }
            conn.read_buf.drain(..offset);
        }

        for (cmd, payload) in frames {
            // An earlier message of this batch may have ended the connection.
            if !self.connections.contains_key(&id) {
                return;
            }
            self.handle_message(id, &cmd, &payload).await;
        }
        if let Some(text) = framing_error {
            if self.connections.contains_key(&id) {
                eprintln!("{}", text);
                self.disconnect(id, "framing error").await;
            }
        }
    }

    /// The three messages of the upgrade to the encrypted transport. They are handled before the
    /// handshake gate below and are never decoded as protocol messages.
    async fn handle_upgrade_message(&mut self, id: u64, cmd: &str, payload: &[u8]) {
        let result = match self.connections.get_mut(&id) {
            Some(conn) => match cmd {
                upgrade::ENC_INIT => conn.on_encinit(payload),
                upgrade::ENC_ACK => conn.on_encack(payload),
                _ => conn.on_encgo(),
            },
            None => return,
        };
        match result {
            Ok(()) => {
                let active = self
                    .connections
                    .get(&id)
                    .map(|c| c.enc.is_active())
                    .unwrap_or(false);
                if active {
                    Metrics::inc(&metrics().peers_encrypted);
                    log::info("p2p", "transport encrypted", &[("peer", id.to_string())]);
                }
            }
            Err(e) => {
                self.disconnect(id, &format!("encrypted transport: {}", e))
                    .await;
            }
        }
    }

    async fn handle_message(&mut self, id: u64, cmd: &str, payload: &[u8]) {
        if upgrade::is_upgrade_command(cmd) {
            self.handle_upgrade_message(id, cmd, payload).await;
            return;
        }
        // Before the handshake is complete only `version` and `verack` are
        // answered. Everything else is dropped BEFORE it is decoded: the
        // decoder parses up to 32 MiB of JSON, and a connection that has not
        // said hello must not be able to make the node do that. (A peer that
        // never finishes the handshake is closed after the handshake timeout.)
        let established = self
            .peer_manager
            .get(id)
            .map(|p| p.is_connected())
            .unwrap_or(false);
        if !established && cmd != "version" && cmd != "verack" {
            if orphan_debug_enabled() {
                println!("[p2p] {:?} from {} before the handshake: ignored", cmd, id);
            }
            return;
        }

        let msg = match Message::deserialize(cmd, payload) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("[p2p] invalid message from {}: {}", id, e);
                self.punish(id, 10, "invalid message").await;
                return;
            }
        };

        if let Some(peer) = self.peer_manager.get_mut(id) {
            peer.last_recv = Instant::now();
        }

        match msg {
            Message::Version(v) => {
                let result = {
                    let peer = match self.peer_manager.get_mut(id) {
                        Some(p) => p,
                        None => return,
                    };
                    handshake::handle_version(peer, &v)
                };
                match result {
                    Ok(_) => {
                        self.queue_message(id, &Message::Verack);
                        // The peer can encrypt: the side that dialed starts the upgrade.
                        let start = match self.connections.get_mut(&id) {
                            Some(conn) => {
                                conn.enc.peer_supports = v.services & upgrade::NODE_ENCRYPTED != 0;
                                if conn.enc.should_start() {
                                    conn.enc.start().ok()
                                } else {
                                    None
                                }
                            }
                            None => None,
                        };
                        if let Some(public) = start {
                            if let Some(conn) = self.connections.get_mut(&id) {
                                if conn.push_frame(upgrade::ENC_INIT, &public).is_err() {
                                    conn.write_buf.clear();
                                }
                            }
                        }
                    }
                    Err(e) => {
                        self.disconnect(id, &format!("version rejected: {}", e))
                            .await;
                    }
                }
            }
            Message::Verack => {
                let result = {
                    let peer = match self.peer_manager.get_mut(id) {
                        Some(p) => p,
                        None => return,
                    };
                    handshake::handle_verack(peer)
                };
                match result {
                    Ok(true) => {
                        let (is_feeler, peer_addr) = match self.peer_manager.get(id) {
                            Some(p) => (p.conn_type == ConnectionType::Feeler, p.addr),
                            None => (false, "0.0.0.0:0".parse().unwrap()),
                        };

                        if is_feeler {
                            println!(
                                "[p2p] feeler connection to {} successful, disconnecting",
                                peer_addr
                            );
                            self.disconnect(id, "feeler complete").await;
                            return;
                        }

                        self.peer_manager
                            .push_event(PeerEvent::HandshakeComplete(id));
                    }
                    Ok(false) => {}
                    Err(e) => {
                        self.disconnect(id, &format!("verack rejected: {}", e))
                            .await;
                    }
                }
            }
            Message::SendHeaders => {
                // The peer asks us to announce new blocks through
                // `headers` instead of `inv`. This mirrors the the headers-announcement protocol
                // `sendheaders` message, which removes one round trip
                // from the block relay path.
                if let Some(peer) = self.peer_manager.get_mut(id) {
                    peer.prefers_headers = true;
                }
                if orphan_debug_enabled() {
                    println!("[p2p] peer {} prefers headers announcements", id);
                }
            }
            Message::Ping(nonce) => {
                self.queue_message(id, &Message::Pong(nonce));
            }
            Message::Pong(nonce) => {
                let expected = match self.peer_manager.get_mut(id) {
                    Some(peer) => peer.mark_pong_received(nonce),
                    None => true,
                };
                if !expected {
                    // A pong we did not ask for. (It used to add one point to the peer's own
                    // counter; at 100 points the peer was set to `Banned` in place, but nothing
                    // closed the connection, so it stayed for good outside every limit.)
                    self.punish(id, 10, "pong that was not asked for").await;
                    return;
                }
            }
            Message::GetAddr => {
                // Answered once per connection: every answer lists all
                // connected peers, and a peer could ask thousands of times.
                match self.connections.get_mut(&id) {
                    Some(c) if !c.addr_sent => c.addr_sent = true,
                    _ => return,
                }
                let addrs = self.peer_manager.connected_addrs();
                let net_addrs: Vec<_> = addrs
                    .into_iter()
                    .map(crate::p2p::message::NetAddr::from_socket)
                    .collect();
                if !net_addrs.is_empty() {
                    self.queue_message(id, &Message::Addr(net_addrs));
                }
            }
            Message::Addr(addrs) => {
                let mut count = 0;
                for na in addrs {
                    match self.connections.get_mut(&id) {
                        Some(c) if c.addrs_accepted < MAX_ADDRS_PER_CONNECTION => {
                            c.addrs_accepted += 1;
                        }
                        _ => break,
                    }
                    let sa = na.to_socket();
                    if sa.port() != crate::blockchain::network::default_port() {
                        continue;
                    }
                    // Only the main network insists on public addresses.
                    let allow_private = !matches!(
                        crate::consensus::spec::current_network(),
                        crate::consensus::spec::Network::Main
                    );
                    if !crate::p2p::addr_book::is_acceptable_peer_addr(&sa, allow_private) {
                        continue;
                    }
                    if self.addr_book.add(sa) {
                        count += 1;
                    }
                }
                if count > 0 {
                    println!("[p2p] {} new addresses from {}", count, id);
                }
            }
            Message::Inv(items) => {
                {
                    let conn = match self.connections.get_mut(&id) {
                        Some(c) => c,
                        None => return,
                    };
                    if conn.last_reset.elapsed().as_secs() >= RATE_LIMIT_WINDOW_SECS {
                        conn.inv_count = 0;
                        conn.tx_count = 0;
                        conn.headers_count = 0;
                        conn.last_reset = Instant::now();
                    }
                    conn.inv_count += 1;
                    if conn.inv_count > MAX_INV_PER_SECOND {
                        self.punish(id, 20, "inv rate limit exceeded").await;
                        return;
                    }
                }

                if items.len() > MAX_ITEMS_PER_INV_MESSAGE {
                    self.punish(id, 20, "oversized inv message").await;
                    return;
                }

                let new_items = self.inv.filter_new(&items);
                if new_items.is_empty() {
                    return;
                }

                let may_scan = new_items.iter().any(|i| i.inv_type == InvType::Transaction)
                    && self.take_mempool_scan();
                let chain = self.chain.read().await;
                // One pass over the mempool per message (not one per announced txid): a message
                // can carry 1,000 unknown txids, and the mempool can hold 20,000 transactions.
                let mempool_ids: HashSet<&str> = if may_scan {
                    chain.mempool.iter().map(|t| t.txid.as_str()).collect()
                } else {
                    HashSet::new()
                };
                let mut to_request = Vec::new();
                for inv in &new_items {
                    if inv.inv_type == InvType::Block {
                        if chain.has_block_hash(&inv.hash) {
                            self.inv.add_block(&inv.hash);
                            continue;
                        }
                        if self.sync_state.request_block(id, &inv.hash) {
                            to_request.push(inv.clone());
                        }
                    } else if inv.inv_type == InvType::Transaction && !self.inv.has_tx(&inv.hash) {
                        let is_block_relay = self
                            .peer_manager
                            .get(id)
                            .map(|p| p.conn_type == ConnectionType::OutboundBlockRelayOnly)
                            .unwrap_or(false);

                        if !is_block_relay {
                            if mempool_ids.contains(inv.hash.as_str()) {
                                self.inv.add_tx(&inv.hash);
                            } else {
                                to_request.push(inv.clone());
                            }
                        }
                    }
                }
                drop(chain);
                if !to_request.is_empty() {
                    self.queue_message(id, &Message::GetData(to_request));
                }
            }
            Message::GetData(items) => {
                {
                    // `getdata` counts with `inv` (same window): every answer costs a lookup in the
                    // chain and the mempool, so a peer must not be able to ask without limit.
                    let conn = match self.connections.get_mut(&id) {
                        Some(c) => c,
                        None => return,
                    };
                    if conn.last_reset.elapsed().as_secs() >= RATE_LIMIT_WINDOW_SECS {
                        conn.inv_count = 0;
                        conn.tx_count = 0;
                        conn.headers_count = 0;
                        conn.last_reset = Instant::now();
                    }
                    conn.inv_count += 1;
                    if conn.inv_count > MAX_INV_PER_SECOND {
                        self.punish(id, 20, "getdata rate limit exceeded").await;
                        return;
                    }
                }
                if items.len() > MAX_ITEMS_PER_INV_MESSAGE {
                    self.punish(id, 20, "oversized getdata message").await;
                    return;
                }
                // Every answer is queued as soon as it is built. Collecting
                // all of them first held up to one full copy of each
                // requested block in memory at the same time, before the
                // write buffer limit could stop it. The chain is reached
                // through its own handle so that `self` stays free for
                // `queue_message` while the read guard is held.
                let may_scan = items.iter().any(|i| i.inv_type == InvType::Transaction)
                    && self.take_mempool_scan();
                let chain_handle = self.chain.clone();
                let chain = chain_handle.read().await;
                let mut asked: HashSet<String> = HashSet::new();
                let mut not_found: Vec<Inventory> = Vec::new();
                // One pass over the mempool per message, not one per requested txid.
                let mempool_by_id: HashMap<&str, &crate::transaction::Transaction> = if may_scan {
                    chain.mempool.iter().map(|t| (t.txid.as_str(), t)).collect()
                } else {
                    HashMap::new()
                };
                for inv in items {
                    if !asked.insert(inv.hash.clone()) {
                        continue; // the same item twice in one request
                    }
                    if inv.inv_type == InvType::Block {
                        let over = match self.connections.get_mut(&id) {
                            Some(c) => {
                                if c.blocks_served_since.elapsed().as_secs() >= 1 {
                                    c.blocks_served = 0;
                                    c.blocks_served_since = Instant::now();
                                }
                                c.blocks_served >= MAX_BLOCKS_SERVED_PER_SECOND
                            }
                            None => return,
                        };
                        if over {
                            drop(chain);
                            self.punish(id, 20, "getdata block rate limit exceeded")
                                .await;
                            return;
                        }
                    }
                    let reply = match inv.inv_type {
                        InvType::Block => chain
                            .block_by_hash(&inv.hash)
                            .map(|b| Message::Block(Box::new(b.clone()))),
                        InvType::Transaction => mempool_by_id
                            .get(inv.hash.as_str())
                            .map(|t| Message::Tx((*t).clone())),
                    };
                    match reply {
                        Some(msg) => {
                            if !self.queue_message(id, &msg) {
                                return; // write buffer full, stop answering
                            }
                            if let (Message::Block(_), Some(c)) =
                                (&msg, self.connections.get_mut(&id))
                            {
                                c.blocks_served = c.blocks_served.saturating_add(1);
                            }
                        }
                        None => not_found.push(inv),
                    }
                }
                drop(chain);
                if !not_found.is_empty() {
                    self.queue_message(id, &Message::NotFound(not_found));
                }
            }
            Message::NotFound(items) => {
                if items.len() > MAX_ITEMS_PER_INV_MESSAGE {
                    self.punish(id, 20, "oversized notfound message").await;
                    return;
                }
                for inv in items {
                    // Only a block that WAS asked from this peer is released.
                    // Nothing is remembered in the shared inventory cache: it
                    // is shared by all peers, so a peer that said "not found"
                    // for a real block or transaction would hide it from the
                    // announcements of every other peer.
                    if inv.inv_type == InvType::Block && self.sync_state.is_in_flight(id, &inv.hash)
                    {
                        self.sync_state.remove_in_flight(id, &inv.hash);
                    }
                }
            }
            Message::GetHeaders(loc) => {
                {
                    let conn = match self.connections.get_mut(&id) {
                        Some(c) => c,
                        None => return,
                    };
                    if conn.last_reset.elapsed().as_secs() >= RATE_LIMIT_WINDOW_SECS {
                        conn.headers_count = 0;
                        conn.inv_count = 0;
                        conn.tx_count = 0;
                        conn.last_reset = Instant::now();
                    }
                    conn.headers_count += 1;
                    if conn.headers_count > MAX_HEADERS_PER_SECOND {
                        self.punish(id, 20, "getheaders rate limit exceeded").await;
                        return;
                    }
                }

                let over = match self.connections.get_mut(&id) {
                    Some(c) => {
                        if c.headers_served_since.elapsed().as_secs() >= 1 {
                            c.headers_served = 0;
                            c.headers_served_since = Instant::now();
                        }
                        c.headers_served >= MAX_HEADERS_SERVED_PER_SECOND
                    }
                    None => return,
                };
                if over {
                    self.punish(id, 20, "getheaders budget exceeded").await;
                    return;
                }

                let chain = self.chain.read().await;
                let headers = build_headers_response(&chain, &loc);
                drop(chain);
                if let Some(c) = self.connections.get_mut(&id) {
                    c.headers_served = c.headers_served.saturating_add(headers.len() as u32);
                }
                self.queue_message(id, &Message::Headers(headers));
            }
            Message::Headers(headers) => {
                self.handle_headers(id, headers).await;
            }
            Message::Block(b) => {
                self.handle_block(id, *b).await;
            }
            Message::Tx(tx) => {
                {
                    let conn = match self.connections.get_mut(&id) {
                        Some(c) => c,
                        None => return,
                    };
                    if conn.last_reset.elapsed().as_secs() >= RATE_LIMIT_WINDOW_SECS {
                        conn.tx_count = 0;
                        conn.inv_count = 0;
                        conn.headers_count = 0;
                        conn.last_reset = Instant::now();
                    }
                    conn.tx_count += 1;
                    if conn.tx_count > MAX_TX_PER_SECOND {
                        self.punish(id, 20, "tx rate limit exceeded").await;
                        return;
                    }
                }

                let is_block_relay = self
                    .peer_manager
                    .get(id)
                    .map(|p| p.conn_type == ConnectionType::OutboundBlockRelayOnly)
                    .unwrap_or(false);
                if is_block_relay {
                    return;
                }

                if validation::is_special_tx(&tx) {
                    self.punish(id, 50, "special transaction from peer").await;
                    return;
                }

                // One budget for all peers together (see `MAX_PEER_TX_PER_SECOND_TOTAL`).
                if self.tx_window_start.elapsed().as_secs() >= RATE_LIMIT_WINDOW_SECS {
                    self.tx_window_start = Instant::now();
                    self.tx_window_count = 0;
                }
                if self.tx_window_count >= MAX_PEER_TX_PER_SECOND_TOTAL {
                    return;
                }
                self.tx_window_count += 1;

                let mut chain = self.chain.write().await;
                // A transaction with a later nonce waits in the queue (see `chain/src/txpool.rs`)
                // and is not relayed; every other case is the normal mempool rule.
                let placed = chain.add_transaction_or_queue(tx.clone());
                if matches!(placed, Ok(Placement::Queued)) {
                    log::debug(
                        "mempool",
                        "transaction queued, waiting for an earlier nonce",
                        &[("txid", tx.txid.clone()), ("peer", id.to_string())],
                    );
                    return;
                }
                let promoted = match placed {
                    Ok(Placement::Pending { promoted }) => Some(promoted),
                    _ => None,
                };
                if let Some(promoted) = promoted {
                    Metrics::inc(&metrics().txs_accepted);
                    self.inv.add_tx(&tx.txid);
                    for id_promoted in &promoted {
                        self.inv.add_tx(id_promoted);
                    }

                    let now = now_millis();
                    println!(
                        "[mempool] {} Accepted peer transaction {} from {} to {}",
                        format_datetime(now),
                        tx.txid,
                        tx.from,
                        tx.to
                    );

                    drop(chain);
                    let mut items = vec![Inventory {
                        inv_type: InvType::Transaction,
                        hash: tx.txid.clone(),
                    }];
                    for id_promoted in promoted {
                        items.push(Inventory {
                            inv_type: InvType::Transaction,
                            hash: id_promoted,
                        });
                    }
                    self.broadcast_inv_to_full_relay(&items);
                } else {
                    Metrics::inc(&metrics().txs_rejected);
                }
            }
            Message::Reject {
                command,
                code,
                reason,
            } => {
                // `command` and `reason` come from the peer: print them with
                // `{:?}` so control characters (newlines, terminal escapes)
                // cannot forge log lines.
                eprintln!(
                    "[p2p] reject from {}: {:?} code={} reason={:?}",
                    id, command, code, reason
                );
            }
        }
    }

    async fn handle_headers(&mut self, id: u64, headers: Vec<Block>) {
        if headers.is_empty() {
            return;
        }

        // FIX (sync stall): an answer arrived, so the outstanding getheaders
        // request of this peer is done.
        self.headers_requested_at.remove(&id);

        if headers.len() > MAX_HEADERS_RESULTS as usize {
            // Too many headers in one message is a protocol violation.
            // The batch is dropped and the peer is not punished, which
            // mirrors the reference node's behaviour of ignoring an
            // oversized header message instead of disconnecting.
            if orphan_debug_enabled() {
                println!(
                    "[p2p] ignoring oversized headers batch from {} ({} headers)",
                    id,
                    headers.len()
                );
            }
            return;
        }

        // The first header must connect to a block we already know (active
        // chain or header chain). If it does not, the peer is probably
        // announcing a tip we are missing (the headers-announcement protocol): ask it for the
        // headers from our locator instead of silently dropping it.
        let (parent, far_from_tip): (Option<Block>, bool) = {
            let first = &headers[0];
            let chain = self.chain.read().await;
            // The parent sits at the height just below the header (O(1), not
            // a scan of the chain).
            let active = first
                .index
                .checked_sub(1)
                .and_then(|h| chain.chain.get(h as usize))
                .filter(|b| b.hash == first.previous_hash)
                .cloned();
            match active {
                // A header on a block of our own chain, far below the tip: checking its work
                // needs the Xephash cache of the epoch of that height, which the node keeps for
                // the current epoch only. Junk headers there would make it build a cache for each
                // message. The same window as for blocks; not punished.
                Some(p) => (
                    Some(p),
                    !crate::p2p::admission::index_in_window(first.index, chain.height()),
                ),
                None => (
                    self.header_tree
                        .get(&first.previous_hash)
                        .filter(|b| b.index.checked_add(1) == Some(first.index))
                        .cloned(),
                    false,
                ),
            }
        };
        if far_from_tip {
            return;
        }
        let mut prev = match parent {
            Some(p) => p,
            None => {
                if orphan_debug_enabled() {
                    println!(
                        "[p2p] headers from {} do not connect; sending getheaders",
                        id
                    );
                }
                self.send_getheaders(id).await;
                return;
            }
        };

        // Validate every header on its own (linkage, version, state root
        // format, recomputed hash from the activation height, proof of
        // work, timestamp, chainwork). A bad header is misbehavior and
        // never enters the header chain, so a peer cannot inflate our
        // best-known height with fake headers.
        //
        // A header that we already hold (on our chain or in the header tree)
        // is not checked again: the proof of work of a header costs about a
        // millisecond, and a peer could otherwise send the same 2,000 valid
        // headers again and again and keep the single network task busy. The
        // STORED copy becomes the parent of the next header, never the copy
        // that was sent, so a header that only claims a known hash cannot
        // change what the following headers are checked against.
        // `forgivable`: the header is only ahead of the local clock (E050), by a
        // little, and carries valid work. That is a clock difference, not
        // misbehavior: the batch is dropped and the peer keeps its connection.
        let invalid: Option<(u64, String, bool)> = {
            let chain_handle = self.chain.clone();
            let chain = chain_handle.read().await;
            let mut found = None;
            for h in &headers {
                let stored = chain
                    .block_by_hash(&h.hash)
                    .map(|b| b.header_only())
                    .or_else(|| self.header_tree.get(&h.hash).cloned())
                    .filter(|b| {
                        b.index == h.index
                            && b.previous_hash == h.previous_hash
                            && b.nonce == h.nonce
                            && b.chainwork == h.chainwork
                            && b.timestamp == h.timestamp
                    });
                if let Some(known) = stored {
                    if known.previous_hash == prev.hash {
                        prev = known;
                        continue;
                    }
                }
                if let Err(e) = validation::validate_header_only(&prev, h) {
                    let limit = crate::consensus::rules::max_future_block_time_at(h.index);
                    let forgivable = e.code == "E050"
                        && crate::p2p::sync::future_verdict(
                            h.timestamp,
                            crate::utils::now_millis(),
                            limit,
                        ) == crate::p2p::sync::FutureVerdict::Wait
                        && validation::rule_block_pow(h).is_ok();
                    found = Some((h.index, e.to_string(), forgivable));
                    break;
                }
                prev = h.clone();
            }
            found
        };
        if let Some((index, why, forgivable)) = invalid {
            if forgivable {
                println!(
                    "[p2p] header {} from {} is ahead of the local clock; dropped, not punished: {}",
                    index, id, why
                );
                return;
            }
            self.punish(id, 50, &format!("invalid header at {}: {}", index, why))
                .await;
            return;
        }

        // Below the activation height the header hash cannot be verified
        // without the body, so such headers are only hints: they must not
        // inflate best_known_height beyond one batch past our tip, and the
        // header chain is capped to bound memory.
        let our_height = self.chain.read().await.height();
        let verifiable = headers.iter().all(|h| h.hash_is_header_only());
        let mut last_index = headers.iter().map(|h| h.index).max().unwrap_or(0);
        if !verifiable {
            last_index = last_index.min(our_height.saturating_add(MAX_HEADERS_RESULTS));
        }
        self.sync_state.best_known_height = self.sync_state.best_known_height.max(last_index);

        // FIX (sync stall): count only the headers that are really new (a hash
        // lookup, not a scan of the whole header chain per header).
        //
        // The capacity is checked for EACH header as it is stored, not once
        // before the batch: a batch can never push the tree past
        // MAX_HEADER_CHAIN. When the tree is full it prunes headers that are
        // blocks of our own chain and side branches, never the ancestry of the
        // best branch (decided by parent links, not by height) unless a branch
        // that competes with it needs the room: then the newest headers of the
        // best branch go (they are fetched again, see `resume_header_sync`).
        // A header that is refused changes nothing. If no room can be made, or a header is
        // not connected, the rest of the batch is dropped; the headers stored
        // so far are a connected prefix, so the tree stays consistent, and
        // syncing goes on as downloaded blocks make room.
        let mut added = 0usize;
        let mut dropped = 0usize;
        let mut tree_full = false;
        {
            // Connectivity is judged against our own active chain by hash, not
            // by height: a fork header below our tip is not a block we hold.
            let chain = self.chain.read().await;
            let in_chain = |height: u64, hash: &str| {
                chain
                    .chain
                    .get(height as usize)
                    .is_some_and(|b| b.hash == hash)
            };
            let total = headers.len();
            for (i, h) in headers.into_iter().enumerate() {
                match self
                    .header_tree
                    .insert_bounded(h, MAX_HEADER_CHAIN, &in_chain)
                {
                    Admit::Added => added += 1,
                    Admit::Known => {}
                    refused => {
                        tree_full = refused == Admit::Full;
                        dropped = total - i; // this header and all after it
                        break;
                    }
                }
            }
        }
        if tree_full {
            // Remember it: the headers left out are asked for again later.
            self.headers_full_at = Some(self.chain.read().await.height());
        } else if dropped == 0 {
            self.headers_full_at = None;
        }
        if dropped > 0 {
            println!(
                "[p2p] header tree: {} headers stored, {} header(s) from {} not stored (tree full or not connected)",
                self.header_tree.len(),
                dropped,
                id
            );
        }

        // Branches stay separate in the tree. The branch the downloader follows
        // is the one whose TIP has the most cumulative chainwork, as a path in
        // which every header is the child of the previous one. (The earlier
        // "one header per height, most work wins" rule mixed headers of
        // different branches into a sequence that did not connect.)
        if added > 0 {
            self.header_tree.refresh_best();
        }

        // FIX (sync stall): stay quiet when the peer only repeated headers
        // we already have.
        if added > 0 {
            println!(
                "[p2p] received {} headers from {} (best_known_height={})",
                added, id, self.sync_state.best_known_height
            );
        }

        // Request headers again if the peer has more blocks than the
        // batch we just received, then request the blocks that are
        // covered by the header chain. This is the loop that drives the
        // initial sync: headers first, blocks second.
        // FIX (sync stall): ask for more only when this answer brought at
        // least one new header. A repeated answer used to trigger another
        // request, which produced an endless getheaders/headers loop.
        if added > 0 && dropped == 0 && last_index > self.chain.read().await.height() {
            self.send_getheaders(id).await;
        }
        self.request_blocks_from_peers().await;
    }

    /// Process again the blocks that waited for the local clock and that the
    /// clock now allows. They go through `process_block`, which applies every
    /// rule in full; nobody is punished here (the sender may be gone, and the
    /// block was only early).
    async fn process_due_future_blocks(&mut self) {
        if self.sync_state.future_blocks.is_empty() {
            return;
        }
        let due = self
            .sync_state
            .take_due_future_blocks(crate::utils::now_millis());
        for waiting in due {
            let height = waiting.block.index;
            let hash = waiting.block.hash.clone();
            let mut chain = self.chain.write().await;
            let outcome = SyncState::process_block(
                &mut chain,
                waiting.block,
                waiting.from_peer,
                &mut self.sync_state,
            );
            if let Some(reason) = chain.fault() {
                crate::p2p::sync::halt_node(reason);
            }
            drop(chain);
            match outcome {
                Ok(BlockOutcome::Connected) | Ok(BlockOutcome::Reorganized) => {
                    self.inv.add_block(&hash);
                    self.sync_state.connected_block(&hash);
                    self.broadcast_block_announcement(&hash);
                    println!(
                        "[p2p] block {} accepted after waiting for the clock",
                        height
                    );
                    self.request_blocks_from_peers().await;
                }
                Ok(BlockOutcome::SideChain) => {
                    self.inv.add_block(&hash);
                    self.sync_state.connected_block(&hash);
                }
                Ok(BlockOutcome::Invalid { code, message }) => {
                    println!(
                        "[p2p] block {} dropped after waiting for the clock: [{}] {}",
                        height, code, message
                    );
                }
                Ok(_) => {}
                Err(e) => println!("[p2p] block {} could not be processed: {}", height, e),
            }
        }
    }

    async fn handle_block(&mut self, id: u64, block: Block) {
        let height = block.index;
        let hash = block.hash.clone();

        // A block is only processed when it was requested through
        // `getdata`, or when it directly extends the active tip. Any
        // other unsolicited block is ignored. This mirrors the reference
        // node's rule that a block is only accepted when it is either
        // requested or a direct extension of the current tip, and it is
        // the main reason a healthy node rarely produces orphans.
        let is_requested = self.sync_state.blocks_requested.contains(&hash);
        let is_tip_extension = {
            let chain = self.chain.read().await;
            chain
                .chain
                .last()
                .map(|b| b.hash == block.previous_hash)
                .unwrap_or(false)
        };

        // FIX (sync stall): a block that arrives after its request was given
        // up used to be ignored (it was no longer "requested"), so the work
        // of downloading it was thrown away and it had to be asked for again.
        // A block whose hash equals a validated header inside the download
        // window is accepted; its body is still fully validated below.
        let is_known_header = {
            let chain = self.chain.read().await;
            self.sync_state.is_in_window(height, &chain)
                && self
                    .header_ref_at_height(height)
                    .map(|h| h.hash == hash)
                    .unwrap_or(false)
        };

        if !is_requested && !is_tip_extension && !is_known_header {
            if orphan_debug_enabled() {
                println!(
                    "[p2p] block {} from {} ignored (not requested and not a tip extension)",
                    height, id
                );
            }
            // Do not mark the block as connected: the block was not
            // processed, so the sync state must keep it eligible for a
            // future request once its parent arrives.
            return;
        }

        self.sync_state.received_block(id, &hash, height);

        let mut chain = self.chain.write().await;
        let outcome = SyncState::process_block(&mut chain, block, Some(id), &mut self.sync_state);
        // A chain that is halted (a failed reorganization that could not be
        // undone) stops the node at once: nothing more is processed, relayed
        // or saved from an in-memory state that may not match the disk.
        if let Some(reason) = chain.fault() {
            crate::p2p::sync::halt_node(reason);
        }
        // Queued transactions that this block released are in the mempool now; tell the peers.
        let promoted = chain.take_promoted_for_relay();
        drop(chain);
        if !promoted.is_empty() {
            let mut items = Vec::with_capacity(promoted.len());
            for txid in promoted {
                self.inv.add_tx(&txid);
                items.push(Inventory {
                    inv_type: InvType::Transaction,
                    hash: txid,
                });
            }
            self.broadcast_inv_to_full_relay(&items);
        }

        match outcome {
            Ok(BlockOutcome::Connected) => {
                self.inv.add_block(&hash);
                self.sync_state.connected_block(&hash);

                // A successfully connected block proves that the current
                // stalling timeout is not too short. Halve it back toward
                // the base value, mirroring the reference node's adaptive
                // stalling timeout behaviour.
                let halved = self.stalling_timeout / 2;
                self.stalling_timeout = halved.max(BASE_BLOCK_STALLING_TIMEOUT);

                self.broadcast_block_announcement(&hash);

                log::info(
                    "p2p",
                    "block accepted",
                    &[("height", height.to_string()), ("peer", id.to_string())],
                );

                self.request_blocks_from_peers().await;
            }
            Ok(BlockOutcome::SideChain) => {
                self.inv.add_block(&hash);
                self.sync_state.connected_block(&hash);
                log::info(
                    "p2p",
                    "block stored on a side branch",
                    &[("height", height.to_string()), ("peer", id.to_string())],
                );
            }
            Ok(BlockOutcome::Reorganized) => {
                self.inv.add_block(&hash);
                self.sync_state.connected_block(&hash);
                log::warn(
                    "p2p",
                    "block triggered a reorganization",
                    &[("height", height.to_string()), ("peer", id.to_string())],
                );
                self.request_blocks_from_peers().await;
            }
            Ok(BlockOutcome::Orphan) => {
                // An orphan is not misbehavior, and it does not need to
                // be logged at the default level. The reference node
                // logs orphans at the debug level, so a chain split that
                // leaves many blocks orphaned does not flood the normal
                // output. Set XEPAY_DEBUG_ORPHANS=1 to enable the log.
                if orphan_debug_enabled() {
                    println!(
                        "[p2p] block {} from {} is an orphan; keeping it in the orphan pool",
                        height, id
                    );
                }
                // A block that was not kept (too far from the tip, or the pool is full) must not
                // stay in `blocks_received` for good.
                if !self.sync_state.orphan_pool.contains_key(&hash) {
                    self.sync_state.connected_block(&hash);
                }
            }
            Ok(BlockOutcome::Duplicate) => {
                // Already known. Forget that it was marked as received, or
                // the hash would stay in that set for good.
                self.sync_state.connected_block(&hash);
            }
            Ok(BlockOutcome::Deferred) => {
                // Ahead of the local clock by more than the consensus limit,
                // but only a little: the block waits for the clock (see
                // `SyncState::take_due_future_blocks`). Not misbehavior: the
                // clock of the miner or of this node may be off, so the peer
                // is not punished and the block is not marked invalid.
                self.sync_state.connected_block(&hash);
                log::info(
                    "p2p",
                    "block is ahead of the local clock, waiting for it",
                    &[("height", height.to_string()), ("peer", id.to_string())],
                );
            }
            Ok(BlockOutcome::Invalid { code, message }) => {
                // The block failed validation. Some failures indicate a
                // state mismatch (insufficient balance or invalid nonce)
                // rather than misbehavior, and those are ignored: the
                // block is dropped and the peer stays connected. The
                // drop is logged only when orphan debug logging is
                // enabled, so a node that is still syncing does not
                // flood its output with every block it cannot yet apply.
                if STATE_MISMATCH_CODES.contains(&code) {
                    if orphan_debug_enabled() {
                        println!(
                            "[p2p] block {} from {} dropped (state mismatch, code {}): {}",
                            height, id, code, message
                        );
                    }
                    self.inv.add_block(&hash);
                    self.sync_state.connected_block(&hash);
                } else {
                    // A rejected block is never kept as "received" (the set
                    // would grow with every bad block a peer sends).
                    self.sync_state.connected_block(&hash);
                    self.punish(id, 50, &format!("block rejected: [{}] {}", code, message))
                        .await;
                }
            }
            Err(e) => {
                // An internal error (not a validation failure) is also
                // treated as misbehavior because it means the block could
                // not be processed at all.
                self.sync_state.connected_block(&hash);
                self.punish(id, 50, &format!("block rejected: {}", e)).await;
            }
        }
    }

    fn broadcast_inv_to_full_relay(&mut self, items: &[Inventory]) {
        let full_relay_peers: Vec<u64> = self
            .peer_manager
            .all_peers()
            .iter()
            .filter(|p| {
                p.is_connected()
                    && (p.conn_type == ConnectionType::OutboundFullRelay
                        || p.conn_type == ConnectionType::Manual
                        || p.conn_type == ConnectionType::Inbound)
            })
            .filter(|p| self.connections.contains_key(&p.id))
            .map(|p| p.id)
            .collect();

        if full_relay_peers.is_empty() {
            return;
        }
        let msg = Message::Inv(items.to_vec());
        for id in full_relay_peers {
            self.queue_message(id, &msg);
        }
    }

    /// A peer broke a rule worth `score` points. The points add up per IP address and fade
    /// (`session/peer_score.rs`): a small offence is tolerated, a serious one ends the connection,
    /// and enough of them discourage the address.
    async fn punish(&mut self, id: u64, score: u32, reason: &str) {
        let peer_ip = match self.peer_manager.get(id) {
            Some(p) => p.addr.ip(),
            None => return,
        };
        let verdict = self.peer_scores.add(peer_ip, score, Instant::now());
        match verdict {
            Verdict::Tolerate => {
                println!(
                    "[p2p] peer {} misbehaved (+{}): {}; connection kept",
                    id, score, reason
                );
            }
            Verdict::Disconnect => {
                self.disconnect(id, reason).await;
            }
            Verdict::Discourage => {
                self.banman.discourage(peer_ip);
                self.disconnect(id, reason).await;
            }
        }
    }

    async fn disconnect(&mut self, id: u64, reason: &str) {
        self.sync_state.remove_peer(id);
        self.headers_requested_at.remove(&id);
        if let Some(mut conn) = self.connections.remove(&id) {
            let _ = conn.stream.shutdown().await;
            if let Some(idx) = self.block_relay_peers.iter().position(|a| *a == conn.addr) {
                self.block_relay_peers.remove(idx);
            }
        }
        self.peer_manager.remove_silent(id);
        println!("[p2p] disconnect {}: {}", id, reason);
    }

    async fn process_events(&mut self) {
        let events = self.peer_manager.drain_events();
        for ev in events {
            match ev {
                PeerEvent::HandshakeComplete(id) => {
                    Metrics::inc(&metrics().peers_connected);
                    log::info("p2p", "handshake complete", &[("peer", id.to_string())]);
                    self.sync_state.register_peer(id);
                    // Ask the peer to send new blocks as `headers`
                    // directly (the headers-announcement protocol). This removes one round trip
                    // from the block relay path.
                    self.queue_message(id, &Message::SendHeaders);
                    self.send_getheaders(id).await;
                    self.queue_message(id, &Message::GetAddr);
                }
                PeerEvent::PingDue(id, nonce) => {
                    self.queue_message(id, &Message::Ping(nonce));
                }
                PeerEvent::Disconnected(id, reason) => {
                    self.connections.remove(&id);
                    self.sync_state.remove_peer(id);
                    Metrics::inc(&metrics().peers_disconnected);
                    log::info(
                        "p2p",
                        "peer disconnected",
                        &[("peer", id.to_string()), ("reason", reason.to_string())],
                    );

                    if reason.contains("stalling") {
                        // Double the adaptive stalling timeout, capped at
                        // the maximum, mirroring the reference node.
                        let doubled = self.stalling_timeout * 2;
                        self.stalling_timeout = doubled.min(MAX_BLOCK_STALLING_TIMEOUT);
                    }

                    if let Some(peer) = self.peer_manager.get(id) {
                        if peer.outbound {
                            let addr = peer.addr;
                            if !self.banman.is_banned(&addr) {
                                self.addr_book.add(addr);
                                // Do not reset the failure counter when the
                                // disconnect was caused by stalling. Leaving
                                // the counter untouched lets the address
                                // book back off and prevents the connect
                                // loop from reconnecting to the same
                                // unresponsive peer on every tick.
                                if !reason.contains("stalling") {
                                    self.addr_book.reset_try(addr);
                                }
                            }
                        }
                    }
                    // Remove the peer from the peer manager without
                    // pushing another Disconnected event.
                    self.peer_manager.remove_silent(id);
                }
                PeerEvent::Banned(id, reason) => {
                    Metrics::inc(&metrics().peers_banned);
                    log::warn(
                        "p2p",
                        "peer banned",
                        &[("peer", id.to_string()), ("reason", reason.to_string())],
                    );
                }
                PeerEvent::Connected(_) => {}
            }
        }
    }

    async fn send_getheaders(&mut self, id: u64) {
        // FIX (sync stall): remember when the request was sent (see on_tick).
        self.headers_requested_at.insert(id, Instant::now());
        let chain = self.chain.read().await;
        let mut locator = build_locator(&chain);
        // Include the header chain in the locator so that the peer can
        // continue from the last header we already have, instead of
        // restarting from the genesis block on every batch.
        if let Some(last_header) = self.header_tree.path_tip() {
            if !locator.locator_hashes.contains(&last_header.hash) {
                locator.locator_hashes.insert(0, last_header.hash.clone());
            }
        }
        drop(chain);
        self.queue_message(id, &Message::GetHeaders(locator));
    }

    fn ip_to_asn(&self, ip: IpAddr) -> u32 {
        let ip_str = ip.to_string();
        for (cidr, asn) in &self.asmap {
            if cidr_matches(&ip_str, cidr) {
                return *asn;
            }
        }
        0
    }
}

fn cidr_matches(ip: &str, cidr: &str) -> bool {
    let parts: Vec<&str> = cidr.split('/').collect();
    if parts.len() != 2 {
        return false;
    }
    let network = parts[0];
    let prefix_len: u32 = parts[1].parse().unwrap_or(0);

    if prefix_len == 8 {
        ip.starts_with(&format!("{}.", network.split('.').next().unwrap_or("")))
    } else if prefix_len == 16 {
        let net_parts: Vec<&str> = network.split('.').collect();
        let ip_parts: Vec<&str> = ip.split('.').collect();
        if net_parts.len() >= 2 && ip_parts.len() >= 2 {
            net_parts[0] == ip_parts[0] && net_parts[1] == ip_parts[1]
        } else {
            false
        }
    } else if prefix_len == 24 {
        let net_parts: Vec<&str> = network.split('.').collect();
        let ip_parts: Vec<&str> = ip.split('.').collect();
        if net_parts.len() >= 3 && ip_parts.len() >= 3 {
            net_parts[0] == ip_parts[0]
                && net_parts[1] == ip_parts[1]
                && net_parts[2] == ip_parts[2]
        } else {
            false
        }
    } else {
        ip == network
    }
}

fn build_locator(chain: &Blockchain) -> BlockLocator {
    let mut hashes = Vec::new();
    let height = chain.height();
    let mut step = 1u64;
    let mut h = height;
    loop {
        if let Some(b) = chain.chain.get(h as usize) {
            hashes.push(b.hash.clone());
        }
        if h == 0 {
            break;
        }
        h = h.saturating_sub(step);
        if hashes.len() >= 10 {
            step = step.saturating_mul(2);
        }
        if hashes.len() >= 32 {
            break;
        }
    }
    BlockLocator {
        version: crate::p2p::message::PROTOCOL_VERSION,
        locator_hashes: hashes,
        hash_stop: "0".repeat(64),
    }
}

fn build_headers_response(chain: &Blockchain, loc: &BlockLocator) -> Vec<Block> {
    let mut start = 0u64;
    // SECURITY FIX: look at no more than 101 locator hashes (same limit as
    // Bitcoin). A message may carry 5,000 locator hashes; the lookups were once a
    // scan of the whole chain each, and the limit keeps the time under the chain lock short.
    for h in loc.locator_hashes.iter().take(101) {
        if let Some(b) = chain.block_by_hash(h) {
            start = b.index.saturating_add(1);
            break;
        }
    }
    let end = start
        .saturating_add(MAX_HEADERS_RESULTS)
        .min(chain.chain.len() as u64);
    // FIX (sync stall): stop adding headers once the response would be larger
    // than MAX_HEADERS_RESPONSE_BYTES (the miner key and signature make each
    // header several KB). At least one header is always returned.
    let mut out: Vec<Block> = Vec::new();
    let mut approx_bytes = 0usize;
    for b in chain.chain[start as usize..end as usize].iter() {
        let approx = b.miner_pubkey.len()
            + b.miner_signature.len()
            + b.state_root.len()
            + b.transaction_root.len()
            + b.receipt_root.len()
            + 1024;
        if !out.is_empty() && approx_bytes + approx > MAX_HEADERS_RESPONSE_BYTES {
            break;
        }
        approx_bytes += approx;
        // `header_only` drops the transactions AND the uncles: the decoder
        // refuses a header that carries either.
        out.push(b.header_only());
    }
    out
}

pub fn spawn(
    config: NetworkConfig,
    chain: Arc<RwLock<Blockchain>>,
    peer_registry: PeerRegistry,
    command_rx: mpsc::Receiver<NetworkCommand>,
) -> tokio::task::JoinHandle<Result<(), String>> {
    spawn_with_added_nodes(
        config,
        chain,
        peer_registry,
        command_rx,
        addnode::new_list(),
    )
}

/// Like `spawn`, with the list of added nodes shared with the RPC server.
pub fn spawn_with_added_nodes(
    config: NetworkConfig,
    chain: Arc<RwLock<Blockchain>>,
    peer_registry: PeerRegistry,
    command_rx: mpsc::Receiver<NetworkCommand>,
    added_nodes: AddedNodeList,
) -> tokio::task::JoinHandle<Result<(), String>> {
    tokio::spawn(async move {
        let mut net =
            Network::new(config, chain, peer_registry, command_rx).with_added_nodes(added_nodes);
        net.run().await
    })
}
