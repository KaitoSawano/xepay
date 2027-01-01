// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Data directory layout and path helpers.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::consensus::spec;

pub const BLOCKS_DIR: &str = "blocks";
pub const CHAINSTATE_DIR: &str = "chainstate";
pub const UNDO_DIR: &str = "undo";
pub const WALLET_FILE: &str = "wallet.dat";
pub const CONFIG_FILE: &str = "xepay.conf";
pub const PEERS_FILE: &str = "peers.json";
pub const MEMPOOL_FILE: &str = "mempool.json";
pub const DEBUG_LOG: &str = "debug.log";
pub const BLOCK_FILE_PREFIX: &str = "blk";
pub const PEER_ID_FILE: &str = "peer_id";
pub const COOKIE_FILE: &str = ".cookie";
pub const STATE_DB_DIR: &str = "state_db";
pub const PID_FILE: &str = "xepayd.pid";

static LOG_MUTEX: Mutex<()> = Mutex::new(());

/// Operating-system families that have their own default data directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    /// Linux, the BSDs and every other Unix: `~/.xepay`.
    Unix,
    /// macOS: `~/Library/Application Support/Xepay`.
    MacOs,
    /// Windows: `%APPDATA%\Xepay`.
    Windows,
}

impl Platform {
    /// The platform this binary was built for.
    pub fn current() -> Platform {
        if cfg!(target_os = "macos") {
            Platform::MacOs
        } else if cfg!(windows) {
            Platform::Windows
        } else {
            Platform::Unix
        }
    }
}

