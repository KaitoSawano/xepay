// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! XEPAY node daemon.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::{mpsc, RwLock};

use xepay::block::Block;
use xepay::config::Config;
use xepay::consensus::spec::{self, Network};
use xepay::p2p::addnode;
use xepay::p2p::network::{spawn_with_added_nodes, NetworkCommand, NetworkConfig, PeerRegistry};
use xepay::rpc::{self, RpcServer};
use xepay::storage;

static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);

/// `-loadsnapshot=<name>` or `--loadsnapshot=<name>`: the snapshot file name.
fn snapshot_option(arg: &str) -> Option<String> {
    let rest = arg.strip_prefix("--").or_else(|| arg.strip_prefix('-'))?;
    let name = rest.strip_prefix("loadsnapshot=")?;
    if name.is_empty() {
        None
    } else {
        Some(name.to_string())
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut selected_network = Network::Main;
    let mut is_daemon_child = false;
    let mut reindex = false;
    let mut load_snapshot: Option<String> = None;
    let mut daemon = false;
    let mut print_to_console = false;

    for arg in &args[1..] {
        match arg.as_str() {
            "-testnet" | "--testnet" => selected_network = Network::Test,
            "-regtest" | "--regtest" => selected_network = Network::Regtest,
            "-reindex" | "--reindex" => reindex = true,
            // The bare flag is `addrindex=1` of the configuration file; `-addrindex=0` also works.
            "-addrindex" | "--addrindex" => {
                let _ = xepay::config::apply_cli_option("-addrindex=1");
            }
            "-daemon" | "--daemon" => daemon = true,
            "-printtoconsole" | "--printtoconsole" => print_to_console = true,
            "-version" | "-v" => {
                println!("xepayd {}", xepay::version::VERSION);
                return;
            }
            "--daemon-child" => is_daemon_child = true,
            "--help" | "-help" | "-h" | "-?" => {
                println!("Usage: xepayd [options]");
                println!("  -testnet | -regtest   select the network (default: mainnet)");
                println!("  -daemon               run the node in the background (output goes to debug.log)");
                println!("  -printtoconsole       print the log to the console (the default in the foreground)");
                println!("  -datadir=<dir>        data directory");
                println!(
                    "  -conf=<file>          configuration file (relative to the data directory)"
                );
                println!(
                    "  -pid=<file>           PID file (default: xepayd.pid in the data directory)"
                );
                println!("  -rpcport=<port>       RPC port (default: 7554 mainnet, 12254 testnet)");
                println!("  -rpcbind=<addr>       RPC address (host:port, or an IP that keeps the RPC port)");
                println!("  -rpcuser=<user>, -rpcpassword=<password>   RPC login (the cookie file keeps working)");
                println!("  -port=<port>          P2P port (default: 7555 mainnet, 12255 testnet)");
                println!("  -bind=<addr:port>     P2P listen address (-listen= works too)");
                println!("  -addnode=<host[:port]>   keep a connection to this node (repeatable)");
                println!("  -bootstrap=<host:port>   bootstrap node instead of the DNS seeds (repeatable)");
                println!("  -miningaddress=<addr> default mining address");
                println!("  -reindex              rebuild the state database from the block files");
                println!("  -addrindex            keep the address index, for getaddresstxs (see docs/ADDRESS_INDEX.md)");
                println!("  -loadsnapshot=<name>  start from a verified snapshot in <datadir>/snapshots (see dumpsnapshot)");
                println!("  -version, -help       show the version or this help");
                println!("Every option also works with a double dash (--daemon).");
                return;
            }
            "--version" => {
                println!("xepayd {}", xepay::version::VERSION);
                return;
            }
            other if snapshot_option(other).is_some() => load_snapshot = snapshot_option(other),
            other if xepay::datadir::apply_path_option(other) => {}
            other
                if xepay::config::apply_cli_option(other).unwrap_or_else(|e| {
                    eprintln!("error: {}", e);
                    std::process::exit(1);
                }) => {}
            other if other.starts_with('-') => {
                eprintln!("error: unknown option: {}", other);
                std::process::exit(1);
            }
            _ => {
                eprintln!("error: xepayd does not accept positional arguments");
                std::process::exit(1);
            }
        }
    }

    if daemon && print_to_console {
        eprintln!("error: -daemon cannot be combined with -printtoconsole");
        std::process::exit(1);
    }

    spec::set_current_network(selected_network);

    if reindex {
        std::env::set_var("XEPAY_REINDEX", "1");
    }
    if let Some(name) = load_snapshot {
        std::env::set_var("XEPAY_LOADSNAPSHOT", name);
    }

    // `xepayd -daemon`: start the node in the background right away and
    // return to the shell once it answers RPC calls. If the background
    // process cannot be started the node keeps running in the foreground.
    if daemon && !is_daemon_child {
        detach_to_background();
    }

    println!(
        "XEPAY server starting (network: {})",
        selected_network.name()
    );
    // Every panic is written to the screen and to debug.log, with its place and thread.
    xepay::node::crash::install_panic_hook();
    // On a stack overflow or another fatal memory fault, name the code that was running.
    #[cfg(target_os = "linux")]
    xepay::node::segv_trace::install();
    for problem in xepay::node::log::init_from_env() {
        eprintln!("warning: {}", problem);
    }
    xepay::node::metrics::mark_start();
    xepay::node::log::info(
        "node",
        "starting",
        &[
            ("version", xepay::version::banner()),
            ("network", selected_network.name().to_string()),
        ],
    );
    if is_daemon_child {
        println!("[daemon] running in the background.");
    } else {
        println!("Press Ctrl+C to stop the node (or use `./xepay stop`).");
        println!("Use `./xepayd -daemon` to run the node in the background.");
    }

    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        // The default stack of 2 MiB is too small for saving the chain and for big blocks.
        .thread_stack_size(xepay::node::threads::RUNTIME_THREAD_STACK)
        .build()
        .unwrap_or_else(|e| {
            eprintln!("error: cannot start the async runtime: {}", e);
            std::process::exit(1);
        })
        .block_on(async_main(selected_network, is_daemon_child));
}

async fn async_main(selected_network: Network, is_daemon_child: bool) {
    let config = Config::load_or_default();
    if let Err(e) = xepay::rpc_auth::validate(&config.rpc_user, &config.rpc_password) {
        eprintln!("error: {}", e);
        std::process::exit(1);
    }
    println!("[config] network      : {}", config.network.name());
    println!("[config] rpc_addr     : {}", config.rpc_addr);
    println!("[config] listen_addr  : {}", config.listen_addr);
    println!("[config] bootstrap    : {:?}", config.bootstrap);

    // Like the reference node, no configuration file is created: every
    // setting has a default and the file is optional (RPC uses the cookie).
    if !std::path::Path::new(&Config::default_path()).exists() {
        println!("[config] no configuration file, using the defaults");
    }

    // The start checks the genesis block and loads the whole chain; on a long chain that takes a
    // while, so the node says so before it goes quiet.
    println!("[node] Starting, please wait... (checking the genesis block and loading the chain; on a long chain this can take a few minutes)");

    let _ = Block::genesis();

    // The data directory is sealed (docs/WALLET.md has the wallet, docs/SECURITY.md the rest): the
    // key is read or made BEFORE any store is opened. A key file that cannot be read stops the
    // start: plain data must never be written next to sealed data.
    match xepay::seal::init(&xepay::datadir::datadir()) {
        Ok(status) => {
            // Only the one-time news is printed: a new key that must be kept. Whether old chain
            // data stays readable is in docs/BACKUP_AND_RECOVERY.md ("Sealed data"), not a line at
            // every start.
            if status.new_key {
                println!("[seal] data.key was created; keep it with the data directory");
            }
        }
        Err(e) => {
            eprintln!("[seal] FATAL: {}", e);
            std::process::exit(1);
        }
    }

    let chain = match storage::load_chain() {
        Ok(c) => Arc::new(RwLock::new(c)),
        Err(e) => {
            eprintln!("[node] FATAL: failed to load chain: {}", e);
            eprintln!("[node] Refusing to start with an inconsistent state.");
            std::process::exit(1);
        }
    };

    println!(
        "[node] Chain loaded: height {}",
        chain.read().await.height()
    );

    // A PID file that is left behind means the last run did not end cleanly (killed, power
    // loss, crash). The state was already repaired while the chain was loaded; the last blocks
    // are checked once more here, like the reference node does at every start.
    check_after_unclean_shutdown(&chain).await;

    // Only now, with the chain loaded (the database lock is ours), the PID file
    // is written: a second start that fails on the lock never touches it.
    write_pid_file();

    // `-addrindex`: the address index follows the active chain in the background. It is not
    // part of consensus; a failure here is reported and the node keeps running without it.
    if config.addrindex {
        start_address_index(chain.clone());
    }

    let peer_registry: PeerRegistry = Arc::new(Mutex::new(Vec::new()));
    let (cmd_tx, cmd_rx) = mpsc::channel::<NetworkCommand>(100);
    let cmd_tx_for_shutdown = cmd_tx.clone();

    let listen_addr = match config.listen_addr.parse() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("[p2p] invalid listen address: {}", e);
            std::process::exit(1);
        }
    };

    let mut bootstrap = Vec::new();
    if selected_network != Network::Regtest {
        for b in &config.bootstrap {
            if let Ok(sa) = b.parse() {
                bootstrap.push(sa);
            } else {
                eprintln!("[p2p] invalid bootstrap address: {}", b);
            }
        }
    }

    let net_config = NetworkConfig {
        listen_addr,
        bootstrap,
        ..Default::default()
    };

    let chain_for_rpc = chain.clone();
    let cfg_for_rpc = config.clone();
    let added_nodes_for_net;
    let rpc_registry = peer_registry.clone();
    let (rpc_shutdown, rpc_handle) = {
        let mut server = RpcServer::new(
            chain_for_rpc.clone(),
            &cfg_for_rpc,
            rpc_registry,
            cmd_tx,
            selected_network,
        );
        let flag = server.shutdown_flag();
        added_nodes_for_net = server.added_nodes();
        // SECURITY FIX: fail-stop. A panic inside the RPC thread used to end only
        // that thread, so the node kept running as a half-dead process (P2P up,
        // RPC gone, no way to stop it except with a signal). The P2P task already
        // stops the process on a panic; the RPC server now does the same, so a
        // supervisor can restart the node from its saved state.
        let handle = tokio::task::spawn_blocking(move || {
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| server.listen())) {
                Ok(result) => result,
                Err(_) => {
                    eprintln!("[rpc] fatal: the RPC server panicked; stopping the node");
                    std::process::exit(1);
                }
            }
        });
        (flag, handle)
    };

    // `addnode=` lines of the configuration file fill the list at start.
    for n in &config.addnode {
        if let Err(e) = addnode::add(&added_nodes_for_net, n, selected_network.default_port()) {
            eprintln!("[p2p] addnode={} ignored: {}", n, e);
        }
    }

    let net_handle = spawn_with_added_nodes(
        net_config,
        chain.clone(),
        peer_registry,
        cmd_rx,
        added_nodes_for_net,
    );

    tokio::spawn(async move {
        match net_handle.await {
            Ok(Ok(())) => println!("[p2p] network loop exited"),
            Ok(Err(e)) => {
                eprintln!("[p2p] fatal: {}", e);
                std::process::exit(1);
            }
            Err(e) => {
                eprintln!("[p2p] fatal: task panicked: {}", e);
                std::process::exit(1);
            }
        }
    });

    install_signal_handlers(rpc_shutdown.clone(), is_daemon_child);

    println!(
        "[node] Ready: RPC on {}, P2P on {}",
        config.rpc_addr, config.listen_addr
    );

    loop {
        if SHUTDOWN_REQUESTED.load(Ordering::SeqCst) || rpc_shutdown.load(Ordering::SeqCst) {
            println!("[node] full shutdown requested");
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    {
        let mut guard = chain.write().await;
        if let Err(e) = storage::save_chain(&mut guard) {
            eprintln!("[node] failed to save chain: {}", e);
        } else {
            println!("[node] chain saved");
        }
    }

    let _ = cmd_tx_for_shutdown.send(NetworkCommand::Shutdown).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), rpc_handle).await;
    tokio::time::sleep(Duration::from_millis(500)).await;

    println!("[node] shutdown complete");
    let _ = std::fs::remove_file(xepay::datadir::pid_path());

    // All data is already saved and flushed at this point. Exit right away
    // instead of letting Rust tear down the runtime and the chain state: with the
    // earlier storage engine that teardown (dropping the database handles) ended in an
    // infinite recursion and aborted the process with "stack overflow" after "shutdown
    // complete". The present engines (fjall, redb) have not been tested to drop cleanly
    // at this point, and everything is already on disk, so the exit stays. The OS
    // releases the file handles and the lock files when the process exits.
    std::process::exit(0);
}

