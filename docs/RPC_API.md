# XEPAY CHAIN RPC API Reference

JSON-RPC over HTTP. Authentication uses the cookie file of the network
(`.cookie` in the data directory of the network, for example `~/.xepay/.cookie` on Linux, see
`docs/GETTING_STARTED.md`), which the node creates at start, or `rpcuser` / `rpcpassword` (HTTP Basic) from
`xepay.conf` or the command line (`-rpcuser=`, `-rpcpassword=`). The cookie keeps
working when a password is set. The RPC port accepts local connections only. Every method below is available through
the `xepay` command line client (`xepay help`).

Limits of the RPC server (they protect the node, no method or response changes):

- At most 64 connections are served at the same time (`rpcmaxconnections=`, 1 to 1024).
  Further connections get HTTP 503 and are closed.
- The request head (request line and headers) must arrive within 10 seconds and is limited to
  8 KiB per line, 16 KiB in total and 64 headers; the body must arrive within 30 seconds and is
  limited to 32 MiB.
- A malformed head, a duplicated `Authorization` or `Content-Length` header, a `Content-Length`
  that is not a plain number and `Transfer-Encoding` are answered with HTTP 400.
  The login is checked before any method runs.

## Protocol

A request is `POST /` with a JSON body `{"method": "getblockcount", "params": []}`. The answer is
`{"ok": true, "result": ..., "error": ""}`; on failure `ok` is `false` and `error` has the text.
The HTTP status is 200 (also for an RPC error), 400 (bad request), 401 (bad login) or 503 (too many
connections). The `Authorization` header holds the content of the cookie file as it is
(`__cookie__:<64 hex>`, not `Basic ...`) or `Basic base64(user:password)`. The connection is closed after the answer.

Numbers in `params` may be JSON numbers or strings of digits (`20000` and `"20000"` are the same). The
`xepay` command line client sends every argument as a string. This holds for the fee of `sendtoaddress` and
`sendmessage` and for the heights of `getmessages`. A value that is neither is an error; it is not
ignored. An optional `from` address of `sendmessage` may be `null` or left out: the default wallet address is used.
Client for scripts: `clients/python/xepay_rpc.py` (documentation in the file, examples in `clients/python/examples/`).

## Blockchain

