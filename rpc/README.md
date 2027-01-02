# `rpc/`

The JSON-RPC server: login, dispatch and the commands.

`rpc.rs` is the server and `dispatch()`. The commands are one file per topic in `handlers/`; a new command is a method `m_<name>` there plus one line in `dispatch()`. Keep `rpc.rs` small (`tests/src/repo/test_rpc_layout.py`).

The Python client in `clients/` and the command list in `man/src/xepay.1` must follow the commands.

## Files

| File | What it holds |
|---|---|
| `auth.rs` | RPC login with `rpcuser` / `rpcpassword` (HTTP Basic authentication), next to the cookie file. |
| `rpc.rs` | The JSON-RPC server and its methods. |
| `render.rs` | How `getblock` shows a block and its transactions: hex, not raw text. |
| `richlist.rs` | The numbers of the rich list: the largest accounts and where their coins came from. |
| `handlers/addrindex.rs` | The address index: `getaddresstxs` |
| `handlers/chain.rs` | Reading the chain |
| `handlers/checkpoints.rs` | Checkpoints |
| `handlers/mempool.rs` | The mempool and the transaction queue |
| `handlers/mining.rs` | Mining |
| `handlers/mod.rs` | The RPC commands, one file per topic. |
| `handlers/network.rs` | Peers and connections |
| `handlers/node.rs` | The node itself |
| `handlers/proof.rs` | Light client proofs: `getaccountproof` |
| `handlers/richlist.rs` | The rich list: `getrichlist` |
| `handlers/snapshot.rs` | State snapshots |
| `handlers/transactions.rs` | Transactions and messages |
| `handlers/wallet.rs` | The wallet |

Tests: `tests/src/integration/` (Rust, run with `cargo test --features skip-pow --release --test integration`), and the unit tests inside the files.