/// Windows and other non-Unix systems have no SIGTERM or SIGHUP: only Ctrl+C (and the RPC
/// `stop` command) end the node.
#[cfg(not(unix))]
fn install_signal_handlers(rpc_shutdown: Arc<AtomicBool>, _is_daemon_child: bool) {
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            println!();
            println!("[signal] Ctrl+C received. Initiating full shutdown...");
            SHUTDOWN_REQUESTED.store(true, Ordering::SeqCst);
        }
    });
    let _ = rpc_shutdown;
}

#[cfg(unix)]
fn install_signal_handlers(rpc_shutdown: Arc<AtomicBool>, is_daemon_child: bool) {
    use tokio::signal::unix::{signal, SignalKind};

    if is_daemon_child {
        match signal(SignalKind::hangup()) {
            Ok(mut sig) => {
                tokio::spawn(async move {
                    loop {
                        if sig.recv().await.is_some() {
                            println!("[signal] SIGHUP received (ignored in daemon mode).");
                        }
                    }
                });
            }
            Err(e) => eprintln!("[signal] failed to install SIGHUP handler: {}", e),
        }
    }

    // Ctrl+C stops the node cleanly, like SIGTERM (in the foreground it is the
    // normal way to stop it; a node started with -daemon has no terminal).
    match signal(SignalKind::interrupt()) {
        Ok(mut sig) => {
            tokio::spawn(async move {
                if sig.recv().await.is_some() {
                    println!();
                    println!("[signal] SIGINT (Ctrl+C) received. Initiating full shutdown...");
                    SHUTDOWN_REQUESTED.store(true, Ordering::SeqCst);
                }
            });
        }
        Err(e) => eprintln!("[signal] failed to install SIGINT handler: {}", e),
    }

    match signal(SignalKind::terminate()) {
        Ok(mut sig) => {
            tokio::spawn(async move {
                if sig.recv().await.is_some() {
                    println!();
                    println!("[signal] SIGTERM (kill) received. Initiating full shutdown...");
                    SHUTDOWN_REQUESTED.store(true, Ordering::SeqCst);
                }
            });
        }
        Err(e) => eprintln!("[signal] failed to install SIGTERM handler: {}", e),
    }

    let _ = rpc_shutdown;
}

