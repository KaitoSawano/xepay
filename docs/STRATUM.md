# Stratum mining server

Code: `stratum/` (server, client, protocol), started by `xepay-miner` (`cmd/src/xepay-miner.rs`).
Tests: `tests/src/integration/stratum_test.rs`, `tests/src/repo/test_stratum.py`.

Without Stratum a miner has to sit next to its node and speak the node's RPC, which is a local,
password-protected interface. With Stratum one node can serve many miners (rigs in a room, friends,
a small pool front end) without opening the RPC port, and a miner needs no copy of the chain.

**It is not part of consensus.** A block found through Stratum is validated by the node exactly
like any other block. Nothing changes in a block, a rule or a hash, and no activation height is
needed. A bug here can at worst waste hash power.

**It is solo mining.** The server keeps no account of shares and pays nobody. The block reward goes
to the address a miner logs in with (the coinbase of its own block). A pool that splits rewards would
log in with its own address and do its accounting outside this program.

## Running it

```bash
# 1. the node (as always)
./xepayd -daemon

# 2. the server, on the machine that runs the node (it talks to the node's RPC with the cookie)
XEPC_STRATUM_LISTEN=0.0.0.0:3333 ./xepay-miner

# 3. any machine: a miner that works for the server
XEPC_STRATUM_CONNECT=server.example.org:3333 XEPC_MINE_FOR="<address>" XEPC_WORKER=rig1 ./xepay-miner
```

| Variable | Used by | Meaning |
|---|---|---|
| `XEPC_STRATUM_LISTEN` | server | `host:port` to listen on. Use `127.0.0.1:3333` to keep it local. |
| `XEPC_STRATUM_CONNECT` | miner | `host:port` of the server. |
| `XEPC_MINE_FOR` | miner | address that receives the block reward. |
| `XEPC_WORKER` | miner | name of this miner (letters, digits, `-`, `_`; default `default`). |

