// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Storage layer for XEPAY.
//!
//! Legacy storage functions (blocks, mempool, state snapshot) live in this
//! file (`storage/src/mod.rs`) next to the submodules.

pub mod accounts;
pub mod blocks;
pub mod index;
pub mod kv;

// The module paths that existed before the files were sorted into folders.
pub use accounts::{account, proof, snapshot, state, trie};
pub use blocks::{block_index, block_store, reorg_journal, repair, undo};

pub use account::Account;
pub use block_index::{BlockIndex, BlockIndexEntry, BlockStatus};
pub use block_store::BlockStore;
pub use state::{StateDB, StateTip};
pub use undo::{UndoData, UndoEntry};

// P2P-only helper: write the block to disk without touching the state.
// This keeps P2P from interfering with the mining process.
pub fn save_block_only(block: &crate::block::Block) -> Result<(), String> {
    let store =
        BlockStore::open_default().map_err(|e| format!("failed to open block store: {}", e))?;
    store
        .write_block(block, BlockStatus::Active)
        .map_err(|e| format!("failed to write block: {}", e))?;
    Ok(())
}

/// Save a block that has been validated but does not extend the current
/// active chain. The block is stored on disk and indexed with the
/// `ValidFork` status, so that it can be connected later if its branch
/// gains more chainwork.
pub fn save_side_chain_block(block: &crate::block::Block) -> Result<(), String> {
    let store =
        BlockStore::open_default().map_err(|e| format!("failed to open block store: {}", e))?;
    store
        .write_block(block, BlockStatus::ValidFork)
        .map_err(|e| format!("failed to write side chain block: {}", e))?;
    Ok(())
}

/// Stale blocks that the block at `tip_height + 1` may still include as
/// uncles: valid fork blocks stored on disk whose height lies within the uncle
/// depth. Returns an empty list when the store cannot be read (a miner then
/// simply mines without uncles).
pub fn load_uncle_candidates(tip_height: u64) -> Vec<crate::block::Block> {
    let next = tip_height.saturating_add(1);
    let depth = crate::consensus::rules::max_uncle_depth_at(next);
    let low = next.saturating_sub(depth);
    let store = match BlockStore::open_default() {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };
    let entries = match store.all_valid_forks() {
        Ok(e) => e,
        Err(_) => return Vec::new(),
    };
    entries
        .into_iter()
        .filter(|e| e.height >= low && e.height <= tip_height)
        .filter_map(|e| store.read_block(&e.hash).ok().flatten())
        .collect()
}

/// Switch the status of a stored block. Used during a reorganization to
/// demote the old active tip to `ValidFork` and promote the new tip to
/// `Active`.
pub fn set_block_status(hash: &str, status: BlockStatus) -> Result<(), String> {
    let store =
        BlockStore::open_default().map_err(|e| format!("failed to open block store: {}", e))?;
    store
        .set_status(hash, status)
        .map_err(|e| format!("failed to update block status: {}", e))?;
    Ok(())
}

use std::collections::BTreeMap;
use std::io::{Error, Read, Write};

use crate::block::Block;
use crate::blockchain::Blockchain;
use crate::consensus::genesis;
use crate::consensus::spec;
use crate::datadir;
use crate::node::trace::step;

pub const BLOCKS_PER_FILE: usize = 1000;

/// Persist the chain to disk.
///
/// The order of operations is important:
///   1. Flush the state database so that every pending write reaches
///      the backing store.
///   2. Save the mempool and state snapshot.
///   3. Persist every block that is not yet in the append-only block store.
///
/// Blocks are normally written to disk by `save_block_only` as soon as they
/// are accepted through P2P, but blocks produced by the local miner
/// (`generatetoaddress`) or submitted through RPC (`submitblock`) never go
/// through that path. This function closes the gap: it walks the in-memory
/// chain and appends any missing block to the block store. `write_block` is
/// idempotent, so calling it on every save is safe.
pub fn save_chain(chain: &mut Blockchain) -> std::io::Result<()> {
    step(
        "save",
        &format!(
            "save_chain start, {} blocks, {}",
            chain.chain.len(),
            crate::node::threads::stack_report()
        ),
    );
    datadir::ensure_dirs()?;

    // Step 1: flush the state database so that every pending write
    // reaches the backing store.
    chain
        .state
        .flush()
        .map_err(|e| Error::other(format!("failed to flush state: {}", e)))?;
    step("save", "state flushed");

    // Step 2: persist mempool and the state snapshot.
    save_mempool(&chain.mempool)?;
    step("save", "mempool saved");
    save_state_snapshot(chain)?;
    step("save", "state snapshot saved");

    // Step 3: persist every block to the append-only block store.
    // `write_block` is idempotent, so re-writing already-stored blocks
    // is harmless and guarantees that locally mined blocks are persisted.
    // A failure here is an error: the caller must not be told that the chain
    // was saved when a block (or the block index) could not be written.
    let store = BlockStore::open_default()
        .map_err(|e| Error::other(format!("failed to open the block store: {}", e)))?;
    step("save", "block store opened");
    let total = chain.chain.len();
    for (i, block) in chain.chain.iter().enumerate() {
        if i.is_multiple_of(5000) || i + 3 >= total {
            step(
                "save",
                &format!("writing block {} of {}", block.index, total),
            );
        }
        store
            .write_block(block, BlockStatus::Active)
            .map_err(|e| Error::other(format!("failed to persist block {}: {}", block.index, e)))?;
    }
    step("save", "save_chain done");

    Ok(())
}