fn detach_to_background() {
    use std::process::Command;
    use std::thread::sleep;

    // A node that already answers on this RPC address: do not start a second one.
    if let Ok(resp) = rpc::call("getinfo", vec![]) {
        if resp.ok {
            eprintln!("error: a node is already running (it answers on the RPC address).");
            std::process::exit(1);
        }
    }

    let exe = std::env::current_exe().expect("failed to get current exe");
    let args: Vec<String> = std::env::args().collect();

    let mut cmd = Command::new(exe);
    for arg in &args[1..] {
        if arg != "--daemon-child" && arg != "-daemon" && arg != "--daemon" {
            cmd.arg(arg);
        }
    }
    cmd.arg("--daemon-child");

    let log_path = xepay::datadir::debug_log_path();
    if let Some(dir) = std::path::Path::new(&log_path).parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let log_file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .expect("failed to open debug log");

    let log_file_clone = log_file.try_clone().expect("failed to clone log file");

    cmd.stdout(log_file);
    cmd.stderr(log_file_clone);
    cmd.stdin(std::process::Stdio::null());

    // Own session, no controlling terminal: closing the terminal (SIGHUP) or
    // pressing Ctrl+C in it cannot reach the background node.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            cmd.pre_exec(|| {
                nix::unistd::setsid()
                    .map(|_| ())
                    .map_err(|e| std::io::Error::from_raw_os_error(e as i32))
            });
        }
    }
    // Windows: no console and its own process group (DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP),
    // so closing the terminal or pressing Ctrl+C in it cannot reach the background node.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0000_0008 | 0x0000_0200);
    }

    match cmd.spawn() {
        Ok(mut child) => {
            println!("[daemon] spawned background process (PID: {})", child.id());
            println!("[daemon] waiting for the node to be ready...");

            let start = Instant::now();
            let timeout = Duration::from_secs(10);
            let mut ready = false;

            while start.elapsed() < timeout {
                // The background process ended already (for example the data
                // directory is locked by another node): report it at once.
                if let Ok(Some(status)) = child.try_wait() {
                    eprintln!(
                        "[daemon] error: the node exited at start ({}). See {}",
                        status,
                        log_path.display()
                    );
                    std::process::exit(1);
                }
                if let Ok(resp) = rpc::call("getinfo", vec![]) {
                    if resp.ok {
                        ready = true;
                        break;
                    }
                }
                sleep(Duration::from_millis(200));
            }

            if ready {
                println!("[daemon] node is ready. Parent process exiting.");
            } else {
                println!("[daemon] WARNING: node did not become ready within 10 seconds.");
                println!("[daemon] Parent process exiting anyway. Check the log for details.");
            }

            std::process::exit(0);
        }
        Err(e) => {
            eprintln!("[daemon] failed to spawn background process: {}", e);
            eprintln!("[daemon] continuing in the foreground.");
        }
    }
}

