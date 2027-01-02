# Ed25519 signatures and the genesis block

The network uses one signature scheme: **Ed25519** with auto key-rotation
(32 byte public key, 32 byte seed, 64 byte signature). The scheme is part of the
genesis commitment (`SIGNATURE_ALGO`, the key and signature sizes and the key
encoding probe), so it can never change without a new genesis block, that is a
new network. See `docs/GENESIS_AND_RULES.md`.

## Network identity

| What | Mainnet | Testnet | Regtest |
|---|---|---|---|
| Network magic | `XEPA` | `XTES` | `XREG` |
| P2P protocol version | 2 | 2 | 2 |
| Genesis hash | see `docs/SPECIFICATION.md` | see `docs/SPECIFICATION.md` | see `docs/SPECIFICATION.md` |

The signing digest is `XEPAY_TX_V1|<chain id>|<algo id>|<public key hex>|...`, where
the chain id is the network magic, so a signature is valid on one network only.

A node refuses to start on a data directory whose stored genesis block does not
match the genesis compiled into the binary (`storage::load_chain`). After a genesis
change: back up `wallet.dat`, remove the block data (the node prints the exact
`rm -rf` command) and let the node sync again.

## Genesis difficulty (formulas)

```text
target(0x1e0ffff0) = 0x0ffff0 * 256^27  = 0x00000ffff0000...0         # mainnet and testnet, 5 leading zero hex digits
work               = floor( 2^256 / (target + 1) ) = 1,048,592          # expected hashes for one block
hashrate for one block every 15 s at this difficulty = 1,048,592 / 15 = about 69.9 kH/s
target(0x207fffff) = 0x7fffff * 256^29                                  # regtest
work               = 2                                                  # about two hashes for a block
pow_limit (main, test) = 00000fff...f        # slightly easier than the genesis target: no retarget can go above it
```

The genesis is valid when `SHA3-256(header bytes of block 0 with the pinned nonce) <= target`. The
mainnet nonce 258,602 and the testnet nonce 2,657,851 are pinned in `consensus/src/genesis.rs`; they are
solutions of the kind that a search of the order of `work` hashes finds, and the node refuses to run when the
block it builds does not reproduce the pinned hash.

## How the genesis was produced

The genesis block of each network is mined with the plain SHA3-256 header hash
(`pow::mine`), not with Xephash. `contrib/genesis_check.py` is an independent
re-implementation that mines the same values. Cross-check against the node with:

```
python3 contrib/genesis_check.py            # prints the constants
cargo run --release --bin xepay-genesis             # mainnet
cargo run --release --bin xepay-genesis -- -testnet
cargo run --release --bin xepay-genesis -- -regtest
```

All values must be identical. The current values are listed in `docs/GENESIS_AND_RULES.md`, section 8.
