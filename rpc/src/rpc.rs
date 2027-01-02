// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! The JSON-RPC server and its methods. Login handling is in `auth`.

#[path = "auth.rs"]
pub mod auth;
#[path = "render.rs"]
pub mod render;
#[path = "richlist.rs"]
pub mod richlist;

use self::handlers::checkpoints::m_getcheckpoints;
use self::handlers::wallet::{
    m_backupwallet, m_encryptwallet, m_getaddressinfo, m_getaddtoaddress, m_getaddtowallet,
    m_getlistwallet, m_importprivkey, m_setlabel,
};
use crate::blockchain;
use crate::blockchain::Blockchain;
use crate::config::Config;
use crate::consensus;
use crate::consensus::spec::Network;
use crate::datadir;
use crate::node::metrics;
use crate::node::metrics::Metrics;
use crate::p2p::addnode;
use crate::p2p::addnode::AddedNodeList;
use crate::p2p::network::NetworkCommand;
use crate::p2p::network::PeerRegistry;
use crate::utils::format_xepc;
use crate::utils::parse_xepc;
use crate::wallet::Wallet;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;
use std::io::BufReader;
use std::io::{BufRead, Read, Write};
use std::net::TcpListener;
use std::net::TcpStream;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;
use tokio::sync::mpsc;
use tokio::sync::RwLock;

#[path = "handlers/mod.rs"]
mod handlers;

pub const DEFAULT_RPC_ADDR: &str = "127.0.0.1:7554";

/// Default fee: 0.01 XEPC (see `blockchain::DEFAULT_FEE_ALD`).
pub const DEFAULT_FEE_XEPC: u64 = blockchain::DEFAULT_FEE_ALD;

#[derive(Debug, Serialize, Deserialize)]
pub struct RpcRequest {
    pub method: String,
    pub params: Vec<Value>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct RpcResponse {
    pub ok: bool,
    pub result: Value,
    pub error: String,
}

impl RpcResponse {
    pub fn ok(result: Value) -> Self {
        RpcResponse {
            ok: true,
            result,
            error: String::new(),
        }
    }

