# XEPAY CHAIN Specification

This document is the authoritative description of the protocol as implemented in
this repository. Every number below is taken from the source code
(`consensus/src/spec.rs`, `consensus/src/rules.rs`, `chain/src/blockchain.rs`,
`p2p/`, `crypto/src/`). If the code and this document disagree, the code
is right and this document has a bug.

## 1. Identity

| Item | Value |
|---|---|
| Name / symbol | XEPAY CHAIN / XEPC (the code identifier `COIN_NAME` is `XEPAY`) |
| Smallest unit | Aldian (ALD) |
| Decimals | 8 (1 XEPC = 100,000,000 ALD) |
| Software version | 0.3.0 (Rust 1.90+, edition 2021) |
| Consensus | Proof of Work, account-based ledger |
| Hash function | SHA3-256 |
| Signatures | Ed25519 (RFC 8032, strict verification): public key 32 bytes, signature 64 bytes, wallet secret = 32-byte master seed; auto key-rotation |
| Wallet encryption | AES-256-GCM, key derived with PBKDF2-HMAC-SHA256 |

## 2. Supply and emission

| Item | Value |
|---|---|
| Maximum supply (protocol limit) | 780,000,000 XEPC |
| Initial block reward | 15 XEPC |
| Reward schedule | multiplied by 9/10 every era (a 10% reduction, not a halving) |
| Era length | 5,200,000 blocks (about 2.47 years at 15 s per block) |
| Rounding | integer arithmetic; the reward is rounded down at every era step |
| Eras with a non-zero reward | 185 (eras 0 to 184; the last era pays 1 ALD per block); there is no limit on the number of eras, the reward reaches 0 by itself |
| Total emission (exact, computed from the reward function) | 779,999,957.88 XEPC |
| Genesis block reward | 15 XEPC (the genesis block is block 0 of era 0) |
| Uncle rewards | part of the subsidy, not extra coins: `subsidy / 32` per uncle (at most 2 per block), paid out of the including block's subsidy (see section 6b) |
| Fees | go to the miner of the block; they do not create coins |

`reward(era) = floor(...floor(floor(15 XEPC * 9 / 10) * 9 / 10)...)`, applied `era` times.
The node refuses any block that would push the supply above the maximum.

In integer arithmetic of ALD (`R_0 = 15 * 10^8`, era length `L = 5,200,000`):

```text
R_0     = 15 * 10^8 ALD
R_{e+1} = floor( R_e * 9 / 10 )                   # the reward of era e+1
subsidy(h) = R_{floor(h / L)}                     # with the base rules; the genesis block is block 0 of era 0
S(h)    = sum of subsidy(i) for i = 0 .. h        # supply after block h
S(inf)  = L * sum_{e=0..184} R_e = 779,999,957.88 XEPC     # R_e = 0 for e >= 185
limit   = L * R_0 * sum_{k>=0} (9/10)^k = L * R_0 * 10 = 780,000,000 XEPC   # the real total is below it
                                                    # because of the rounding down at every step
time of era e = L * 15 s = 78,000,000 s = about 2.47 years       # if blocks come every 15 s
```

Example: at block 48,922 the era is `floor(48,922 / 5,200,000) = 0`, so the subsidy is 15 XEPC and the
supply is `48,923 * 15 = 733,845` XEPC (blocks 0 to 48,922). The first reduction is at block 5,200,000
(reward 13.5 XEPC).

Emission milestones (computed from the exact reward function; 15 s blocks):

| Era | Reward per block | Cumulative | Approx. year |
|---|---|---|---|
| 0 | 15 XEPC | 10.00% | 2.5 |
| 1 | 13.5 XEPC | 19.00% | 4.9 |
| 2 | 12.15 XEPC | 27.10% | 7.4 |
| 5 | 8.85735 XEPC | 46.86% | 14.8 |
| 6 | 7.971615 XEPC | 50% reached | 17.3 |
| 10 | 5.23017659 XEPC | 68.62% | 27.2 |
| 21 | 1.6412848 XEPC | 90% reached | 54.4 |
| 43 | 0.16162892 XEPC | 99% reached | 108.8 |
| 65 | 0.0159167 XEPC | 99.9% reached | 163.1 |
| 184 | 0.00000001 XEPC (1 ALD) | last non-zero era | ~457 |

