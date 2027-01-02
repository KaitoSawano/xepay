// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Command-line interface for XEPAY.

use serde_json::json;
use xepay::consensus::spec::{self, Network};
use xepay::rpc;

fn main() {
    let raw_args: Vec<String> = std::env::args().collect();

    let mut filtered: Vec<String> = vec![raw_args[0].clone()];
    let mut selected_network = Network::Main;

    for arg in &raw_args[1..] {
        if arg == "-testnet" || arg == "--testnet" {
            selected_network = Network::Test;
        } else if arg == "-regtest" || arg == "--regtest" {
            selected_network = Network::Regtest;
        } else if xepay::config::apply_cli_option(arg).unwrap_or_else(|e| {
            eprintln!("error: {}", e);
            std::process::exit(1);
        }) {
            // -rpcport=, -rpcbind= ... are applied to every later config load
        } else if xepay::datadir::apply_path_option(arg) {
            // -datadir=, -conf= and -pid= are applied already
        } else {
            filtered.push(arg.clone());
        }
    }

    if selected_network != Network::Main {
        spec::set_current_network(selected_network);
    }
    let args = filtered;

    if args.len() < 2 {
        print_help();
        return;
    }

    match args[1].as_str() {
        "help" => print_help(),
        "stop" => rpc::call_and_print("stop", vec![]),
        "getinfo" => rpc::call_and_print("getinfo", vec![]),
        "getsupplyinfo" => rpc::call_and_print("getsupplyinfo", vec![]),
        "getblockchaininfo" => rpc::call_and_print("getblockchaininfo", vec![]),
        "getnetworkinfo" => rpc::call_and_print("getnetworkinfo", vec![]),
        "getpeerinfo" => rpc::call_and_print("getpeerinfo", vec![]),
        // addnode "node" "add|remove|onetry" (as in Bitcoin Core); `getaddnode` is the same command.
        "addnode" | "getaddnode" => {
            if args.len() < 4 {
                println!("usage: xepay addnode \"<node>\" \"add|remove|onetry\"");
                return;
            }
            rpc::call_and_print("addnode", vec![json!(args[2]), json!(args[3])]);
        }
        "getaddednodeinfo" => {
            let params = match args.get(2) {
                Some(n) => vec![json!(n)],
                None => vec![],
            };
            rpc::call_and_print("getaddednodeinfo", params);
        }
        "disconnectnode" => {
            if args.len() < 3 {
                println!("usage: xepay disconnectnode \"<address>\" | <nodeid>");
                return;
            }
            // A number is a peer id (as in `getpeerinfo`), anything else an address.
            let param = match args[2].parse::<u64>() {
                Ok(id) => json!(id),
                Err(_) => json!(args[2]),
            };
            rpc::call_and_print("disconnectnode", vec![param]);
        }
        "getconnectioncount" => rpc::call_and_print("getconnectioncount", vec![]),
        "getcheckpoints" => rpc::call_and_print("getcheckpoints", vec![]),
        "getcheckpoint" => {
            // Optional height; default is 1000 blocks below the tip.
            let params = match args.get(2).and_then(|s| s.parse::<u64>().ok()) {
                Some(h) => vec![json!(h)],
                None => vec![],
            };
            rpc::call_and_print("getcheckpoint", params);
        }
        "estimatefee" => rpc::call_and_print("estimatefee", vec![]),
        "generatecheckpoints" => {
            // Optional: interval between checkpoints, minimum confirmations.
            let mut params = Vec::new();
            if let Some(i) = args.get(2).and_then(|s| s.parse::<u64>().ok()) {
                params.push(json!(i));
                if let Some(d) = args.get(3).and_then(|s| s.parse::<u64>().ok()) {
                    params.push(json!(d));
                }
            }
            rpc::call_and_print("generatecheckpoints", params);
        }
        "getblocktemplate" => {
            if args.len() < 3 {
                println!("usage: xepay getblocktemplate \"<mining_address>\"");
                return;
            }
            rpc::call_and_print("getblocktemplate", vec![json!(args[2])]);
        }
        "getblockcount" => rpc::call_and_print("getblockcount", vec![]),
        "getbestblockhash" => rpc::call_and_print("getbestblockhash", vec![]),
        "verifychain" => rpc::call_and_print("verifychain", vec![]),
        "validatemempool" => rpc::call_and_print("validatemempool", vec![]),
        "getgenesishash" => rpc::call_and_print("getgenesishash", vec![]),
        "getgenesis" => rpc::call_and_print("getgenesis", vec![]),
        "getdifficulty" => rpc::call_and_print("getdifficulty", vec![]),
        "getchaintips" => rpc::call_and_print("getchaintips", vec![]),
        "getnetworkhashrate" => {
            // xepay getnetworkhashrate [nblocks] [height]
            let mut params = Vec::new();
            for (i, name) in [(2usize, "nblocks"), (3, "height")] {
                if let Some(text) = args.get(i) {
                    match text.parse::<u64>() {
                        Ok(v) => params.push(json!(v)),
                        Err(_) => {
                            println!("invalid {}: a whole number is needed", name);
                            println!("usage: xepay getnetworkhashrate [nblocks] [height]");
                            return;
                        }
                    }
                }
            }
            rpc::call_and_print("getnetworkhashrate", params);
        }
        "getlistwallet" => rpc::call_and_print("getlistwallet", vec![]),
        "getcreatewallet" => rpc::call_and_print("getcreatewallet", vec![]),
        "getcreatewalletbech32" => rpc::call_and_print("getcreatewalletbech32", vec![]),
        "getaddressinfo" => {
            if args.len() < 3 {
                println!("an address argument is required");
                println!("usage: xepay getaddressinfo \"<address>\"");
                return;
            }
            rpc::call_and_print("getaddressinfo", vec![json!(args[2])]);
        }
        "setlabel" => {
            if args.len() < 4 {
                println!("usage: xepay setlabel \"<address>\" \"<label>\"");
                return;
            }
            rpc::call_and_print("setlabel", vec![json!(args[2]), json!(args[3])]);
        }
        "backupwallet" => {
            if args.len() < 3 {
                println!("usage: xepay backupwallet \"<destination_path>\"");
                return;
            }
            rpc::call_and_print("backupwallet", vec![json!(args[2])]);
        }
        "dumpprivkey" => {
            if args.len() < 3 {
                println!("an address argument is required");
                println!("usage: xepay dumpprivkey \"<address>\"");
                return;
            }
            rpc::call_and_print("dumpprivkey", vec![json!(args[2])]);
        }
        "dumpwallet" => rpc::call_and_print("dumpwallet", vec![]),
        "importprivkey" => {
            if args.len() < 3 {
                println!("a private key argument is required");
                println!("usage: xepay importprivkey \"<privkey>\" [bech32|legacy|both]");
                return;
            }
            let mut params = vec![json!(args[2])];
            if let Some(kind) = args.get(3) {
                params.push(json!(kind));
            }
            rpc::call_and_print("importprivkey", params);
        }
        "encryptwallet" => {
            if args.len() < 3 {
                println!("usage: xepay encryptwallet \"<password>\"");
                return;
            }
            rpc::call_and_print("encryptwallet", vec![json!(args[2])]);
        }
        "walletpassphrase" => {
            if args.len() < 3 {
                println!("usage: xepay walletpassphrase \"<password>\" [timeout_seconds]");
                return;
            }
            let mut params = vec![json!(args[2])];
            if let Some(t) = args.get(3) {
                match t.parse::<u64>() {
                    Ok(secs) => params.push(json!(secs)),
                    Err(_) => {
                        println!("the timeout must be a whole number of seconds");
                        return;
                    }
                }
            }
            rpc::call_and_print("walletpassphrase", params);
        }
        "walletlock" => rpc::call_and_print("walletlock", vec![]),
        "getaddtowallet" => rpc::call_and_print("getaddtowallet", vec![]),
        "getaddtoaddress" => {
            if args.len() < 3 {
                println!("usage: xepay getaddtoaddress \"<address>\"");
                return;
            }
            rpc::call_and_print("getaddtoaddress", vec![json!(args[2])]);
        }
        "getblockhash" => {
            if args.len() < 3 {
                println!("usage: xepay getblockhash <height>");
                return;
            }
            let h: u64 = match args[2].parse() {
                Ok(v) => v,
                Err(_) => {
                    println!("invalid height");
                    return;
                }
            };
            rpc::call_and_print("getblockhash", vec![json!(h)]);
        }
        "getblockheader" => {
            if args.len() < 3 {
                println!("usage: xepay getblockheader \"<hash>\"");
                return;
            }
            rpc::call_and_print("getblockheader", vec![json!(args[2])]);
        }
        "getblock" => {
            if args.len() < 3 {
                println!("usage: xepay getblock \"<hash>\" [verbosity]");
                return;
            }
            let mut params = vec![json!(args[2])];
            if let Some(verbosity) = args.get(3) {
                params.push(json!(verbosity));
            }
            rpc::call_and_print("getblock", params);
        }
        "getrawtransaction" => {
            if args.len() < 3 {
                println!("usage: xepay getrawtransaction \"<txid>\"");
                return;
            }
            rpc::call_and_print("getrawtransaction", vec![json!(args[2])]);
        }
        "decoderawtransaction" => {
            if args.len() < 3 {
                println!("usage: xepay decoderawtransaction \"<txid>\"");
                return;
            }
            rpc::call_and_print("decoderawtransaction", vec![json!(args[2])]);
        }
        "testmempoolaccept" => {
            if args.len() < 3 {
                println!("usage: xepay testmempoolaccept \"<txid>\"");
                return;
            }
            rpc::call_and_print("testmempoolaccept", vec![json!(args[2])]);
        }
        "getmempoolinfo" => rpc::call_and_print("getmempoolinfo", vec![]),
        "dumpsnapshot" | "verifysnapshot" => {
            if args.len() < 3 {
                eprintln!("Usage: xepay {} <file name>", args[1]);
                std::process::exit(1);
            }
            rpc::call_and_print(&args[1], vec![json!(args[2])]);
        }
        "getaccountproof" => {
            if args.len() < 3 {
                eprintln!("Usage: xepay getaccountproof <address> [blockhash]");
                std::process::exit(1);
            }
            let mut params = vec![json!(args[2])];
            if args.len() >= 4 {
                params.push(json!(args[3]));
            }
            rpc::call_and_print("getaccountproof", params);
        }
        "getaddresstxs" => {
            if args.len() < 3 {
                eprintln!("Usage: xepay getaddresstxs <address> [limit] [cursor]");
                std::process::exit(1);
            }
            let mut params = vec![json!(args[2])];
            if args.len() >= 4 {
                match args[3].parse::<u64>() {
                    Ok(n) => params.push(json!(n)),
                    Err(_) => {
                        eprintln!("error: limit must be a number");
                        std::process::exit(1);
                    }
                }
            }
            if args.len() >= 5 {
                params.push(json!(args[4]));
            }
            rpc::call_and_print("getaddresstxs", params);
        }
        "getrichlist" => {
            let mut params = Vec::new();
            if args.len() >= 3 {
                match args[2].parse::<u64>() {
                    Ok(n) => params.push(json!(n)),
                    Err(_) => {
                        eprintln!("error: limit must be a number");
                        std::process::exit(1);
                    }
                }
            }
            rpc::call_and_print("getrichlist", params);
        }
        "txpoolstatus" => rpc::call_and_print("txpoolstatus", vec![]),
        "txpoolcontent" => {
            let params = if args.len() >= 3 {
                vec![json!(args[2])]
            } else {
                vec![]
            };
            rpc::call_and_print("txpoolcontent", params);
        }
        "getmetrics" => {
            let params = if args.len() >= 3 {
                vec![json!(args[2])]
            } else {
                vec![]
            };
            rpc::call_and_print("getmetrics", params);
        }
        "getnonce" => {
            let params = if args.len() >= 3 {
                vec![json!(args[2])]
            } else {
                vec![]
            };
            rpc::call_and_print("getnonce", params);
        }
        "generatetoaddress" => {
            if args.len() < 4 {
                println!("usage: xepay generatetoaddress <count> \"<address>\"");
                return;
            }
            let n: u64 = match args[2].parse() {
                Ok(v) => v,
                Err(_) => {
                    println!("invalid block count");
                    return;
                }
            };
            rpc::call_and_print("generatetoaddress", vec![json!(n), json!(args[3])]);
        }
        "sendtoaddress" => {
            if args.len() < 4 {
                println!("usage: xepay sendtoaddress <amount> \"<to_address>\" [\"<from_address>\"] [fee_ald]");
                println!(
                    "  The wallet auto-selects a source address with sufficient mature balance."
                );
                return;
            }
            let mut params = vec![json!(args[2]), json!(args[3])];
            for arg in args.iter().skip(4) {
                params.push(json!(arg));
            }
            rpc::call_and_print("sendtoaddress", params);
        }
        "sendmessage" => {
            if args.len() < 3 {
                println!("usage: xepay sendmessage \"<message>\" [\"<from_address>\"] [fee_ald]");
                return;
            }
            let mut params = vec![json!(args[2])];
            for arg in args.iter().skip(3) {
                params.push(json!(arg));
            }
            rpc::call_and_print("sendmessage", params);
        }
        "getmessages" => {
            let mut params = Vec::new();
            for arg in args.iter().skip(2) {
                params.push(json!(arg));
            }
            rpc::call_and_print("getmessages", params);
        }
        "getbalance" => {
            let params = if args.len() >= 3 {
                vec![json!(args[2])]
            } else {
                vec![]
            };
            rpc::call_and_print("getbalance", params);
        }
        "submitblock" => {
            if args.len() < 3 {
                println!("usage: xepay submitblock <block_json_file>");
                return;
            }
            let path = &args[2];
            let data = match std::fs::read_to_string(path) {
                Ok(d) => d,
                Err(e) => {
                    println!("failed to read file {}: {}", path, e);
                    return;
                }
            };
            let block: serde_json::Value = match serde_json::from_str(&data) {
                Ok(b) => b,
                Err(e) => {
                    println!("failed to parse block JSON: {}", e);
                    return;
                }
            };
            rpc::call_and_print("submitblock", vec![block]);
        }
        "connect" => {
            if args.len() < 3 {
                println!("usage: xepay connect <addr>");
                return;
            }
            println!("connect command is not yet implemented in CLI. Use P2P bootstrap instead.");
        }
        _ => {
            println!("unknown command: {}", args[1]);
            print_help();
        }
    }
}

