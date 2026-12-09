// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

use crate::blockchain::{self, Blockchain};
use crate::config::Config;
use crate::consensus;
use crate::consensus::spec::Network;
use crate::datadir;
use crate::ed25519::{address, keypair::KeyPair};
use crate::p2p::addnode::{self, AddedNodeList};
use crate::p2p::network::{NetworkCommand, PeerInfo, PeerRegistry};
use crate::pow;
use crate::storage;
use crate::transaction::Transaction;
use crate::utils::{format_datetime, format_xepc, now_millis, parse_xepc};
use crate::validation;
use crate::wallet::{Wallet, WalletEntry};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, RwLock};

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
        eprintln!(
            "[rpc] WARNING: explicit from {} has insufficient mature balance ({} ald < {} ald needed), falling back to auto-select",
            from, bal, need
        );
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
        let is_local =
            cfg.rpc_addr.starts_with("127.0.0.1") || cfg.rpc_addr.starts_with("localhost");
        if !is_local {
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
                    let spawned = std::thread::Builder::new()
                        .name("rpc-conn".to_string())
                        .spawn(move || {
                            let _slot = slot; // freed when the thread ends
                            let mut handler = RpcHandler { state };
                            if let Err(e) = handler.handle(stream) {
                                eprintln!("[rpc] connection error: {}", e);
                            }
                        });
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
            "estimatefee" => self.m_estimatefee(),
            "validatemempool" => self.m_validatemempool(),
            "getnonce" => self.m_getnonce(req),

            _ => RpcResponse::err("unknown method"),
        }
    }

    fn m_getnetworkinfo(&self) -> RpcResponse {
        let reg = self.state.peer_registry.lock().unwrap();
        let connected = reg.iter().filter(|p| p.state == "Connected").count();
        RpcResponse::ok(json!({
            "network": self.state.network.name(),
            "magic": self.state.network.magic_hex(),
            "default_port": self.state.network.default_port(),
            "prune_after_height": blockchain::network::PRUNE_AFTER_HEIGHT,
            "assumed_blockchain_size_mb": blockchain::network::ASSUMED_BLOCKCHAIN_SIZE,
            "assumed_chain_state_size_mb": blockchain::network::ASSUMED_CHAIN_STATE_SIZE,
            "p2p_enabled": true,
            "connection_count": connected,
            "min_relay_fee_per_byte": blockchain::MIN_RELAY_FEE_PER_BYTE,
        }))
    }

    fn m_getpeerinfo(&self) -> RpcResponse {
        let reg = self.state.peer_registry.lock().unwrap();
        let peers: Vec<Value> = reg
            .iter()
            .map(|p| {
                json!({
                    "id": p.id,
                    "addr": p.addr,
                    "outbound": p.outbound,
                    "state": p.state,
                })
            })
            .collect();
        RpcResponse::ok(json!(peers))
    }

    /// `addnode "node" "add|remove|onetry"` (same meaning as in Bitcoin Core).
    fn m_addnode(&self, req: &RpcRequest) -> RpcResponse {
        let usage = "usage: addnode \"node\" \"add|remove|onetry\"";
        let node = match req.params.first().and_then(|v| v.as_str()) {
            Some(s) => s,
            None => return RpcResponse::err(usage),
        };
        let command = match req.params.get(1).and_then(|v| v.as_str()) {
            Some(s) => s,
            None => return RpcResponse::err(usage),
        };
        let port = self.state.network.default_port();
        match command {
            "add" => match addnode::add(&self.state.added_nodes, node, port) {
                Ok(_) => RpcResponse::ok(Value::Null),
                Err(e) => RpcResponse::err(&e),
            },
            "remove" => match addnode::remove(&self.state.added_nodes, node, port) {
                Ok(_) => RpcResponse::ok(Value::Null),
                Err(e) => RpcResponse::err(&e),
            },
            "onetry" => match addnode::normalize_node(node, port) {
                Ok(n) => match self
                    .state
                    .network_cmd_tx
                    .blocking_send(NetworkCommand::ConnectOnce(n))
                {
                    Ok(()) => RpcResponse::ok(Value::Null),
                    Err(_) => RpcResponse::err("Error: the network loop is not running"),
                },
                Err(e) => RpcResponse::err(&e),
            },
            _ => RpcResponse::err("addnode command must be one of: add, remove, onetry"),
        }
    }

    /// `getaddednodeinfo ( "node" )`: the added nodes and whether they are connected.
    fn m_getaddednodeinfo(&self, req: &RpcRequest) -> RpcResponse {
        let port = self.state.network.default_port();
        let mut list = addnode::snapshot(&self.state.added_nodes);
        if let Some(filter) = req.params.first().and_then(|v| v.as_str()) {
            let n = match addnode::normalize_node(filter, port) {
                Ok(n) => n,
                Err(e) => return RpcResponse::err(&e),
            };
            list.retain(|x| x.eq_ignore_ascii_case(&n));
            if list.is_empty() {
                return RpcResponse::err("Error: Node has not been added.");
            }
        }
        // Copy the registry first: resolving a name below must not hold its lock.
        let peers: Vec<PeerInfo> = self.state.peer_registry.lock().unwrap().clone();
        let out: Vec<Value> = list
            .iter()
            .map(|node| {
                let addresses: Vec<Value> = addnode::resolve_blocking(node)
                    .iter()
                    .map(|a| {
                        let text = a.to_string();
                        let link = match peers
                            .iter()
                            .find(|p| p.addr == text && p.state != "Disconnected")
                        {
                            Some(p) if p.outbound => "outbound",
                            Some(_) => "inbound",
                            None => "false",
                        };
                        json!({"address": text, "connected": link})
                    })
                    .collect();
                let connected = addresses.iter().any(|a| a["connected"] != json!("false"));
                json!({"addednode": node, "connected": connected, "addresses": addresses})
            })
            .collect();
        RpcResponse::ok(json!(out))
    }

    /// `disconnectnode "address" | nodeid`: close one connection.
    fn m_disconnectnode(&self, req: &RpcRequest) -> RpcResponse {
        let port = self.state.network.default_port();
        let address = req
            .params
            .first()
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty());
        let node_id = req
            .params
            .get(1)
            .and_then(|v| v.as_u64())
            .or_else(|| req.params.first().and_then(|v| v.as_u64()));
        let peers: Vec<PeerInfo> = self.state.peer_registry.lock().unwrap().clone();
        let not_found = "Error: Node not found in connected nodes";
        let cmd = match (address, node_id) {
            (Some(_), Some(_)) => {
                return RpcResponse::err("Only one of address and nodeid should be provided.")
            }
            (None, None) => return RpcResponse::err("Either address or nodeid must be provided."),
            (None, Some(id)) => {
                if !peers.iter().any(|p| p.id == id) {
                    return RpcResponse::err(not_found);
                }
                NetworkCommand::DisconnectId(id)
            }
            (Some(a), None) => {
                let n = match addnode::normalize_node(a, port) {
                    Ok(n) => n,
                    Err(e) => return RpcResponse::err(&e),
                };
                let candidates: Vec<String> = match n.parse::<std::net::SocketAddr>() {
                    Ok(sa) => vec![sa.to_string()],
                    Err(_) => addnode::resolve_blocking(&n)
                        .iter()
                        .map(|x| x.to_string())
                        .collect(),
                };
                match peers
                    .iter()
                    .find(|p| candidates.iter().any(|c| c.eq_ignore_ascii_case(&p.addr)))
                {
                    Some(p) => NetworkCommand::DisconnectAddress(p.addr.clone()),
                    None => return RpcResponse::err(not_found),
                }
            }
        };
        match self.state.network_cmd_tx.blocking_send(cmd) {
            Ok(()) => RpcResponse::ok(Value::Null),
            Err(_) => RpcResponse::err("Error: the network loop is not running"),
        }
    }

    /// `getconnectioncount`: number of connections to other nodes.
    fn m_getconnectioncount(&self) -> RpcResponse {
        let n = self.state.peer_registry.lock().unwrap().len();
        RpcResponse::ok(json!(n))
    }

    fn m_stop(&mut self) -> RpcResponse {
        println!();
        println!("[node] Stopping the running node. Please wait...");
        println!("[node] Saving blockchain data...");

        self.state.interrupt.store(true, Ordering::SeqCst);
        self.state.shutdown.store(true, Ordering::SeqCst);

        let mut chain = self.state.chain.blocking_write();

        if let Err(e) = chain.state.flush() {
            println!("[node] WARNING: Failed to flush state db: {}", e);
        }

        match storage::save_chain(&mut chain) {
            Ok(_) => {
                println!("[node]   blocks     : {}", chain.chain.len());
                println!(
                    "[node]   chainstate : height={} difficulty/nbits={:#010x}",
                    chain.height(),
                    chain.nbits
                );
                println!("[node]   mempool    : {} transactions", chain.mempool.len());
                println!(
                    "[node]   location   : {}",
                    datadir::as_str(&datadir::datadir())
                );
                println!("[node] Blockchain data saved successfully.");
            }
            Err(e) => {
                println!("[node] FAILED to save blockchain: {}", e);
                return RpcResponse::err(&format!("failed to save chain: {}", e));
            }
        }
        drop(chain);

        println!("[node] Closing P2P and RPC connections...");
        println!("[node] Shutdown successful.");
        println!();

        RpcResponse::ok(json!({
            "stopping": true,
            "message": "Stopping the running node. Please wait...",
            "saved": true,
            "status": "Shutdown successful",
        }))
    }

    fn m_getinfo(&self) -> RpcResponse {
        let c = self.state.chain.blocking_read();
        RpcResponse::ok(json!({
            "coin_name": consensus::coin_name(),
            "symbol": consensus::symbol(),
            "unit_name": consensus::UNIT_NAME,
            "unit_symbol": consensus::UNIT_SYMBOL,
            "ald_per_xepc": consensus::ALD_PER_XEPC,
            "version": consensus::version(),
            "protocol_version": consensus::protocol_version(),
            "network": self.state.network.name(),
            "hash_algo": consensus::hash_algo(),
            "signature_algo": consensus::signature_algo(),
            "height": c.height(),
            "chain_len": c.chain.len(),
            "nbits": format!("{:#010x}", c.nbits),
            "difficulty": pow::nbits_to_difficulty(c.nbits),
            "pow_limit": consensus::pow_limit(),
            "circulating_xepc": to_coin(c.circulating_supply()),
            "circulating_ald": to_aldian(c.circulating_supply()),
            "max_supply_xepc": to_coin(consensus::max_supply()),
            "max_supply_ald": to_aldian(consensus::max_supply()),
            "era": c.current_era(),
            "subsidy_halving_interval": consensus::subsidy_halving_interval(),
            "blocks_until_halving": c.blocks_until_halving(),
            "pow_target_spacing_secs": crate::consensus::rules::target_spacing_at(c.height() + 1),
            "pow_target_timespan_secs": crate::consensus::rules::retarget_interval_at(c.height() + 1)
                * crate::consensus::rules::target_spacing_at(c.height() + 1),
            "miner_confirmation_window": consensus::miner_confirmation_window(),
            "difficulty_adjust_interval": crate::consensus::rules::retarget_interval_at(c.height() + 1),
            "mempool_len": c.mempool.len(),
            "mempool_size_bytes": c.mempool_size_bytes(),
            "min_relay_fee_per_byte": blockchain::MIN_RELAY_FEE_PER_BYTE,
            "checkpoints_count": blockchain::checkpoint::list().len(),
            "checkpoints_highest": blockchain::checkpoint::highest(),
            "consensus_fingerprint": self.state.fingerprint(),
            "rules_fingerprint": consensus::rules_fingerprint_for(self.state.network),
            "datadir": datadir::as_str(&datadir::datadir()),
            "total_chainwork": c.total_chainwork().to_string(),
        }))
    }

    fn m_getsupplyinfo(&self) -> RpcResponse {
        let c = self.state.chain.blocking_read();
        let circulating = c.circulating_supply();
        let max_supply = consensus::max_supply();
        let remaining = max_supply.saturating_sub(circulating);

        let percent_mined = if max_supply > 0 {
            (circulating as f64 / max_supply as f64) * 100.0
        } else {
            0.0
        };

        let current_height = c.height();
        let era_interval = consensus::subsidy_halving_interval();
        let current_era = current_height / era_interval;

        let mut remaining_blocks: u64 = 0;
        let mut era_reward = consensus::initial_reward();

        // No era limit: the loop ends when the reward reaches 0 by itself.
        let mut era = current_era;
        loop {
            let blocks_in_era = if era == current_era {
                era_interval - (current_height % era_interval)
            } else {
                era_interval
            };
            remaining_blocks += blocks_in_era;
            era_reward = era_reward.saturating_mul(consensus::reward_reduction_numerator())
                / consensus::reward_reduction_denominator();
            if era_reward == 0 {
                break;
            }
            era += 1;
        }

        RpcResponse::ok(json!({
            "max_supply_xepc": to_coin(max_supply),
            "max_supply_ald": to_aldian(max_supply),
            "circulating_supply_xepc": to_coin(circulating),
            "circulating_supply_ald": to_aldian(circulating),
            "remaining_supply_xepc": to_coin(remaining),
            "remaining_supply_ald": to_aldian(remaining),
            "percent_mined": format!("{:.4}%", percent_mined),
            "current_era": current_era,
            "remaining_blocks_estimate": remaining_blocks,
            "is_max_supply_reached": remaining == 0,
        }))
    }

    fn m_getblockchaininfo(&self) -> RpcResponse {
        let c = self.state.chain.blocking_read();
        let tip = c.chain.last().unwrap();
        RpcResponse::ok(json!({
            "chain": self.state.network.name(),
            "blocks": c.height(),
            "headers": c.height(),
            "bestblockhash": tip.hash,
            "nbits": format!("{:#010x}", c.nbits),
            "difficulty": pow::nbits_to_difficulty(c.nbits),
            "pow_limit": consensus::pow_limit(),
            "mediantime": tip.timestamp,
            "verificationprogress": 1.0,
            "initialblockdownload": false,
            "pruned": false,
            "checkpoints_count": blockchain::checkpoint::list().len(),
            "checkpoints_highest": blockchain::checkpoint::highest(),
            "mempool_len": c.mempool.len(),
            "mempool_size_bytes": c.mempool_size_bytes(),
            "min_relay_fee_per_byte": blockchain::MIN_RELAY_FEE_PER_BYTE,
            "circulating_xepc": to_coin(c.circulating_supply()),
            "circulating_ald": to_aldian(c.circulating_supply()),
            "max_supply_xepc": to_coin(consensus::max_supply()),
            "max_supply_ald": to_aldian(consensus::max_supply()),
            "era": c.current_era(),
            "subsidy_halving_interval": consensus::subsidy_halving_interval(),
            "blocks_until_halving": c.blocks_until_halving(),
            // Interval that applies to the next block (2,400 blocks = 10 hours).
            "difficulty_adjust_interval": crate::consensus::rules::retarget_interval_at(c.height() + 1),
            "retarget_timespan_hours": crate::consensus::rules::retarget_interval_at(c.height() + 1)
                * crate::consensus::rules::target_spacing_at(c.height() + 1)
                / 3600,
            "pow_algorithm": if crate::consensus::rules::xephash_active(c.height() + 1) {
                "xephash"
            } else {
                "sha3-256"
            },
            "xephash_activation_height": crate::consensus::rules::xephash_activation_height(),
            "state_root_activation_height": crate::consensus::rules::state_root_activation_height(),
            "consensus_fingerprint": self.state.fingerprint(),
            "datadir": datadir::as_str(&datadir::datadir()),
            "total_chainwork": c.total_chainwork().to_string(),
        }))
    }

    fn m_getblocktemplate(&self, req: &RpcRequest) -> RpcResponse {
        let mining_address = match req.params.first().and_then(|v| v.as_str()) {
            Some(a) => a.to_string(),
            None => {
                return RpcResponse::err(
                    "getblocktemplate requires a mining address as the first parameter",
                )
            }
        };

        let mut c = self.state.chain.blocking_write();

        if !validation::is_valid_address(&mining_address, &c) {
            return RpcResponse::err("invalid mining address format");
        }

        let next_height = c.height() + 1;
        let subsidy = Blockchain::calculate_reward(next_height);

        let (prev_hash, previous_chainwork, nbits) = {
            let prev = c.chain.last().unwrap();
            (prev.hash.clone(), prev.chainwork, c.nbits)
        };

        // Transactions are selected and simulated on a throw-away state
        // batch (the live state is never touched). The same call yields
        // the post-block state root the miner must commit to.
        let candidates = c.mempool.clone();
        // Stale blocks the new block may include as uncles (their miners are
        // paid out of the subsidy; the state root below already reflects it).
        let forks = crate::storage::load_uncle_candidates(c.height());
        let uncles = c.select_uncles(&forks, next_height);
        let (mempool_snapshot, total_fees, state_root) = match c.build_block_candidate_with_uncles(
            candidates,
            &mining_address,
            next_height,
            subsidy,
            &uncles,
        ) {
            Ok(v) => v,
            Err(e) => return RpcResponse::err(&format!("template failed: {}", e)),
        };
        let uncle_paid = match crate::block::Block::uncles_total_for(subsidy, uncles.len()) {
            Some(v) => v,
            None => return RpcResponse::err("uncle reward overflow"),
        };
        let reward = match subsidy
            .checked_sub(uncle_paid)
            .and_then(|n| n.checked_add(total_fees))
        {
            Some(v) => v,
            None => return RpcResponse::err("block reward overflow"),
        };
        let state_root = if crate::consensus::rules::state_root_active(next_height) {
            state_root
        } else {
            String::new()
        };

        RpcResponse::ok(json!({
            "height": next_height,
            "previous_hash": prev_hash,
            "previous_chainwork": previous_chainwork.to_string(),
            "state_root": state_root,
            "nbits": nbits,
            "mining_address": mining_address,
            "reward_xepc": to_coin(reward),
            "reward_ald": to_aldian(reward),
            "subsidy_xepc": to_coin(subsidy),
            "subsidy_ald": to_aldian(subsidy),
            "total_fees_xepc": to_coin(total_fees),
            "total_fees_ald": to_aldian(total_fees),
            "mempool": mempool_snapshot,
            "uncles": uncles,
            "min_relay_fee_per_byte": blockchain::MIN_RELAY_FEE_PER_BYTE,
        }))
    }

    fn m_submitblock(&mut self, req: &RpcRequest) -> RpcResponse {
        if req.params.is_empty() {
            return RpcResponse::err("submitblock requires a block parameter");
        }
        let block: crate::block::Block = match serde_json::from_value(req.params[0].clone()) {
            Ok(b) => b,
            Err(e) => return RpcResponse::err(&format!("invalid block: {}", e)),
        };

        let mut chain = self.state.chain.blocking_write();
        let prev = chain.chain.last().unwrap().clone();

        if block.previous_hash != prev.hash {
            if chain.chain.iter().any(|b| b.hash == block.previous_hash) {
                println!("[rpc] submitblock: potential reorg detected, calling handle_reorg");
                let result = crate::p2p::sync::SyncState::handle_reorg(&mut chain, block.clone());
                // A reorganization that failed and could not be undone halts the node.
                if let Some(reason) = chain.fault() {
                    crate::p2p::sync::halt_node(reason);
                }
                drop(chain);
                return match result {
                    Ok(_) => {
                        let tx = self.state.network_cmd_tx.clone();
                        let hash = block.hash.clone();
                        let _ = tx.blocking_send(NetworkCommand::BroadcastBlock(hash));
                        RpcResponse::ok(json!({
                            "accepted": true,
                            "height": block.index,
                            "hash": block.hash,
                            "reorg": true,
                        }))
                    }
                    Err(e) => RpcResponse::err(&format!("reorg failed: {}", e)),
                };
            } else {
                return RpcResponse::err("block rejected: parent not found (orphan)");
            }
        }

        // Full validation, including the strict per-transaction overlay
        // checks performed by `validate_block_transactions`. The security
        // comes from the exact reward check, the merkle root, the proof
        // of work, and the per-transaction nonce, balance, and signature
        // validation.
        if let Err(e) = validation::validate_block(&mut chain, &prev, &block) {
            return RpcResponse::err(&format!("block rejected: {}", e));
        }

        // Atomic apply: batch, state-root check, single synced write. On
        // any error nothing was changed.
        if let Err(e) = chain.connect_block(&block) {
            return RpcResponse::err(&format!("block rejected: {}", e));
        }

        chain.chain.push(block.clone());
        chain.adjust_difficulty();
        // SECURITY/USABILITY FIX: only drop transactions that are now stale
        // (mined or nonce already used). The old code cleared the whole
        // mempool, deleting every other user's pending transaction.
        chain.prune_mempool_after_block(); // drops mined entries and entries the sender can no longer afford

        block.log_add_to_wallet();

        if let Err(e) = storage::save_chain(&mut chain) {
            return RpcResponse::err(&format!("failed to save chain: {}", e));
        }

        drop(chain);

        let tx = self.state.network_cmd_tx.clone();
        let hash = block.hash.clone();
        let _ = tx.blocking_send(NetworkCommand::BroadcastBlock(hash));

        RpcResponse::ok(json!({
            "accepted": true,
            "height": block.index,
            "hash": block.hash,
            "txid": block.coinbase_txid,
            "merkle_root": block.merkle_root,
            "mined_at": block.mined_at,
            "mined_for": block.mined_for,
            "nbits": block.nbits,
        }))
    }

    fn m_getbalance(&self, req: &RpcRequest) -> RpcResponse {
        if let Some(addr) = req.params.first().and_then(|v| v.as_str()) {
            let chain = self.state.chain.blocking_read();
            if !validation::is_valid_address(addr, &chain) {
                return RpcResponse::err("invalid address format");
            }
            let height = chain.height();
            let balance = chain.balance_of(addr);
            let mature = chain.mature_balance_at(addr, height);
            let immature = chain.immature_balance_of(addr);
            let nonce = chain.nonce_of(addr);
            drop(chain);
            return RpcResponse::ok(json!({
                "address": addr,
                "balance_xepc": to_coin(balance),
                "balance_ald": to_aldian(balance),
                "mature_balance_xepc": to_coin(mature),
                "mature_balance_ald": to_aldian(mature),
                "immature_balance_xepc": to_coin(immature),
                "immature_balance_ald": to_aldian(immature),
                "nonce": nonce,
            }));
        }

        let w = match Wallet::load_default() {
            Ok(w) => w,
            Err(_) => return RpcResponse::err("wallet not found"),
        };
        let chain = self.state.chain.blocking_read();
        let mut total: u64 = 0;
        for entry in &w.entries {
            total = total.saturating_add(chain.balance_of(&entry.address));
        }
        RpcResponse::ok(json!({
            "wallet_total_balance_xepc": to_coin(total),
            "wallet_total_balance_ald": to_aldian(total),
            "addresses": w.entries.len(),
            "blockchain_height": chain.height(),
        }))
    }

    fn m_getnonce(&self, req: &RpcRequest) -> RpcResponse {
        let addr = match req.params.first().and_then(|v| v.as_str()) {
            Some(a) => a.to_string(),
            None => match Wallet::load_default() {
                Ok(w) => match w.default_address() {
                    Some(e) => e.address.clone(),
                    None => return RpcResponse::err("wallet has no addresses"),
                },
                Err(_) => return RpcResponse::err("wallet not found"),
            },
        };

        let chain = self.state.chain.blocking_read();
        if !validation::is_valid_address(&addr, &chain) {
            return RpcResponse::err("invalid address format");
        }
        drop(chain);

        let chain = self.state.chain.blocking_read();
        RpcResponse::ok(json!({
            "address": addr,
            "nonce": chain.nonce_of(&addr),
            "next_nonce": chain.next_nonce_for(&addr),
        }))
    }

    fn m_getblockhash(&self, req: &RpcRequest) -> RpcResponse {
        let height = match req.params.first().and_then(|v| v.as_u64()) {
            Some(h) => h,
            None => return RpcResponse::err("getblockhash requires a height"),
        };
        let chain = self.state.chain.blocking_read();
        if height as usize >= chain.chain.len() {
            return RpcResponse::err("height out of range");
        }
        RpcResponse::ok(json!(chain.chain[height as usize].hash))
    }

    fn m_getblock(&self, req: &RpcRequest) -> RpcResponse {
        let hash = match req.params.first().and_then(|v| v.as_str()) {
            Some(h) => h,
            None => return RpcResponse::err("getblock requires a hash"),
        };
        let chain = self.state.chain.blocking_read();
        let block = match chain.chain.iter().find(|b| b.hash == hash) {
            Some(b) => b,
            None => return RpcResponse::err("block not found"),
        };
        RpcResponse::ok(json!({
            "nversion": block.nversion,
            "index": block.index,
            "hash": block.hash,
            "previous_hash": block.previous_hash,
            "merkle_root": block.merkle_root,
            "timestamp": block.timestamp,
            "mined_at": block.mined_at,
            "mined_for": block.mined_for,
            "nonce": block.nonce,
            "nbits": block.nbits,
            "reward_xepc": to_coin(block.reward),
            "reward_ald": to_aldian(block.reward),
            "subsidy_xepc": to_coin(block.subsidy),
            "subsidy_ald": to_aldian(block.subsidy),
            "total_fees_xepc": to_coin(block.total_fees),
            "total_fees_ald": to_aldian(block.total_fees),
            "coinbase_txid": block.coinbase_txid,
            "blockchain_size": block.blockchain_size,
            "genesis_output_script": block.genesis_output_script,
            "miner_pubkey": block.miner_pubkey,
            "miner_signature": block.miner_signature,
            "chainwork": block.chainwork.to_string(),
            "transactions": block.transactions,
        }))
    }

    fn m_getblockheader(&self, req: &RpcRequest) -> RpcResponse {
        let hash = match req.params.first().and_then(|v| v.as_str()) {
            Some(h) => h,
            None => return RpcResponse::err("getblockheader requires a hash"),
        };

        let chain = self.state.chain.blocking_read();
        let block = match chain.chain.iter().find(|b| b.hash == hash) {
            Some(b) => b,
            None => return RpcResponse::err("block not found"),
        };

        RpcResponse::ok(json!({
            "hash": block.hash,
            "confirmations": chain.height() - block.index + 1,
            "height": block.index,
            "version": block.nversion,
            "merkleroot": block.merkle_root,
            "time": block.timestamp,
            "mediantime": block.timestamp,
            "nonce": block.nonce,
            "bits": block.nbits,
            "previousblockhash": block.previous_hash,
            "chainwork": block.chainwork.to_string(),
            "nextblockhash": if block.index + 1 < chain.chain.len() as u64 {
                Some(chain.chain[(block.index + 1) as usize].hash.clone())
            } else {
                None
            }
        }))
    }

    fn m_getblockcount(&self) -> RpcResponse {
        let chain = self.state.chain.blocking_read();
        RpcResponse::ok(json!(chain.height()))
    }

    fn m_getbestblockhash(&self) -> RpcResponse {
        let chain = self.state.chain.blocking_read();
        RpcResponse::ok(json!(chain.chain.last().unwrap().hash))
    }

    fn m_getdifficulty(&self) -> RpcResponse {
        let chain = self.state.chain.blocking_read();
        let diff = pow::nbits_to_difficulty(chain.nbits);
        RpcResponse::ok(json!(diff))
    }

    fn m_getchaintips(&self) -> RpcResponse {
        let chain = self.state.chain.blocking_read();
        let mut tips: Vec<Value> = Vec::new();

        // The active tip is always reported first.
        if let Some(tip) = chain.chain.last() {
            tips.push(json!({
                "height": tip.index,
                "hash": tip.hash,
                "branchlen": 0,
                "status": "active",
                "chainwork": tip.chainwork.to_string(),
            }));
        }

        // Report every stored side branch tip. A side branch tip is a
        // stored block whose hash is not referenced as the parent of any
        // other stored block. The branch length is the number of blocks
        // between the tip and the first ancestor that is on the active
        // chain.
        if let Ok(store) = crate::storage::BlockStore::open_default() {
            if let Ok(all) = store.all_entries() {
                // Build a set of every hash that is used as a parent.
                let mut has_child: std::collections::HashSet<String> =
                    std::collections::HashSet::new();
                for entry in &all {
                    if !entry.previous_hash.is_empty() {
                        has_child.insert(entry.previous_hash.clone());
                    }
                }

                // Build a map from hash to entry for ancestor walks.
                let by_hash: std::collections::HashMap<String, crate::storage::BlockIndexEntry> =
                    all.iter().map(|e| (e.hash.clone(), e.clone())).collect();

                for entry in &all {
                    if entry.status != crate::storage::BlockStatus::ValidFork {
                        continue;
                    }
                    if has_child.contains(&entry.hash) {
                        continue;
                    }

                    // Walk back until we reach a block on the active
                    // chain, counting the branch length.
                    let mut branchlen = 0u64;
                    let mut cursor = Some(entry.clone());
                    let mut reaches_active = false;
                    while let Some(current) = cursor {
                        if chain.chain.iter().any(|b| b.hash == current.hash) {
                            reaches_active = true;
                            break;
                        }
                        branchlen += 1;
                        cursor = by_hash.get(&current.previous_hash).cloned();
                    }

                    if !reaches_active {
                        // Orphan branch whose ancestor is not on the
                        // active chain. Report it as an unknown fork.
                        tips.push(json!({
                            "height": entry.height,
                            "hash": entry.hash,
                            "branchlen": branchlen,
                            "status": "unknown-fork",
                            "chainwork": entry.chainwork.to_string(),
                        }));
                        continue;
                    }

                    tips.push(json!({
                        "height": entry.height,
                        "hash": entry.hash,
                        "branchlen": branchlen,
                        "status": "valid-fork",
                        "chainwork": entry.chainwork.to_string(),
                    }));
                }
            }
        }

        RpcResponse::ok(json!(tips))
    }

    fn m_getgenesishash(&self) -> RpcResponse {
        let chain = self.state.chain.blocking_read();
        match chain.chain.first() {
            Some(g) => RpcResponse::ok(json!(g.hash)),
            None => RpcResponse::err("chain is empty"),
        }
    }

    fn m_getgenesis(&self) -> RpcResponse {
        let chain = self.state.chain.blocking_read();
        match chain.chain.first() {
            Some(g) => RpcResponse::ok(json!({
                "nversion": g.nversion,
                "hash": g.hash,
                "index": g.index,
                "timestamp": g.timestamp,
                "mined_at": g.mined_at,
                "previous_hash": g.previous_hash,
                "merkle_root": g.merkle_root,
                "nonce": g.nonce,
                "nbits": g.nbits,
                "reward_xepc": to_coin(g.reward),
                "reward_ald": to_aldian(g.reward),
                "subsidy_xepc": to_coin(g.subsidy),
                "subsidy_ald": to_aldian(g.subsidy),
                "total_fees_xepc": to_coin(g.total_fees),
                "total_fees_ald": to_aldian(g.total_fees),
                "coinbase_txid": g.coinbase_txid,
                "blockchain_size": g.blockchain_size,
                "genesis_output_script": g.genesis_output_script,
                "network": self.state.network.name(),
                "consensus_fingerprint": self.state.fingerprint(),
                "transactions": g.transactions,
                "chainwork": g.chainwork.to_string(),
            })),
            None => RpcResponse::err("chain is empty"),
        }
    }

    fn m_verifychain(&self) -> RpcResponse {
        let mut chain = self.state.chain.blocking_write();
        match validation::validate_chain(&mut chain) {
            Ok(_) => RpcResponse::ok(json!({
                "valid": true,
                "blocks_checked": chain.chain.len(),
                "height": chain.height(),
                "nbits": format!("{:#010x}", chain.nbits),
                "pow_limit": consensus::pow_limit(),
                "signature_algo": consensus::signature_algo(),
                "checkpoints_count": blockchain::checkpoint::list().len(),
                "consensus_fingerprint": self.state.fingerprint(),
            })),
            Err(e) => RpcResponse::ok(json!({
                "valid": false,
                "code": e.code,
                "message": e.message,
                "blocks_checked": chain.chain.len(),
                "height": chain.height(),
            })),
        }
    }

    fn m_getrawtransaction(&self, req: &RpcRequest) -> RpcResponse {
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

    fn m_decoderawtransaction(&self, req: &RpcRequest) -> RpcResponse {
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

    fn m_testmempoolaccept(&self, req: &RpcRequest) -> RpcResponse {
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

    fn m_getmempoolinfo(&self) -> RpcResponse {
        let chain = self.state.chain.blocking_read();
        let txs = &chain.mempool;
        let count = txs.len();
        let mut total_amount: u64 = 0;
        let mut total_fee: u64 = 0;
        for tx in txs {
            total_amount = total_amount.saturating_add(tx.amount);
            total_fee = total_fee.saturating_add(tx.fee);
        }
        let avg_fee = if count > 0 {
            total_fee / count as u64
        } else {
            0
        };
        RpcResponse::ok(json!({
            "size": count,
            "size_bytes": chain.mempool_size_bytes(),
            "max_size_bytes": blockchain::MAX_MEMPOOL_SIZE_BYTES,
            "min_relay_fee_per_byte": blockchain::MIN_RELAY_FEE_PER_BYTE,
            "total_amount_xepc": to_coin(total_amount),
            "total_amount_ald": to_aldian(total_amount),
            "total_fee_xepc": to_coin(total_fee),
            "total_fee_ald": to_aldian(total_fee),
            "avg_fee_xepc": to_coin(avg_fee),
            "avg_fee_ald": to_aldian(avg_fee),
            "default_fee_xepc": to_coin(DEFAULT_FEE_XEPC),
            "default_fee_ald": to_aldian(DEFAULT_FEE_XEPC),
            "max_txs": blockchain::MEMPOOL_MAX_TXS,
            "block_capacity_txs": crate::consensus::rules::max_tx_per_block_at(chain.height() + 1),
            "next_block_fee_rate_ald_per_byte": chain.next_block_fee_rate(),
        }))
    }

    /// Fee estimate (`estimatefee`): the default 0.01 XEPC
    /// while the next block has room, higher when the mempool is congested.
    fn m_estimatefee(&self) -> RpcResponse {
        let chain = self.state.chain.blocking_read();
        let rate = chain.next_block_fee_rate();
        let fee = chain.suggested_fee(blockchain::TYPICAL_TX_SIZE_BYTES);
        RpcResponse::ok(json!({
            "default_fee_xepc": to_coin(DEFAULT_FEE_XEPC),
            "default_fee_ald": to_aldian(DEFAULT_FEE_XEPC),
            "next_block_fee_rate_ald_per_byte": rate,
            "suggested_fee_xepc": to_coin(fee),
            "suggested_fee_ald": to_aldian(fee),
            "typical_tx_size_bytes": blockchain::TYPICAL_TX_SIZE_BYTES,
            "mempool_txs": chain.mempool.len(),
            "block_capacity_txs": crate::consensus::rules::max_tx_per_block_at(chain.height() + 1),
            "congested": rate > 0,
        }))
    }

    fn m_validatemempool(&self) -> RpcResponse {
        let chain = self.state.chain.blocking_read();
        let errors = validation::validate_mempool(&chain);
        let items: Vec<Value> = errors
            .iter()
            .map(|e| json!({"code": e.code, "message": e.message}))
            .collect();
        RpcResponse::ok(json!({
            "valid": items.is_empty(),
            "mempool_len": chain.mempool.len(),
            "errors": items,
        }))
    }

    fn m_generatetoaddress(&mut self, req: &RpcRequest) -> RpcResponse {
        let n = match req.params.first().and_then(|v| v.as_u64()) {
            Some(n) => n,
            None => return RpcResponse::err("generatetoaddress requires a block count"),
        };
        let addr = match req.params.get(1).and_then(|v| v.as_str()) {
            Some(a) => a.to_string(),
            None => return RpcResponse::err("generatetoaddress requires an address"),
        };

        {
            let chain = self.state.chain.blocking_read();
            if !validation::is_valid_address(&addr, &chain) {
                return RpcResponse::err("invalid address format");
            }
            drop(chain);
        }

        self.state.interrupt.store(false, Ordering::SeqCst);

        let mut hashes: Vec<String> = Vec::new();

        for _ in 0..n {
            if self.state.interrupt.load(Ordering::SeqCst) {
                println!("[rpc] generatetoaddress interrupted by stop");
                break;
            }

            let (
                next_index,
                prev_hash,
                subsidy,
                nbits,
                valid_txs,
                previous_chainwork,
                total_fees,
                state_root,
                uncles,
            ) = {
                let mut chain = self.state.chain.blocking_write();
                let prev = chain.chain.last().unwrap().clone();
                let next_index = match prev.index.checked_add(1) {
                    Some(v) => v,
                    None => return RpcResponse::err("block index overflow"),
                };
                let subsidy = Blockchain::calculate_reward(next_index);

                if chain.circulating_supply().saturating_add(subsidy) > consensus::max_supply() {
                    return RpcResponse::err("max supply reached");
                }

                // Selection and the state root are computed on a throw-away
                // batch. The live state and the mempool stay untouched
                // while the (long) proof of work runs, so an interrupt or
                // crash cannot leave a half-applied block behind.
                let candidates = chain.mempool.clone();
                // Include stale blocks as uncles when the rules allow it.
                let forks = crate::storage::load_uncle_candidates(chain.height());
                let uncles = chain.select_uncles(&forks, next_index);
                let (valid_txs, total_fees, root) = match chain.build_block_candidate_with_uncles(
                    candidates, &addr, next_index, subsidy, &uncles,
                ) {
                    Ok(v) => v,
                    Err(e) => return RpcResponse::err(&format!("failed to build block: {}", e)),
                };

                (
                    next_index,
                    prev.hash,
                    subsidy,
                    chain.nbits,
                    valid_txs,
                    prev.chainwork,
                    total_fees,
                    root,
                    uncles,
                )
            };

            let mut block = match crate::block::Block::new_for(
                next_index,
                prev_hash,
                subsidy,
                total_fees,
                nbits,
                valid_txs,
                addr.clone(),
                previous_chainwork,
            ) {
                Ok(b) => b.with_uncles(uncles).with_state_root(state_root),
                Err(e) => {
                    return RpcResponse::err(&format!("failed to create block: {}", e));
                }
            };

            if !pow::mine_interruptible(&mut block, nbits, Some(&self.state.interrupt)) {
                println!("[rpc] mining interrupted at height {}", next_index);
                break;
            }

            {
                let mut chain = self.state.chain.blocking_write();
                if chain.chain.last().map(|t| t.hash.as_str()) != Some(block.previous_hash.as_str())
                {
                    println!("[rpc] tip changed while mining; discarding block");
                    continue;
                }
                if let Err(e) = chain.connect_block(&block) {
                    return RpcResponse::err(&format!("block rejected: {}", e));
                }
                chain.chain.push(block.clone());
                chain.adjust_difficulty();
                chain.prune_mempool_after_block(); // drops mined entries and entries the sender can no longer afford
                block.log_add_to_wallet();
                if let Err(e) = storage::save_chain(&mut chain) {
                    return RpcResponse::err(&format!("failed to save chain: {}", e));
                }
            }

            let tx = self.state.network_cmd_tx.clone();
            let hash = block.hash.clone();
            let _ = tx.blocking_send(NetworkCommand::BroadcastBlock(hash));

            hashes.push(block.hash.clone());
        }

        RpcResponse::ok(json!(hashes))
    }

    fn m_sendtoaddress(&mut self, req: &RpcRequest) -> RpcResponse {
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
            Err(_) => return RpcResponse::err("wallet not found"),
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

        let fee: u64 = if let Some(custom) = req.params.get(3).and_then(|v| v.as_u64()) {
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

        let nonce = {
            let chain = self.state.chain.blocking_read();
            chain.next_nonce_for(&entry.address)
        };

        let mut tx = Transaction::new(&entry.address, &to, amount_ald, fee, nonce);
        // With key rotation the registry is never active, so this is always
        // true: every transaction carries its own 32 byte public key.
        let include_key = {
            let c = self.state.chain.blocking_read();
            let next_h = c.height().saturating_add(1);
            !(crate::consensus::rules::pubkey_registry_active(next_h)
                && c.state.get_pubkey(&entry.address).is_some())
        };
        if let Err(e) = tx.sign_opt(&entry.secret, include_key) {
            return RpcResponse::err(&format!("failed to sign: {}", e));
        }
        let txid = tx.txid.clone();

        let mut chain = self.state.chain.blocking_write();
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
        // This prevents the LevelDB `.log` file from bloating unnecessarily.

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

    fn m_sendmessage(&mut self, req: &RpcRequest) -> RpcResponse {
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
            Err(_) => return RpcResponse::err("wallet not found"),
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

        let from_address: String = if req.params.len() >= 2 {
            match req.params[1].as_str() {
                Some(a) => a.to_string(),
                None => return RpcResponse::err("invalid from address"),
            }
        } else {
            match wallet.default_address() {
                Some(e) => e.address.clone(),
                None => return RpcResponse::err("wallet has no addresses"),
            }
        };

        let fee: u64 = if let Some(custom) = req.params.get(2).and_then(|v| v.as_u64()) {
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

        let nonce = {
            let chain = self.state.chain.blocking_read();
            chain.next_nonce_for(&entry.address)
        };

        let mut tx = match Transaction::new_message(&entry.address, fee, nonce, &message) {
            Ok(tx) => tx,
            Err(e) => return RpcResponse::err(&format!("failed to build message tx: {}", e)),
        };

        // With key rotation the registry is never active, so this is always
        // true: every transaction carries its own 32 byte public key.
        let include_key = {
            let c = self.state.chain.blocking_read();
            let next_h = c.height().saturating_add(1);
            !(crate::consensus::rules::pubkey_registry_active(next_h)
                && c.state.get_pubkey(&entry.address).is_some())
        };
        if let Err(e) = tx.sign_opt(&entry.secret, include_key) {
            return RpcResponse::err(&format!("failed to sign: {}", e));
        }
        let txid = tx.txid.clone();

        let mut chain = self.state.chain.blocking_write();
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

    fn m_getmessages(&self, req: &RpcRequest) -> RpcResponse {
        let filter_addr = req
            .params
            .first()
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let start_height = req.params.get(1).and_then(|v| v.as_u64()).unwrap_or(0);
        let end_height = req.params.get(2).and_then(|v| v.as_u64());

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

    fn m_getcreatewallet(&mut self) -> RpcResponse {
        if let Err(e) = datadir::ensure_dirs() {
            return RpcResponse::err(&format!("failed to prepare datadir: {}", e));
        }

        let mut w = Wallet::load_default().unwrap_or_else(|_| Wallet {
            entries: Vec::new(),
            created_at: now_millis(),
            encrypted: false,
            salt: String::new(),
            nonce: String::new(),
            cached_password: None,
        });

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

        let addr = w.add_new_address("default".to_string());
        let entry = w.get_entry(&addr).unwrap().clone();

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

    fn m_getcreatewalletbech32(&mut self) -> RpcResponse {
        if let Err(e) = datadir::ensure_dirs() {
            return RpcResponse::err(&format!("failed to prepare datadir: {}", e));
        }

        let mut w = Wallet::load_default().unwrap_or_else(|_| Wallet {
            entries: Vec::new(),
            created_at: now_millis(),
            encrypted: false,
            salt: String::new(),
            nonce: String::new(),
            cached_password: None,
        });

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

        let kp = KeyPair::generate().expect("keypair generation failed");
        let address = address::address_from_public_key_bech32(&kp.public_key)
            .expect("bech32 address generation failed");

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

    fn m_walletpassphrase(&mut self, req: &RpcRequest) -> RpcResponse {
        let pass = match req.params.first().and_then(|v| v.as_str()) {
            Some(p) => p.to_string(),
            None => return RpcResponse::err("walletpassphrase requires a password"),
        };

        let w = match Wallet::load_default() {
            Ok(w) => w,
            Err(_) => return RpcResponse::err("wallet not found"),
        };

        // Optional second parameter: seconds until the wallet locks again, like
        // Bitcoin's `walletpassphrase`. Without it the wallet stays unlocked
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
    fn m_walletlock(&mut self) -> RpcResponse {
        self.state
            .wallet_unlock_generation
            .fetch_add(1, Ordering::SeqCst);
        *self.state.wallet_password.blocking_write() = None;
        RpcResponse::ok(json!({ "message": "wallet locked" }))
    }

    fn m_dumpprivkey(&self, req: &RpcRequest) -> RpcResponse {
        let target = match req.params.first().and_then(|v| v.as_str()) {
            Some(a) => a.to_string(),
            None => return RpcResponse::err("dumpprivkey requires an address"),
        };

        let mut w = match Wallet::load_default() {
            Ok(w) => w,
            Err(_) => return RpcResponse::err("wallet not found"),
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

    fn m_dumpwallet(&self) -> RpcResponse {
        let mut w = match Wallet::load_default() {
            Ok(w) => w,
            Err(_) => return RpcResponse::err("wallet not found"),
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

impl RpcHandler {
    /// Print a whole checkpoint table for the active chain: one entry every
    /// `interval` blocks (default 1000), only blocks buried by at least
    /// `depth` confirmations (default 100). Paste the lines into the list of
    /// the network in `blockchain::checkpoint`.
    fn m_generatecheckpoints(&self, req: &RpcRequest) -> RpcResponse {
        let interval = req
            .params
            .first()
            .and_then(|v| v.as_u64())
            .unwrap_or(1000)
            .max(10);
        let depth = req.params.get(1).and_then(|v| v.as_u64()).unwrap_or(100);
        let chain = self.state.chain.blocking_read();
        let tip = chain.height();
        let mut lines: Vec<String> = Vec::new();
        let mut h = interval;
        while h.saturating_add(depth) <= tip {
            if let Some(b) = chain.chain.get(h as usize) {
                lines.push(format!(
                    "Checkpoint {{ height: {}, hash: \"{}\" }},",
                    b.index, b.hash
                ));
            }
            h = match h.checked_add(interval) {
                Some(v) => v,
                None => break,
            };
        }
        RpcResponse::ok(json!({
            "network": crate::consensus::spec::current_network().name(),
            "tip": tip,
            "count": lines.len(),
            "lines": lines,
        }))
    }

    /// Print a checkpoint line for a deep block of the active chain, ready to
    /// paste into `blockchain::checkpoint` (default: 1000 blocks below the tip).
    fn m_getcheckpoint(&self, req: &RpcRequest) -> RpcResponse {
        let chain = self.state.chain.blocking_read();
        let tip = chain.height();
        let height = req
            .params
            .first()
            .and_then(|v| v.as_u64())
            .unwrap_or_else(|| tip.saturating_sub(1000));
        if height == 0 || height > tip {
            return RpcResponse::err("height must be between 1 and the chain tip");
        }
        match chain.chain.get(height as usize) {
            Some(b) => RpcResponse::ok(json!({
                "height": b.index,
                "hash": b.hash,
                "rust_line": format!("Checkpoint {{ height: {}, hash: \"{}\" }},", b.index, b.hash),
                "confirmations": tip - b.index,
                "hint": "paste the line into the checkpoint list of this network in src/blockchain.rs",
            })),
            None => RpcResponse::err("block not found"),
        }
    }
}

fn m_getcheckpoints() -> RpcResponse {
    // The genesis block is checkpoint 0 and is always enforced.
    let mut items: Vec<Value> = vec![json!({
        "height": 0,
        "hash": blockchain::checkpoint::genesis_hash(),
        "genesis": true,
    })];
    items.extend(
        blockchain::checkpoint::list()
            .iter()
            .map(|c| json!({"height": c.height, "hash": c.hash})),
    );
    RpcResponse::ok(json!(items))
}

fn m_getlistwallet(chain_arc: Arc<RwLock<Blockchain>>) -> RpcResponse {
    let w = match Wallet::load_default() {
        Ok(w) => w,
        Err(_) => return RpcResponse::err("wallet not found"),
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

fn m_importprivkey(req: &RpcRequest) -> RpcResponse {
    let secret = match req.params.first().and_then(|v| v.as_str()) {
        Some(s) => s.to_string(),
        None => return RpcResponse::err("importprivkey requires a private key"),
    };

    if secret.len() != 64 || !secret.chars().all(|c| c.is_ascii_hexdigit()) {
        return RpcResponse::err("private key must be 64 hexadecimal characters");
    }

    let mut w = Wallet::load_default().unwrap_or_else(|_| Wallet {
        entries: Vec::new(),
        created_at: now_millis(),
        encrypted: false,
        salt: String::new(),
        nonce: String::new(),
        cached_password: None,
    });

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

    if w.get_entry(&legacy_addr).is_none() {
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

    if w.get_entry(&bech32_addr).is_none() {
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
        Ok(_) => RpcResponse::ok(json!({
            "legacy_address": legacy_addr,
            "bech32_address": bech32_addr,
            "public_key": public_key_hex,
        })),
        Err(e) => RpcResponse::err(&format!("failed to save wallet: {}", e)),
    }
}

fn m_encryptwallet(req: &RpcRequest) -> RpcResponse {
    let pass = match req.params.first().and_then(|v| v.as_str()) {
        Some(p) => p.to_string(),
        None => return RpcResponse::err("encryptwallet requires a password"),
    };

    if pass.is_empty() {
        return RpcResponse::err("the password must not be empty");
    }

    let mut w = match Wallet::load_default() {
        Ok(w) => w,
        Err(_) => return RpcResponse::err("wallet not found"),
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

fn m_getaddressinfo(req: &RpcRequest) -> RpcResponse {
    let addr = match req.params.first().and_then(|v| v.as_str()) {
        Some(a) => a.to_string(),
        None => return RpcResponse::err("getaddressinfo requires an address"),
    };

    let w = match Wallet::load_default() {
        Ok(w) => w,
        Err(_) => return RpcResponse::err("wallet not found"),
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

fn m_setlabel(req: &RpcRequest) -> RpcResponse {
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
        Err(_) => return RpcResponse::err("wallet not found"),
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

fn m_backupwallet(req: &RpcRequest) -> RpcResponse {
    let dest = match req.params.first().and_then(|v| v.as_str()) {
        Some(d) => d.to_string(),
        None => return RpcResponse::err("backupwallet requires a destination path"),
    };

    let src = datadir::wallet_path();
    if !src.exists() {
        return RpcResponse::err("wallet file does not exist");
    }

    match std::fs::copy(&src, &dest) {
        Ok(_) => RpcResponse::ok(json!({
            "source": datadir::as_str(&src),
            "destination": dest,
        })),
        Err(e) => RpcResponse::err(&format!("backup failed: {}", e)),
    }
}

fn m_getaddtowallet() -> RpcResponse {
    let w = match Wallet::load_default() {
        Ok(w) => w,
        Err(_) => return RpcResponse::err("wallet not found"),
    };

    match w.default_address() {
        Some(entry) => RpcResponse::ok(json!({
            "address": entry.address,
            "label": entry.label,
        })),
        None => RpcResponse::err("wallet has no addresses"),
    }
}

fn m_getaddtoaddress(req: &RpcRequest) -> RpcResponse {
    let addr = match req.params.first().and_then(|v| v.as_str()) {
        Some(a) => a.to_string(),
        None => return RpcResponse::err("getaddtoaddress requires an address"),
    };

    RpcResponse::ok(json!({
        "mining_address": addr,
    }))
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
