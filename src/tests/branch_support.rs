// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Blocks for tests that feed a competing branch through the full block
//! validation (`SyncState::process_block`).
//!
//! `Blockchain::mine_pending` mines for the address of the previous block, which
//! on a new chain is the `mined_for` of the genesis block. That is not a payable
//! address, so a block that carries it is refused by `rule_mined_for_valid`, as
//! it must be. These helpers mine for a real address of the active network.

use xepay::block::Block;
use xepay::blockchain::Blockchain;
use xepay::consensus::rules;
use xepay::ed25519::{address, keypair::KeyPair};
use xepay::pow;

/// A valid address of the active network.
pub fn miner_address() -> String {
    let kp = KeyPair::generate().expect("keypair");
    address::address_from_public_key(&kp.public_key).expect("address")
}

/// Mine one block on top of the active tip for `miner` and connect it, the way
/// `mine_pending` and the `generate` RPC do, but with a payable `mined_for`.
/// With the `skip-pow` feature `pow::mine` does no work, so the block does NOT
/// meet its proof of work; use `mine_for_pow` for a block that goes through
/// `process_block`.
pub fn mine_for(chain: &mut Blockchain, miner: &str) -> Block {
    mine_block(chain, miner, false)
}

/// Same as `mine_for`, and the block really meets its proof of work, also with
/// the `skip-pow` feature: the nonce is searched here, with the same rule the
/// validation applies (`pow::block_meets_pow`). The validation is not changed.
/// This is the legacy header-hash rule, which is the rule below the Xephash
/// activation height (the heights these tests use).
pub fn mine_for_pow(chain: &mut Blockchain, miner: &str) -> Block {
    mine_block(chain, miner, true)
}

fn mine_block(chain: &mut Blockchain, miner: &str, real_pow: bool) -> Block {
    let prev = chain.chain.last().expect("a tip").clone();
    let next_index = prev.index + 1;
    let subsidy = Blockchain::calculate_reward(next_index);
    let pool = chain.mempool.clone();
    let (txs, fees, root) = chain
        .build_block_candidate(pool, miner, next_index, subsidy)
        .expect("block candidate");
    let mut block = Block::new_for(
        next_index,
        prev.hash.clone(),
        subsidy,
        fees,
        chain.nbits,
        txs,
        miner.to_string(),
        prev.chainwork,
    )
    .expect("block")
    .with_state_root(root);
    assert!(pow::mine(&mut block, chain.nbits), "mining failed");
    if real_pow && !pow::block_meets_pow(&block) {
        assert!(
            !rules::xephash_active(next_index),
            "this helper searches the header-hash rule only"
        );
        loop {
            block.hash = block.calculate_hash();
            if pow::block_meets_pow(&block) {
                break;
            }
            block.nonce = block.nonce.checked_add(1).expect("nonce space exhausted");
        }
    }
    chain
        .connect_block(&block)
        .expect("connect the mined block");
    chain.chain.push(block.clone());
    chain.adjust_difficulty();
    chain.prune_mempool_after_block();
    block
}
