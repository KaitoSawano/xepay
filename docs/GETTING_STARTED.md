# Getting Started with XEPAY CHAIN

This guide will help you build, configure, and run an XEPAY CHAIN node from source.

## 1. Prerequisites

- Rust (1.75 or later). The file `rust-toolchain.toml` makes rustup install the stable toolchain with `rustfmt` and `clippy` automatically
- Git
- Cargo
- A linker for your system: `gcc` or `clang` on Linux, the Xcode command line tools on macOS, the Visual Studio Build Tools (MSVC) on Windows. The project uses only Rust crates, so no OpenSSL or other system library is needed.

## 2. Build from Source

    git clone https://github.com/xepay-project/xepay.git
    cd xepay
    cargo build --release

## 3. Network Selection

| Network | Flag | P2P Port | RPC Port | Datadir name (Linux) |
|---|---|---|---|---|
| Mainnet | (none) | 7555 | 7554 | ~/.xepay |
| Testnet | -testnet | 12255 | 12254 | ~/.xepay-testnet |
| Regtest | -regtest | 18444 | 18443 | ~/.xepay-regtest |

### Data directory by operating system

The data directory (blocks, chain state, `wallet.dat`, `xepay.conf`, `debug.log`, `.cookie`) is placed where each
operating system expects application data:

| System | Mainnet | Testnet | Regtest |
|---|---|---|---|
| Linux and other Unix | `~/.xepay` | `~/.xepay-testnet` | `~/.xepay-regtest` |
| macOS | `~/Library/Application Support/Xepay` | `~/Library/Application Support/Xepay-testnet` | `~/Library/Application Support/Xepay-regtest` |
| Windows | `%APPDATA%\Xepay` | `%APPDATA%\Xepay-testnet` | `%APPDATA%\Xepay-regtest` |

On macOS and Windows an existing `~/.xepay` folder (or its testnet and regtest variants) keeps being used until the
new folder exists, so no data is hidden or moved. To choose any other place, use `-datadir=<dir>` or the
`XEPC_DATADIR` environment variable. Back up `wallet.dat` from whichever folder your node uses.

## 4. Running a Node

    ./xepayd -regtest

## 5. Interacting with the Node

    ./xepay -regtest getinfo
    ./xepay -regtest getsupplyinfo

## 6. Create a Wallet

    ./xepay -regtest getcreatewallet
    ./xepay -regtest getcreatewalletbech32

## 7. Mining

    ./xepay -regtest generatetoaddress 10 "<your_address>"

## 8. Send Funds

    ./xepay -regtest sendtoaddress 5 "<to_address>"
    ./xepay -regtest estimatefee

## 9. Configuration File

    network=regtest
    port=18444
    rpcport=18443

The file is optional (the node does not create it); every setting has a default.
RPC uses the cookie file in the data directory, so no password is needed.
To log in with a name and password instead, add `rpcuser=` and `rpcpassword=`
(or pass `-rpcuser=` / `-rpcpassword=`); the `xepay` client then uses them too.
Command line options such as `-rpcport=` override the file.

## 10. Manual Reindex

    ./xepayd -regtest -reindex

A reindex replays every block and checks every declared state root.

## 11. Tools

    cargo run -p xepay-crypto --release --bin xephash -- bench regtest 5
    ./xepay generatecheckpoints

## 12. Troubleshooting

If RPC connection is refused, ensure the node is running and check the cookie file (`.cookie`) in the data directory of the network (for example ~/.xepay-regtest/.cookie on Linux).
