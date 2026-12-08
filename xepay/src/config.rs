// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Configuration file parsing and persistence.

use crate::consensus::spec::{self, Network};
use crate::datadir;
use serde::{Deserialize, Serialize};
use std::sync::{Mutex, MutexGuard};

/// Default for `rpcmaxconnections`.
pub const DEFAULT_RPC_MAX_CONNECTIONS: usize = 64;
/// Largest accepted `rpcmaxconnections` (one thread per connection).
pub const MAX_RPC_MAX_CONNECTIONS: usize = 1024;

fn default_rpc_max_connections() -> usize {
    DEFAULT_RPC_MAX_CONNECTIONS
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub network: Network,
    pub rpc_addr: String,
    /// `rpcuser` / `rpcpassword`: RPC login next to the cookie file (empty = cookie only).
    #[serde(default)]
    pub rpc_user: String,
    #[serde(default)]
    pub rpc_password: String,
    /// `rpcmaxconnections`: how many RPC connections the node serves at the same
    /// time. Further connections are answered with HTTP 503 and closed.
    #[serde(default = "default_rpc_max_connections")]
    pub rpc_max_connections: usize,
    pub listen_addr: String,
    pub bootstrap: Vec<String>,
    /// `addnode=host[:port]` lines: nodes to keep a connection to (like Bitcoin Core).
    #[serde(default)]
    pub addnode: Vec<String>,
    pub mining_address: String,
    pub created_at: u128,
    pub protocol_version: u32,
}

impl Config {
    pub fn new() -> Self {
        let network = spec::current_network();
        Config {
            network,
            rpc_addr: format!("127.0.0.1:{}", network.default_rpc_port()),
            rpc_user: String::new(),
            rpc_password: String::new(),
            rpc_max_connections: DEFAULT_RPC_MAX_CONNECTIONS,
            listen_addr: format!("0.0.0.0:{}", network.default_port()),
            bootstrap: Vec::new(),
            addnode: Vec::new(),
            mining_address: "XEPCMINERDEFAULT".to_string(),
            created_at: crate::utils::now_millis(),
            protocol_version: crate::blockchain::protocol_version(),
        }
    }

    pub fn default_path() -> String {
        datadir::as_str(&datadir::config_path())
    }

    /// The configuration file (or the defaults) with the command line
    /// options on top: an option such as `-rpcport=` beats the file.
    pub fn load_or_default() -> Self {
        let mut cfg = Self::load_without_overrides();
        for (key, value) in cli_overrides().iter() {
            cfg.apply_key(key, value);
        }
        cfg
    }

    /// The configuration file (or the defaults) only, without command line options.
    pub fn load_without_overrides() -> Self {
        let path = Self::default_path();
        let data = match std::fs::read_to_string(&path) {
            Ok(d) => d,
            Err(_) => return Config::new(),
        };
        Config::parse(&data)
    }

    pub fn parse(data: &str) -> Self {
        let mut cfg = Config::new();

        for line in data.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }

            let (key, value) = match line.split_once('=') {
                Some(kv) => kv,
                None => continue,
            };

            let key = key.trim();
            let value = value.trim().trim_matches('"');

            cfg.apply_key(key, value);
        }
        cfg
    }

    /// Apply one `key=value` setting (a line of the configuration file or a
    /// command line option such as `-rpcport=7554`).
    pub fn apply_key(&mut self, key: &str, value: &str) {
        let cfg = self;
        match key {
            "network" => {
                if let Some(n) = Network::from_name(value) {
                    cfg.network = n;
                    // Recompute ports from the network unless
                    // overridden later in the file.
                    cfg.rpc_addr = format!("127.0.0.1:{}", n.default_rpc_port());
                    cfg.listen_addr = format!("0.0.0.0:{}", n.default_port());
                }
            }
            // The port keeps the host that is set already (`rpcbind`).
            "rpcport" => cfg.rpc_addr = with_port(&cfg.rpc_addr, "127.0.0.1", value),
            "rpcuser" => cfg.rpc_user = value.to_string(),
            "rpcpassword" => cfg.rpc_password = value.to_string(),
            // A value outside 1..=MAX_RPC_MAX_CONNECTIONS (or not a number) is ignored.
            "rpcmaxconnections" => {
                if let Ok(n) = value.parse::<usize>() {
                    if (1..=MAX_RPC_MAX_CONNECTIONS).contains(&n) {
                        cfg.rpc_max_connections = n;
                    }
                }
            }
            "rpcbind" => {
                // `host:port`, or a bare IP address that keeps the current port.
                cfg.rpc_addr = match value.parse::<std::net::IpAddr>() {
                    Ok(ip) => {
                        let port = cfg.rpc_addr.rsplit(':').next().unwrap_or("");
                        match ip {
                            std::net::IpAddr::V4(_) => format!("{}:{}", ip, port),
                            std::net::IpAddr::V6(_) => format!("[{}]:{}", ip, port),
                        }
                    }
                    Err(_) => value.to_string(),
                };
            }
            "port" => cfg.listen_addr = with_port(&cfg.listen_addr, "0.0.0.0", value),
            "listen" => cfg.listen_addr = normalize_listen_addr(value),
            "bootstrap" => cfg.bootstrap.push(value.to_string()),
            "addnode" => cfg.addnode.push(value.to_string()),
            "miningaddress" => cfg.mining_address = value.to_string(),
            "protocolversion" => {
                if let Ok(v) = value.parse::<u32>() {
                    cfg.protocol_version = v;
                }
            }
            _ => {}
        }
    }

    pub fn save_default(&self) -> std::io::Result<()> {
        datadir::ensure_dirs()?;
        self.save_to(std::path::Path::new(&Self::default_path()))
    }

    /// Write the configuration to `path` (see `save_default`).
    pub fn save_to(&self, path: &std::path::Path) -> std::io::Result<()> {
        let rpcport = self.rpc_addr.rsplit(':').next().unwrap_or("7554");
        let port = self.listen_addr.rsplit(':').next().unwrap_or("7555");

        let mut out = String::new();
        out.push_str("# XEPAY configuration\n");
        out.push_str(&format!("network={}\n", self.network.name()));
        out.push_str(&format!("rpcport={}\n", rpcport));
        if !self.rpc_password.is_empty() {
            out.push_str(&format!("rpcuser={}\n", self.rpc_user));
            out.push_str(&format!("rpcpassword={}\n", self.rpc_password));
        }
        if self.rpc_max_connections != DEFAULT_RPC_MAX_CONNECTIONS {
            out.push_str(&format!("rpcmaxconnections={}\n", self.rpc_max_connections));
        }
        out.push_str(&format!("port={}\n", port));
        out.push_str(&format!("listen={}\n", self.listen_addr));
        out.push_str(&format!("miningaddress={}\n", self.mining_address));
        out.push_str(&format!("protocolversion={}\n", self.protocol_version));

        for b in &self.bootstrap {
            out.push_str(&format!("bootstrap={}\n", b));
        }
        for n in &self.addnode {
            out.push_str(&format!("addnode={}\n", n));
        }

        // The file may hold `rpcpassword`: it is created owner-only (0600 on
        // Unix) from the first byte and replaced atomically, so there is no
        // moment where the secret is readable by other users and a crash never
        // leaves a half-written file. On Windows the file inherits the
        // permissions of the data directory (no mode bits exist there).
        crate::datadir::write_atomic(path, out.as_bytes(), !self.rpc_password.is_empty())
    }
}