pub fn load_chain() -> std::io::Result<Blockchain> {
    load_chain_with(true)
}

/// `allow_repair`: when the stored chain has a gap, the block index is put right from the block
/// files (`repair`) and the load is tried once more. The second try runs with `false`, so a repair
/// that did not help ends in an error and never in a loop.
fn load_chain_with(allow_repair: bool) -> std::io::Result<Blockchain> {
    let db_path = datadir::state_db_path();

    let store = BlockStore::open_default()
        .map_err(|e| Error::other(format!("failed to open block store: {}", e)))?;

    // A reorganization that was cut short by a crash is finished or undone
    // BEFORE the active chain is read from the index, so that the chain that is
    // loaded is never a mix of the old and the new branch (see `reorg_journal`).
    let interrupted_reorg = reorg_journal::recover(&store)
        .map_err(|e| Error::other(format!("reorganization recovery failed: {}", e)))?;
    if let Some(phase) = interrupted_reorg {
        eprintln!(
            "[node] an interrupted reorganization ({:?}) was recovered from its journal",
            phase
        );
    }

    let mut blocks = store
        .all_blocks()
        .map_err(|e| Error::other(format!("failed to read blocks: {}", e)))?;

    let expected_genesis_hash = genesis::expected_genesis_hash_for(spec::current_network());

    // An empty index next to block files: the index was made new (it was made by another storage
    // engine and moved aside, or it was removed). The files hold every block, so the index is
    // built again from them (see `repair`).
    if blocks.is_empty() && allow_repair && repair::has_block_records(store.directory()) {
        eprintln!("[node] the block index is empty but block files exist. Building it from the block files...");
        let report = repair::repair_index(&store, expected_genesis_hash)
            .map_err(|e| Error::other(format!("building the block index failed: {}", e)))?;
        eprintln!("[node] block index built: {}", report.summary());
        for line in &report.damaged {
            eprintln!("[node] WARNING: a block file is damaged: {}", line);
        }
        drop(blocks);
        return load_chain_with(false);
    }

    // If the block store does not start with genesis, try to find it
    // among the stored blocks and prepend it. This handles datadirs that
    // were created by older versions of the code, which never persisted
    // the genesis block to the append-only store.
    if !blocks.is_empty() && (blocks[0].index != 0 || blocks[0].hash != expected_genesis_hash) {
        if let Some(pos) = blocks
            .iter()
            .position(|b| b.index == 0 && b.hash == expected_genesis_hash)
        {
            let genesis_block = blocks.remove(pos);
            blocks.insert(0, genesis_block);
            if let Err(e) = store.write_block(&blocks[0], BlockStatus::Active) {
                eprintln!(
                    "[storage] WARNING: failed to persist recovered genesis block: {}",
                    e
                );
            }
        }
    }

    // Fallback: if the block index is empty (for example, because the
    // datadir was created before the append-only block store was
    // introduced), read blocks from the legacy whole-Vec files and
    // re-index them into the block store so that future starts are fast.
    if blocks.is_empty() {
        let legacy = load_blocks()?;
        if !legacy.is_empty() {
            for block in &legacy {
                let _ = store.write_block(block, BlockStatus::Active);
            }
            blocks = legacy;
        }
    }

    if blocks.is_empty() {
        let mut fresh = Blockchain::new();
        // BUG FIX: a state database that survived the loss of the block store
        // (for example after "remove the block data and resync") must not be
        // paired with a chain that holds only the genesis block. Its accounts
        // belong to blocks this node no longer has, so the next block would be
        // applied on a wrong state: a permanent bad-state-root from every peer,
        // or a silent fork below the state-root activation height.
        let genesis_hash = fresh.chain[0].hash.clone();
        let stale_tip = match fresh.state.tip() {
            Some(t) => t.height != 0 || t.hash != genesis_hash,
            None => false,
        };
        if stale_tip || fresh.state.account_count() > 1 {
            rebuild_state_upto(&mut fresh, 0).map_err(Error::other)?;
        }
        return Ok(fresh);
    }

    // If the stored chain still does not start with genesis, reconstruct
    // the genesis block from the compiled-in parameters and prepend it.
    // This is safe because the genesis block is deterministic and the
    // first stored block must extend it. Datadirs created before the
    // genesis block was persisted to the block store fall into this
    // branch and are recovered without requiring a full reindex.
    if blocks[0].index != 0 {
        let genesis_block = Block::genesis();
        if blocks[0].index == 1
            && blocks[0].previous_hash == genesis_block.hash
            && genesis_block.hash == expected_genesis_hash
        {
            if let Err(e) = store.write_block(&genesis_block, BlockStatus::Active) {
                eprintln!(
                    "[storage] WARNING: failed to persist reconstructed genesis block: {}",
                    e
                );
            }
            blocks.insert(0, genesis_block);
        } else {
            return Err(Error::other(
                "consensus failure: the first block on disk is not the genesis block.",
            ));
        }
    }
    if blocks[0].previous_hash != crate::consensus::genesis::GENESIS_PREVIOUS_HASH {
        return Err(Error::other(
            "consensus failure: the genesis block previous_hash is not zero.",
        ));
    }

    // ------------------------------------------------------------------
    // Genesis hash validation
    // ------------------------------------------------------------------
    //
    // Verify that the genesis block on disk matches the expected genesis
    // hash for the current network. If it does not match, the on-disk
    // chain was created with a different genesis block (for example,
    // before a hard fork) and must be reindexed or deleted.
    //
    // This check mirrors the behaviour of reference node implementations,
    // which refuse to start when the on-disk genesis block does not match
    // the consensus parameters compiled into the binary.
    if blocks[0].hash != expected_genesis_hash {
        return Err(Error::other(format!(
            "consensus failure: the genesis block on disk (hash {}) does not match \
             the expected genesis hash ({}). The on-disk chain was created with a \
             different genesis block. This usually means the datadir was created \
             before a hard fork that changed a genesis parameter (a new network). \
             The old chain cannot be continued. BACK UP your wallet file first, \
             then remove the block data and restart so the node syncs the new \
             chain:\n\
             \n    rm -rf {}\n\
             \n-reindex does not help: it does not replace the genesis block.",
            blocks[0].hash,
            expected_genesis_hash,
            datadir::as_str(&datadir::datadir())
        )));
    }

    // Structural integrity check of the stored chain: every block must sit at
    // its own height and link to its predecessor. A gap, a duplicate height or
    // a broken link means the block data is damaged or incomplete, and
    // everything after this point (the state recovery indexes the chain by
    // height) assumes a continuous chain, so the start is refused.
    if let Some(problem) = chain_continuity_problem(&blocks) {
        if allow_repair {
            // The block files hold every block that was stored; only the index that says which
            // of them is on the active chain is wrong. Put it right from the files instead of
            // asking for the data to be thrown away (see `repair`).
            eprintln!(
                "[node] the block index is not a continuous chain ({}). Repairing it from the block files...",
                problem
            );
            match repair::backup_index(store.directory()) {
                Ok(dir) => eprintln!("[node] the old index was copied to {}", dir.display()),
                Err(e) => eprintln!(
                    "[node] WARNING: the old index could not be copied first: {}",
                    e
                ),
            }
            let report = repair::repair_index(&store, expected_genesis_hash)
                .map_err(|e| Error::other(format!("repairing the block index failed: {}", e)))?;
            eprintln!("[node] block index repaired: {}", report.summary());
            for line in &report.damaged {
                eprintln!("[node] WARNING: a block file is damaged: {}", line);
            }
            if let Some(before) = report.previous_tip_height {
                if report.tip_height < before {
                    eprintln!(
                        "[node] the chain is shorter now (height {} instead of {}): the blocks above the \
                         missing one are kept as side blocks and come back when the node syncs with peers",
                        report.tip_height, before
                    );
                }
            }
            drop(blocks);
            return load_chain_with(false);
        }
        return Err(Error::other(format!(
            "consensus failure: the block store is not a continuous chain: {}. \
             The block index was repaired from the block files and it did not help: the block \
             data is damaged or incomplete. BACK UP your wallet file first, \
             then remove the block data and restart so the node syncs the chain again: \
             {}",
            problem,
            datadir::as_str(&datadir::datadir())
        )));
    }

    let mempool = load_mempool().unwrap_or_default();
    // The file keeps no times: without a stamp a loaded transaction would never expire.
    let mempool_timestamps = mempool_stamps(&mempool, (crate::utils::now_millis() / 1000) as u64);

    // Check the reindex mode.
    let reindex_requested = std::env::var("XEPAY_REINDEX").is_ok();

    if reindex_requested {
        eprintln!("[node] Manual reindex requested. Deleting state database...");
        let _ = std::fs::remove_dir_all(&db_path);
        let _ = crate::storage::undo::delete_all();
    }

    // A corrupt state database is not fatal: it is derived data, so it is
    // wiped and rebuilt from the block store.
    // A database that is merely LOCKED by another running node is not
    // corrupt and is never wiped (see `open_state_db`).
    let state = open_state_db(&db_path)?;

    let mut chain = Blockchain {
        chain: blocks,
        nbits: crate::consensus::spec::current_network().genesis_nbits(),
        mempool,
        balances: std::collections::HashMap::new(),
        nonces: std::collections::HashMap::new(),
        mempool_timestamps,
        queued: Vec::new(),
        promoted_unannounced: Vec::new(),
        addresses: Vec::new(),
        state,
        fault: None,
        hash_index: std::sync::Mutex::new(crate::blockchain::ChainHashIndex::default()),
        supply_index: std::sync::Mutex::new(crate::blockchain::SupplyIndex::default()),
    };

    // Populate the address list from the state snapshot and from the
    // block history. The address list is used by GetStateRange to serve
    // accounts to peers during fast sync, so it must be complete even if
    // the snapshot file is missing or empty.
    // The list is built with a set: a `Vec::contains` per address made this quadratic.
    let mut seed = vec![crate::chain::addresses::GENESIS_ENTRY.to_string()];
    let snapshot_path = datadir::chainstate_dir().join("state_snapshot.json");
    if let Ok(data) = datadir::read_sealed_string(&snapshot_path) {
        if let Ok(map) =
            serde_json::from_str::<std::collections::HashMap<String, serde_json::Value>>(&data)
        {
            let mut known: std::collections::HashSet<String> = seed.iter().cloned().collect();
            for addr in map.keys() {
                if known.insert(addr.clone()) {
                    seed.push(addr.clone());
                }
            }
        }
    }

    // Always walk the block history to recover addresses that are not
    // present in the snapshot. This is cheap because the chain is
    // already loaded in memory.
    chain.addresses = crate::chain::addresses::collect(&chain.chain, seed);

    println!(
        "[node] loaded {} addresses from state snapshot and block history",
        chain.addresses.len()
    );

    // Always verify that the on-disk state matches the chain tip. If it
    // does not, rebuild the state from the block history. This handles
    // three cases that all look the same to the node:
    //   1. The state database was deleted while the block store was kept.
    //   2. The state database was written by a build that did not flush
    //      every update, and the process was killed before the flush.
    //   3. The state database was reset by a reorganization that failed
    //      halfway through, leaving the chain tip ahead of the state.
    //
    // The check runs on every start, not only when the state looks empty,
    // because an empty-looking state with a non-empty chain is exactly
    // the failure mode that produced a state that lags the chain tip.
    // A malformed rule schedule must stop the node before anything else.
    if let Err(e) = crate::consensus::rules::validate_schedule() {
        eprintln!("[node] FATAL: invalid rule schedule: {}", e);
        std::process::exit(1);
    }
    // A malformed checkpoint table must stop the node before anything else.
    if let Err(e) = crate::blockchain::checkpoint::self_check() {
        eprintln!("[node] FATAL: invalid checkpoint table: {}", e);
        std::process::exit(1);
    }
    // An explicit reindex always replays every block (and verifies each
    // declared state root); otherwise the state is recovered from its
    // atomic tip marker.
    // `-loadsnapshot=<name>`: start from a verified snapshot instead of replaying the old blocks.
    // The snapshot is checked against the block header of this node's own chain; the blocks above
    // its height are replayed by the normal recovery below. It replaces the state database, so it
    // cannot be combined with a reindex (which would replay everything anyway).
    if let Ok(name) = std::env::var("XEPAY_LOADSNAPSHOT") {
        if reindex_requested {
            eprintln!("[node] FATAL: -loadsnapshot and -reindex cannot be used together");
            std::process::exit(1);
        }
        let loaded = crate::storage::snapshot::read_file(&name)
            .and_then(|s| crate::storage::snapshot::load_into(&mut chain, &s).map(|_| s.height));
        match loaded {
            Ok(height) => println!(
                "[node] state loaded from snapshot {} (height {})",
                name, height
            ),
            Err(e) => {
                eprintln!("[node] FATAL: cannot load snapshot {}: {}", name, e);
                eprintln!("[node] Remove -loadsnapshot to continue (the state is rebuilt from the blocks if it was left incomplete).");
                std::process::exit(1);
            }
        }
    }
    let recovered = if reindex_requested {
        rebuild_state_from_blocks(&mut chain).map_err(|e| e.to_string())
    } else if interrupted_reorg == Some(reorg_journal::Phase::Applying) {
        // The crash came while the new branch was being applied: the state
        // database can be at any point between the two branches, and the undo
        // records are keyed by height only. It is rebuilt from the active
        // blocks (every declared state root is verified on the way) instead
        // of being trusted.
        eprintln!("[node] rebuilding the state after an interrupted reorganization");
        rebuild_state_upto(&mut chain, u64::MAX)
    } else {
        recover_state(&mut chain)
    };
    if let Err(e) = recovered {
        eprintln!("[node] FATAL: state recovery failed: {}", e);
        std::process::exit(1);
    }
    // The difficulty is derived from the chain; recompute it after loading.
    chain.adjust_difficulty();
    // Checkpoints are enforced on the stored chain too, not only on new blocks.
    if let Err(e) = crate::blockchain::checkpoint::verify_chain(&chain.chain) {
        eprintln!("[node] FATAL: stored chain violates a checkpoint: {}", e);
        eprintln!("[node] The data directory is corrupt, tampered with or on another fork.");
        eprintln!("[node] Remove the block data and resync from the network.");
        std::process::exit(1);
    }

    if reindex_requested {
        eprintln!("[node] Reindex complete.");
    }

    // SECURITY FIX: a mempool saved by an older build can still hold overdrawn
    // or already-mined entries. Now that the state is ready, drop every entry
    // that can no longer be mined so it is not relayed or mined against.
    chain.prune_mempool_after_block();

    Ok(chain)
}

