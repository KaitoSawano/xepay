# XEPAY CHAIN Security Policy

## Reporting a Vulnerability

If you discover a security vulnerability in XEPAY CHAIN, please do not open a public issue. Follow the policy in the `SECURITY.md` file in the repository root (private GitHub report or email).

## Best Practices

1. Never share your private keys.
2. Always verify the checksum of downloaded binaries.
3. Keep your node software up to date; upgrade before every announced activation height.
4. Run your node behind a firewall if possible.
5. Back up `wallet.dat` regularly and encrypt it (`encryptwallet`). Unlock it only for as long as needed (`walletpassphrase "<password>" <seconds>`) and lock it again with `walletlock`.

## Threat model and defenses

| Threat | Defense |
|---|---|
| Fake or very old history | checkpoints (blocks, headers, reorg limit, stored chain) and cumulative chainwork |
| Cheap fake headers | every header is validated: recomputed hash, difficulty path, Xephash, timestamp, chainwork, checkpoints |
| Double spend | proof of work, per-account nonces, mature-balance checks |
| Coins from nothing (overflow) | `checked_*` arithmetic everywhere, per-block money-conservation check, supply cap |
| State corruption or crash | in-memory block batch, state root check, single synced write, crash recovery on start, `-reindex` |
| Eclipse / Sybil | anchors, ban manager, ASN map, peer limits |
| Spam | fee market, relay fee floor, mempool caps, per-peer message rate limits |
| Mempool overdraft (queueing more transfers than the balance can pay) | the mempool counts the amount + fee of a sender's pending transactions together with each new one; the wallet picks a source address by its spendable balance |
| Mempool flooding by one account | at most 25 unconfirmed transactions per sender (`MAX_PENDING_TXS_PER_SENDER`); entries a new block made unusable are removed (`prune_mempool_after_block`), also when the node starts |
| Quantum computers | Ed25519 with single-use keys (auto key-rotation), SHA3-256 hashes. A Falcon-512 upgrade path is prepared in the stand-alone `core` crate; the node does not use it yet |
| Timestamp manipulation | a block may be at most 10 minutes ahead of the local clock, never earlier than its parent, and the retarget uses the median time past |

## Cryptography

- SHA3-256 for hashing.
- Ed25519 (RFC 8032, `verify_strict`) for signatures with auto key-rotation.
- Xephash (SHA3-256 based, memory hard) for proof of work.
- AES-256-GCM and PBKDF2-HMAC-SHA256 (600,000 iterations, random 16-byte salt, a fresh random nonce for every entry on every save) for wallet encryption. The passphrase is never written to disk, and wallet files are created with owner-only permissions (0600 on Unix).
