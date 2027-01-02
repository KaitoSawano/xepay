# Xephash v1

Memory-hard proof of work of XEPAY CHAIN. It keeps SHA3-256 as the only hash and
adds an epoch cache and a dataset (cache -> dataset -> 64 random page reads).

## Function

Notation: `H` = SHA3-256, `||` = concatenation, `^` = xor, all words are 32-bit little-endian
(`u32`), the nonce is a little-endian `u64`, and arithmetic on words wraps modulo `2^32`.

```text
fnv(a, b)    = ((a * 0x01000193) mod 2^32) ^ b
reduce(x, n) = floor(x * n / 2^32)                 # maps a u32 into 0 .. n-1
seed(e)      = H^e(0^32)                           # H applied e times to 32 zero bytes,  e <= 1,000,000
epoch(h)     = floor(h / epoch_length)             # h = block height
```

**Cache** (`n` items of 32 bytes; `n = cache_bytes / 32`):

```text
c[0] = H(seed(e))
c[i] = H(c[i-1])                                    for i = 1 .. n-1
repeat 3 times:                                     # CACHE_ROUNDS
    for i = 0 .. n-1:
        j    = reduce(first_word(c[i]), n)
        c[i] = H( c[(i - 1) mod n]  ^  c[j] )       # c[-1] is c[n-1]
```

**Dataset item** `D(i)` (computed from the cache; a miner stores all of them):

```text
w = words(c[i mod n])                               # 8 words
w[0] = w[0] ^ i
w = words(H(bytes(w)))
for j = 0 .. 127:                                   # DATASET_PARENTS
    p = reduce( fnv(i ^ j, w[j mod 8]), n )
    for k = 0 .. 7:  w[k] = fnv(w[k], words(c[p])[k])
D(i) = H(bytes(w))
```

**Hash** of a header (`hh` = `Block::seal_hash()`, the header hash without the nonce) and a nonce.
The dataset has `N` items of 32 bytes, read in pages of 4 items, so there are `N / 4` pages:

```text
seed = H("XEPHASH1" || hh || nonce_le8)
s0   = first_word(seed)
mix  = seed repeated 4 times                        # 32 words = 128 bytes
for a = 0 .. 63:                                    # ACCESSES
    page = reduce( fnv(a ^ s0, mix[a mod 32]), N / 4 )
    for t = 0 .. 3:
        item = D(4 * page + t)                      # 8 words
        for k = 0 .. 7:  mix[8*t + k] = fnv(mix[8*t + k], item[k])
for j = 0 .. 7:                                     # compress 32 words into 8
    cmix[j] = fnv(fnv(fnv(mix[4j], mix[4j+1]), mix[4j+2]), mix[4j+3])
mix_digest = bytes(cmix)
result     = H("XEPHASH1" || seed || mix_digest)
```

The block is valid when `result <= target` with both read as 256-bit big-endian numbers
(`target` comes from `nbits`, see `CONSENSUS.md`). The expected number of hashes per block is
`2^256 / (target + 1)`, the same quantity as the work of the block.

Verification uses only the cache (light mode, about 1-3 ms). Miners build the
full dataset once per epoch. Parameters per network (`Params`):

| Network | Cache | Dataset | Epoch length |
|---|---|---|---|
| Main | 4 MiB (131,072 items) | 128 MiB (4,194,304 items) | 30,000 blocks |
| Test | 512 KiB (16,384 items) | 8 MiB (262,144 items) | 30,000 blocks |
| Regtest | 8 KiB (256 items) | 128 KiB (4,096 items) | 100 blocks |

## Integration

* **Header:** `Block::seal_hash()` = hash of the header without the nonce
  (from the activation height the header hash does not depend on the
  transactions). `Block::hash` stays the block id (hash of the full header).
* **Mining:** `pow::mine*` switches to `pow::mine_xephash` from
  `rules::xephash_activation_height()`; the dataset is built on first use.
* **Validation:** `validation::rule_block_pow` (and the header-only and chain
  checks) call `pow::block_meets_pow`, which verifies Xephash from the activation.
* **Difficulty:** the first Xephash block uses `rules::xephash_start_nbits()` (the genesis
  `nbits` of the network), later blocks retarget every 2,400 blocks. `adjust_difficulty` recomputes `nbits`
  from the chain, so it is also correct after a restart or a reorg.
* **Activation:** `XEPHASH_ACTIVATION_MAIN` (60,000), `_TEST` and `_REGTEST` (100). Before the
  mainnet launch set it above the tip plus a safety margin and make every node upgrade before that
  height.

Parameters live in `crypto/src/xephash.rs` (`Params::MAIN`, `TEST`, `REGTEST`).

## Difficulty (10 hour retarget)

From the Xephash activation the difficulty restarts at `rules::xephash_start_nbits()`
and is retargeted every 2,400 blocks (10 hours at 15 s blocks), counted from the
activation block. The measured time of a window uses the median-time-past of its
first and last block. The change per window is clamped to 0.25x .. 4x and the
target never exceeds the proof-of-work limit. `Blockchain::adjust_difficulty`
derives the value of the next block from the tip (every block carries the difficulty it was
mined with), so it costs the same for every block and survives restarts and reorgs.

## Checkpoints

`blockchain::checkpoint` holds one list per network (empty by default). A
checkpoint rejects any block or header with a different hash at that height and
forbids reorganizations below the highest checkpoint already in the chain.
Add entries with `xepay getcheckpoint [height]` (prints the Rust line to paste).

## Mining through Stratum

`docs/STRATUM.md` describes a server that gives the work of a node to many miners. The job of a
miner is exactly the Xephash input above: the seal hash (`Block::seal_hash()`), the height (it picks
the epoch) and a target. The 64-bit nonce is split between connections (top 16 bits: connection,
low 48 bits: the miner), which does not change the function.

## Tools for the community

```text
cargo run -p xepay-crypto --release --bin xephash -- vectors
cargo run -p xepay-crypto --release --bin xephash -- bench main 10
cargo run -p xepay-crypto --release --bin xephash -- hash main 60000 <header_hex> <nonce>
```

`vectors` prints the reference values that every independent implementation must
reproduce, `bench` measures cache/dataset build time and the light/full hash rate.
