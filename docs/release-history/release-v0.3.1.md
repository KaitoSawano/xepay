# XEPAY CHAIN Release History - v0.3.1

A patch release from a strict audit of the consensus, money and reorganization code and of the P2P load limits. It fixes a reorganization that did not happen when the blocks of a heavier branch arrived out of order, and closes three ways for a peer to make a node do much work. The review of the money rules (reward and halving schedule, supply checks, overflow and underflow, nonce and key rotation, apply against validate) found no defect; the details are in `docs/SECURITY_AUDIT.md`, round 3.

**There is no consensus change.** The genesis blocks, the rule schedule, the pinned constants and the P2P protocol version are the same as in 0.3.0. Nodes of both versions stay on the same chain. Existing blocks and chain state are compatible. 

### What changed
- Blocks of a heavier branch that arrived tip first and parents later (as orphans) were stored without the check that the branch is now heavier, so the node stayed on the lighter chain until one more block of that branch arrived. `drain_orphans` now runs the same check and the reorganization.
- A branch that was heavier but invalid on the state it would extend was forgotten after the failure, so the same branch could make the node repeat the whole switch (journal, rollback, validation, restore, under the chain write lock). The tip of a refused branch is remembered for 10 minutes and answered as a duplicate.
- The block window (3,424 blocks around the tip) was applied to orphans only. A block whose parent is an old block of the active chain was verified, which builds the Xephash cache of an old epoch, and stored. It now gets the same treatment as an orphan outside the window: not verified, not stored, not punished.
- A `headers` message whose first header builds on an old block of the active chain (more than 3,424 blocks below the tip) was checked, and checking its work builds the Xephash cache of that old epoch. Such a message is now dropped without punishment, like a block outside the window.
- `getdata` could make the node copy and encode up to 100,000 blocks per second for one peer that reads fast. A connection now gets at most 4,000 blocks per second.

### Upgrade notes
- Replace the binaries and restart. No reindex and no new data directory are needed.
- The Rust changes of this release were not compiled by the author. Run `cargo fmt --all`, `cargo clippy --all-targets -- -D warnings` and `cargo test --features skip-pow --release` before you tag it.
- The P2P user agent string is now `/xepay:0.3.1/`; peers do not depend on it.
- `getinfo` reports `"version": "0.3.1"`.
- Packaging manifests contain placeholders for the SHA-256 values. After the `v0.3.1` release archives exist, run `packaging/src/update-checksums.sh 0.3.1`.
