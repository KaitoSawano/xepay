# Light client proofs: `getaccountproof`

Code: `storage/src/accounts/trie.rs` (`StateTrie::prove`), `storage/src/accounts/proof.rs` (`verify`),
`storage/src/accounts/state.rs` (`StateDB::prove_account`), `rpc/src/handlers/proof.rs` (the command),
`clients/python/xepay_proof.py` (a verifier a light client can copy). Tests:
`tests/src/integration/account_proof_test.rs`, unit tests in `proof.rs`, `tests/src/repo/test_proof.py`.

Since the activation of the state root every block header commits to the state after the block
(`docs/SPECIFICATION.md`, `docs/CONSENSUS.md`). A client that follows only the headers can therefore
learn one account without the whole state: it asks a node for the account and a Merkle proof, and checks
the proof against the `state_root` of a header it trusts. The node is not trusted, only the header chain.

## The command

```
xepay getaccountproof <address> [blockhash]
```

`blockhash` may only be the hash of the tip block or `latest` (the default). The node keeps the current
state only, so it cannot prove an older block; any other hash is refused and the answer names the tip.
The command is read-only and refuses to answer while the state is not exactly at the tip (try again).

Answer (JSON):

| Field | Meaning |
|---|---|
| `block_height`, `block_hash`, `state_root` | The tip block and the root of its header that the proof is against. |
| `exists` | False for an address that is not in the state (a proof of absence follows). |
| `account` | `balance_ald`, `nonce`, `immature_rewards`, `code_size`, `storage_entries`; `null` when absent. |
| `next_key_hash` | 20-byte hash (hex) of the public key that must sign the next transaction of the account (auto key-rotation, `docs/KEY_ROTATION.md`): the account's own record, or, for an account that never rotated, key 0, whose hash is inside the address. |
| `key_rotated` | True when the account has a stored `auth_hash` (it has rotated at least once). |
| `account_rlp` | Hex of the RLP of the account; its SHA3-256 is the value in the trie. `null` when absent. |
| `trie_key`, `value_hash` | The key (SHA3-256 of the address text) and the value hash of the leaf. |
| `proof` | The RLP of the trie nodes from the root to the key, hex, root first. `proof_format` is `xepay-mpt-v1`. |

## What the client checks

1. Take `state_root` from a block header whose proof of work and chain it has verified.
2. `trie_key` must be SHA3-256 of the address text.
3. Hash `proof[0]`: it must equal the root. Decode it; a branch node points to its child by the nibble of the
   key, an extension node by its shared path, and each next node must hash to that reference.
4. The path ends at a leaf whose remaining path equals the rest of the key. Its value must equal
   SHA3-256(`account_rlp`). If the path leaves the trie (another leaf, a shorter extension or an empty branch slot)
   the account is proven absent. Extra or missing nodes make the proof invalid.
5. Decode `account_rlp`: `[nonce, balance, immature, code, storage, auth_hash?]`. The fields (and `next_key_hash`)
   are the proven ones; for an account that never rotated `next_key_hash` is the hash inside the address.

`proof.rs` (Rust) and `xepay_proof.py` (Python, standard library only) both do this. The node also runs the check on its
own answer before it sends it.

## Verification as pseudocode

`verify(root, key, proof)` of `storage/src/accounts/proof.rs` (the Python verifier does the same).
`key = SHA3-256(address text)` is read as 64 nibbles; `proof[0]` is the root node.

```text
expected = root ;  pos = 0                                  # pos = nibbles of the key used so far
if proof is empty:  return absent  if root == empty_root  else error
for i, node in proof:
    if SHA3-256(node) != expected:          error           # every node is the one its parent points to
    case the RLP list of node has
      2 items (path, item):                                  # leaf or extension
          (is_leaf, nibbles) = decode_hex_prefix(path)
          matches = key[pos .. pos+|nibbles|] == nibbles
          if is_leaf:   must be the last node
                        return value_hash = item   if matches and pos + |nibbles| == 64   else absent
          else:         if not matches: must be the last node, return absent
                        if last: error
                        pos += |nibbles| ;  expected = item   # 32-byte hash of the child
      17 items (16 children, value):                         # branch
          child = node[ key[pos] ]
          if child is empty: must be the last node, return absent
          if last: error
          expected = child ;  pos += 1
error "the proof ends before the path does"
```

A present account is accepted only when `value_hash == SHA3-256(account_rlp)`, and the root is the
`state_root` of a header with valid proof of work. Proofs have at most `64 + 1` nodes, so checking one
costs about 65 hashes.

## The trie

`docs/ARCHITECTURE.md` and `storage/src/accounts/trie.rs`: hexary Merkle Patricia trie, keys hashed
(SHA3-256), nibble paths, leaf / extension / branch nodes with hex-prefix paths and RLP, every node referenced by its
32-byte hash (no inlining), leaf value SHA3-256(RLP(account)). The registry of public keys lives in the same trie
under another key space (`pk|address`); it is not part of this command.

## Limits

* Only the tip. A proof for an older block needs the state at that block (a rollback of the state or an archive of
  the trie); neither exists, and none is attempted here.
* A proof shows the state of the tip at the moment of the call. After a reorganization the answer must be asked again.
* The proof is as old as the header it is checked against: a client should use the header of the tip it asked about
  (`block_hash`), and wait for confirmations as for any payment.
* The trie code was refactored to expose the node encodings (`leaf_rlp`, `ext_rlp`, `branch_rlp`; the hashes are the
  hashes of the same bytes as before). The state root of every existing block is unchanged; `state_root_test.rs` and
  `known_answer_of_the_reference_model` (a trie built by an independent Python model) guard that.