/// Folder name used on macOS and Windows: the Unix name without its leading dot and
/// with a capital first letter (`.xepay-testnet` becomes `Xepay-testnet`).
pub fn platform_dir_name(unix_name: &str) -> String {
    let trimmed = unix_name.trim_start_matches('.');
    let mut chars = trimmed.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Default data directory when neither `-datadir` nor `XEPC_DATADIR` is set. It follows the
/// usual place of each operating system, like the reference coins:
///
/// | Platform | Mainnet |
/// |---|---|
/// | Linux and other Unix | `~/.xepay` |
/// | macOS | `~/Library/Application Support/Xepay` |
/// | Windows | `%APPDATA%\Xepay` |
///
/// Testnet and regtest use `-testnet` / `-regtest` variants of the same name. On macOS and
/// Windows an existing legacy `~/.xepay` folder is kept in use as long as the new folder does not
/// exist yet, so no data is ever moved or hidden. Without a home directory the old behavior is
/// kept (a folder in the working directory).
pub fn default_datadir_for(
    platform: Platform,
    home: Option<&Path>,
    appdata: Option<&Path>,
    unix_name: &str,
    exists: &dyn Fn(&Path) -> bool,
) -> PathBuf {
    let legacy = home
        .map(|h| h.join(unix_name))
        .unwrap_or_else(|| PathBuf::from(".").join(unix_name));
    let native_base: Option<PathBuf> = match platform {
        Platform::Unix => None,
        Platform::MacOs => home.map(|h| h.join("Library").join("Application Support")),
        Platform::Windows => appdata
            .map(|a| a.to_path_buf())
            .or_else(|| home.map(|h| h.join("AppData").join("Roaming"))),
    };
    match native_base {
        None => legacy,
        Some(base) => {
            let native = base.join(platform_dir_name(unix_name));
            if !exists(&native) && exists(&legacy) {
                legacy
            } else {
                native
            }
        }
    }
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

pub fn datadir() -> PathBuf {
    if let Ok(custom) = std::env::var("XEPC_DATADIR") {
        return PathBuf::from(custom);
    }
    let home = env_path("HOME").or_else(|| env_path("USERPROFILE"));
    let appdata = env_path("APPDATA");
    default_datadir_for(
        Platform::current(),
        home.as_deref(),
        appdata.as_deref(),
        spec::current_network().datadir_name(),
        &|p: &Path| p.exists(),
    )
}

pub fn blocks_dir() -> PathBuf {
    datadir().join(BLOCKS_DIR)
}
pub fn chainstate_dir() -> PathBuf {
    datadir().join(CHAINSTATE_DIR)
}
pub fn undo_dir() -> PathBuf {
    datadir().join(UNDO_DIR)
}
pub fn undo_file(height: u64) -> PathBuf {
    undo_dir().join(format!("rev{:08}.bin", height))
}
pub fn state_db_path() -> PathBuf {
    chainstate_dir().join(STATE_DB_DIR)
}
/// The address index (`-addrindex`): a key-value store of its own, next to `chainstate/`.
/// Deleting it is safe: the node builds it again.
pub fn addr_index_path() -> PathBuf {
    datadir().join("addrindex")
}
pub fn wallet_path() -> PathBuf {
    datadir().join(WALLET_FILE)
}
/// Configuration file: `-conf=<file>` (relative paths are relative to the
/// data directory, like the reference node), otherwise `xepay.conf` in it.
pub fn config_path() -> PathBuf {
    match std::env::var("XEPAY_CONF") {
        Ok(c) if !c.is_empty() => resolve_in_datadir(&c),
        _ => datadir().join(CONFIG_FILE),
    }
}
/// PID file of the node: `-pid=<file>` (relative to the data directory),
/// otherwise `xepayd.pid` in it.
pub fn pid_path() -> PathBuf {
    match std::env::var("XEPAY_PID") {
        Ok(p) if !p.is_empty() => resolve_in_datadir(&p),
        _ => datadir().join(PID_FILE),
    }
}
fn resolve_in_datadir(p: &str) -> PathBuf {
    let path = PathBuf::from(p);
    if path.is_absolute() {
        path
    } else {
        datadir().join(path)
    }
}

/// Handle the path options shared by `xepayd` and `xepay`: `-datadir=<dir>`,
/// `-conf=<file>` and `-pid=<file>` (a leading `--` works too). Returns true
/// when `arg` was one of them. Call it before anything reads the data directory.
pub fn apply_path_option(arg: &str) -> bool {
    let arg = arg
        .strip_prefix("--")
        .or_else(|| arg.strip_prefix('-'))
        .unwrap_or("");
    let (key, value) = match arg.split_once('=') {
        Some(kv) => kv,
        None => return false,
    };
    let var = match key {
        "datadir" => "XEPC_DATADIR",
        "conf" => "XEPAY_CONF",
        "pid" => "XEPAY_PID",
        _ => return false,
    };
    let value = value.trim_matches('"');
    if key == "datadir" {
        // An absolute path, so a later change of the working directory
        // (the background node) cannot move the data directory.
        let mut p = PathBuf::from(value);
        if p.is_relative() {
            if let Ok(cwd) = std::env::current_dir() {
                p = cwd.join(p);
            }
        }
        std::env::set_var(var, p);
    } else {
        std::env::set_var(var, value);
    }
    true
}
pub fn peers_path() -> PathBuf {
    datadir().join(PEERS_FILE)
}
pub fn mempool_path() -> PathBuf {
    datadir().join(MEMPOOL_FILE)
}
pub fn debug_log_path() -> PathBuf {
    datadir().join(DEBUG_LOG)
}
pub fn peer_id_path() -> PathBuf {
    datadir().join(PEER_ID_FILE)
}
pub fn cookie_path() -> PathBuf {
    datadir().join(COOKIE_FILE)
}

pub fn block_file(index: u32) -> PathBuf {
    blocks_dir().join(format!("{}{:05}.dat", BLOCK_FILE_PREFIX, index))
}

pub fn chainstate_file() -> PathBuf {
    chainstate_dir().join("state.json")
}

pub fn ensure_dirs() -> std::io::Result<()> {
    std::fs::create_dir_all(datadir())?;
    std::fs::create_dir_all(blocks_dir())?;
    std::fs::create_dir_all(chainstate_dir())?;
    std::fs::create_dir_all(state_db_path())?;
    std::fs::create_dir_all(undo_dir())?;
    Ok(())
}

pub fn exists() -> bool {
    datadir().exists()
}

pub fn as_str(p: &Path) -> String {
    p.to_string_lossy().to_string()
}

/// Best-effort fsync of a directory, so that a rename or a newly created
/// file inside it survives a power loss. Errors are ignored: some platforms
/// cannot open a directory for syncing.
pub fn sync_dir(dir: &Path) {
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
}

/// Replace `path` with `data` atomically and durably.
///
/// The data is written to `<path>.tmp`, synced to disk, and only then
/// renamed over the target, so a crash or a full disk can never leave a
/// truncated or half-written file behind: the reader sees either the old
/// file or the new one. With `private` set the file is created with mode
/// 0600 (owner only) on Unix, which is required for files holding keys.
pub fn write_atomic(path: &Path, data: &[u8], private: bool) -> std::io::Result<()> {
    use std::io::Write;

    let mut tmp_name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    tmp_name.push(".tmp");
    let tmp = path.with_file_name(tmp_name);

    {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(if private { 0o600 } else { 0o644 });
        }
        let mut f = opts.open(&tmp)?;
        #[cfg(unix)]
        {
            // A stale temporary file may already exist with looser permissions.
            use std::os::unix::fs::PermissionsExt;
            if private {
                f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            }
        }
        #[cfg(not(unix))]
        let _ = private;
        f.write_all(data)?;
        f.sync_all()?;
    }

    std::fs::rename(&tmp, path)?;
    if let Some(parent) = path.parent() {
        sync_dir(parent);
    }
    Ok(())
}

/// The file name of `path`, which binds a sealed file to its place (see `seal::seal_file`).
fn sealed_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default()
}

