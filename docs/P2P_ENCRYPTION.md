# Encrypted P2P transport and NAT-PMP

Code: `crypto/src/transport.rs`, `p2p/src/session/upgrade.rs`, `p2p/src/network.rs`, `p2p/src/discovery/natpmp.rs`.
No block, transaction or consensus rule changes. The genesis hash is not affected.

## Transport upgrade

Old nodes keep working: the upgrade is in-band and optional.

1. The `version` message `services` field carries the bit `NODE_ENCRYPTED` (`1 << 1`).
2. The node that dialled (initiator) sees the bit in the peer's version and sends the plain message
   `encinit` with an ephemeral X25519 public key (32 bytes).
3. The responder answers with the plain `encack` (its ephemeral public key) and sends encrypted from
   then on. The initiator then sends the plain `encgo` (empty) and also sends encrypted from then on.
4. Keys: X25519 shared secret, then HKDF-SHA256 (salt `xepay-transport-v1`, info = initiator public
   key || responder public key) gives one AES-256-GCM key per direction plus confirmation values.
5. Records: `u16 length (LE) || ciphertext + 16-byte tag`, at most 16 KiB of plaintext per record.
   The nonce is 4 zero bytes and a 64-bit counter per direction. The two length bytes are the AAD. The
   first record in each direction is a key confirmation.

An all-zero shared secret, a wrong confirmation, a bad tag or an oversized record closes the
connection (and counts as a protocol error against the peer).

Switch off with `XEPAY_V2TRANSPORT=off`. The counter `peers_encrypted` (`docs/OBSERVABILITY.md`) shows
how many connections were upgraded.

### Key schedule

```text
shared      = X25519(own_secret, peer_public)                  # 32 bytes, all-zero is refused
okm         = HKDF-SHA256( salt = "xepay-transport-v1", ikm = shared,
                           info = initiator_public || responder_public, length = 160 )
k_i2r       = okm[  0.. 32]     k_r2i     = okm[ 32.. 64]      # AES-256-GCM keys, one per direction
confirm_i2r = okm[ 64.. 96]     confirm_r2i = okm[ 96..128]    # first record of each direction
session_id  = okm[128..160]
record      = u16_le(len) || AES-256-GCM(key, nonce, aad = u16_le(len), plaintext)     # len = ciphertext + 16-byte tag; plaintext <= 16 KiB
nonce       = 0x00000000 || u64_le(counter)        # the counter starts at 0 in each direction and only grows
```

The initiator sends with `k_i2r` and expects `confirm_r2i` first; the responder the other way round.
A direction is closed before its counter could repeat a nonce (`MAX_RECORDS`).

### What it protects, and what not

* It hides the traffic from a passive observer and detects tampering inside a connection.
* It is **opportunistic and unauthenticated**: the keys are not tied to a node identity. A man in the middle who is active
  from the first byte can sit between two nodes, and can strip the `NODE_ENCRYPTED` bit
  (downgrade). Authenticating peers needs node identity keys, which is a separate design.
* Blocks and transactions are public data; what is hidden is who talks to whom about what, to a
  passive observer.

## NAT-PMP (opt-in)

Environment `XEPAY_NATPMP`: `off` (default), `auto` (Linux: default gateway from `/proc/net/route`) or
a gateway IPv4 address. The node asks the router for its external address and for a TCP mapping of the
P2P port (RFC 6886, UDP port 5351, one hour, renewed every half hour). Only answers from the gateway
address are read. A router without NAT-PMP does not answer; the node logs it once and goes on.

UPnP is not implemented: it needs SSDP, HTTP and SOAP, or a new crate.
