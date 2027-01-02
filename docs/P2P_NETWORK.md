# XEPAY CHAIN P2P Network

The XEPAY CHAIN peer-to-peer network uses raw TCP with a custom framing protocol.

## Message Framing

Each message has a header containing:
- Network Magic (4 bytes)
- Command (12 bytes)
- Payload Length (4 bytes)
- Checksum (4 bytes)

## Handshake

When two nodes connect, they exchange `version` and `verack` messages to establish compatibility and share their current chain height. The protocol version is 2; a peer that announces a lower version is refused.

The user agent of the `version` message ends with a marker, `[net=<16 hex>,rules=<16 hex>]`. `net` is the start of the consensus (genesis) fingerprint. `rules` is the start of the fingerprint of the rules in force at the height the peer announces (`start_height`); an era of the rule schedule that has not activated at that height is not part of it, so nodes that do and do not ship a future era still agree until its height. A peer whose `net` differs is on another network and is refused; a peer whose `rules` differ from ours at its own height follows other consensus rules (it did not install the release that is active there, or runs a modified build) and is refused with a clear reason before it can desynchronize at the first block that is judged differently. The marker lives in the user agent because a node of an older release reads that field as free text but refuses extra bytes in the message; a peer without a well-formed marker is accepted (nothing to compare). The check is not a security boundary: anyone can leave the marker out. It only catches honest misconfiguration early. The marker does not change `PROTOCOL_VERSION`.

Formulas of the framing and the handshake marker (`p2p/src/wire/framing.rs`, `p2p/src/session/handshake.rs`,
`consensus/src/mod.rs`):

```text
frame     = magic(4) || command(12, padded with 0) || u32_le(length) || checksum(4) || payload
checksum  = first 4 bytes of SHA3-256( SHA3-256(payload) )            # checked before the payload is parsed
length    <= 32 MiB

net_fp    = consensus fingerprint of the network (genesis level, never changes in a soft fork)
rules_fp(height) = SHA3-256( "xepay-rules-in-force" | fingerprint(schedule eras with activation_height <= height)
                             | STATE_ROOT_ACTIVATION | XEPHASH_ACTIVATION )
user_agent = USER_AGENT ("/xepay:0.3.0/") + "[net=" + hex16(net_fp) + ",rules=" + hex16(rules_fp(start_height)) + "]"
accept(peer) <=> peer has no well-formed marker
                 or ( peer.net == hex16(net_fp)  and  peer.rules == hex16(rules_fp(peer.start_height)) )
```

`hex16` is the first 16 hex characters. Storage and policy settings are not part of `rules_fp`, so builds
that differ only in those still connect.

## Anti-Eclipse Mechanisms

1. **Anchors:** Persists up to 2 block-relay-only connections across restarts (`anchors.dat`).
2. **Banman:** A persistent ban list (`banlist.json`, 24 hours by default) that is managed by hand, and an
   automatic, temporary "discouragement" (kept in memory only) of addresses whose misbehavior score reached
   100 (see "Peer scoring" below). A discouraged peer is disconnected and is not dialed again; it may still
   connect to us as an inbound peer, but it is preferred for eviction. Only a banned address is refused.
3. **ASMap:** Maps IP ranges to Autonomous System Numbers so that outbound peers are spread over different
   networks. The table built into the binary (`p2p/src/asmap.json`) is small; it is not a full ASN database,
   so this protection is limited until a real table is shipped.

## Peer scoring

Every offence of a peer has points (`Network::punish`): 10 for a message that cannot be decoded, 20 for
breaking a rate limit or sending an oversized `inv`, `getdata` or `notfound`, 50 for an invalid header, a
rejected block or a transaction type that peers may not send. The points are kept **per IP address**
(`p2p/src/session/peer_score.rs`), so reconnecting does not wipe them, and one point fades every 30 seconds
(100 points in 50 minutes).

| Offence | What happens |
|---|---|
| below 50 points, total below 100 | the message is dropped, the connection stays |
| 50 points or more (serious) | the connection ends; the address may reconnect |
| total of 100 points or more | the connection ends and the address is discouraged |

So an honest node that trips a rate limit once is not thrown out, a node that sends two invalid blocks in a
short time loses its place, and a stream of small offences adds up. The scores are in memory only and bounded
(10,000 addresses). They are local behaviour: nothing on the wire and nothing in consensus changes.