/// Like `write_atomic`, and the content is sealed when the data directory has a key
/// (`crate::seal`). Use it for the files that only the node reads.
pub fn write_sealed(path: &Path, data: &[u8], private: bool) -> std::io::Result<()> {
    let bytes = crate::seal::seal_file(&sealed_name(path), data.to_vec())
        .map_err(std::io::Error::other)?;
    write_atomic(path, &bytes, private)
}

/// Read a file that `write_sealed` wrote. A plain file (written by an earlier release) is
/// returned as it is.
pub fn read_sealed(path: &Path) -> std::io::Result<Vec<u8>> {
    let bytes = std::fs::read(path)?;
    crate::seal::open_file(&sealed_name(path), bytes).map_err(std::io::Error::other)
}

/// `read_sealed`, as text.
pub fn read_sealed_string(path: &Path) -> std::io::Result<String> {
    String::from_utf8(read_sealed(path)?)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

pub fn append_debug_log(line: &str) {
    let _guard = LOG_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let _ = ensure_dirs();
    let path = debug_log_path();
    let ts = crate::utils::now_millis();
    let entry = format!("{} {}\n", ts, line);
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = f.write_all(entry.as_bytes());
    }
}

#[cfg(test)]
mod platform_dir_tests {
    use super::*;

    fn none(_: &Path) -> bool {
        false
    }

    #[test]
    fn dir_name_drops_the_dot_and_capitalizes() {
        assert_eq!(platform_dir_name(".xepay"), "Xepay");
        assert_eq!(platform_dir_name(".xepay-testnet"), "Xepay-testnet");
        assert_eq!(platform_dir_name(".xepay-regtest"), "Xepay-regtest");
        assert_eq!(platform_dir_name(""), "");
    }

    #[test]
    fn unix_keeps_the_hidden_home_folder() {
        let home = Path::new("/home/alice");
        let p = default_datadir_for(Platform::Unix, Some(home), None, ".xepay", &none);
        assert_eq!(p, PathBuf::from("/home/alice/.xepay"));
        let t = default_datadir_for(Platform::Unix, Some(home), None, ".xepay-testnet", &none);
        assert_eq!(t, PathBuf::from("/home/alice/.xepay-testnet"));
    }

    #[test]
    fn unix_without_home_uses_the_working_directory() {
        let p = default_datadir_for(Platform::Unix, None, None, ".xepay", &none);
        assert_eq!(p, PathBuf::from("./.xepay"));
    }

    #[test]
    fn macos_uses_application_support() {
        let home = Path::new("/Users/alice");
        let p = default_datadir_for(Platform::MacOs, Some(home), None, ".xepay", &none);
        assert_eq!(
            p,
            PathBuf::from("/Users/alice/Library/Application Support/Xepay")
        );
    }

    #[test]
    fn windows_uses_appdata_then_the_roaming_folder() {
        let appdata = Path::new("C:\\Users\\alice\\AppData\\Roaming");
        let p = default_datadir_for(Platform::Windows, None, Some(appdata), ".xepay", &none);
        assert_eq!(p, appdata.join("Xepay"));
        let home = Path::new("C:\\Users\\alice");
        let q = default_datadir_for(Platform::Windows, Some(home), None, ".xepay-testnet", &none);
        assert_eq!(
            q,
            home.join("AppData").join("Roaming").join("Xepay-testnet")
        );
    }

    #[test]
    fn existing_legacy_folder_is_kept_until_the_native_one_exists() {
        let home = Path::new("/Users/alice");
        let legacy = home.join(".xepay");
        let native = home
            .join("Library")
            .join("Application Support")
            .join("Xepay");

        let only_legacy = |p: &Path| p == legacy.as_path();
        let p = default_datadir_for(Platform::MacOs, Some(home), None, ".xepay", &only_legacy);
        assert_eq!(p, legacy);

        let both = |p: &Path| p == legacy.as_path() || p == native.as_path();
        let q = default_datadir_for(Platform::MacOs, Some(home), None, ".xepay", &both);
        assert_eq!(q, native);
    }
}