    pub fn err(msg: &str) -> Self {
        RpcResponse {
            ok: false,
            result: Value::Null,
            error: msg.to_string(),
        }
    }
}

/// Largest accepted RPC request body (bytes).
const MAX_RPC_BODY: usize = 32 * 1024 * 1024;

/// Time a client has to send the whole request head (request line and
/// headers). A client that is slower is disconnected, so a connection that
/// sends one byte at a time cannot hold a thread.
const RPC_HEAD_TIMEOUT: Duration = Duration::from_secs(10);
/// Time a client has to send the request body once the head was accepted.
const RPC_BODY_TIMEOUT: Duration = Duration::from_secs(30);
/// Time the node waits for a client to take the response.
const RPC_WRITE_TIMEOUT: Duration = Duration::from_secs(30);
/// Longest accepted line of the request head (bytes, line end included).
pub const MAX_HTTP_LINE: usize = 8 * 1024;
/// Largest accepted request head in total (bytes).
pub const MAX_HTTP_HEAD: usize = 16 * 1024;
/// Largest accepted number of header lines.
pub const MAX_HTTP_HEADERS: usize = 64;

/// Why a request head was refused.
#[derive(Debug)]
pub enum HeadError {
    /// The connection failed or timed out while the head was read.
    Io(std::io::Error),
    /// The head is malformed or too large (answered with HTTP 400).
    Bad(&'static str),
}

impl From<std::io::Error> for HeadError {
    fn from(e: std::io::Error) -> Self {
        HeadError::Io(e)
    }
}

/// The two header values of a request that the RPC server acts on.
#[derive(Debug, PartialEq, Eq)]
pub struct RequestHead {
    /// Value of the `Authorization` header (empty if there is none).
    pub authorization: String,
    /// Value of the `Content-Length` header (0 if there is none).
    pub content_length: usize,
}

/// Read one line of the request head into `line` (without its `\r\n`) and
/// return how many bytes were consumed. At most `MAX_HTTP_LINE` bytes are
/// read, so a client that never sends a line end cannot make the node buffer
/// without bound.
fn read_head_line<R: BufRead>(r: &mut R, line: &mut Vec<u8>) -> Result<usize, HeadError> {
    line.clear();
    let n = r
        .by_ref()
        .take(MAX_HTTP_LINE as u64 + 1)
        .read_until(b'\n', line)?;
    if n == 0 {
        return Err(HeadError::Io(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "connection closed before the end of the request head",
        )));
    }
    if n > MAX_HTTP_LINE {
        return Err(HeadError::Bad("HTTP header line too long"));
    }
    // Only CRLF ends a line: a bare LF or an unterminated line is refused, so
    // that this server and a proxy in front of it cannot read one request
    // differently.
    if !line.ends_with(b"\r\n") {
        return Err(HeadError::Bad("malformed HTTP header"));
    }
    line.truncate(line.len() - 2);
    // No control characters (NUL, a stray CR or LF) inside a line.
    if line.iter().any(|&b| (b < 0x20 && b != b'\t') || b == 0x7f) {
        return Err(HeadError::Bad("malformed HTTP header"));
    }
    Ok(n)
}

/// A header field name is an HTTP token (RFC 9110, section 5.6.2).
fn is_token(name: &[u8]) -> bool {
    !name.is_empty()
        && name
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// Read and check the request line and the headers.
///
/// The head is limited in line length, in total size and in the number of
/// headers. Malformed lines, a duplicated `Authorization` or `Content-Length`,
/// a `Content-Length` that is not a plain number, and `Transfer-Encoding`
/// (which this server does not implement) are refused: a request that can be
/// read in more than one way is never acted on.
pub fn read_request_head<R: BufRead>(r: &mut R) -> Result<RequestHead, HeadError> {
    let mut line: Vec<u8> = Vec::with_capacity(256);

    // Request line: `METHOD TARGET HTTP/1.x`. The method and target are not
    // used (the body is the call), but the line must have this shape.
    let mut total = read_head_line(r, &mut line)?;
    {
        let parts: Vec<&[u8]> = line.split(|&b| b == b' ').collect();
        let ok = parts.len() == 3
            && parts[0].len() <= 16
            && is_token(parts[0])
            && !parts[1].is_empty()
            && (parts[2] == b"HTTP/1.1" || parts[2] == b"HTTP/1.0");
        if !ok {
            return Err(HeadError::Bad("malformed HTTP request line"));
        }
    }

    let mut authorization: Option<String> = None;
    let mut content_length: Option<usize> = None;
    let mut count = 0usize;
    loop {
        total = total.saturating_add(read_head_line(r, &mut line)?);
        if total > MAX_HTTP_HEAD {
            return Err(HeadError::Bad("HTTP header too large"));
        }
        if line.is_empty() {
            break; // the empty line ends the head
        }
        count += 1;
        if count > MAX_HTTP_HEADERS {
            return Err(HeadError::Bad("too many HTTP headers"));
        }
        let colon = match line.iter().position(|&b| b == b':') {
            Some(i) => i,
            None => return Err(HeadError::Bad("malformed HTTP header")),
        };
        let (name, rest) = line.split_at(colon);
        // A name with a space in front of the colon, or a line that starts
        // with a space (an obsolete folded line), is not a token.
        if !is_token(name) {
            return Err(HeadError::Bad("malformed HTTP header"));
        }
        let value = match std::str::from_utf8(&rest[1..]) {
            Ok(v) => v.trim_matches([' ', '\t']),
            Err(_) => return Err(HeadError::Bad("malformed HTTP header")),
        };
        if name.eq_ignore_ascii_case(b"authorization") {
            if authorization.is_some() {
                return Err(HeadError::Bad("duplicate Authorization header"));
            }
            authorization = Some(value.to_string());
        } else if name.eq_ignore_ascii_case(b"content-length") {
            if content_length.is_some() {
                return Err(HeadError::Bad("duplicate Content-Length header"));
            }
            // Digits only: no sign, no space, no hex, no empty value.
            if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                return Err(HeadError::Bad("invalid Content-Length"));
            }
            match value.parse::<usize>() {
                Ok(n) => content_length = Some(n),
                Err(_) => return Err(HeadError::Bad("invalid Content-Length")),
            }
        } else if name.eq_ignore_ascii_case(b"transfer-encoding") {
            return Err(HeadError::Bad("Transfer-Encoding is not supported"));
        }
    }
    Ok(RequestHead {
        authorization: authorization.unwrap_or_default(),
        content_length: content_length.unwrap_or(0),
    })
}

/// A client socket whose reads stop at a fixed point in time. The timeout is
/// set again before every read, so a client that sends slowly does not extend
/// it: the whole head (or body) has to arrive before `deadline`.
struct DeadlineStream {
    stream: TcpStream,
    deadline: Instant,
}

impl Read for DeadlineStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "RPC request timed out",
            ));
        }
        self.stream.set_read_timeout(Some(left))?;
        self.stream.read(buf)
    }
}