Daily emission in era 0: 5,760 blocks x 15 XEPC = 86,400 XEPC per day.

![Reward per era](images/xepay-halving-chart.png)

![Maximum supply and emission](images/xepay-supply-chart.png)
`xepay getsupplyinfo` reports the live values (max, circulating, remaining,
percent mined, current era, remaining blocks).

## 3. Blocks and time

| Item | Value |
|---|---|
| Target block time | 15 seconds |
| Block version | 1 |
| Maximum transactions per block | 1,000 (`MAX_TX_PER_BLOCK`, a rule parameter). A typical transfer is about 300 bytes (`TYPICAL_TX_SIZE_BYTES`); the note, at most 4,096 bytes, is the main variable part |
| Coinbase maturity | 100 blocks (about 25 minutes) |
| Future time limit | a block more than 10 minutes (600 s, `MAX_FUTURE_BLOCK_TIME_SECS`, a rule parameter) ahead of the local clock is rejected |
| Block files | Bincode, rolled over at 128 MiB |
| Undo data kept | last 1,000 blocks |

## 4. Transactions and fees

| Item | Value |
|---|---|
| Model | account based; every transaction carries a per-account nonce |
| Maximum note length | 4,096 bytes |
| On-chain message | prefix `[MSG]`, at most 512 bytes, sent as a self-transfer of exactly 1 ALD |
| Self-transfer | rejected, except the on-chain message above |
| Typical transaction size | about 300 bytes: every transaction carries its own 32-byte public key, its 64-byte signature and the 20-byte `next_auth_hash` (the key changes after each transaction, so it cannot be looked up) |
| Default wallet fee | **0.01 XEPC** (1,000,000 ALD) |
| Minimum relay fee | 1 ALD per byte, raised to 2 / 5 / 10 ALD per byte when the mempool is 50% / 75% / 90% full |
| Mempool | at most 300 MiB and 20,000 transactions (20 blocks of backlog), at most 25 unconfirmed transactions per sender, entries expire after 14 days |
| Fee market | blocks take the highest fee rate first; when the mempool holds more than one block, `estimatefee` and the wallet raise the suggested fee above 0.01 XEPC; a full mempool evicts the cheapest transaction only for a clearly higher-paying one |
| Replace-by-fee | allowed with at least a 10% higher fee rate |

## 5. Addresses

| Network | Legacy (Base58Check) prefix byte | Bech32 prefix |
|---|---|---|
| Mainnet | 0x4b (addresses start with `X`) | `xepay` |
| Testnet | 0x6f | `xtes` |
| Regtest | 0x6f | `xreg` |

An address is derived from `SHA3-256(public key || "addr")[..20]` of the Ed25519 public key number 0 and never changes. The hash of the key that signs the next transaction is stored in the account (`auth_hash`).

```text
h20(pk)        = first 20 bytes of SHA3-256( pk || "addr" )                 # pk = 32-byte Ed25519 public key
legacy address = Base58( [prefix] || h20(pk_0) || checksum )                 # checksum = first 4 bytes of SHA3-256( SHA3-256( [prefix] || h20 ) )
bech32 address = Bech32( hrp, h20(pk_0) )                                    # hrp = xepay, xtes or xreg
seed_i         = SHA3-256( "XEPAY_KDF_V1" || master || [0x01] || be8(i) )    # key number i; pk_i is its public key
```

The full description of the rotation, the signing digest and the validity equations is in `KEY_ROTATION.md`.

## 6. Proof of work and difficulty

* **Before the Xephash activation height:** the block hash (SHA3-256 of the header) must be at most the target.
* **From `XEPHASH_ACTIVATION_*`:** Xephash v1 (memory-hard, see `XEPHASH.md`). Mainnet cache 4 MiB, dataset 128 MiB, epoch 30,000 blocks.
* **Difficulty:** retargeted every **10 hours = 2,400 blocks** (`DIFFICULTY_ADJUST_INTERVAL`, a rule parameter; regtest never retargets). The change is clamped to 0.25x .. 4x per window and never easier than the proof-of-work limit.
* **At the Xephash activation:** the difficulty restarts at the genesis `nbits` of the network and the 2,400-block window is counted from the activation block.
* **Equations** (the same as `CONSENSUS.md`, "Formulas and algorithms"):