/// The arrival time (in seconds) of every transaction of a mempool that was loaded from disk:
/// the time of the start. They can then expire like any other (`evict_expired_transactions`).
pub fn mempool_stamps(
    mempool: &[crate::transaction::Transaction],
    now_secs: u64,
) -> std::collections::HashMap<String, u64> {
    mempool
        .iter()
        .map(|t| (t.txid.clone(), now_secs))
        .collect()
}

/// Return a description of the first structural problem in the loaded
/// chain, or `None` when it is a continuous chain starting at genesis.
fn chain_continuity_problem(blocks: &[Block]) -> Option<String> {
    for i in 1..blocks.len() {
        if blocks[i].index != i as u64 {
            return Some(format!(
                "position {} holds a block with height {}",
                i, blocks[i].index
            ));
        }
        if blocks[i].previous_hash != blocks[i - 1].hash {
            return Some(format!("block {} does not link to block {}", i, i - 1));
        }
    }
    None
}

/// Open the state database.
///
/// If it is locked by another process (for example a second `xepayd` was
/// started on the same data directory) wait for the lock to be released and
/// then fail WITHOUT touching the files: wiping a database that another node
/// is still using would destroy its state. Only a database that is really
/// damaged (`is_corruption_error`), or that another storage engine wrote
/// (`ENGINE_MISMATCH`), is wiped and rebuilt from the block store (it is
/// derived data). Any other failure (a full disk, too many open files, a
/// permission) is returned and no file is touched.
fn open_state_db(db_path: &std::path::Path) -> std::io::Result<crate::storage::StateDB> {
    let mut waited = 0u32;
    loop {
        match crate::storage::StateDB::open(db_path) {
            Ok(s) => return Ok(s),
            Err(e) if crate::storage::block_index::is_lock_error(&e) => {
                if waited >= 15 {
                    return Err(Error::other(format!(
                        "the state database is locked by another process ({}). \
                         Is another xepayd already running on this data directory? \
                         Stop it first with `./xepay stop`.",
                        e
                    )));
                }
                if waited == 0 {
                    eprintln!(
                        "[node] state db is locked by another process; waiting for it to be released..."
                    );
                }
                waited += 1;
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
            Err(e)
                if crate::storage::block_index::is_corruption_error(&e)
                    || e.starts_with(crate::storage::kv::ENGINE_MISMATCH) =>
            {
                eprintln!("[node] state db unreadable ({}); recreating", e);
                if e.starts_with(crate::storage::kv::ENGINE_MISMATCH) {
                    // Another engine made it and it is not damaged: move it aside, as the message
                    // of the store says, instead of deleting it.
                    match crate::storage::kv::set_aside(db_path) {
                        Ok(Some(moved)) => {
                            eprintln!("[node] the old state db was moved to {}", moved.display())
                        }
                        Ok(None) => {}
                        Err(why) => {
                            return Err(Error::other(format!(
                                "cannot move the state db {} aside: {}",
                                db_path.display(),
                                why
                            )))
                        }
                    }
                } else if let Err(rm) = std::fs::remove_dir_all(db_path) {
                    return Err(Error::other(format!(
                        "cannot remove the damaged state db {}: {}",
                        db_path.display(),
                        rm
                    )));
                }
                return crate::storage::StateDB::open(db_path)
                    .map_err(|e| Error::other(format!("failed to open state db: {}", e)));
            }
            Err(e) => {
                return Err(Error::other(format!(
                    "cannot open the state database {} ({}). It was not touched: fix the cause \
                     (disk space, open-file limit, permissions) and start again",
                    db_path.display(),
                    e
                )));
            }
        }
    }
}

fn rebuild_state_from_blocks(chain: &mut Blockchain) -> std::io::Result<()> {
    rebuild_state_upto(chain, u64::MAX).map_err(Error::other)?;
    println!(
        "[node] reindex populated {} addresses",
        chain.addresses.len()
    );
    Ok(())
}

/// Rebuild the state by replaying blocks 1..=target_height through the
/// same atomic `connect_block` used for live blocks. From the activation
/// height every block's declared state root is verified on the way, so a
/// reindex doubles as a full consistency check.
pub fn rebuild_state_upto(chain: &mut Blockchain, target_height: u64) -> Result<(), String> {
    chain.state.reset()?;
    // Crash marker: if the process dies during the rebuild, the next
    // start sees this impossible height and rebuilds again instead of
    // trusting a half-built state.
    chain.state.set_tip(&crate::storage::StateTip {
        height: u64::MAX,
        hash: "rebuilding".to_string(),
        state_root: String::new(),
    })?;
    let genesis = chain
        .chain
        .first()
        .ok_or_else(|| "chain is empty".to_string())?
        .clone();
    chain.state.update_account(
        "GENESIS",
        &Account {
            nonce: 0,
            balance: genesis.reward,
            immature_rewards: BTreeMap::new(),
            code: Vec::new(),
            storage: BTreeMap::new(),
            auth_hash: Vec::new(),
        },
    )?;
    let end = (target_height.min(usize::MAX as u64) as usize).min(chain.chain.len() - 1);
    for i in 1..=end {
        let b = chain.chain[i].clone();
        chain
            .connect_block(&b)
            .map_err(|e| format!("rebuild failed at block {}: {}", b.index, e))?;
    }
    if end == 0 {
        chain.state.set_tip(&crate::storage::StateTip {
            height: 0,
            hash: genesis.hash.clone(),
            state_root: String::new(),
        })?;
    }
    chain.state.flush()
}

/// Bring the state database in line with the block store after a start.
///
/// The tip marker is written atomically with every block, so after a
/// crash the state is exactly at some block height:
///  - same tip: nothing to do (the trie root is re-checked);
///  - one or more blocks behind: the missing blocks are replayed;
///  - exactly one block ahead (block saved late): rolled back with undo;
///  - anything else, or a root mismatch: full rebuild.
fn recover_state(chain: &mut Blockchain) -> Result<(), String> {
    let tip = chain.chain.last().cloned().ok_or("chain is empty")?;
    let st = match chain.state.tip() {
        Some(t) => t,
        None => {
            // No tip marker (missing or unreadable). Nothing stored locally says
            // which block this state belongs to, so it is not trusted: counting
            // accounts or finding the reward of the tip block proves nothing,
            // and the root of the local database must not become the new truth.
            // The state is accepted only when its root equals the state root
            // that the validated tip block COMMITS to (so the accounts are
            // exactly the accounts after that block). In every other case the
            // blocks are replayed, and the replay verifies every declared root.
            if crate::consensus::rules::state_root_active(tip.index)
                && !tip.state_root.is_empty()
                && chain.state.state_root() == tip.state_root
            {
                return chain.state.set_tip(&crate::storage::StateTip {
                    height: tip.index,
                    hash: tip.hash.clone(),
                    state_root: tip.state_root.clone(),
                });
            }
            eprintln!("[node] no state tip marker and no matching state root: replaying the chain");
            return rebuild_state_upto(chain, u64::MAX);
        }
    };

    let root_ok = |chain: &Blockchain, t: &crate::storage::StateTip| -> bool {
        let computed = chain.state.state_root();
        computed == t.state_root || !crate::consensus::rules::state_root_active(t.height)
    };

    if st.height == tip.index {
        let declared_ok = !crate::consensus::rules::state_root_active(tip.index)
            || st.state_root == tip.state_root;
        if st.hash == tip.hash && declared_ok && root_ok(chain, &st) {
            return Ok(());
        }
        eprintln!("[node] state tip/root mismatch at height {}", tip.index);
        return rebuild_state_upto(chain, u64::MAX);
    }

    if st.height < tip.index {
        // The marker must name a block of this chain, and (from the activation
        // height) its root must be the root that block commits to, not only the
        // root the marker itself claims.
        let known = match chain.chain.get(st.height as usize) {
            Some(b) => b.clone(),
            None => return rebuild_state_upto(chain, u64::MAX),
        };
        let committed_ok = !crate::consensus::rules::state_root_active(known.index)
            || st.state_root == known.state_root;
        if known.hash != st.hash || !committed_ok || !root_ok(chain, &st) {
            return rebuild_state_upto(chain, u64::MAX);
        }
        eprintln!(
            "[node] state is {} block(s) behind; replaying",
            tip.index - st.height
        );
        for i in (st.height as usize + 1)..chain.chain.len() {
            let b = chain.chain[i].clone();
            if chain.connect_block(&b).is_err() {
                return rebuild_state_upto(chain, u64::MAX);
            }
        }
        return Ok(());
    }

    if tip.index.checked_add(1) == Some(st.height) {
        let new_tip = crate::storage::StateTip {
            height: tip.index,
            hash: tip.hash.clone(),
            state_root: tip.state_root.clone(),
        };
        if chain.state.rollback_block(st.height, &new_tip)? {
            // The undo record is keyed by height: make sure that the state
            // really is the state after the chain tip now.
            if root_ok(chain, &new_tip) {
                return Ok(());
            }
        }
    }
    rebuild_state_upto(chain, u64::MAX)
}

#[derive(serde::Serialize, serde::Deserialize)]
struct AccountSnapshot {
    nonce: u64,
    balance: u64,
    /// Immature rewards keyed by height. The snapshot mirrors the
    /// in-memory account representation so that a snapshot written by an
    /// older build (which stored a `Vec`) fails to deserialize instead
    /// of silently producing a different state.
    immature_rewards: BTreeMap<u64, u64>,
    code: Vec<u8>,
    storage: Vec<(String, String)>,
}

pub fn save_state_snapshot(chain: &Blockchain) -> std::io::Result<()> {
    // Write the snapshot even if the address list is small, so that
    // load_chain can recover the addresses from it on the next start.
    let mut accounts: std::collections::HashMap<String, AccountSnapshot> =
        std::collections::HashMap::new();

    step(
        "save",
        &format!("snapshot: reading {} accounts", chain.addresses.len()),
    );
    // One pass of a single iterator instead of one `get` per account. In the field the process
    // overflowed its stack INSIDE a database `get` (4 KiB of 256 MiB in use when the call began),
    // always about 200 reads into the save, only after a long mining run; a pass of one
    // iterator does not make those reads.
    let (mut stored, _keys) = chain
        .state
        .export_all()
        .map_err(|e| Error::other(format!("cannot read the state for the snapshot: {}", e)))?;
    step(
        "save",
        &format!("snapshot: {} accounts exported in one pass", stored.len()),
    );
    for addr in chain.addresses.iter() {
        let read = stored.remove(addr);
        if let Some(acc) = read {
            let storage_hex: Vec<(String, String)> = acc
                .storage
                .iter()
                .map(|(k, v)| (hex::encode(k), hex::encode(v)))
                .collect();
            accounts.insert(
                addr.clone(),
                AccountSnapshot {
                    nonce: acc.nonce,
                    balance: acc.balance,
                    immature_rewards: acc.immature_rewards,
                    code: acc.code,
                    storage: storage_hex,
                },
            );
        }
    }

    step("save", "snapshot: accounts read, building the json");
    let json = serde_json::to_string_pretty(&accounts).map_err(Error::other)?;
    step(
        "save",
        &format!("snapshot: json built, {} bytes", json.len()),
    );
    datadir::write_sealed(
        &datadir::chainstate_dir().join("state_snapshot.json"),
        json.as_bytes(),
        false,
    )
}

/// Write all blocks in the chain to the legacy whole-Vec block files.
///
/// This function is kept for backward compatibility with datadirs
/// created before the append-only block store was introduced. New
/// blocks are written by `save_block_only` through the block store.
pub fn save_blocks(chain: &Blockchain) -> std::io::Result<()> {
    let total = chain.chain.len();
    let mut file_index = 0u32;
    let mut written = 0usize;

    while written < total {
        let end = (written + BLOCKS_PER_FILE).min(total);
        let slice = &chain.chain[written..end];
        let path = datadir::block_file(file_index);

        let encoded = bincode::serialize(slice)
            .map_err(|e| Error::other(format!("bincode serialize error: {}", e)))?;

        let mut file = std::fs::File::create(path)?;
        file.write_all(&encoded)?;
        file.flush()?;

        written = end;
        file_index += 1;
    }
    Ok(())
}

/// Load all blocks from the legacy whole-Vec block files.
///
/// The loader tries the whole-`Vec<Block>` format first, because that is
/// the format written by `save_blocks` and used by datadirs created
/// before the append-only block store was introduced. If that fails, it
/// falls back to the length-prefixed append format written by
/// `crate::storage::save_block_only`.
pub fn load_blocks() -> std::io::Result<Vec<Block>> {
    let mut all: Vec<Block> = Vec::new();
    let mut i = 0u32;

    loop {
        let path = datadir::block_file(i);
        if !path.exists() {
            break;
        }

        let mut file = std::fs::File::open(&path)?;
        let mut buffer = Vec::new();
        file.read_to_end(&mut buffer)?;

        if buffer.is_empty() {
            i += 1;
            continue;
        }

        // Try the whole-Vec format first.
        if let Ok(mut chunk) = bincode::deserialize::<Vec<Block>>(&buffer) {
            all.append(&mut chunk);
            i += 1;
            continue;
        }

        // Fall back to the length-prefixed append format.
        let mut offset = 0usize;
        let mut ok = true;
        let mut blocks = Vec::new();
        while offset + 4 <= buffer.len() {
            let len_bytes = &buffer[offset..offset + 4];
            let len = u32::from_le_bytes([len_bytes[0], len_bytes[1], len_bytes[2], len_bytes[3]])
                as usize;
            offset += 4;
            if offset
                .checked_add(len)
                .is_none_or(|end| end > buffer.len())
            {
                ok = false;
                break;
            }
            match Block::from_bincode(&buffer[offset..offset + len]) {
                Ok(b) => blocks.push(b),
                Err(_) => {
                    ok = false;
                    break;
                }
            }
            offset += len;
        }

        if ok && !blocks.is_empty() {
            all.extend(blocks);
            i += 1;
            continue;
        }

        return Err(Error::other(format!(
            "bincode deserialize error in {}",
            path.display()
        )));
    }
    Ok(all)
}

pub fn save_mempool(mempool: &[crate::transaction::Transaction]) -> std::io::Result<()> {
    let json = serde_json::to_string_pretty(mempool).map_err(Error::other)?;
    datadir::write_sealed(&datadir::mempool_path(), json.as_bytes(), false)
}

pub fn load_mempool() -> std::io::Result<Vec<crate::transaction::Transaction>> {
    let data = datadir::read_sealed_string(&datadir::mempool_path())?;
    let v: Vec<crate::transaction::Transaction> =
        serde_json::from_str(&data).map_err(Error::other)?;
    Ok(v)
}

#[cfg(test)]
mod mempool_stamp_tests {
    use super::mempool_stamps;
    use crate::transaction::Transaction;

    #[test]
    fn every_loaded_transaction_gets_the_start_time() {
        let a = Transaction::new("GENESIS", "GENESIS", 1, 1, 0);
        let b = Transaction::new("GENESIS", "GENESIS", 2, 1, 1);
        let stamps = mempool_stamps(&[a.clone(), b.clone()], 1_700_000_000);
        assert_eq!(stamps.len(), 2);
        assert_eq!(stamps.get(&a.txid), Some(&1_700_000_000));
        assert_eq!(stamps.get(&b.txid), Some(&1_700_000_000));
        assert!(mempool_stamps(&[], 5).is_empty());
    }
}