Formulas of the scoring (`p2p/src/session/peer_score.rs`):

```text
score(ip, now)  = max( 0,  stored_points(ip) - floor( seconds_since_update / 30 ) )
on an offence   : stored_points += p        p = 10 (undecodable message), 20 (rate limit, oversized inv/getdata/notfound),
                                                50 (invalid header, rejected block, forbidden message type)
p >= 50         -> the connection ends
score >= 100    -> the connection ends and the address is discouraged
time to forgive  = 30 s * points            # 100 points fade in 3,000 s = 50 minutes
```

## DNS seeds

On start, if the address book is empty after the `bootstrap` entries were added, the node asks the DNS seeds of
its network (`chain/src/blockchain.rs`, `dns_seed::seeds_for_current_network`). `bootstrap` entries replace the
DNS seeds. DNS is not authenticated, so an answer is only a hint where to dial:

* a seed has 5 seconds to answer;
* the answers are shuffled and filtered (`filter_seed_answers`): no unspecified, loopback, multicast,
  link-local or port-0 address, no private range on the main network (test networks keep it, they run on a
  LAN), no duplicate; at most 32 addresses are taken from one seed;
* a node with **no peer at all and no address left to try** asks the seeds again, at most every 2 minutes
  (before, it stayed alone until restart).

Addresses that the operator typed (`addnode`, `bootstrap`) are never filtered.

## Adding nodes by hand

`addnode`, `getaddednodeinfo` and `disconnectnode` manage the list of manually added
nodes (see `docs/RPC_API.md`). Added nodes are connection type `manual` in `getpeerinfo`: they are
relayed to like any outbound peer and do not use one of the automatic outbound slots. A node that
listens on `0.0.0.0:<port>` refuses only to dial itself (a loopback or unspecified address on its
own port); it connects to remote peers on the same port.

## Synchronization

Nodes sync headers first: `getheaders` / `headers` / `getdata` / `block`. Every received header is
validated (linkage, recomputed hash, difficulty path, proof of work, timestamp, chainwork, checkpoints)
before it is accepted, so a peer cannot inflate the known chain with fake headers. At most 2,000
headers are sent per message and 16 blocks are in flight per peer.

A peer that sent `sendheaders` receives new blocks as a `headers` message (from the state root activation
height, when a header alone proves the block); other peers receive `inv`. A header that does not connect
makes the node ask for the missing headers with `getheaders`.

Reorganizations never go below the highest checkpoint that is already in the chain.

### Stall handling during sync

- A `headers` response is also limited to about 6 MiB; the requester continues from the last header it
  received, so a response can contain fewer than 2,000 headers.
- `getheaders` is not repeated automatically while an answer is still outstanding (minimum 15 seconds
  between automatic retries to the same peer). A repeated answer that adds no new header does not trigger
  another request.
- A peer is "stalling" only when no bytes at all were read from it for the stalling timeout (20 seconds at
  the start, doubled on each stall up to 120 seconds), or when it delivered no block for 60 seconds. The
  timer starts when the request is made.
- A stalling peer is not disconnected. Its in-flight requests are dropped and the same blocks are asked for
  again after a short cooldown (5 seconds). A block that arrives late is still accepted when its hash matches
  a validated header inside the download window.
- These rules only change local behaviour. The wire protocol and the consensus rules are unchanged, so no
  fork is needed and updated nodes stay compatible with nodes that are not yet updated.

## Waiting pools

Three pools hold blocks that cannot be connected yet. Code: `p2p/src/relay/admission.rs` and
`p2p/src/relay/sync.rs`; tests: `tests/src/integration/pool_admission_test.rs`.

| Pool | Holds | Count limit | Memory limit | Per peer |
|---|---|---|---|---|
| orphans | the parent is unknown | 100 blocks, 20 minutes | 32 MiB | 25 blocks |
| ahead of the clock | timestamp a little ahead of the local clock | 32 blocks | 32 MiB | 8 blocks |
| side branches | validated, on a branch that is not the best | 2,000 blocks | 256 MiB | none (real work is needed) |

Memory is estimated from the size of the fields of a block (`block_bytes`). When a pool is over a limit
the oldest entry goes first, and a peer over its own limit loses its own oldest entry first. A block that
is bigger than the whole budget is not kept (a side-branch block is on disk anyway).