```text
target(nbits)  = mantissa * 256^(exponent - 3)            exponent = nbits >> 24, mantissa = nbits & 0x7fffff
valid PoW      : result <= target                          # result = SHA3-256 header hash, or Xephash from 60,000
work           = floor( 2^256 / (target + 1) )             chainwork(b) = chainwork(parent) + work(b)
retarget       : every 2,400 blocks  target' = min( target * clamp( floor(256 * actual / 36,000), 64, 1024 ) / 256, pow_limit )
                 actual = MTP(t) - MTP(t - 2,400) in seconds, MTP = median of 11 timestamps
expected hashes per block = 2^256 / (target + 1)           expected block time = that / network hashrate
```

* Compact `nbits` format; genesis `nbits` 0x1e0ffff0 (mainnet and testnet; proof-of-work limit `00000fff…f`, 5 leading zero hex digits), 0x207fffff (regtest).

## 6b. Uncle blocks

A block that lost the race for a height (a stale block) can be included by a later block of the main chain as an *uncle*.

| Item | Value | Kind |
|---|---|---|
| Reward of one uncle | `subsidy / UNCLE_REWARD_DIVISOR`, divisor 32 | fatal (genesis) |
| Uncles per block | at most `MAX_UNCLES_PER_BLOCK` = 2 | rule (scheduled) |
| Distance | 1 to `MAX_UNCLE_DEPTH` = 6 blocks back | rule (scheduled) |
| Available from | the state root activation height (50,000 on mainnet) | activation height |

* An uncle is carried as a bare header (no transactions, no uncles of its own). The block header commits to the list with `uncles_hash`, which is part of the header hash.
* An uncle must be a child of an ancestor of the including block, must not be a block of the chain itself, must use the difficulty of its height, must meet its proof of work, and must not have been included before.
* **The uncle reward is taken out of the subsidy of the including block.** The including miner receives `subsidy - uncle rewards + fees`, each uncle miner receives `subsidy / 32`. A block therefore never creates more than its subsidy, so the total supply can never exceed the schedule total (779,999,957.88 XEPC) and the cap of 780,000,000 XEPC is never reached by uncles. Including an uncle costs the including miner 1/32 of the subsidy; there is no extra nephew bonus, because that would create money above the subsidy.
* Error codes: E070 (count / not allowed), E071 (commitment), E072 (distance), E073 (not bare), E074 (hash), E075 (proof of work), E076 (duplicate), E077 (not a child of an ancestor), E078 (on the chain / wrong difficulty), E079 (already included).

## 7. State root

From `STATE_ROOT_ACTIVATION_*` every header carries `state_root`, the root of a
hexary Merkle Patricia Trie over all accounts (SHA3-256, RLP-encoded nodes; an
account holds balance, nonce and `auth_hash`). From the same height it also carries
`transaction_root` and `receipt_root`. A block whose declared root differs from the
computed one is rejected. State changes are written atomically (accounts, undo
data and tip marker in one synced write; undo data is kept for the last 1,000 blocks).
The public key registry is disabled (`pubkey_registry_active` is always false):
with auto key-rotation every transaction carries its own public key.

## 8. Activation heights (hard fork)

| Feature | Mainnet | Testnet | Regtest |
|---|---|---|---|
| State root, header roots and uncles | 50,000 | 1 | 1 |
| Xephash + 10 hour retarget | 60,000 | 100 | 100 |

The mainnet values are placeholders: set them above the current tip plus a safety
margin before the release, and make every node upgrade before that height.

## 8b. Rule schedule

Rule parameters (`MAX_TX_PER_BLOCK`, `COINBASE_MATURITY`, `MAX_NOTE_LEN`, `MAX_MESSAGE_LEN`,
`MIN_MESSAGE_AMOUNT`, `BLOCK_VERSION`, `SUBSIDY_HALVING_INTERVAL`, `MAX_UNCLES_PER_BLOCK`,
`MAX_UNCLE_DEPTH`, `DIFFICULTY_ADJUST_INTERVAL`, `POW_TARGET_SPACING_SECS`,
`MAX_FUTURE_BLOCK_TIME_SECS`, ...) are the base rules from block 1. They change only through
`RuleEra` entries (activation height) in `consensus/src/rules.rs`; the schedules are empty today.
They never influence the genesis block.

