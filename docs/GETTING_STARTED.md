# Getting Started with XEPAY CHAIN

This guide will help you build, configure, and run an XEPAY CHAIN node from source.

## 1. Prerequisites

- Rust (1.90 or later). The file `rust-toolchain.toml` makes rustup install the stable toolchain with `rustfmt` and `clippy` automatically
- Git
- Cargo
- For fuzzing (`fuzz/`): nightly Rust and `cargo install cargo-fuzz`. For benchmarks (`benches/`): stable Rust only. Both folders are separate crates, so run them from inside the folder.
- A linker for your system: `gcc` or `clang` on Linux, the Xcode command line tools on macOS, the Visual Studio Build Tools (MSVC) on Windows. The project uses only Rust crates (the database is `fjall` or `redb`, see `docs/STORAGE_ENGINES.md`), so no OpenSSL, CMake or C++ compiler is needed.

## 2. Build from Source

    git clone https://github.com/xepay-project/xepay.git
    cd xepay
    make build            # or: cargo build --release --bins

This builds the four programs (`xepayd`, `xepay`, `xepay-miner`, `xepay-genesis`) and copies them next to the
`Makefile`. The storage engine is chosen when you build: `fjall` (default) or `redb`:

    ENGINE=redb make build
    cargo build --release --no-default-features --features redb

The engines and the Ed25519 crates are in the repository (`db/`, `crypto/src/`), so only the other
dependencies come from crates.io. To build with no network at all, copy them once with `make vendor` and then
build with `cargo build --release --offline` (`docs/VENDORING.md`).

The first time after a change of dependencies, Cargo has to add them to `Cargo.lock`, so do not pass `--locked`
until `Cargo.lock` has been committed with them.

An existing data directory from an earlier build keeps working: its block index and state are rebuilt from the
block files when the engine is another one (`docs/STORAGE_ENGINES.md`). Back it up first.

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

The node prints the network, the RPC and P2P addresses and the bootstrap list, then `[node] Starting, please wait...` while it checks the genesis block and loads the chain (on a long chain this can take a few minutes), `[node] Chain loaded: height N`, and `[node] Ready: RPC on ..., P2P on ...` when it accepts connections. Then come its log lines. With no
`bootstrap` and no reachable DNS seed it has no peers: set `addnode=` or `bootstrap=` in `xepay.conf`. Set
`miningaddress=` in `xepay.conf` to the address that should receive the mining reward (the default is a
placeholder). `./xepay stop` stops it.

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
The keys the file understands are listed in `man/src/xepay.conf.5` and `contrib/xepay.conf.example`.
Command line options such as `-rpcport=` override the file.

## 10. Manual Reindex

    ./xepayd -regtest -reindex

A reindex replays every block and checks every declared state root.

## 11. Tools

Man pages are in `man/` (`man ./man/src/xepay.1`) and shell completion for bash, zsh and fish is in
`contrib/completions/`; the `.deb` package installs both.

    cargo run -p xepay-crypto --release --bin xephash -- bench regtest 5
    ./xepay generatecheckpoints

## 12. Troubleshooting

If RPC connection is refused, ensure the node is running and check the cookie file (`.cookie`) in the data directory of the network (for example ~/.xepay-regtest/.cookie on Linux).
