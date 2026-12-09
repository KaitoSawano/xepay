# XEPAY CHAIN Wallet Guide

The wallet file is `wallet.dat` in the data directory of the network. It holds
Ed25519 keys. The wallet stores one 32-byte master seed per address; key number `i` is derived from it (key number = transaction nonce). There is no HD wallet: the
key chain of one seed is the only derivation scheme.

## Addresses

- Legacy (Base58Check): `./xepay getcreatewallet` (mainnet addresses start with `X`).
- Bech32: `./xepay getcreatewalletbech32` (prefix `xepay`, testnet `xtes`, regtest `xreg`).
- List: `./xepay getlistwallet`, details: `./xepay getaddressinfo "<address>"`.

## Keys and backup

- Dump a key: `./xepay dumpprivkey "<address>"`; import: `./xepay importprivkey "<secret>"`.
- Dump everything: `./xepay dumpwallet`.
- Backup: `./xepay backupwallet "<destination>"`.

## Sending

- `./xepay sendtoaddress 5 "<to_address>"` selects the source address and the fee.
  The fee is 0.01 XEPC by default and is raised automatically while the mempool is congested
  (`./xepay estimatefee`).
- Every transaction carries its own 32-byte public key (the key changes after each
  transaction), so a typical transfer is about 300 bytes.

## Encryption

- Encrypt: `./xepay encryptwallet "<password>"` (AES-256-GCM, key from PBKDF2-HMAC-SHA256 with 600,000 iterations and a random 16-byte salt; the password must not be empty).
- Unlock: `./xepay walletpassphrase "<password>" [seconds]`. With `seconds` (1 to 86400) the wallet locks itself again after that time. Without it the wallet stays unlocked until `walletlock` or a restart, so use a timeout.
- Lock: `./xepay walletlock` forgets the password held in memory.
- The password is kept in the node's memory only while the wallet is unlocked. It is never written to `wallet.dat`.
- Passing the password on the command line can leave it in your shell history and in the process list. Clear the history, or call the RPC from a script that reads the password from a protected place.
- Anyone who has root on the machine can read an unlocked wallet from memory; encryption protects a copy or a backup of the file, not a compromised server.

**Important:** back up `wallet.dat`. If you lose it, your funds are lost forever.
