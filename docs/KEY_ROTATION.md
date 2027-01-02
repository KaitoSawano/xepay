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

## Formal description

Notation: `H` = SHA3-256, `||` = concatenation, `[x]` = one byte, `be8(i)` = `i` as 8 big-endian
bytes, `||x||` = length in bytes. Sizes: public key 32, signature 64, `auth hash` 20 bytes.

```text
seed_i     = H( "XEPAY_KDF_V1" || master || [0x01] || be8(i) )      # master = 32-byte wallet seed
(sk_i, pk_i) = Ed25519 key pair with the 32-byte seed seed_i
auth(pk)   = first 20 bytes of H( pk || "addr" )
address    = Base58Check([prefix] || auth(pk_0))   or   Bech32(hrp, auth(pk_0))
```

The hash of a key is the same function for the address and for `next_auth_hash`, so a brand new
account (no rotation yet) has `auth_hash = auth(pk_0)`, which is the 20 bytes inside its address.

**Signing** a transaction `tx` with nonce `n` (see `Transaction::sign_opt`):

```text
tx.public_key    = pk_n
tx.next_auth_hash = auth(pk_{n+1})
digest           = H( "XEPAY_TX_V1|" chain_id "|" "01" "|" hex(pk_n) "|" from "|" to "|"
                      amount "|" fee "|" nonce "|" hex(next_auth_hash) "|" note )
tx.signature     = Ed25519.sign(sk_n, digest)          # digest = the 32 raw bytes
tx.txid          = H( from || 0 || to || 0 || be8(amount) || be8(fee) || be8(nonce) || note || 0
                      || pk_n || signature || next_auth_hash || output_script )
```

`chain_id` is the 4 network magic bytes as lowercase hex (for example `58455041` on mainnet), so a
signature made for one network never verifies on another. The amounts in the digest are decimal
numbers; the amounts in the txid are 8-byte big-endian numbers.

**Validity** of a transaction `tx` in the state `S` (accounts hold `balance`, `nonce`, `auth_hash`),
for the sender `a = tx.from`:

```text
valid(tx, S)  <=>
      Ed25519.verify_strict(tx.public_key, digest, tx.signature)
  and auth(tx.public_key) == active(S, a)                  # E017
  and tx.next_auth_hash != active(S, a)                    # E016, no rotation otherwise
  and ||tx.next_auth_hash|| == 20 and tx.next_auth_hash != 0^20      # E016
  and tx.nonce == S[a].nonce                               # E022 (blocks); mempool: see below
  and tx.amount > 0  and  tx.amount + tx.fee <= MAX_SUPPLY # E005, no overflow
  and mature_balance(S, a) >= tx.amount + tx.fee           # E021

active(S, a)  = S[a].auth_hash            if it is not empty
              = auth_hash inside the address a    otherwise (key number 0)
```

**State change** when `tx` is applied (the fee is not destroyed: it is part of the block reward):

```text
S[a].balance   -= tx.amount + tx.fee
S[to].balance  += tx.amount             # a message transaction is a self-send (to == a): the amount comes back
S[a].nonce     += 1
S[a].auth_hash  = tx.next_auth_hash     # undone together with the block on a reorganization
```

Two consequences follow from the equations. A public key is used once: after the transaction the
account expects `auth(pk_{n+1})`, and `pk_n` can never satisfy `auth(pk) == active(S, a)` again
(the announced hash must differ, and a hash collision of SHA3-256 is not feasible). And a signature
made for a transaction cannot be replayed with another `next_auth_hash`, because the digest covers
it.

**Pending transactions of one sender.** For a new mempool transaction the expected nonce is the
smallest `m >= S[a].nonce` that no pending transaction of `a` uses (`rule_nonce`), and the
expected key is the one announced by the pending transaction `m - 1`
(`pending_auth_hash_of`); a block uses the exact `S[a].nonce` of the state the block is built on.

```text
expected_nonce(a) = min { m >= S[a].nonce : no pending tx of a has nonce m }
expected_auth(a, n) = tx_pending(a, n-1).next_auth_hash   if n > S[a].nonce
                    = active(S, a)                        otherwise
```

## Where it lives in the code

| Topic | File |
|---|---|
| keys, signing, strict verification, address hash | `crypto/src/ed25519/` |
| `next_auth_hash`, signing digest, `sign` | `chain/src/types/transaction.rs` |
| `auth_hash` field and RLP encoding (5 items when empty, 6 otherwise) | `storage/src/accounts/account.rs` |
| rotation in the same account write as the payment | `StateDB::apply_transaction_with_auth` |
| mempool / block / candidate rules (E011, E016, E017) | `chain/src/validation.rs` |
| pending-aware expected key | `Blockchain::pending_auth_hash_of` |

## Wallet recovery

For wallet-made transactions the key number equals the nonce. If a wallet lost
track, `KeyPair::find_key_index(expected_auth_hash, hint, max_scan)` finds the
current key by scanning the key chain.

## Hard fork

The signature scheme is part of the genesis commitment (`SIGNATURE_ALGO`), so
changing it is a hard fork with a new genesis block. See `docs/GENESIS_AND_RULES.md`.