/// After an unclean shutdown: say so, and check the blocks at the tip.
async fn check_after_unclean_shutdown(chain: &Arc<RwLock<xepay::blockchain::Blockchain>>) {
    use xepay::node::crash::{previous_run, tail_check, PreviousRun, TAIL_CHECK_BLOCKS};
    let pid = match previous_run(&xepay::datadir::pid_path()) {
        PreviousRun::Clean | PreviousRun::Unknown => return,
        PreviousRun::Unclean(pid) => pid,
    };
    let note = format!(
        "the previous run (pid {}) did not end cleanly; checking the last blocks",
        pid
    );
    eprintln!("[node] warning: {}", note);
    xepay::datadir::append_debug_log(&format!("RECOVERY {}", note));
    let guard = chain.read().await;
    match tail_check(&guard, TAIL_CHECK_BLOCKS) {
        Ok(n) => {
            println!("[node] the last {} block(s) are consistent", n);
            xepay::datadir::append_debug_log(&format!("RECOVERY tail check ok ({} blocks)", n));
        }
        Err(e) => {
            eprintln!("[node] WARNING: the last blocks are not consistent: {}", e);
            eprintln!("[node] Stop the node and start it once with -reindex (see docs/BACKUP_AND_RECOVERY.md).");
            xepay::datadir::append_debug_log(&format!("RECOVERY tail check FAILED: {}", e));
        }
    }
}

