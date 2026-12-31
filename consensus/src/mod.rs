// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Consensus module for XEPAY.

pub mod asert;
pub mod genesis;
pub mod pow;
pub mod rules;
pub mod sigscheme;
pub mod spec;

use crate::blockchain;
use crate::consensus::spec::Network;
use xepay_crypto::sha3_256_hex;

/// Fingerprint of the FATAL (genesis) parameters of `network`, and of nothing
/// else. Two builds with the same fingerprint agree on the genesis block, on
/// the signature scheme and on the encoding of everything that is hashed or
/// signed; two builds with different fingerprints are different networks (the
/// genesis hash differs, so their nodes isolate each other).
///
/// It contains: network name, hash algorithm, signature algorithm and the
/// public key, secret key and signature sizes, the encoding of the transaction
/// public key (through the probe digests of the txid and of the signing hash),
/// supply economics, block time, difficulty adjust interval, proof-of-work
/// limit, Bech32 prefix, genesis message, secret, timestamp, output script,
/// nbits and the pinned nonce, the merkle root, transaction root, receipt root
/// and state root, the genesis commitment and the pinned genesis hash.
///
/// It deliberately does NOT contain any rule parameter (block size, maturity,
/// note and message length, block version, reward era length and era count,
/// confirmation window, soft fork deployments, activation heights): those
/// change through activation heights and are covered by `rules_fingerprint_for`.
pub fn consensus_fingerprint_for(network: Network) -> String {
    let params = genesis::GenesisParams::for_network(network);
    let roots = params.roots();
    let (txid_probe, signing_probe) = crate::transaction::format_probe(network);
    let parts: Vec<String> = vec![
        "xepay-consensus-fingerprint".to_string(),
        network.name().to_string(),
        spec::HASH_ALGO.to_string(),
        spec::SIGNATURE_ALGO.to_string(),
        crate::ed25519::PUBLIC_KEY_SIZE.to_string(),
        crate::ed25519::SECRET_KEY_SIZE.to_string(),
        crate::ed25519::SIGNATURE_SIZE.to_string(),
        crate::transaction::TX_PUBKEY_FORMAT.to_string(),
        txid_probe,
        signing_probe,
        spec::DECIMALS.to_string(),
        spec::ALD_PER_XEPC.to_string(),
        spec::MAX_SUPPLY_XEPC.to_string(),
        spec::MAX_SUPPLY.to_string(),
        spec::INITIAL_REWARD.to_string(),
        spec::REWARD_REDUCTION_NUMERATOR.to_string(),
        spec::REWARD_REDUCTION_DENOMINATOR.to_string(),
        spec::UNCLE_REWARD_DIVISOR.to_string(),
        pow::pow_limit_for(network).to_string(),
        blockchain::bech32_hrp_for(network).to_string(),
        genesis::GENESIS_MESSAGE.to_string(),
        genesis::GENESIS_SECRET.to_string(),
        network.genesis_timestamp().to_string(),
        genesis::GENESIS_OUTPUT_SCRIPT.to_string(),
        network.genesis_nbits().to_string(),
        network.expected_genesis_nonce().to_string(),
        roots.merkle_root,
        roots.transaction_root,
        roots.receipt_root,
        roots.state_root,
        genesis::genesis_commitment_for(network),
        genesis::expected_genesis_hash_for(network).to_string(),
    ];
    sha3_256_hex(parts.join("|").as_bytes())
}

pub fn consensus_fingerprint() -> String {
    consensus_fingerprint_for(spec::current_network())
}

