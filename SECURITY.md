# Security Policy

XEPAY CHAIN handles money, so security reports are taken seriously. Thank you for helping to keep the network and its users safe.

## Supported versions

| Version | Supported |
|---|---|
| 0.3.x (current) | Yes |
| 0.2.x and older | No, please upgrade |

Only the latest release and the `main` branch receive security fixes.

## Reporting a vulnerability

**Do not open a public issue, pull request or discussion for a vulnerability.** Report it privately:

1. Use GitHub private vulnerability reporting: open the **Security** tab of the repository and choose **Report a vulnerability**.
2. Or write an email to **aldianokto@proton.me** with the subject `XEPAY CHAIN security report`.

Please include:

- what the problem is and which component it affects (consensus, P2P, RPC, wallet, storage, build tools),
- the version or commit,
- steps to reproduce it, or a proof of concept,
- the impact you expect (for example coin creation, double spend, node crash, key theft),
- whether you want to be credited.

Never include real private keys or a real `wallet.dat` in a report.

## What to expect

The maintainers aim to acknowledge a report within 7 days, to confirm or reject it after that, and to publish a fix and an advisory once a fix is available. Dates depend on how serious the problem is and on the available time. Please give us reasonable time to fix a problem before you disclose it.

## Scope

In scope: the node (`xepayd`), the command line tool (`xepay`), the miner and genesis tool, the `xepay-crypto` and `xepay-core` crates, the P2P protocol, the RPC server, the wallet, consensus rules and the build and release workflows.

Typical high-impact problems: creating coins from nothing, spending coins you do not own, forking or stalling the network with a crafted block or transaction, crashing a node remotely, reading or stealing wallet keys, and breaking the signature or hash rules.

Out of scope: attacks that need physical access or root on the machine of the victim, social engineering, denial of service by sending a huge amount of traffic, and problems in third-party software that are not caused by how XEPAY CHAIN uses it.

## Hardening tips for node operators

- Keep the RPC port closed to the internet. It listens on `127.0.0.1` by default; keep it that way and use a strong `rpcpassword` if you set one.
- Encrypt the wallet (`encryptwallet`), unlock it only when needed with a timeout (`walletpassphrase "<password>" 60`) and lock it again with `walletlock`.
- Back up `wallet.dat` to another place and test the backup. If an older version wrote your passphrase into `wallet.dat` (see `docs/SECURITY_AUDIT.md`), change your funds to a new encrypted wallet and treat the old file and every copy of it as exposed.
- Verify the checksum of every downloaded binary and update before every announced activation height.

More technical details (threat model, defenses, audit notes) are in `docs/SECURITY.md` and `docs/SECURITY_AUDIT.md`.