/// How many blocks one pass of the address index adds while it holds the chain lock.
const ADDRINDEX_BLOCKS_PER_PASS: usize = 500;

/// Open the address index and keep it in line with the chain (`docs/ADDRESS_INDEX.md`).
fn start_address_index(chain: Arc<RwLock<xepay::blockchain::Blockchain>>) {
    use xepay::storage::index::addr_index::{self, AddrIndex};
    let path = xepay::datadir::addr_index_path();
    let index = match AddrIndex::open(&path) {
        Ok(i) => i,
        Err(e) => {
            eprintln!(
                "[index] cannot open the address index ({}): {}",
                path.display(),
                e
            );
            eprintln!("[index] the node runs without it; getaddresstxs will say so");
            return;
        }
    };
    if !addr_index::install(index) {
        return;
    }
    println!("[index] address index on ({})", path.display());
    tokio::spawn(async move {
        let mut announced_behind = false;
        loop {
            let chain = chain.clone();
            let pass = tokio::task::spawn_blocking(move || {
                let guard = chain.blocking_read();
                match addr_index::global() {
                    Some(m) => {
                        let mut idx = m.lock().unwrap_or_else(|e| e.into_inner());
                        idx.sync(&guard.chain, ADDRINDEX_BLOCKS_PER_PASS)
                    }
                    None => Err("the address index is not installed".to_string()),
                }
            })
            .await;
            let wait = match pass {
                Ok(Ok(r)) => {
                    if r.removed > 0 {
                        println!(
                            "[index] reorganization: {} block(s) taken out of the address index",
                            r.removed
                        );
                    }
                    if r.behind && !announced_behind {
                        println!("[index] building the address index (tip {:?}) ...", r.tip);
                        announced_behind = true;
                    }
                    if !r.behind && announced_behind {
                        println!("[index] the address index is complete (tip {:?})", r.tip);
                        announced_behind = false;
                    }
                    // Still behind: go on right away (the chain lock was released in between).
                    if r.behind {
                        Duration::from_millis(20)
                    } else {
                        Duration::from_secs(2)
                    }
                }
                Ok(Err(e)) => {
                    eprintln!("[index] stopped: {}", e);
                    eprintln!(
                        "[index] delete the folder addrindex in the data directory to rebuild it"
                    );
                    return;
                }
                Err(e) => {
                    eprintln!("[index] stopped: {}", e);
                    return;
                }
            };
            tokio::time::sleep(wait).await;
        }
    });
}

/// Write the PID of this node to the PID file (`-pid=`, default `xepayd.pid`
/// in the data directory). It is removed again at a clean shutdown.
fn write_pid_file() {
    let path = xepay::datadir::pid_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = std::fs::write(&path, format!("{}\n", std::process::id())) {
        eprintln!(
            "[node] warning: cannot write the PID file {}: {}",
            path.display(),
            e
        );
    }
}
