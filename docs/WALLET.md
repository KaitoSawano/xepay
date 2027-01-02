# XEPAY CHAIN Wallet Guide

The wallet file is `wallet.dat` in the data directory of the network. It holds
Ed25519 keys. The wallet stores one 32-byte master seed per address; key number `i` is derived from it (key number = transaction nonce). There is no HD wallet: the
key chain of one seed is the only derivation scheme.

## Addresses

- Legacy (Base58Check): `./xepay getcreatewallet` (mainnet addresses start with `X`).
- Bech32: `./xepay getcreatewalletbech32` (prefix `xepay`, testnet `xtes`, regtest `xreg`).
- List: `./xepay getlistwallet`, details: `./xepay getaddressinfo "<address>"`.

## Keys and backup

- Dump a key: `./xepay dumpprivkey "<address>"`; import: `./xepay importprivkey "<secret>" [bech32|legacy|both]` (one address by default, bech32; the two formats of one key are separate accounts, so a second one is made only when asked for).
- Dump everything: `./xepay dumpwallet`.
- Backup: `./xepay backupwallet "<destination>"`. The destination must be a new file; the command refuses to overwrite an existing file (so it can never empty `wallet.dat` by naming it as the destination). The copy is private (mode 0600 on Unix). See `docs/BACKUP_AND_RECOVERY.md`.

## Sending

- `./xepay sendtoaddress 5 "<to_address>"` selects the source address and the fee. To choose them yourself:
  `./xepay sendtoaddress 5 "<to_address>" "<from_address>" <fee_in_ALD>` (the fee is only read together with the source address).
  The fee is 0.01 XEPC by default and is raised automatically while the mempool is congested
  (`./xepay estimatefee`).
- Every transaction carries its own 32-byte public key (the key changes after each
  transaction), so a typical transfer is about 300 bytes.

## Encryption

- Encrypt: `./xepay encryptwallet "<password>"` (AES-256-GCM, key from PBKDF2-HMAC-SHA256 with 600,000 iterations and a random 16-byte salt; the password must not be empty).
- Unlock: `./xepay walletpassphrase "<password>" [seconds]`. With `seconds` (1 to 86400) the wallet locks itself again after that time. Without it the wallet stays unlocked until `walletlock` or a restart, so use a timeout.
- Lock: `./xepay walletlock` forgets the password held in memory.
- An encrypted `wallet.dat` is a single sealed file (marker, random 16-byte salt, random 12-byte nonce and the AES-256-GCM ciphertext of the whole wallet). Nothing in it can be read without the password: not the keys, the addresses or the labels. A new salt and nonce are written on every save.
- While the wallet is locked, the commands that read it (`getlistwallet`, `getaddressinfo`, `getbalance`, sending, ...) answer "the wallet is locked. Run walletpassphrase first." Unlock it first. `backupwallet` still works while it is locked: it copies the sealed file.
- A wallet file of an earlier release (readable JSON with encrypted keys) still opens; it is sealed the first time you unlock the wallet. A wallet that was never encrypted stays readable JSON: run `encryptwallet`.
- The password is kept in the node's memory only while the wallet is unlocked. It is never written to `wallet.dat`.
- Passing the password on the command line can leave it in your shell history and in the process list. Clear the history, or call the RPC from a script that reads the password from a protected place.
- Anyone who has root on the machine can read an unlocked wallet from memory; encryption protects a copy or a backup of the file, not a compromised server.

### How it works (formulas)

```text
master        = 32 random bytes per address                              # never leaves the wallet unencrypted
pk_i          = public key of  Ed25519(seed_i),   seed_i = SHA3-256("XEPAY_KDF_V1" || master || [0x01] || be8(i))
address       = Base58Check / Bech32 of  first 20 bytes of SHA3-256( pk_0 || "addr" )
next tx       : key number = nonce of the account   ->   sign with seed_nonce, announce the hash of pk_{nonce+1}

key           = PBKDF2-HMAC-SHA256( password, salt, 600,000 iterations, 32 bytes )      # salt >= 16 bytes
sealed file   = "XEPAYWL" 0x01  ||  salt(16)  ||  nonce(12)  ||  AES-256-GCM( key, nonce, wallet JSON )
                                                       # the ciphertext ends with the 16-byte GCM tag
open          : derive key from the password and the stored salt, decrypt, check the tag;
                a wrong password or a changed byte fails the tag check and nothing is returned
every save    : a fresh random salt and nonce, so two saves of the same wallet never look alike
```

Cost: one key derivation is 600,000 HMAC-SHA256 rounds (a fraction of a second), paid on every unlock
and every save of an encrypted wallet. A wrong guess of a password costs an attacker the same, which is
what makes guessing slow. The strength of the password is the limit: the encryption cannot be stronger
than the password.

**Important:** back up `wallet.dat`. If you lose it, your funds are lost forever.
