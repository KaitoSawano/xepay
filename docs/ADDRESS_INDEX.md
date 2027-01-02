# Address index (`-addrindex`)

Code: `storage/src/index/addr_index.rs`, `rpc/src/handlers/addrindex.rs`, the task in
`cmd/src/xepayd.rs` (`start_address_index`). Tests: `tests/src/integration/addr_index_test.rs`,
`tests/src/integration/kv_scan_test.rs`, `tests/src/repo/test_addrindex.py`.

The node can answer "what did this address do" without reading the whole chain. Start it with
`xepayd -addrindex` (or `addrindex=1` in `xepay.conf`) and ask with `xepay getaddresstxs <address>`.

**It is not part of consensus.** A node with the index and one without validate, mine and relay
exactly the same. It changes no block, no rule and no hash, and it needs no activation height.

## What it holds

For every address, newest block first:

| Role | Meaning |
|---|---|
| `sender` | the address signed a transaction in that block |
| `receiver` | the address received a transaction |
| `miner` | the address got the coinbase of the block |
| `uncle_miner` | the address mined an uncle that the block includes |

Inside one block the order is: transactions by position, then uncles, then the coinbase.
A transaction from an address to itself gives two entries (sender and receiver).

### Key rotation

XEPAY accounts are keyed by address, and the address stays the same when the signing key rotates
(`docs/KEY_ROTATION.md`). So the history of an address is also the history of its key chain.
Every `sender` entry carries `key_hash` (hash of the key that signed that transaction) and
`next_key_hash` (the key that has to sign the next one). Reading the `sender` entries from oldest to
newest, each `key_hash` must equal the `next_key_hash` of the entry before it; the first one equals
the hash that the address itself was derived from. A client can check that without trusting more
than the node's answer (`getaccountproof` gives the current `next_key_hash` with a proof).

Formula of the check (`entries` of role `sender` for one address, oldest first, `e_1 ... e_m`):

```text
e_1.key_hash      == the 20-byte hash inside the address            # key number 0
e_(i+1).key_hash  == e_i.next_key_hash          for i = 1 .. m-1     # the key chain has no gap and no fork
next_key_hash of e_m  == the value of getaccountproof (the current auth hash of the account)
```

## How it works

* A second key-value store in `<datadir>/addrindex` (same engine as the rest, fjall or redb).
  Deleting the folder is safe: the node builds the index again. A folder of another engine is moved
  aside automatically.
* The index **follows the active chain**; nothing in the consensus code calls it. A background task
  compares the index with the chain every two seconds. Blocks that are no longer in the chain (a
  reorganization) are taken out, new blocks are added, one atomic batch per block, at most 500
  blocks per pass, so the first build on a long chain happens in the background while the node
  works. `getaddresstxs` says `"synced": false` until the index has caught up.
* Every block's record lists the keys it added, so a block can be taken out without the block.
* The key of one entry is `"a" || address || 0x00 || (NOT height, 8 bytes big-endian) || position (4 bytes big-endian) || role`.
  The bitwise inverse `NOT height = 2^64 - 1 - height` makes a larger height sort first, which gives newest-first
  without sorting in memory.
* Keys hold the inverse of the height, so a scan in key order is newest-first and a page costs only
  what it returns (`KvDb::scan`).
* A node that runs without `-addrindex` for a while leaves the index as it was; the next start with
  the flag catches up (and repairs a reorganization that happened in between).
* The index stores a transaction lookup too (`txid` to height and position) for later tools.
* If the index fails (disk full, damaged files) the node prints the reason and keeps running without
  it; `getaddresstxs` then reports that the index is off or not synced.

## RPC

`getaddresstxs <address> [limit] [cursor]`: `limit` 1 to 500 (default 50). The answer has `entries`,
`count`, `chain_tip`, `index_tip`, `synced` and `next_cursor` (`null` at the end of the history,
else pass it as `cursor` for the next page). See `docs/RPC_API.md`.

## Cost

About two to four small keys per transaction and one per block for the miner: a few tens of bytes
each. The chain of a young network is a small fraction of the block files.