/// One of the connection slots of the RPC server; the slot is free again when
/// this value is dropped (also when the connection thread panics).
pub struct ConnectionSlot(Arc<AtomicUsize>);

impl ConnectionSlot {
    /// Take a slot unless `max` connections are active already.
    pub fn acquire(active: &Arc<AtomicUsize>, max: usize) -> Option<ConnectionSlot> {
        let mut current = active.load(Ordering::Acquire);
        loop {
            if current >= max {
                return None;
            }
            match active.compare_exchange_weak(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Some(ConnectionSlot(active.clone())),
                Err(seen) => current = seen,
            }
        }
    }
}

impl Drop for ConnectionSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn get_or_create_cookie() -> std::io::Result<String> {
    let path = datadir::cookie_path();
    if let Ok(data) = std::fs::read_to_string(&path) {
        let trimmed = data.trim().to_string();
        if !trimmed.is_empty() {
            return Ok(trimmed);
        }
    }

    let random = crate::utils::random_hex(32);
    let cookie = format!("__cookie__:{}", random);

    datadir::ensure_dirs()?;
    // The cookie is the RPC secret: it is created owner-only (0600) from the
    // first byte and replaced atomically. (It used to be written with the
    // default mode and restricted afterwards, which left a short window where
    // other local users could read it.)
    datadir::write_atomic(&path, cookie.as_bytes(), true)?;

    Ok(cookie)
}

fn read_cookie_for_client() -> std::io::Result<String> {
    let path = datadir::cookie_path();
    let data = std::fs::read_to_string(&path)?;
    Ok(data.trim().to_string())
}

pub fn call(method: &str, params: Vec<Value>) -> std::io::Result<RpcResponse> {
    let cfg = Config::load_or_default();
    call_at(&cfg, method, params)
}

pub fn call_at(cfg: &Config, method: &str, params: Vec<Value>) -> std::io::Result<RpcResponse> {
    let mut stream = TcpStream::connect(&cfg.rpc_addr)?;

    // With rpcpassword set the client logs in with it, otherwise with the cookie.
    let login = if cfg.rpc_password.is_empty() {
        read_cookie_for_client()
    } else {
        Ok(crate::rpc_auth::basic_header(
            &cfg.rpc_user,
            &cfg.rpc_password,
        ))
    };
    let auth = match login {
        Ok(c) => c,
        Err(_) => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "Cookie file not found. Is the node running?",
            ))
        }
    };

    let req = RpcRequest {
        method: method.to_string(),
        params,
    };
    let body = serde_json::to_string(&req).unwrap();

    let request = format!(
        "POST / HTTP/1.1\r\nHost: {}\r\nAuthorization: {}\r\nContent-Length: {}\r\n\r\n{}",
        cfg.rpc_addr,
        auth,
        body.len(),
        body
    );

    stream.write_all(request.as_bytes())?;
    stream.flush()?;

    let mut reader = BufReader::new(stream);
    let mut line = String::new();

    loop {
        line.clear();
        reader.read_line(&mut line)?;
        if line == "\r\n" || line.is_empty() {
            break;
        }
    }

    let mut buf = String::new();
    reader.read_line(&mut buf)?;

    let resp: RpcResponse = serde_json::from_str(buf.trim()).map_err(std::io::Error::other)?;
    Ok(resp)
}

/// Call an RPC method and print the response in a human-readable form.
///
/// This helper is used by the CLI binary. It sends the request to the
/// local node, prints the result as pretty JSON when the call succeeds,
/// and prints the error message when the call fails. It does not
/// propagate the error to the caller because the CLI is expected to
/// terminate after the call.
pub fn call_and_print(method: &str, params: Vec<Value>) {
    match call(method, params) {
        Ok(resp) => {
            if resp.ok {
                match serde_json::to_string_pretty(&resp.result) {
                    Ok(pretty) => println!("{}", pretty),
                    Err(_) => println!("{}", resp.result),
                }
            } else {
                eprintln!("error: {}", resp.error);
            }
        }
        Err(e) => {
            eprintln!("error: failed to reach the node: {}", e);
        }
    }
}