impl Default for Config {
    fn default() -> Self {
        Self::new()
    }
}

/// `addr` with its port replaced by `port` (the host is kept; `default_host`
/// is used when `addr` has none).
fn with_port(addr: &str, default_host: &str, port: &str) -> String {
    let host = match addr.rsplit_once(':') {
        Some((h, _)) if !h.is_empty() => h,
        _ => default_host,
    };
    format!("{}:{}", host, port)
}

fn normalize_listen_addr(value: &str) -> String {
    if value.starts_with('/') {
        let parts: Vec<&str> = value.trim_start_matches('/').split('/').collect();
        if parts.len() >= 4 {
            let proto = parts[0];
            let ip = parts[1];
            let port = parts[3];
            if (proto == "ip4" || proto == "ip6") && parts[2] == "tcp" {
                if proto == "ip6" {
                    return format!("[{}]:{}", ip, port);
                }
                return format!("{}:{}", ip, port);
            }
        }
        return format!("0.0.0.0:{}", spec::current_network().default_port());
    }
    value.to_string()
}

// ----------------------------------------------------------------------
// Command line options that override the configuration file
// ----------------------------------------------------------------------

static CLI_OVERRIDES: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

fn cli_overrides() -> MutexGuard<'static, Vec<(String, String)>> {
    CLI_OVERRIDES.lock().unwrap_or_else(|e| e.into_inner())
}

/// Handle a configuration option given on the command line (`-rpcport=7554`,
/// `--addnode=host:7555`, ...). Returns `Ok(true)` when `arg` was one of them,
/// `Ok(false)` when it is something else, and `Err` for a bad value.
/// Supported: `rpcport`, `rpcbind`, `rpcuser`, `rpcpassword`, `rpcmaxconnections`, `port`, `listen`,
/// `bind` (same as `listen`), `addnode`, `bootstrap`, `miningaddress`.
pub fn apply_cli_option(arg: &str) -> Result<bool, String> {
    let stripped = match arg.strip_prefix("--").or_else(|| arg.strip_prefix('-')) {
        Some(s) => s,
        None => return Ok(false),
    };
    let (key, value) = match stripped.split_once('=') {
        Some(kv) => kv,
        None => return Ok(false),
    };
    let value = value.trim().trim_matches('"');
    let key = match key {
        "rpcport" | "rpcbind" | "rpcuser" | "rpcpassword" | "rpcmaxconnections" | "port"
        | "listen" | "addnode" | "bootstrap" | "miningaddress" => key,
        "bind" => "listen",
        _ => return Ok(false),
    };
    if value.is_empty() {
        return Err(format!("option -{} needs a value", key));
    }
    if (key == "rpcport" || key == "port") && !matches!(value.parse::<u16>(), Ok(p) if p > 0) {
        return Err(format!(
            "option -{}: '{}' is not a valid port (1-65535)",
            key, value
        ));
    }
    if key == "rpcmaxconnections"
        && !matches!(value.parse::<usize>(), Ok(n) if (1..=MAX_RPC_MAX_CONNECTIONS).contains(&n))
    {
        return Err(format!(
            "option -{}: '{}' is not valid (1-{})",
            key, value, MAX_RPC_MAX_CONNECTIONS
        ));
    }
    cli_overrides().push((key.to_string(), value.to_string()));
    Ok(true)
}
