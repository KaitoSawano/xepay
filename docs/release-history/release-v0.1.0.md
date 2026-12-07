# XEPAY CHAIN Release History - v0.1.0

This release is a major milestone for XEPAY CHAIN. Signatures now use **Ed25519** with auto key-rotation, transactions are compact (about 300 bytes), and a **Dynamic Fee Market** to defend against spam attacks.

### 🚀 New Features
- **Ed25519 signatures with auto key-rotation:** public keys are 32 bytes, signatures are 64 bytes, and the secret key is a 32 byte seed.
- **Dynamic Fee Market:** The minimum relay fee per byte now adjusts dynamically based on mempool fullness (50%, 75%, 90% thresholds). This prevents attackers from flooding the network with low-cost transactions.
- **Raw Bytes Storage:** `public_key` and `signature` inside transactions are stored as `Vec<u8>` (raw bytes) instead of hex strings, which halves their size.
- **Strict State Verification:** `submitblock` now recalculates the actual `state_root` after transactions and rewards are applied. Blocks with a fake or empty root are rejected.
- **Future Time Limit:** Blocks with a timestamp more than 10 minutes in the future are rejected to prevent time manipulation (`MAX_FUTURE_BLOCK_TIME_SECS` = 600, a rule parameter).

### 🛠️ Critical Bug Fixes (Security Hardening)
- **Self-Transfer (Bug #3):** Transactions sending funds to the same address (`from == to`) are now strictly rejected at both the block and state levels. Previously, this could be exploited to create coins out of thin air.
- **Read-Only Template (Bug #4):** `getblocktemplate` no longer mutates the state database. The `simulate_apply` function has been rewritten to use an in-memory trie (MemoryDb), ensuring the node state remains intact even when the template is requested repeatedly.
- **Rollback Verification (Bug #5):** The `rollback_to` function now verifies that the target root hash actually exists in the database before switching, preventing corrupted state from reverting to an empty trie.
- **Empty State Root (Bug #6):** Blocks with an empty or invalid `state_root` are now rejected before Proof-of-Work verification.
- **Block Panic (Bug #2):** `Block::new` no longer panics when receiving malformed data from peers. The function now returns a safe `Result`.

### ⚡ Optimizations & Refactoring
- **Compact transactions:** an Ed25519 transfer carries a 32-byte key, a 64-byte signature and a 20-byte next-key hash, about 300 bytes in total, so a full block of `MAX_TX_PER_BLOCK = 1,000` transfers is well below 1 MB (the note, up to 4,096 bytes, is the main variable part).
- **Raw Byte Hashing:** The `compute_txid` and `calculate_hash` functions now use null-byte (`0`) separators on byte arrays instead of pipe (`|`) formatted strings. This prevents collisions and is more efficient.
- **Code Cleanup:** The old signature and `hdwallet` modules have been completely removed to simplify the codebase.

### 🗑️ Removed Features
- **HD Wallet:** Removed. The key chain of one seed is the only derivation scheme. The legacy wallet (`wallet.dat`) remains fully functional.
- **Other curves:** no other signature library is used.

### ⚠️ Upgrade Notes (Breaking Changes)
- **Genesis Reset:** Due to the signature algorithm change, the block hashing method update and the new genesis message and secret, all genesis blocks (Mainnet, Testnet, Regtest) were re-mined. The pinned values are in `docs/GENESIS_AND_RULES.md`, section 8.
- **P2P protocol version 2:** peers that announce a lower protocol version are refused.
- **Delete Old Datadir:** Old nodes attempting to run version 0.1.0 with a datadir from version alpha will refuse to start (genesis mismatch). Users **must** delete the `~/.xepay`, `~/.xepay-testnet`, or `~/.xepay-regtest` folders.
- **RPC API Changes:** `getblocktemplate` now **requires** a `mining_address` parameter as the first argument. The `public_key` and `signature` formats in RPC output are now hex strings representing raw bytes.