/// Longest unlock time accepted by `walletpassphrase` (one day, in seconds).
const MAX_UNLOCK_SECS: u64 = 86_400;

fn to_coin(amount: u64) -> String {
    format_xepc(amount)
}

fn to_aldian(amount: u64) -> String {
    amount.to_string()
}

/// Read an optional whole-number parameter (fee, height). The command line client sends every
/// argument as text (`"5000"`), a program usually sends a number (`5000`); both are accepted.
/// An absent parameter or a JSON `null` is `Ok(None)`. Anything else that is not a whole number
/// from 0 to 2^64 - 1 is an error, so a typo is never silently replaced by the default value.
pub fn optional_u64_param(value: Option<&Value>, name: &str) -> Result<Option<u64>, String> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n
            .as_u64()
            .map(Some)
            .ok_or_else(|| format!("{} must be a whole number, 0 or more", name)),
        Some(Value::String(s)) => {
            let digits = s.trim();
            if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_digit()) {
                return Err(format!("{} must be a whole number, 0 or more", name));
            }
            digits
                .parse::<u64>()
                .map(Some)
                .map_err(|_| format!("{} is too large", name))
        }
        Some(_) => Err(format!("{} must be a whole number, 0 or more", name)),
    }
}

/// Parse an RPC amount. A bare number is in XEPC (`1.5`). A unit may follow
/// (any letter case, a space is optional): `1.5 xepc`, or the smallest unit
/// `150000000 aldian` / `150000000 ald`, which takes whole numbers only.
pub fn parse_amount(s: &str) -> Result<u64, String> {
    let s = s.trim();
    let split = s.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(s.len());
    let (number, unit) = (s[..split].trim(), s[split..].trim().to_ascii_lowercase());
    match unit.as_str() {
        "" | "xepc" => parse_xepc(number),
        "ald" | "aldian" => {
            if number.is_empty() || !number.bytes().all(|c| c.is_ascii_digit()) {
                return Err("an amount in the smallest unit must be a whole number".into());
            }
            number
                .parse::<u64>()
                .map_err(|_| format!("invalid amount: {}", number))
        }
        other => Err(format!("unknown unit '{}' (use xepc or aldian/ald)", other)),
    }
}

fn select_source_address(
    wallet: &Wallet,
    chain: &Blockchain,
    to: &str,
    need: u64,
    explicit_from: Option<&str>,
) -> Result<String, String> {
    let current_height = chain.height();

    if let Some(from) = explicit_from {
        if from == to {
            return Err("sender and recipient addresses are identical".into());
        }
        if wallet.get_entry(from).is_none() {
            return Err(format!("from address {} not found in wallet", from));
        }
        let bal = chain.spendable_balance_at(from, current_height); // mature balance minus pending spend
        if bal >= need {
            return Ok(from.to_string());
        }
        // The caller named the sender, so never spend from another address of the wallet.
        return Err(format!(
            "insufficient mature balance on {}: required {} ald, available {} ald. Fund this address, or omit the `from` argument to let the wallet choose an address.",
            from, need, bal
        ));
    }

    let mut best: Option<(String, u64)> = None;
    for entry in &wallet.entries {
        if entry.address == to {
            continue;
        }
        let bal = chain.spendable_balance_at(&entry.address, current_height); // mature balance minus pending spend
        if bal < need {
            continue;
        }
        match &best {
            Some((_, b)) if *b >= bal => {}
            _ => best = Some((entry.address.clone(), bal)),
        }
    }

    if let Some((addr, _)) = best {
        return Ok(addr);
    }

    let mut details: Vec<String> = Vec::new();
    let mut total_available: u64 = 0;
    for entry in &wallet.entries {
        let bal = chain.spendable_balance_at(&entry.address, current_height); // mature balance minus pending spend
        total_available = total_available.saturating_add(bal);
        let marker = if entry.address == to {
            " (destination)"
        } else {
            ""
        };
        details.push(format!("{} = {} ald{}", entry.address, bal, marker));
    }
    if details.is_empty() {
        return Err("wallet has no addresses".into());
    }
    Err(format!(
        "insufficient mature balance: required {} ald, no single address can cover it. Wallet addresses: {}. Total mature: {} ald. Deposit funds or omit the `from` argument to auto-select.",
        need,
        details.join(", "),
        total_available
    ))
}