fn print_help() {
    println!("XEPAY CLI");
    println!("usage:");
    println!("  xepay [-testnet|-regtest] <command> [args]");
    println!();
    println!("global:");
    println!("  -testnet, --testnet                    use the testnet parameters");
    println!("  -regtest, --regtest                    use the regtest parameters");
    println!();
    println!("commands:");
    println!("  help                                display this help message");
    println!("  stop                                save the chain and stop the node");
    println!("  getinfo                             network information");
    println!("  getsupplyinfo                       supply and inflation information");
    println!("  getblockchaininfo                   blockchain information");
    println!("  getnetworkinfo                      network parameters");
    println!("  getpeerinfo                         list connected peers");
    println!("  addnode \"<node>\" add|remove|onetry  add a node to the list of nodes to keep connected, remove it, or try one connection (host[:port] or ip[:port])");
    println!("  getaddnode \"<node>\" add|remove|onetry  same as addnode");
    println!(
        "  getaddednodeinfo [\"<node>\"]        the added nodes and whether they are connected"
    );
    println!("  disconnectnode \"<address>\"|<id>    close the connection to a node (address from getpeerinfo, or its id)");
    println!("  getconnectioncount                  number of connections to other nodes");
    println!("  getcheckpoints                      list of active checkpoints");
    println!("  getcheckpoint [height]              print a checkpoint line for a deep block");
    println!("  generatecheckpoints [step] [depth]  print a full checkpoint table (default: every 1000 blocks, 100 confirmations)");
    println!(
        "  estimatefee                         suggested fee (rises when the mempool is congested)"
    );
    println!("  getblocktemplate \"<mining_address>\"  block template for miners");
    println!("  getblockcount                       number of blocks in the chain");
    println!("  getbestblockhash                    hash of the latest block");
    println!("  getdifficulty                       current proof-of-work difficulty");
    println!("  getchaintips                        information about chain tips");
    println!("  getnetworkhashrate [n] [height]     estimated network hash rate (last n blocks, default 120; 0 = since the last retarget)");
    println!("  verifychain                         verify the integrity of the entire chain");
    println!("  validatemempool                     validate every transaction in the mempool");
    println!("  getgenesishash                      genesis block hash");
    println!("  getgenesis                          genesis block details");
    println!("  getblockhash <height>               hash of the block at the given height");
    println!("  getblockheader \"<hash>\"             block header details for the given hash");
    println!("  getblock \"<hash>\" [verbosity]       block for the given hash, in hex (0 = raw block, 1 = txids, 2, 3 = with text)");
    println!("  getrawtransaction \"<txid>\"          transaction details for the given txid");
    println!("  decoderawtransaction \"<txid>\"       decode a transaction in a readable format");
    println!("  testmempoolaccept \"<txid>\"          test whether a transaction would be accepted into the mempool");
    println!("  getmempoolinfo                      mempool summary");
    println!(
        "  dumpsnapshot <name>                 save all accounts to <datadir>/snapshots/<name>"
    );
    println!("  verifysnapshot <name>               check a snapshot file against its root and this chain");
    println!("  getaccountproof <address> [hash]    account with a Merkle proof against the state root of the tip");
    println!("  getaddresstxs <address> [limit] [cursor]   history of an address, newest first (needs xepayd -addrindex)");
    println!("  getrichlist [limit]                        the largest accounts and where their coins came from");
    println!("  txpoolstatus                        pending and queued transaction counts");
    println!(
        "  txpoolcontent [address]             pending and queued transactions by sender and nonce"
    );
    println!(
        "  getmetrics [json|prometheus]        node counters since start (blocks, peers, RPC)"
    );
    println!("  getnonce [address]                  next expected nonce for an address");
    println!("  getlistwallet                       list all addresses in the wallet");
    println!("  getcreatewallet                     create a new Legacy (Base58Check) address in the wallet");
    println!("  getcreatewalletbech32               create a new Native SegWit (Bech32) address in the wallet");
    println!("  getaddressinfo \"<address>\"          get detailed information for an address");
    println!("  setlabel \"<address>\" \"<label>\"      set a label for a wallet address");
    println!("  backupwallet \"<destination>\"        backup the wallet.dat file");
    println!("  encryptwallet \"<password>\"          encrypt the wallet with a password");
    println!("  walletpassphrase \"<password>\" [secs] unlock the wallet, optionally locking again after [secs] seconds");
    println!("  walletlock                          lock the wallet (forget the password held in memory)");
    println!(
        "  getaddtowallet                      use the default wallet address as the mining target"
    );
    println!("  getaddtoaddress \"<address>\"         set a manual mining address");
    println!("  generatetoaddress <n> \"<address>\"   mine n blocks directly to the given address");
    println!("  sendtoaddress <amount> \"<to>\"       send coins to <to>. The wallet auto-selects a source address.");
    println!("  sendmessage \"<msg>\" [from] [fee]   broadcast an on-chain message via self-send");
    println!("  getmessages [address] [start] [end]  fetch on-chain messages");
    println!("  submitblock <block_json_file>       submit a block from a JSON file");
    println!(
        "  dumpprivkey \"<address>\"             display the private key for the given address"
    );
    println!("  dumpwallet                          dump all wallet addresses and private keys");
    println!("  importprivkey \"<privkey>\" [type]  import a private key (type: bech32 default, legacy, both)");
    println!("  getbalance [address]                compute the wallet balance");
    println!();
    println!("daemon:");
    println!("  xepayd [-testnet|-regtest]       run the node in the foreground, Ctrl+C stops it");
    println!(
        "  xepayd -datadir=<dir> -conf=<file> -pid=<file> -printtoconsole   more node options"
    );
    println!(
        "  xepayd -daemon                   run the node in the background (--daemon also works)"
    );
    println!("  xepay-miner                     run the standalone miner");
}