A block is looked at before it is kept in the orphan pool or the clock pool (`cheap_checks`, the same
functions as the full validation): the hash is the hash of the contents, `nbits` is a valid difficulty
(not zero, not easier than the proof-of-work limit), the body belongs to the header (Merkle root,
transaction root and receipt root, and every txid is the hash of its transaction), and the work is there.
From the state-root height the block hash covers only the header, so without the body checks a foreign
body under a real header (real work, real hash) could take the place of the real block. A block that fails is
rejected as invalid and the peer is scored; it is not an orphan. Before this check an orphan was kept
unseen, so a peer could fill the pool with junk that needed no work, and junk that claimed the hash of a
real block kept the real block out of the pool (the pool is keyed by hash).

A block whose height is more than 3,424 blocks (a retarget window plus the download window) from the tip
is not kept and not punished. Looking at its work would need the Xephash cache of a height the node never
saw, and building an epoch cache takes far longer than checking one block, so a peer could spend a node's
CPU with it. The window applies whether the parent of the block is known or not: a block whose parent is an old block of the active chain is not checked, not kept and not punished either, and a `headers` message that starts on such a block is dropped in the same way. On the main network the window is less than one epoch (30,000 blocks), so at most two
caches are in use.

These are node policies. They never change which blocks are valid: every block that leaves a pool is
validated in full, and the wire protocol and the consensus rules are unchanged, so no fork is needed.

There is no limit on the length of a single field in a block message beyond the 32 MiB of the message,
because the parsed block takes about as much memory as its message, so the limit on the message is already
the limit on the field, and the pools above bound what is kept. A tighter limit would have to follow the
rule era (`max_note_len` can change by a rule era), which the framing does not know.

## Connections and limits

- At most 115 inbound connections, 8 full-relay and 2 block-relay-only outbound connections. A connection
  has 30 seconds to finish the handshake.
- Maximum payload 32 MiB, 50,000 `inv` items and 1,000 `addr` items per message (the decoder limits), with per-peer rate limits
  (50 transactions, 100 `inv` and 20 `headers` messages per second). All peers together may have 150
  transactions a second checked; the rest are dropped without a punishment.
- Before the handshake is complete only `version` and `verack` are read. `getaddr` is answered once per connection. Headers that are already known are not validated again.
- The node acts on at most 1,000 items of one `inv`, `getdata` or `notfound` message; a larger message is punished. A connection may add at most 1,000 addresses from `addr` messages in its life, and when the address book (1,024 entries) is full an address that was reached before is the last to go. A connection is also answered with at most 6,000 headers per second to `getheaders` (three full answers; beyond that the peer is punished and not answered) and with at most 4,000 blocks per second to `getdata` (beyond that the peer is punished and gets no more blocks in that message); a node that catches up asks for about a thousand at a time. An honest node announces one item per `inv`. The remembered block and transaction hashes are bounded (100,000 and 200,000, oldest forgotten first).
- The node serves all connections from one task, so the network code never waits on one peer:
  - Writes are non-blocking. Data for a peer is queued (at most 16 MiB per peer) and sent as far as the
    socket accepts it. A peer that makes no progress at all for 60 seconds while data is queued is
    disconnected, so a peer that connects and never reads cannot freeze the node.
  - An outbound connection attempt waits at most 3 seconds for the TCP connection. An address that never
    answers (a filtered port, or an address another peer put into the address book) therefore cannot
    stop the node for the two minutes the operating system would wait.
  - All peers together may cause at most 200 passes over the mempool a second (`inv` or `getdata` that
    names a transaction); over that, an `inv` is treated as "not in the mempool" and a `getdata` for a
    transaction is answered with `notfound`.
  - The handshake must finish within 30 seconds of the connection (not of the last byte), and a `ping`
    that is not answered within 60 seconds closes the connection. A message that cannot be queued
    because the write buffer is full closes it too.
  - An idle connection is polled for 2 ms per pass, so a pass over all connections stays short even
    when many of them are silent.
- A reorganization is written to a journal (`chainstate/reorg.journal`) before the chain is changed. After a
  crash in the middle of a reorganization the node finishes or undoes it at the next start, so it never
  runs on a mix of the old and the new branch.