/// Fingerprint of the RULE parameters of `network` under an explicit schedule:
/// the base rule set and every era, the soft fork deployments, the activation
/// heights, the zero hash, the message prefix and the retarget constants.
/// Informational: it never enters the genesis block and never changes the
/// consensus fingerprint. A node that runs other rules than the majority has
/// another rules fingerprint but the same genesis.
pub fn rules_fingerprint_in(network: Network, schedule: &[rules::RuleEra]) -> String {
    let softfork_fingerprint: String = blockchain::SOFT_FORK_DEPLOYMENTS
        .iter()
        .map(|(name, d)| {
            format!(
                "{}:{}:{}:{}:{}:{}:{}",
                name,
                d.bit,
                d.start_time,
                d.timeout,
                d.min_activation_height,
                d.period,
                d.threshold
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    let (state_root_activation, xephash_activation) = match network {
        Network::Main => (
            rules::STATE_ROOT_ACTIVATION_MAIN,
            rules::XEPHASH_ACTIVATION_MAIN,
        ),
        Network::Test => (
            rules::STATE_ROOT_ACTIVATION_TEST,
            rules::XEPHASH_ACTIVATION_TEST,
        ),
        Network::Regtest => (
            rules::STATE_ROOT_ACTIVATION_REGTEST,
            rules::XEPHASH_ACTIVATION_REGTEST,
        ),
    };
    let parts: Vec<String> = vec![
        "xepay-rules-fingerprint".to_string(),
        rules::schedule_fingerprint_in(schedule),
        rules::ZERO_HASH.to_string(),
        rules::MESSAGE_PREFIX.to_string(),
        softfork_fingerprint,
        state_root_activation.to_string(),
        xephash_activation.to_string(),
        rules::UNDO_RETENTION.to_string(),
    ];
    sha3_256_hex(parts.join("|").as_bytes())
}

/// Rules fingerprint of `network` with its shipped schedule.
pub fn rules_fingerprint_for(network: Network) -> String {
    rules_fingerprint_in(network, rules::rule_schedule_for(network))
}

/// Rules fingerprint of the running network.
pub fn rules_fingerprint() -> String {
    rules_fingerprint_for(spec::current_network())
}

/// Fingerprint of the rules that are IN FORCE at `height` on `network`: the base
/// rule set plus the eras of the shipped schedule that have activated by then
/// (`activation_height <= height`), and the fixed activation heights. An era that
/// has not activated yet is left out, so a node that already ships a future era
/// and a node that does not agree until that height is reached.
///
/// The P2P handshake announces a short form of it (see `p2p/src/session/handshake.rs`).
/// It contains no storage or policy setting (nothing like `UNDO_RETENTION`): two
/// builds that differ only in such a setting must still talk to each other.
pub fn rules_in_force_fingerprint_for(network: Network, height: u64) -> String {
    let schedule = rules::rule_schedule_for(network);
    let active = schedule
        .iter()
        .take_while(|era| era.activation_height <= height)
        .count();
    let (state_root_activation, xephash_activation) = match network {
        Network::Main => (
            rules::STATE_ROOT_ACTIVATION_MAIN,
            rules::XEPHASH_ACTIVATION_MAIN,
        ),
        Network::Test => (
            rules::STATE_ROOT_ACTIVATION_TEST,
            rules::XEPHASH_ACTIVATION_TEST,
        ),
        Network::Regtest => (
            rules::STATE_ROOT_ACTIVATION_REGTEST,
            rules::XEPHASH_ACTIVATION_REGTEST,
        ),
    };
    let parts: Vec<String> = vec![
        "xepay-rules-in-force".to_string(),
        rules::schedule_fingerprint_in(&schedule[..active]),
        state_root_activation.to_string(),
        xephash_activation.to_string(),
    ];
    sha3_256_hex(parts.join("|").as_bytes())
}

/// Rules in force at `height` on the running network.
pub fn rules_in_force_fingerprint(height: u64) -> String {
    rules_in_force_fingerprint_for(spec::current_network(), height)
}

/// Informational fingerprint of ALL parameters of this build: the fatal
/// parameters (`consensus_fingerprint_for`) followed by the rule parameters
/// (`rules_fingerprint_for`). It is NOT used by consensus and does not
/// influence the genesis block.
pub fn parameter_fingerprint_for(network: Network) -> String {
    let payload = format!(
        "{}|{}",
        consensus_fingerprint_for(network),
        rules_fingerprint_for(network)
    );
    sha3_256_hex(payload.as_bytes())
}

pub fn parameter_fingerprint() -> String {
    parameter_fingerprint_for(spec::current_network())
}

/// The `coinbase_txid` of the genesis block: the commitment over the genesis
/// parameters ONLY. Rule parameters are deliberately not part of it (they used
/// to be, through the consensus fingerprint, which tied the genesis hash to
/// every rule value).
pub fn genesis_coinbase_txid_for(network: Network) -> String {
    genesis::genesis_commitment_for(network)
}

pub fn genesis_coinbase_txid() -> String {
    genesis_coinbase_txid_for(spec::current_network())
}

pub use genesis::genesis_message;
pub use genesis::genesis_output_script;
pub use genesis::genesis_secret;
pub use genesis::genesis_timestamp;
pub use pow::genesis_nbits;
pub use pow::pow_limit;
pub use rules::max_tx_per_block;
pub use spec::coin_name;
pub use spec::decimals;
pub use spec::difficulty_adjust_interval;
pub use spec::hash_algo;
pub use spec::initial_reward;
pub use spec::max_supply;
pub use spec::max_supply_xepc;
pub use spec::miner_confirmation_window;
pub use spec::pow_target_spacing_secs;
pub use spec::pow_target_timespan_secs;
pub use spec::protocol_version;
pub use spec::reward_reduction_denominator;
pub use spec::reward_reduction_numerator;
pub use spec::signature_algo;
pub use spec::subsidy_halving_interval;
pub use spec::symbol;
pub use spec::uncle_reward_divisor;
pub use spec::version;

// Re-export the new unit-related constants.
pub use spec::ald_per_xepc;
pub use spec::ALD_PER_XEPC;
pub use spec::UNIT_NAME;
pub use spec::UNIT_SYMBOL;