The server and the node must run the same network (`XEPAY_NETWORK`, like the node's `-testnet`).
The connection is plain TCP without a login. If the server faces the internet, put it behind a
firewall rule or a tunnel when you do not want strangers to use it; see "Limits" for what a stranger
can and cannot do.

## Protocol

One JSON object per line (`\n`), at most 4096 bytes per line. Requests carry `id`, `method` and
`params` (an array); responses carry `id`, `result` and `error` (`null` or `[code, message, null]`);
notifications are requests with `"id": null`. The style is that of the common Stratum V1; the
details (header, nonce, algorithm) are those of XEPAY.

### Miner to server

`mining.subscribe` `["agent"]` -> `{"extranonce": "0003", "nonce_bits": 48, "algo": "xephash1"}`.
The extranonce is the number of this connection, 4 hex characters.

`mining.authorize` `["<address>.<worker>", "x"]` -> `true`. The address must be a valid address of
the network; the password is ignored. The server then sends `mining.set_target` and `mining.notify`.
A bad user name or an address the node refuses ends the connection.

`mining.submit` `["<address>.<worker>", "<job id>", "<nonce>"]` -> `true`. The nonce is 16 hex
characters (the `u64`, big-endian).

### Server to miner

`mining.notify` `[job_id, height, seal_hash, nbits, clean, network_target]`

* `seal_hash`: 64 hex characters, the input of Xephash (`Block::seal_hash`: the header hash without
  the nonce, see `XEPHASH.md`).
* `height`: the height of the block; it selects the epoch (cache and dataset).
* `nbits`: 8 hex characters, the compact difficulty of the block.
* `clean`: `true` means drop every earlier job (the chain tip moved).
* `network_target`: 64 hex characters; a result at or below it is a block.

`mining.set_target` `[share_target]`: 64 hex characters. A result at or below it is a share.

### The nonce

The 64-bit nonce is split: the top 16 bits are the extranonce of the connection, the miner counts in
the low 48 bits. A nonce outside the range of the connection is refused, so two miners can never find
the same nonce for the same job, and a share sent twice is caught as a duplicate. A miner with many
threads shares its 48 bits between them (the client uses `t, t + T, t + 2T, ...`).

### Checking a share

`result = Xephash(height, seal_hash, nonce)` (`XEPHASH.md`), compared big-endian:

* at or below `network_target`: a block. The server builds the block (the template with this nonce),
  submits it to the node with `submitblock` and answers `true` when the node accepted it, or an error
  with the reason when it did not. The share still counts.
* at or below the share target: a share, answer `true`.
* otherwise: error 23.

Formulas (`stratum/src/server.rs`, `stratum/src/vardiff.rs`, `stratum/src/target.rs`):

```text
nonce            = (extranonce << 48) | counter          # extranonce = number of the connection (16 bits), counter < 2^48
share_target     = min( network_target << shift ,  pow_limit )          # shift is 0 .. 48; never harder than the network target
share           <=>  result <= share_target
block           <=>  result <= network_target                            # result = Xephash(height, seal_hash, nonce)
P(share is a block) = (network_target + 1) / (share_target + 1)          # about 2^-shift while the limit is not reached
```

### Error codes

| Code | Meaning |
|---|---|
| 20 | other (bad message, nonce out of range, block refused by the node) |
| 21 | stale or unknown job (the tip moved, or the job is older than the last four) |
| 22 | duplicate share |
| 23 | the share does not meet the target |
| 24 | not authorized (bad user name, bad address, no work available) |
| 25 | `mining.authorize` before `mining.subscribe` |

### Share difficulty

The share target of a connection is the network target shifted left by a number of bits, never above
the proof-of-work limit and never harder than the network target. A new connection starts at 10 bits.
Every 60 seconds the server compares the shares it received with one share every 10 seconds and moves
the shift by the rounded base-2 logarithm of the ratio, at most 4 bits at a time (0 to 48). The
previous target is still accepted for 15 seconds after a change, so shares in flight are not lost.

Formula of the adjustment (`VarDiff::tick`, once per 60 s window; `shares` counts the accepted shares of the window):

```text
wanted = elapsed_seconds / 10                      # one share per 10 s
got    = max(shares, 0.5)
step   = clamp( round( log2(wanted / got) ), -4, +4 )
shift' = clamp( shift + step, 0, 48 )              # more shares than wanted: a negative step, a harder share
```

Example: 60 s and 24 shares give `wanted = 6`, `got = 24`, `log2(0.25) = -2`, so the shift falls by 2 and the share
target becomes 4 times harder. A new connection starts at `shift = 10`.

### Jobs

One template per reward address is taken from the node (`getblocktemplate`) and shared between the
connections of that address. A new one is taken when the best block changes (the server asks the node
for it every second) and after 30 seconds on the same tip (new transactions, fresh timestamp). The last
four jobs of a connection stay valid for shares; a `clean` job clears them all.

## Limits

The server is exposed to anyone who can reach the port, so:

| Limit | Value |
|---|---|
| connections | 256 in total, 16 per IP address (a loopback address is not limited) |
| line length | 4096 bytes; a longer line closes the connection |
| time to authorize | 30 seconds |
| idle time | 30 minutes without a message |
| bad messages and rejected shares | 50 per minute and connection, then the connection is closed |
| different reward addresses | 64 at the same time |
| lookups of a new address | 30 per minute for the whole server (each is a call to the node) |
| writes | a client that does not read for 10 seconds is dropped |
| node calls | a template or a block that the node does not answer within 20 seconds (5 seconds for the best-block poll) is given up, so a hung node cannot freeze the job table or the tip watcher |

Everything a miner sends is untrusted: no `unwrap`/`expect` on it, and the address is checked locally
before the node is asked anything. Shares are hashed in light mode (a few milliseconds each, only the
epoch cache), on the blocking thread pool, so a flood of shares cannot stop the other connections.

What a stranger can still do: use hash power only for himself (the reward goes to his own address, he
costs the server a template and a few milliseconds per share), or fill the connection table. It cannot
write to the node, change a block that is not its own, or reach the RPC.

## Miner (client)

`xepay-miner` with `XEPC_STRATUM_CONNECT` logs in, receives jobs and starts one search thread per CPU
core. It builds the full dataset for the epoch (128 MiB on the main network) and falls back to the light
mode when that fails. It prints the hash rate and the shares accepted and rejected every 30 seconds,
and connects again five seconds after a connection breaks. It is a CPU miner for learning and for the
test networks; a GPU miner for XEPAY can speak the same protocol, which is the point of documenting it.

## Not done

* No encryption (TLS). Use a tunnel when the miners are not on a trusted network.
* No accounts, no payouts, no pool statistics page.
* One template per address is rebuilt with the node's `getblocktemplate`, which takes the chain lock
  for a moment; 64 addresses and a 15 second block time keep that small.
