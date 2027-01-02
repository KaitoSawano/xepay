# Backup and Recovery

This page explains what to back up, how to restore it, and what to do when something goes wrong. Commands use the `xepay` command line tool; the node (`xepayd`) must be running for the RPC commands.

## What matters

| Item | Needs a backup? | Why |
|---|---|---|
| `wallet.dat` | **Yes, always** | It holds your keys. Without it your coins are lost for ever. |
| Your passphrase | **Yes**, in a safe place (not next to the wallet) | Without it an encrypted `wallet.dat` cannot be opened. |
| `xepay.conf` | Optional | Easy to recreate; may hold `rpcpassword`, so keep it private. |
| `data.key` | **Yes**, together with the data you keep | The key that opens the sealed files of the data directory (see "Sealed data" below). Without it the sealed data cannot be read and the chain has to be synced again. It does not open the wallet. |
| `blocks/`, `chainstate/`, `undo/` | No | The network has the blocks. Delete them and let the node download them again (or run `-reindex`). |
| `blocks/index.<engine>`, `chainstate/state_db.<engine>`, `*.engine`, `*.lock` | No | The old index or state that a build moved aside when it found data of another storage engine (for example `index.rusty-leveldb`), and the marker and lock files of the store (`docs/STORAGE_ENGINES.md`). The old folders may be deleted once the node runs. |
| `peers.json`, `mempool.json`, `anchors.dat`, `banlist.json`, `chainstate/reorg.journal` | No | Peer lists, pending transactions and a journal that the node recreates. Do not copy a `reorg.journal` to another machine. |
| `debug.log`, `.cookie`, `xepayd.pid` | No | Temporary files. |

## Where the data directory is

| System | Mainnet | Testnet | Regtest |
|---|---|---|---|
| Linux and other Unix | `~/.xepay` | `~/.xepay-testnet` | `~/.xepay-regtest` |
| macOS | `~/Library/Application Support/Xepay` | `.../Xepay-testnet` | `.../Xepay-regtest` |
| Windows | `%APPDATA%\Xepay` | `%APPDATA%\Xepay-testnet` | `%APPDATA%\Xepay-regtest` |
| Docker | the volume mounted at `/data` | | |

`xepay getinfo` prints the real path in the `datadir` field. `-datadir=<dir>` and the `XEPC_DATADIR` variable change it.

> **Upgrading from a build before 0.2.0:** the genesis blocks changed, so this is a new network. Keep `wallet.dat`
> (your keys and addresses stay valid), remove the old block data and sync again. See `docs/release-history/release-v0.2.0.md`.

## 1. Encrypt the wallet first

```
xepay encryptwallet "<a long passphrase>"
```

Use a long passphrase that you do not use anywhere else. Encryption protects a COPY of the file (a backup, a stolen disk). It does not protect a server that someone else controls while the wallet is unlocked.

Unlock only when you need it, and lock it again:

```
xepay walletpassphrase "<passphrase>" 60     # unlocked for 60 seconds
xepay walletlock                              # lock it now
```

## 2. Make a backup

While the node runs:

```
xepay backupwallet "/safe/place/wallet-backup.dat"
```

The destination must be a new file name. The command refuses to overwrite an existing file (use a name with the date, for example `wallet-2026-12-11.dat`). This protects you from emptying the wallet by naming the wallet itself as the destination.

Or stop the node (`xepay stop`) and copy `wallet.dat` from the data directory.

Rules for a good backup:

- Keep **at least two copies** in different places (for example an offline USB drive and an encrypted cloud folder).
- Back up again **after you create new addresses**. A backup only knows the addresses that existed when it was made.
- Do not keep the passphrase in the same place as the backup.
- Test the restore once, on a testnet or on another machine, before you need it.
- Treat an unencrypted backup like cash: anyone who finds it can spend your coins.

## 3. Restore a wallet

1. Stop the node: `xepay stop` (or `systemctl stop xepayd`, `docker compose stop`).
2. Move the current `wallet.dat` away (do not delete it yet).
3. Copy your backup to the data directory and name it `wallet.dat`. On Unix make it private: `chmod 600 wallet.dat`.
4. Start the node. If the wallet is encrypted, run `xepay walletpassphrase "<passphrase>" 60` when you need to spend.
5. Check `xepay getlistwallet` and `xepay getbalance`. The balance appears once the node has synced.

The same steps move a wallet to a new computer. Install the node there, copy `wallet.dat`, start the node and wait for it to sync.

## 4. Restore only the keys

If you only have a private key (for example from `dumpprivkey`):

```
xepay importprivkey "<secret>"
```

Do this on a machine you trust. The key is printed and passed as a command argument, so it can stay in your shell history; clear the history afterwards.

## Sealed data

The node writes what it keeps in the data directory as AES-256-GCM ciphertext, so that opening a file shows only noise: the block files, the values of the block index, the state database and the address index, the undo files, the reorg journal, the state snapshot, `mempool.json`, `banlist.json` and `anchors.dat`. The key is `data.key`, 32 random bytes made at the first start (mode 0600).

