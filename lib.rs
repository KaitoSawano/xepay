// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! XEPAY library crate.
//!
//! Layout of the repository root (one folder per domain, like a node client
//! usually looks):
//!
//! - `chain/`     the chain state, validation, proof of work check; `types/` (blocks, transactions)
//! - `consensus/` consensus parameters, rule schedule and the genesis block
//! - `keys/`      addresses of the network the node runs on (the primitives are in `crypto/`)
//! - `node/`      configuration file, data directory, logging, metrics, small helpers
//! - `version/`   the software version (one file, see `docs/VERSIONING.md`)
//! - `p2p/`       peer-to-peer network; `discovery/`, `session/`, `wire/`, `relay/`
//! - `rpc/`       JSON-RPC server, its login, and the commands (`rpc/src/handlers/`, one file per topic)
//! - `storage/`   `blocks/` (block files, index, undo data, journal), `accounts/` (state database, trie)
//! - `wallet/`    the wallet: keys, addresses, wallet file, encryption
//! - `stratum/`   the Stratum mining server and the matching client (`docs/STRATUM.md`)
//! - `cmd/`       the executables (`xepay`, `xepayd`, `xepay-miner`, `xepay-genesis`)
//! - `tests/`     `integration/` (Rust tests, one binary) and `repo/` (Python checks)
//! - `crypto/`    the crate `xepay-crypto`: SHA3, Xephash, AES-GCM, PBKDF2, Ed25519, Base58, Bech32
//! - `core/`      the crate `xepay-core`
//!
//! The older flat module paths (`xepay::block`, `xepay::blockchain`, ...) are
//! kept as re-exports below, so code that uses them does not change.

// The sources of most folders are in `<folder>/src/`. `keys/` has no `src/`.
#[path = "chain/src/mod.rs"]
pub mod chain;
#[path = "consensus/src/mod.rs"]
pub mod consensus;
pub mod keys;
#[path = "node/src/mod.rs"]
pub mod node;
#[path = "p2p/src/mod.rs"]
pub mod p2p;
// Folders that name their main file after the folder (not `mod.rs`).
#[path = "rpc/src/rpc.rs"]
pub mod rpc;
#[path = "storage/src/mod.rs"]
pub mod storage;
#[path = "stratum/src/mod.rs"]
pub mod stratum;
#[path = "version/version.rs"]
pub mod version;
#[path = "wallet/src/wallet.rs"]
pub mod wallet;

// Flat paths, as before the files were sorted into folders.
pub use chain::{block, blockchain, hashrate, pow, transaction, txpool, validation};
pub use keys::ed25519;
pub use node::{config, datadir, seal, utils};
pub use rpc::auth as rpc_auth;
pub use xepay_crypto::{base58, bech32};
