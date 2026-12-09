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

## Blockchain

- `getinfo`: general node information.
- `getsupplyinfo`: maximum, circulating and remaining supply, percent mined, current era, estimated remaining blocks.
- `getblockchaininfo`: chain state, active proof-of-work algorithm, retarget interval (2,400 blocks = 10 hours), activation heights, checkpoint count, `consensus_fingerprint` (genesis parameters) and `rules_fingerprint` (rule parameters).
- `getblockcount`, `getbestblockhash`, `getdifficulty`, `getchaintips`.
- `getblockhash <height>`, `getblock <hash>`, `getblockheader <hash>`.
- `getgenesishash`, `getgenesis`.
- `getrawtransaction <txid>`, `decoderawtransaction <txid>`.
- `verifychain`: verify the whole chain.

## Checkpoints

- `getcheckpoints`: the genesis block (checkpoint 0) and the checkpoints of this network.
- `getcheckpoint [height]`: one ready-to-paste line (default: 1000 blocks below the tip).
- `generatecheckpoints [step] [depth]`: a whole table (default: every 1000 blocks, 100 confirmations).

## Mempool and fees

- `getmempoolinfo`: size, total fees, capacity and the fee rate needed for the next block.
- `estimatefee`: default fee (0.01 XEPC), suggested fee now and whether the mempool is congested.
- `testmempoolaccept <txid>`, `validatemempool`.
- `getnonce [address]`: next expected nonce.

## Wallet

- `getbalance [address]`, `getlistwallet`, `getaddressinfo <address>`, `setlabel <address> <label>`.
- `getcreatewallet` (Legacy / Base58Check), `getcreatewalletbech32` (Bech32).
- `sendtoaddress <amount> <to> [from] [fee] [nonce]`: the wallet picks the source address and the fee (0.01 XEPC by default, higher when the mempool is congested).
- Amounts are in XEPC by default (`1.5`). A unit may follow, in any letter case: `1.5 xepc`, or the smallest unit with whole numbers only, `150000000 aldian` or `150000000 ald` (quote it: `"150000000 ald"`).
- `sendmessage <msg> [from] [fee]`, `getmessages [address] [start] [end]`: on-chain messages.
- `importprivkey`, `dumpprivkey`, `dumpwallet`, `backupwallet`, `encryptwallet <password>`, `walletpassphrase <password> [timeout_seconds]`, `walletlock`.

## Mining

- `getblocktemplate <mining_address>`: template with transactions chosen by fee rate and the `state_root` to commit to.
- `submitblock <block_json>`: validate and connect a mined block.
- `generatetoaddress <n> <address>`: mine n blocks (useful on regtest).
- `getaddtowallet`, `getaddtoaddress <address>`: choose the mining target.

## Network and control

- `getnetworkinfo`, `getpeerinfo`, `getconnectioncount`.
- `addnode "<node>" add|remove|onetry` (CLI alias `getaddnode`): same meaning as in Bitcoin Core.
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
