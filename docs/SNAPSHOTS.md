# State snapshots

Code: `storage/src/accounts/snapshot.rs`, `storage/src/accounts/state.rs` (`export_all`, `import_all`,
`root_of_entries`), `storage/src/mod.rs` (`load_chain`). Tests: `tests/src/integration/snapshot_test.rs`.

A snapshot is a text file with the whole account state (every account and the public-key registry)
at one block, plus a header: network, height, block hash and the state root.

```
XEPAY-SNAPSHOT 1
network: ...
height: ...
hash: ...
state_root: ...
accounts: N
pubkeys: M
A <address> <hex of RLP(account)>
P <address> <hex of public key>
```

## What the state root is (formula)

The file is checked against the same root that the block commits to (`root_of_entries`):

```text
leaf(account of address a)  :  key = SHA3-256( a )             value = SHA3-256( RLP(account) )
leaf(public key of address a):  key = SHA3-256( "pk|" || a )    value = SHA3-256( public key bytes )
state_root = root of the Merkle Patricia trie over all these leaves          # empty state: the empty root
verify(snapshot)  <=>  state_root( accounts, pubkeys of the file ) == header.state_root
                       and (the node has that block and the root is active there)
                            ->  header.state_root == block.state_root
```

`RLP(account)` is the encoding of the account fields (nonce, balance, immature rewards, code, storage,
and the auth hash when there is one). A single changed balance, address or key changes a leaf, and with it
the root: the comparison of one 32-byte value covers the whole file.

## Commands

* `xepay dumpsnapshot <name>` writes `<datadir>/snapshots/<name>`. The name is a plain file
  name (no path), and an existing file is never overwritten.
* `xepay verifysnapshot <name>` rebuilds the trie from the file and compares the root with the header
  and, when the node has that block and the state root is active at that height, with the block's own
  state root. It changes nothing.
* `xepayd -loadsnapshot=<name>` (environment `XEPAY_LOADSNAPSHOT`) loads a verified snapshot into the
  state database at start. The normal recovery then replays only the blocks **above** the snapshot
  height. It cannot be combined with `-reindex`. If the snapshot does not verify, the node prints a
  FATAL line and exits before it touches the state.

## What it does not do

* It is **not** pruning and **not** snap sync. The block files are still needed: the node still reads and validates the whole block
  chain, and the snapshot only saves the replay of the account state. See `docs/DESIGN_PRUNING.md` for why.
* The snapshot is checked against the state root. Before `STATE_ROOT_ACTIVATION_MAIN` (50,000 on main) no block commits to a root, so a snapshot of
  an older height can only be checked against itself (its own header). Use snapshots from at or after the activation height for real
  verification.
* Consensus, genesis and block hashes are untouched.