- `getinfo`: general node information.
- `getsupplyinfo`: maximum, circulating and remaining supply, percent mined, current era, estimated remaining blocks.
- `getblockchaininfo`: chain state, active proof-of-work algorithm, retarget interval (2,400 blocks = 10 hours), activation heights, checkpoint count, `consensus_fingerprint` (genesis parameters) and `rules_fingerprint` (rule parameters).
- `getblockcount`, `getbestblockhash`, `getdifficulty`, `getchaintips`.
- `getnetworkhashrate [nblocks] [height]`: estimated hash rate of the network, `work / seconds` over the last `nblocks` blocks (default 120; `0` = since the last difficulty change), ending at `height` (default: the tip). Returns `hashrate` (hashes per second), `hashrate_text`, `blocks`, `seconds`, `work`, `from_height`, `to_height`. A window with no time span (or only the genesis block) gives 0. Code: `chain/src/hashrate.rs`.
- `getblockhash <height>`, `getblock <hash> [verbosity]`, `getblockheader <hash>`. `getblock` shows a block in hex, not as raw text: verbosity 0 is the whole block as one hex string (the node's own serialization, the bytes of the block files), 1 has the transaction ids, 2 (the default) has every transaction with `hex`, `size` and the byte fields (`public_key`, `signature`, `next_auth_hash`) and the text fields (`note_hex`, `output_script_hex`, `genesis_output_script_hex`) as hex, and 3 adds the same text fields as readable text. It also gives `confirmations`, `height`, `size`, `nextblockhash`, the header roots (`state_root`, `transaction_root`, `receipt_root`, `uncles_hash`) and `uncle_hashes`.
- `getgenesishash`, `getgenesis`.
- `getrawtransaction <txid>`, `decoderawtransaction <txid>`.
- `verifychain`: verify the whole chain.

## Checkpoints

- `getcheckpoints`: the genesis block (checkpoint 0) and the checkpoints of this network.
- `getcheckpoint [height]`: one ready-to-paste line (default: 1000 blocks below the tip).
- `generatecheckpoints [step] [depth]`: a whole table (default: every 1000 blocks, 100 confirmations).

## Mempool and fees

- `getmempoolinfo`: size, total fees, capacity and the fee rate needed for the next block.
- `txpoolstatus`: how many transactions are pending (mempool) and queued (waiting for an earlier nonce), and the queue limits.
- `txpoolcontent [address]`: pending and queued transactions grouped by sender and nonce (at most 5,000 per section; `truncated` says if more exist). See `docs/TXPOOL.md`.
- `getmetrics [json|prometheus]`: counters since the node started (blocks connected, on a side branch, reorganized, orphan, duplicate, deferred, rejected; transactions accepted or refused from the network; peers connected, disconnected, banned; RPC calls and errors), plus height, peers, mempool size and uptime. `prometheus` returns the same numbers as Prometheus text in `result.text`. The counters are not saved and start at zero on each start. See `docs/OBSERVABILITY.md`.
- `estimatefee`: default fee (0.01 XEPC), suggested fee now and whether the mempool is congested.
- `testmempoolaccept <txid>`, `validatemempool`.
- `getnonce [address]`: next expected nonce.
- `getaccountproof <address> [blockhash]`: the account (balance in Aldian, nonce, `next_key_hash`, `key_rotated`) with a Merkle proof against the `state_root` of the tip block header; for an unknown address a proof of absence. `blockhash` may only be the tip hash or `latest`. See `docs/LIGHT_CLIENT_PROOFS.md`.

- `getaddresstxs <address> [limit] [cursor]`: the history of an address, newest block first, from the address index (the node must run with `-addrindex`). Entries have a `role` (`sender`, `receiver`, `miner`, `uncle_miner`), `height`, `block_hash`, and for transactions `txid`, `from`, `to`, `amount_ald`, `fee_ald`, `nonce`; a `sender` entry also has `key_hash` (the key that signed) and `next_key_hash`. `limit` is 1 to 500 (default 50). `next_cursor` is `null` at the end, else pass it as `cursor`. `synced` says whether the index has caught up with the chain. See `docs/ADDRESS_INDEX.md`.
- `getrichlist [limit]`: the accounts with the most coins, largest first (`limit` 1 to 500, default 100). The answer has `height`, `circulating_supply`, `holders`, `listed`, `listed_share_of_supply_percent`, `top10_share_of_supply_percent` and `rows`. A row has `rank`, `address`, `total` (spendable plus immature), `total_aldian`, `balance`, `immature`, `nonce`, `share_of_supply_percent`, `profile` (`genesis`, `miner`, `mixed` or `receiver`), `first_height`, a `source` object (`genesis_aldian`, `mined_aldian`, `uncle_aldian`, `received_aldian`, `sent_aldian`, `blocks_mined`, `uncles_mined`, `transactions_received`, `transactions_sent`, `mined_percent_of_inflow`, `share_of_blocks_percent`), `unexplained_aldian` and `consistent`. It shows where coins came from; it is not a verdict on fairness. See `docs/RICH_LIST.md`.

## Wallet

- `getbalance [address]`, `getlistwallet`, `getaddressinfo <address>`, `setlabel <address> <label>`.
- `getcreatewallet` (Legacy / Base58Check), `getcreatewalletbech32` (Bech32).
- `sendtoaddress <amount> <to> [from] [fee]`: the wallet picks the source address and the fee (0.01 XEPC by default, higher when the mempool is congested). When `from` is given the wallet spends only from that address and fails with an error if its mature balance is too low (it never falls back to another address). `fee` (in ALD) is only read together with `from`; the nonce is always the next nonce of the sending account.
- Amounts are in XEPC by default (`1.5`). A unit may follow, in any letter case: `1.5 xepc`, or the smallest unit with whole numbers only, `150000000 aldian` or `150000000 ald` (quote it: `"150000000 ald"`).
- `sendmessage <msg> [from] [fee]`, `getmessages [address] [start] [end]`: on-chain messages.
- `importprivkey <key> [bech32|legacy|both]` (default `bech32`: one address, like `getnewaddress`), `dumpprivkey`, `dumpwallet`, `backupwallet <destination>` (the destination must be a new file: an existing file is never overwritten), `encryptwallet <password>`, `walletpassphrase <password> [timeout_seconds]`, `walletlock`.

## Mining

- `getblocktemplate <mining_address>`: template with transactions chosen by fee rate and the `state_root` to commit to; `previous_timestamp` (ms) is the floor of the block timestamp.
- `submitblock <block_json>`: validate and connect a mined block.
- `generatetoaddress <n> <address>`: mine n blocks (useful on regtest).
- `getaddtowallet`, `getaddtoaddress <address>`: choose the mining target.

## Network and control

- `getnetworkinfo`, `getpeerinfo`, `getconnectioncount`.
- `addnode "<node>" add|remove|onetry` (CLI alias `getaddnode`): adds a node to the manual list, removes it, or tries one connection.
  `add` puts the node on the list and the node keeps a connection open to it (it reconnects
  after a disconnect, every 15 seconds); `remove` takes it off the list (an open connection stays
  open); `onetry` makes one connection attempt without adding it. `<node>` is `host`, `host:port`,
  `ip`, `ip:port` or `[v6]:port`; without a port the default P2P port is used. Errors:
  `Error: Node already added`, `Error: Node could not be removed. It has not been added previously.`
  Manual connections do not use an automatic outbound slot. The list lives in memory;
  put `addnode=host:port` lines in the configuration file to restore it at every start.
- `getaddednodeinfo ["<node>"]`: the added nodes with `connected` and the resolved addresses
  (`connected` per address is `outbound`, `inbound` or `false`). Unknown node:
  `Error: Node has not been added.`
- `disconnectnode "<address>"` or `disconnectnode <nodeid>`: close one connection (ids and
  addresses are in `getpeerinfo`). Unknown node: `Error: Node not found in connected nodes`.
- `stop`: save the chain and stop the node.