struct RpcState {
    chain: Arc<RwLock<Blockchain>>,
    network: Network,
    shutdown: Arc<AtomicBool>,
    interrupt: Arc<AtomicBool>,
    cookie: String,
    /// `Authorization` value of the `rpcuser` / `rpcpassword` login, if one is set.
    basic_auth: Option<String>,
    wallet_password: Arc<RwLock<Option<String>>>,
    /// Counts unlocks. A timed re-lock only fires if no newer unlock happened.
    wallet_unlock_generation: Arc<AtomicU64>,
    peer_registry: PeerRegistry,
    network_cmd_tx: mpsc::Sender<NetworkCommand>,
    /// Nodes added with `addnode add` (the network loop connects to them).
    added_nodes: AddedNodeList,
}

impl RpcState {
    fn fingerprint(&self) -> String {
        consensus::consensus_fingerprint_for(self.network)
    }
}

/// Does `addr` (`host:port`) point at this computer only? The host must be a loopback IP address
/// (`127.0.0.0/8`, `::1`) or exactly `localhost`. A prefix test is not enough: names such as
/// `localhost.example.com` or `127.0.0.1.example.com` start like a local address and resolve to
/// another computer.
pub fn is_loopback_rpc_addr(addr: &str) -> bool {
    if let Ok(sa) = addr.parse::<std::net::SocketAddr>() {
        return sa.ip().is_loopback();
    }
    match addr.rsplit_once(':') {
        Some((host, port)) => host.eq_ignore_ascii_case("localhost") && port.parse::<u16>().is_ok(),
        None => false,
    }
}

pub struct RpcServer {
    state: Arc<RpcState>,
    rpc_addr: String,
    /// Most connections served at the same time (`rpcmaxconnections`).
    max_connections: usize,
    /// Connections being served now.
    active: Arc<AtomicUsize>,
}

