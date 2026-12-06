# Ed25519 auto key-rotation

## Rules (all enforced by consensus)

1. The wallet keeps one 32-byte master seed per address. Key number `i` is
   `Ed25519(sha3_256("XEPAY_KDF_V1" || master || 0x01 || i_be))`.
2. The address is made from the hash of key number 0 and never changes.
3. A transaction with nonce `n` is signed with key number `n`, carries that
   public key, and announces `next_auth_hash = hash(key n+1)`.
4. The sender's account must have `auth_hash == hash(public_key)` (empty means
   key 0). After the transaction the account stores `next_auth_hash`.
5. `next_auth_hash` must be 20 bytes, not all zero, and different from the
   current auth hash (an account can never be locked by a bad announcement).
6. Signatures are verified with `verify_strict` (non-canonical S and
   small-order keys are rejected).
7. Pending transactions of one sender chain through the rotation: the mempool
   expects, for nonce `n`, the key announced by the pending transaction `n-1`.

## Where it lives in the code

| Topic | File |
|---|---|
| keys, signing, strict verification, address hash | `src/ed25519/` |
| `next_auth_hash`, signing digest, `sign` | `src/transaction.rs` |
| `auth_hash` field and RLP encoding (5 items when empty, 6 otherwise) | `src/storage/account.rs` |
| rotation in the same account write as the payment | `StateDB::apply_transaction_with_auth` |
| mempool / block / candidate rules (E011, E016, E017) | `src/validation.rs` |
| pending-aware expected key | `Blockchain::pending_auth_hash_of` |

## Wallet recovery

For wallet-made transactions the key number equals the nonce. If a wallet lost
track, `KeyPair::find_key_index(expected_auth_hash, hint, max_scan)` finds the
current key by scanning the key chain.

## Hard fork

The signature scheme is part of the genesis commitment (`SIGNATURE_ALGO`), so
changing it is a hard fork with a new genesis block. See `docs/GENESIS_AND_RULES.md`.