- **It is not a passphrase.** The node has to start without anyone typing one, so the key sits next to the data. It hides the data from a casual look and from tools that scan files. Someone who copies the whole folder, `data.key` included, can read it. The wallet is different: `wallet.dat` is sealed with the passphrase of its owner (`docs/WALLET.md`).
- **Keys of the databases stay readable** (block hashes, heights, addresses): the databases order and scan them. Their values are sealed.
- **Not sealed:** `xepay.conf` (you edit it), `debug.log`, `.cookie` (clients read it), `xepayd.pid` and the snapshot files that `createsnapshot` makes to share (they are meant to be read by other nodes).
- **An existing data directory** keeps its chain data as it is, because one store cannot hold sealed and plain records. Its small files are sealed from the first start. To seal the chain data as well: stop the node, move `blocks/`, `chainstate/`, `state_db/` and `undo/` away (keep `wallet.dat` and `data.key`), start the node and let it sync again. The node then seals the new chain data by itself.
- **The start prints one line only when it creates `data.key`** (the first start). It does not repeat that the folder is sealed or that old chain data is still readable; the folder state is the one described above.
- **Do not delete `data.key`** while the folder holds sealed data. Start again with an empty `blocks/`, `chainstate/`, `state_db/` and `undo/` and sync if it is lost.
- **No way back to an older build:** a build before this one cannot read the sealed undo files and small files. Going back means moving the chain data away and syncing again, with the old build.

How a sealed value is made (`node/src/seal.rs`):

```text
K             = 32 random bytes in data.key (line 1 in hex, line 2: chain=1 or chain=0)
small file    = "XEPAYSL" 0x01 || nonce(12) || AES-256-GCM( K, nonce, plain, aad = "file:" || file name )
chain value   =                  nonce(12) || AES-256-GCM( K, nonce, plain, aad )      # 28 bytes longer than the plain value
aad (chain)   = "xepay-block-record"                 for a record of a block file
              = "kv|" || folder name || "|" || key    for a value in a database
nonce         = 12 fresh random bytes for every write
```

The associated data (`aad`) ties a value to its place: a sealed value copied into another file, or into
another key of a database, fails the tag check and is refused instead of being read as something else.
A flipped byte anywhere fails the same check. The node treats such a record like any damaged data (see
the table below). The `chain=0` line marks a data directory whose chain data was written before the
sealing existed: that data is read as it is and nothing in it is sealed.

## 5. The node does not start or the chain looks wrong

| Problem | What to do |
|---|---|
| The node stopped badly (power loss, crash, even in the middle of a chain reorganization) | Just start it again. It checks its state at start, finishes or undoes an interrupted reorganization from its journal and recovers. |
| "state tip/root mismatch" or another state root error | Start once with `xepayd -reindex`. It rebuilds the state from the stored blocks. |
| The blocks are damaged | Stop the node, move `blocks/`, `chainstate/` and `undo/` away (keep `wallet.dat`), start the node and let it sync again. |
| "sealed data does not open: wrong or missing data.key" | The key does not belong to this data. Put the right `data.key` back. If it is lost, stop the node, move `blocks/`, `chainstate/`, `state_db/` and `undo/` away (keep `wallet.dat`), remove `data.key` and sync again. |
| "consensus failure: the genesis block on disk ... does not match the expected genesis hash" | The data directory belongs to another network or an old version (version 0.2.0 has new genesis blocks, so the block data of an earlier build cannot be used; `-reindex` does not help). Use the right network flag, or move `blocks/`, `chainstate/`, `undo/`, `peers.json` and `mempool.json` away and keep `wallet.dat`. The `rm -rf` command printed in the message removes the WHOLE data directory including `wallet.dat`: back the wallet up first. |
| `wallet.dat` is lost and there is no backup | The coins cannot be recovered. This is why the backup comes first. |
| The wallet will not unlock | Check the passphrase (keyboard layout, spaces). It cannot be reset: the passphrase is the only key. |

## 6. If a passphrase or a wallet file may have leaked

Builds before 0.1.1 wrote the passphrase of an encrypted wallet into `wallet.dat` in plaintext (see `SECURITY_AUDIT.md`). If you encrypted a wallet with such a build, or you are not sure:

1. Update to 0.1.1 or later.
2. Create a **new** wallet: use a new data directory, or move the old `wallet.dat` away and start the node, then create new addresses.
3. Encrypt the new wallet with a **new** passphrase.
4. Send all coins from the old addresses to the new ones. Each transaction pays the normal fee.
5. Treat the old `wallet.dat` and every backup of it as exposed. Do not reuse its passphrase anywhere.

Changing only the passphrase of the old wallet is not enough, because the private keys are in the same file.

The same steps apply if a computer that held an unlocked wallet was compromised, or a backup was lost or stolen.

## 7. Docker and systemd

- **Docker:** `docker compose exec xepayd xepay backupwallet /data/wallet-backup.dat`, then copy it out with `docker compose cp xepayd:/data/wallet-backup.dat .`. Do not run `docker compose down -v` before you have a backup; `-v` removes the data volume.
- **systemd:** the data directory is `/var/lib/xepay`. Run the CLI as the node user: `sudo -u xepay xepay -datadir=/var/lib/xepay backupwallet /var/lib/xepay/wallet-backup.dat`, then copy the file away and remove it from the server.
