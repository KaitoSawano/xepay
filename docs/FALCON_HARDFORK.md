# Falcon-512 hard fork guide (`algo_id = 0x02`)

This guide shows where to plug Falcon-512 / FN-DSA into the stand-alone `xepay-core` crate
(`core/src/`) at a future hard fork **without touching balances or the addresses of existing `0x01`
accounts**. The node (`src/ed25519/`) uses Ed25519 only and is not wired to `xepay-core` yet
(see `core/README.md`); the node needs the same migration in stages when the core is adopted.
File names below are relative to `core/src/`.

## Why existing accounts are not affected

* The state is keyed by the permanent address `[0x01] || xephash(PubKey_0)`.
  The address never depends on a later key or on the witness algorithm.
* Authorization is only `xephash(public_key) == active_auth_hash`. The hash
  does not care which algorithm produced the key, so an account can rotate
  from an Ed25519 key to a Falcon-512 key through an ordinary transaction.
* The signed digest already contains `[algo_id]`, so a signature made for one
  algorithm can never be replayed as another.

## What is already prepared (nothing to change)

| Place | Preparation |
|---|---|
| `scheme.rs` | `ALGO_FALCON_512`, key/signature sizes (897 / 666), `expected_lengths`, KDF input contains `algo_id` |
| `types.rs` `TxWitness` | `public_key` / `signature` use `u16` length prefixes and the decoder accepts up to 2048 bytes |
| `params.rs` | `falcon_activation_height: Option<u64>` and `is_algo_enabled` |
| `consensus.rs` | witness algorithm, exact lengths and address prefixes are checked through `params` and `scheme`, never hard-coded |
| `wallet.rs` | `algo_at(index)` and `schedule_algo_switch(from_index)` |

## Step 1: add the Falcon crate (only at fork time)

Add one Falcon-512 implementation to `core/Cargo.toml`. Before you choose it
check two things: it must verify the signature format you want on chain (the
666-byte figure is the padded format; confirm it against the standard version
you adopt), and it must allow **deterministic key generation from a 32-byte
seed**, because the wallet derives every key from `kdf_seed(..)`.

## Step 2: fill the three hooks in `scheme.rs`

The function names below are placeholders: adapt them to the crate you pick.

```rust
// 1. Verification (consensus path, must never panic).
ALGO_FALCON_512 => verify_falcon_512(public_key, digest, signature),

fn verify_falcon_512(pk: &[u8], digest: &Hash32, sig: &[u8]) -> Result<(), ConsensusError> {
    let vk = falcon::VerifyingKey::from_bytes(pk).map_err(|_| ConsensusError::InvalidPublicKey)?;
    vk.verify(digest, sig).map_err(|_| ConsensusError::InvalidSignature)
}

// 2. Public key derivation (wallet).
ALGO_FALCON_512 => {
    let mut seed = kdf_seed(master_seed, algo_id, index);      // domain separated by algo_id
    let keypair = falcon::KeyPair::from_seed(&seed);           // deterministic keygen
    secure_zero(&mut seed);
    Ok(keypair.public_key_bytes().to_vec())
}

// 3. Signing (wallet).
ALGO_FALCON_512 => {
    let mut seed = kdf_seed(master_seed, algo_id, index);
    let keypair = falcon::KeyPair::from_seed(&seed);
    secure_zero(&mut seed);
    Ok((keypair.public_key_bytes().to_vec(), keypair.sign(digest).to_vec()))
}
```

## Step 3: choose the activation height

In the new release set `falcon_activation_height = Some(H)` in `ConsensusParams`
and ship the node **well before** height `H`. Before `H`, `is_algo_enabled`
returns `false` for `0x02`, so Falcon witnesses and `0x02` addresses are
rejected. From `H` on they are accepted.

## Step 4: migrate an account (no balance or address change)

Do the migration **after** `H` has been reached:

1. Call `wallet.schedule_algo_switch(i + 1)` where `i` is the wallet's current
   key index.
2. Send a normal payment. `create_transaction` signs with Ed25519 key `i` (still
   valid) and commits `next_auth_hash = xephash(FalconPubKey[i + 1])`.
3. The next transaction carries `algo_id = 0x02`, a 897-byte key and a
   666-byte signature, and is verified through the new Falcon hook.

Keep `algo_switch_index` in the wallet file. `sync_key_index` derives every
index with `algo_at(index)`, so a wallet restored without that value cannot
find keys at or above the switch index (it would derive them as Ed25519). A
later improvement can make `sync_key_index` try both algorithms.

## Step 5 (optional): retire Ed25519 in an emergency

If Ed25519 must be switched off, add a second height to `ConsensusParams`
(for example `ed25519_sunset_height: Option<u64>`) and return `false` for
`ALGO_ED25519` in `is_algo_enabled` from that height. Accounts that did not
migrate would then be frozen, so announce this long in advance and give users a
migration window.

## Step 6: size and fee policy

A Falcon-512 transaction is about 1.7 KB (146 bytes of core + 897 + 666 +
prefixes) against about 300 bytes for an Ed25519 transaction of the node. Review `min_fee`,
`max_txs_per_block` and the P2P message limits before activation.

## Tests to add at fork time

* A Falcon transaction before `H` is rejected, after `H` it is accepted.
* An Ed25519 account migrates through the two-step flow and keeps its address,
  balance and nonce.
* Old Ed25519 keys cannot spend after the account rotated to a Falcon key
  (the existing `old_key_cannot_be_used_after_rotation` test, extended).
* A Falcon signature with a flipped bit, and one with a wrong length, are rejected.