## 9. Checkpoints

Hard-coded lists per network in `blockchain::checkpoint` (see `CHECKPOINTS.md`).
Currently the lists are empty and only the genesis block is enforced; they are
filled from a synced node with `xepay generatecheckpoints`.

## 10. Networks

| Network | Flag | P2P port | RPC port | Magic | Data directory (Linux; see below) |
|---|---|---|---|---|---|
| Mainnet | (none) | 7555 | 7554 | `XEPA` (58455041) | `~/.xepay` |
| Testnet | `-testnet` | 12255 | 12254 | `XTES` (58544553) | `~/.xepay-testnet` |
| Regtest | `-regtest` | 18444 | 18443 | `XREG` (58524547) | `~/.xepay-regtest` |

The data directory follows the operating system: Linux and other Unix use the hidden folder in the home directory
shown above, macOS uses `~/Library/Application Support/Xepay` (`Xepay-testnet`, `Xepay-regtest`) and Windows uses
`%APPDATA%\Xepay` (`Xepay-testnet`, `Xepay-regtest`). An existing legacy `~/.xepay` folder is kept in use until the new one
exists. `-datadir=<dir>` and `XEPC_DATADIR` override all of this. The location is a node setting, not a consensus rule.

Genesis (message `ID Today 01/Dec/2026 Aldianokto, Chaos in the Treasury, Order in the Code`, secret `Freedom Beyond Banks`; Ed25519 signatures, see `docs/HARD_FORK_ED25519.md`; for the separation of genesis and rule parameters and the other pinned values, see `docs/GENESIS_AND_RULES.md`):

| Network | Timestamp (UTC) | Nonce | Hash |
|---|---|---|---|
| Mainnet | 2026-12-01 10:00:00 | 258602 | `00000edc753d3dbe1764cc0143ad36fcb4f3046cd24604083a6e23dded8ecf21` |
| Testnet | 2026-12-01 11:00:00 | 2657851 | `0000026168bb01dfa54b79bb7c6c6757418d78c62d3cf6be590947220a64771a` |
| Regtest | 2026-12-01 12:00:00 | 2 | `606d7e49bcfa22e98e500ead599ab2f7bee547268def307e07a573f1db0f778a` |

The genesis block is immutable and depends on genesis parameters only (see
`GENESIS_AND_RULES.md`). The node mines it at start and refuses to run if it does not
reproduce these hashes. `xepay getgenesishash` prints the active one.

## 11. Peer-to-peer protocol

| Item | Value |
|---|---|
| Frame header | magic (4) + command (12) + payload length (4) + checksum (4) |
| Maximum payload | 32 MiB |
| Protocol version | 2 (a peer with a lower version is refused at the handshake) |
| Connections | 115 inbound, 8 full-relay outbound and 2 block-relay-only outbound |
| Headers per `headers` message | 2,000 |
| Blocks in flight per peer | 16 (1,024 in total) |
| Maximum `inv` items / `addr` items | 50,000 / 1,000 |
| Block sync | headers first: `getheaders` / `headers` / `getdata` / `block` |
| New block announcement | `sendheaders` peers get a `headers` message (from the state root activation height), others get `inv` |
| Protection | anchors, ban manager and discouragement, ASN map, per-peer rate limits, non-blocking writes with a 60 second stall limit, every header validated (hash, work, difficulty path, checkpoints) |

## 12. Binaries

| Binary | Purpose |
|---|---|
| `xepayd` | the node |
| `xepay` | command line client (RPC) |
| `xepay-miner` | stand-alone multi-threaded miner (restarts when the tip changes); also runs or uses a Stratum server (`STRATUM.md`) |
| `xepay-genesis` | regenerates the genesis constants |
| `xephash` (crate `xepay-crypto`) | reference vectors, hash and benchmark tool |