impl RpcServer {
    pub fn new(
        chain: Arc<RwLock<Blockchain>>,
        cfg: &Config,
        peer_registry: PeerRegistry,
        network_cmd_tx: mpsc::Sender<NetworkCommand>,
        network: Network,
    ) -> Self {
        if !is_loopback_rpc_addr(&cfg.rpc_addr) {
            panic!(
                "SECURITY ERROR: RPC is bound to {} but password and cookie authentication are only safe for local connections. Use an SSH tunnel or a reverse proxy with TLS for remote access.",
                cfg.rpc_addr
            );
        }

        if let Err(e) = crate::rpc_auth::validate(&cfg.rpc_user, &cfg.rpc_password) {
            panic!("Invalid RPC login: {}", e);
        }
        let basic_auth = if cfg.rpc_password.is_empty() {
            None
        } else {
            Some(crate::rpc_auth::basic_header(
                &cfg.rpc_user,
                &cfg.rpc_password,
            ))
        };

        let cookie = match get_or_create_cookie() {
            Ok(c) => c,
            Err(e) => panic!("Failed to create RPC cookie: {}", e),
        };

        let state = Arc::new(RpcState {
            chain,
            network,
            shutdown: Arc::new(AtomicBool::new(false)),
            interrupt: Arc::new(AtomicBool::new(false)),
            cookie,
            basic_auth,
            wallet_password: Arc::new(RwLock::new(None)),
            wallet_unlock_generation: Arc::new(AtomicU64::new(0)),
            peer_registry,
            network_cmd_tx,
            added_nodes: addnode::new_list(),
        });
        RpcServer {
            state,
            rpc_addr: cfg.rpc_addr.clone(),
            max_connections: cfg
                .rpc_max_connections
                .clamp(1, crate::config::MAX_RPC_MAX_CONNECTIONS),
            active: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// The list of added nodes; hand it to the network loop so `addnode` takes effect.
    pub fn added_nodes(&self) -> AddedNodeList {
        self.state.added_nodes.clone()
    }

    pub fn shutdown_flag(&self) -> Arc<AtomicBool> {
        self.state.shutdown.clone()
    }

    pub fn listen(&mut self) -> std::io::Result<()> {
        let listener = TcpListener::bind(&self.rpc_addr)?;
        let _ = listener.set_nonblocking(true);
        println!("[rpc] listening on {}", self.rpc_addr);
        println!(
            "[rpc] authentication: cookie file at {}",
            datadir::as_str(&datadir::cookie_path())
        );
        if self.state.basic_auth.is_some() {
            println!("[rpc] authentication: rpcuser / rpcpassword are accepted too");
        }

        loop {
            if self.state.shutdown.load(Ordering::SeqCst) {
                break;
            }

            match listener.accept() {
                Ok((stream, _)) => {
                    // One thread per connection, but never more than
                    // `max_connections` at a time: the rest is turned away.
                    let slot = match ConnectionSlot::acquire(&self.active, self.max_connections) {
                        Some(slot) => slot,
                        None => {
                            reject_busy(stream);
                            continue;
                        }
                    };
                    let state = self.state.clone();
                    // A large stack: mining, `stop` and the save of the chain run on this
                    // thread, and a stack overflow aborts the whole node (see node/src/threads.rs).
                    let spawned = crate::node::threads::spawn_heavy(
                        "rpc-conn",
                        crate::node::threads::RPC_THREAD_STACK,
                        move || {
                            let _slot = slot; // freed when the thread ends
                            let mut handler = RpcHandler { state };
                            if let Err(e) = handler.handle(stream) {
                                eprintln!("[rpc] connection error: {}", e);
                            }
                        },
                    );
                    // If no thread can be started the closure is dropped, which
                    // closes the connection and frees the slot.
                    if let Err(e) = spawned {
                        eprintln!("[rpc] cannot start a connection thread: {}", e);
                    }
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => {
                    eprintln!("[rpc] accept failed: {}", e);
                    // A persistent failure (for example no free file
                    // descriptors) must not turn this loop into a busy loop.
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
        Ok(())
    }
}

struct RpcHandler {
    state: Arc<RpcState>,
}

impl RpcHandler {
    fn handle(&mut self, stream: TcpStream) -> std::io::Result<()> {
        // A socket from a non-blocking listener can be non-blocking itself on
        // some platforms; the timeouts below need blocking reads and writes.
        stream.set_nonblocking(false)?;
        stream.set_write_timeout(Some(RPC_WRITE_TIMEOUT))?;
        let mut reader = BufReader::new(DeadlineStream {
            stream: stream.try_clone()?,
            deadline: Instant::now() + RPC_HEAD_TIMEOUT,
        });

        // The head is read under a time limit and size limits, and nothing
        // is acted on before it was read completely and found well formed.
        let head = match read_request_head(&mut reader) {
            Ok(h) => h,
            Err(HeadError::Io(e)) => return Err(e),
            Err(HeadError::Bad(why)) => {
                let resp = RpcResponse::err(why);
                write_http_response(stream, 400, &resp)?;
                return Ok(());
            }
        };
        let auth_header = head.authorization;
        let content_length = head.content_length;

        // Both comparisons always run and take the same time for any input.
        let cookie_ok =
            crate::rpc_auth::ct_eq(auth_header.as_bytes(), self.state.cookie.as_bytes());
        let login_ok = match &self.state.basic_auth {
            Some(b) => crate::rpc_auth::ct_eq(auth_header.as_bytes(), b.as_bytes()),
            None => false,
        };
        if !(cookie_ok || login_ok) {
            let resp = RpcResponse::err("RPC authentication failed");
            write_http_response(stream, 401, &resp)?;
            return Ok(());
        }

        // A request body is a JSON call: refuse a size that is only meant to
        // make the node reserve memory.
        if content_length > MAX_RPC_BODY {
            let resp = RpcResponse::err("request too large");
            write_http_response(stream, 400, &resp)?;
            return Ok(());
        }

        // The body gets its own time limit and is read as it arrives: memory
        // is only used for bytes that were really received, not for the size
        // that the client announced.
        reader.get_mut().deadline = Instant::now() + RPC_BODY_TIMEOUT;
        let mut buf = Vec::new();
        let got = (&mut reader)
            .take(content_length as u64)
            .read_to_end(&mut buf)?;
        if got != content_length {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "connection closed before the end of the request body",
            ));
        }
        let body = String::from_utf8_lossy(&buf);

        let req: RpcRequest = match serde_json::from_str(&body) {
            Ok(r) => r,
            Err(_) => {
                let resp = RpcResponse::err("invalid request");
                write_http_response(stream, 400, &resp)?;
                return Ok(());
            }
        };

        let resp = self.dispatch(&req);
        Metrics::inc(&metrics::metrics().rpc_calls);
        if !resp.ok {
            Metrics::inc(&metrics::metrics().rpc_errors);
        }
        write_http_response(stream, 200, &resp)
    }

    fn dispatch(&mut self, req: &RpcRequest) -> RpcResponse {
        match req.method.as_str() {
            "getinfo" => self.m_getinfo(),
            "getsupplyinfo" => self.m_getsupplyinfo(),
            "getblockchaininfo" => self.m_getblockchaininfo(),
            "getnetworkinfo" => self.m_getnetworkinfo(),
            "getpeerinfo" => self.m_getpeerinfo(),
            "addnode" | "getaddnode" => self.m_addnode(req),
            "getaddednodeinfo" => self.m_getaddednodeinfo(req),
            "disconnectnode" => self.m_disconnectnode(req),
            "getconnectioncount" => self.m_getconnectioncount(),
            "getcheckpoints" => m_getcheckpoints(),
            "getcheckpoint" => self.m_getcheckpoint(req),
            "generatecheckpoints" => self.m_generatecheckpoints(req),
            "getblocktemplate" => self.m_getblocktemplate(req),
            "submitblock" => self.m_submitblock(req),
            "getbalance" => self.m_getbalance(req),
            "getblockhash" => self.m_getblockhash(req),
            "getblock" => self.m_getblock(req),
            "getblockheader" => self.m_getblockheader(req),
            "getblockcount" => self.m_getblockcount(),
            "getbestblockhash" => self.m_getbestblockhash(),
            "getdifficulty" => self.m_getdifficulty(),
            "getnetworkhashrate" => self.m_getnetworkhashrate(req),
            "getchaintips" => self.m_getchaintips(),
            "verifychain" => self.m_verifychain(),
            "getgenesishash" => self.m_getgenesishash(),
            "getgenesis" => self.m_getgenesis(),
            "getlistwallet" => m_getlistwallet(self.state.chain.clone()),
            "dumpprivkey" => self.m_dumpprivkey(req),
            "dumpwallet" => self.m_dumpwallet(),
            "importprivkey" => m_importprivkey(req),
            "getcreatewallet" => self.m_getcreatewallet(),
            "getcreatewalletbech32" => self.m_getcreatewalletbech32(),
            "encryptwallet" => m_encryptwallet(req),
            "walletpassphrase" => self.m_walletpassphrase(req),
            "walletlock" => self.m_walletlock(),
            "getaddressinfo" => m_getaddressinfo(req),
            "setlabel" => m_setlabel(req),
            "backupwallet" => m_backupwallet(req),
            "getaddtowallet" => m_getaddtowallet(),
            "getaddtoaddress" => m_getaddtoaddress(req),
            "generatetoaddress" => self.m_generatetoaddress(req),
            "sendtoaddress" => self.m_sendtoaddress(req),
            "sendmessage" => self.m_sendmessage(req),
            "getmessages" => self.m_getmessages(req),
            "stop" => self.m_stop(),
            "getrawtransaction" => self.m_getrawtransaction(req),
            "decoderawtransaction" => self.m_decoderawtransaction(req),
            "testmempoolaccept" => self.m_testmempoolaccept(req),
            "getmempoolinfo" => self.m_getmempoolinfo(),
            "getmetrics" => self.m_getmetrics(req),
            "dumpsnapshot" => self.m_dumpsnapshot(req),
            "verifysnapshot" => self.m_verifysnapshot(req),
            "getaccountproof" => self.m_getaccountproof(req),
            "getaddresstxs" => self.m_getaddresstxs(req),
            "getrichlist" => self.m_getrichlist(req),
            "txpoolstatus" => self.m_txpoolstatus(),
            "txpoolcontent" => self.m_txpoolcontent(req),
            "estimatefee" => self.m_estimatefee(),
            "validatemempool" => self.m_validatemempool(),
            "getnonce" => self.m_getnonce(req),

            _ => RpcResponse::err("unknown method"),
        }
    }
}

fn write_http_response(
    mut stream: TcpStream,
    status: u16,
    resp: &RpcResponse,
) -> std::io::Result<()> {
    let body = serde_json::to_string(resp).unwrap_or_else(|_| "{}".to_string());
    let status_text = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        503 => "Service Unavailable",
        _ => "Internal Server Error",
    };
    let header = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        status, status_text, body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(body.as_bytes())?;
    stream.flush()?;
    Ok(())
}

/// Answer a connection that came in while all slots were taken, and close it.
/// The reply is a few bytes into an empty socket buffer; the short write
/// timeout makes sure that even a hostile client cannot stall the accept loop.
fn reject_busy(stream: TcpStream) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
    let _ = write_http_response(stream, 503, &RpcResponse::err("too many RPC connections"));
}
