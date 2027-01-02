# XEPAY CHAIN

> A fast-block Layer-1 payment network written in Rust.
> **Ed25519** signatures with auto key-rotation, **SHA3-256** hashing, **Xephash** memory-hard proof of work.
> **15-second target block time**, difficulty retargeted every 10 hours, **uncle blocks** rewarded out of the block subsidy (they create no coins beyond the subsidy, so the 780,000,000 XEPC cap holds).

![language](https://img.shields.io/badge/language-Rust-orange)
![hash](https://img.shields.io/badge/hash-SHA3--256-green)
![signatures](https://img.shields.io/badge/signatures-Ed25519%20(auto%20key--rotation)-blue)
![consensus](https://img.shields.io/badge/consensus-Proof%20of%20Work%20(Xephash)-purple)

---

## Overview

**XEPAY CHAIN** (**XEPC**) is an independent Layer-1 proof-of-work payment network written in Rust.
It uses an account-based ledger, a Merkle Patricia Trie state root, fjall or redb storage and a
headers-first peer-to-peer protocol. It focuses on one job: fast, verifiable value transfer.

* **Light, quantum-aware signatures:** every transaction is signed with Ed25519 (32-byte key, 64-byte signature). Auto key-rotation makes each public key single-use: a transaction announces the hash of the NEXT key, so a key is only exposed while it is being spent. A Falcon-512 upgrade path is prepared in the stand-alone `core` crate (`docs/FALCON_HARDFORK.md`); the node itself does not use it yet, and only `consensus/src/sigscheme.rs` (a switch that is off) prepares it.
* **Memory-hard proof of work:** Xephash (SHA3-256 based) keeps verification light (a few milliseconds) while mining depends on memory bandwidth. See `docs/XEPHASH.md`.
* **Verifiable by construction:** every block commits to its parent, to its transactions and to the full state (state root); nodes verify everything from genesis.
* **Safe by design:** atomic state commits, crash recovery, overflow-checked arithmetic, a per-block money-conservation check and hard-coded checkpoints.
* **Fee market:** the default fee is 0.01 XEPC and rises when the mempool has a backlog.

## Key numbers

| | |
|---|---|
| Maximum supply | 780,000,000 XEPC (8 decimals) |
| Initial block reward | 15 XEPC, reduced by 10% every 5,200,000 blocks (about 2.47 years) |
| Block time | 15 seconds |
| Difficulty retarget | every 10 hours (2,400 blocks), limited to 0.25x .. 4x per window |
| Block limit | 1,000 transactions (a typical transfer is about 300 bytes) |
| Coinbase maturity | 100 blocks |
| Default fee | 0.01 XEPC |

The complete, code-derived specification is in `docs/SPECIFICATION.md`.

## Install

```bash
git clone https://github.com/xepay-project/xepay.git
cd xepay
cargo build --release
./build.sh          # copies the binaries to the project root
./xepay help
```

## Networks

| Network | Flag | P2P Port | RPC Port |
|---|---|---|---|
| Mainnet | (none) | 7555 | 7554 |
| Testnet | -testnet | 12255 | 12254 |
| Regtest | -regtest | 18444 | 18443 |

Regtest is a private network for local development with trivial difficulty.

## Running

```bash
./xepayd                # mainnet node (foreground)
./xepayd -daemon        # mainnet node in the background (--daemon also works)
./xepayd -testnet       # testnet node
./xepayd -datadir=/data/xepay -conf=xepay.conf -pid=xepayd.pid   # own paths (conf and pid relative to the datadir)
./xepayd -rpcport=8554 -port=8555 -addnode=203.0.113.10:7555   # options beat the config file
./xepayd -regtest       # local development
XEPC_MINE_FOR="<address>" ./xepay-miner   # stand-alone miner (all CPU cores)
XEPC_STRATUM_LISTEN=127.0.0.1:3333 ./xepay-miner   # Stratum server for other miners (docs/STRATUM.md)
```

## Tools and integrations

| Path | Content |
|---|---|
| `clients/python/` | `xepay_rpc.py`: a small RPC client for scripts and `xepay_proof.py`: a checker for `getaccountproof` answers (Python standard library only), and examples (`getinfo.py`, `balance.py`, `watch_blocks.py`, `send.py`) |
| `man/` | Manual pages: `xepay(1)`, `xepayd(1)`, `xepay-miner(1)`, `xepay-genesis(1)`, `xepay.conf(5)`. Read one without installing it: `man -l man/src/xepay.1` |
| `contrib/completions/` | Tab completion for bash, zsh and fish |
| `test-vectors/` | Known-answer files for hashes, keys, addresses and signed transactions, for people who write another implementation or a wallet |
| `scripts/` | `bump-version.py` and `release.sh` for maintainers |

## Documentation

| Document | Content |
|---|---|
| `docs/whitepaper/whitepaper.pdf` | the XEPAY CHAIN whitepaper (12 pages) |
| `docs/SPECIFICATION.md` | all parameters: supply, emission, fees, networks, P2P |
| `docs/CONSENSUS.md` | block validity rules, difficulty, state root |
| `docs/XEPHASH.md` | the proof-of-work algorithm and the `xephash` tool |
| `docs/DIFFICULTY_AUDIT.md`, `docs/EDA_PROPOSAL.md`, `docs/TIMESTAMP_AUDIT.md` | how the difficulty behaves when mining stops (audit), and the evaluated, NOT implemented, emergency rules; timestamp protection (audit, waiting for early blocks, MTP proposal) |
| `docs/CHECKPOINTS.md` | how checkpoints work and how to add them |
| `docs/GENESIS_AND_RULES.md` | immutable genesis, current pinned values, rule schedule and upgrade process |
| `docs/SOFT_FORK_ANNOUNCEMENT.md` | template and checklist for a rule change |
| `docs/HARD_FORK_ED25519.md`, `docs/KEY_ROTATION.md`, `docs/FALCON_HARDFORK.md` | signatures, key rotation and the Falcon-512 upgrade path |
| `docs/ARCHITECTURE.md`, `docs/P2P_NETWORK.md`, `docs/SECURITY.md`, `docs/SECURITY_AUDIT.md` | design, threat model and audit notes |
| `docs/RPC_API.md`, `docs/WALLET.md`, `docs/GETTING_STARTED.md` | usage |
| `docs/VERSIONING.md`, `docs/OBSERVABILITY.md` | the version file, logging and metrics |
| `docs/ADDRESS_INDEX.md` | the optional address index (`-addrindex`, `getaddresstxs`) |
| `docs/RICH_LIST.md` | the largest accounts and where their coins came from (`getrichlist`) |
| `docs/STRATUM.md` | the Stratum mining server and client (`xepay-miner`) |
| `docs/TXPOOL.md`, `docs/SNAPSHOTS.md`, `docs/P2P_ENCRYPTION.md` | the transaction queue, state snapshots, the encrypted transport and NAT-PMP |
| `docs/CRASH_RECOVERY.md` | what survives a crash, how the node repairs itself, and the keepalive script |
| `docs/DESIGN_PRUNING.md` | design that is NOT implemented: block pruning and snapshot sync without old blocks |
| `docs/release-history/` | release notes |

## License

Copyright (c) 2026 **Aldianokto**.
Licensed under the **Apache License, Version 2.0**. See the LICENSE file.
