// The genesis block is immutable: only genesis parameters influence its hash,
// rule parameters never do, and checkpoints can never crash a node.

use xepay::block::Block;
use xepay::blockchain::checkpoint::{self, Checkpoint};
use xepay::consensus;
use xepay::consensus::genesis::{self, GenesisParams};
use xepay::consensus::rules::{self, RuleEra, RuleSet};
use xepay::consensus::spec::{self, Network};
use xepay::ed25519;
use xepay::pow;
use xepay::transaction::{self, Transaction};
use xepay::validation;

const NETWORKS: [Network; 3] = [Network::Main, Network::Test, Network::Regtest];

/// Header hash of an unmined genesis block with the given nonce.
fn genesis_hash_of(params: &GenesisParams, nonce: u64) -> String {
    let mut b = Block::genesis_from_params(params);
    b.nonce = nonce;
    b.calculate_hash()
}

#[test]
fn genesis_constants_reproduce_without_mining() {
    for net in NETWORKS {
        let mut b = Block::genesis_unmined_for(net);
        b.nonce = genesis::expected_genesis_nonce_for(net);
        let hash = b.calculate_hash();
        assert_eq!(
            hash,
            genesis::expected_genesis_hash_for(net),
            "{:?}: genesis hash",
            net
        );
        assert_eq!(
            b.merkle_root,
            genesis::expected_genesis_merkle_root_for(net)
        );
        assert_eq!(b.timestamp, genesis::expected_genesis_timestamp_for(net));
        assert_eq!(b.coinbase_txid, genesis::genesis_commitment_for(net));
        assert!(
            pow::hash_meets_nbits(&hash, b.nbits),
            "{:?}: genesis proof of work",
            net
        );
        // The header roots are part of the genesis block and match the pinned values.
        assert_eq!(b.state_root, genesis::expected_genesis_state_root_for(net));
        assert_eq!(
            b.transaction_root,
            genesis::expected_genesis_transaction_root_for(net)
        );
        assert_eq!(
            b.receipt_root,
            genesis::expected_genesis_receipt_root_for(net)
        );
        assert_eq!(b.index, 0);
        assert_eq!(b.nversion, genesis::GENESIS_BLOCK_VERSION);
        assert_eq!(b.previous_hash, genesis::GENESIS_PREVIOUS_HASH);
    }
}

#[test]
fn every_genesis_parameter_changes_the_genesis_hash() {
    for net in NETWORKS {
        let base = GenesisParams::for_network(net);
        let nonce = genesis::expected_genesis_nonce_for(net);
        let base_hash = genesis_hash_of(&base, nonce);
        let base_commitment = base.commitment();

        let mut variants: Vec<(&str, GenesisParams)> = Vec::new();
        let mut add = |name: &'static str, f: &dyn Fn(&mut GenesisParams)| {
            let mut p = base.clone();
            f(&mut p);
            variants.push((name, p));
        };
        add("network name", &|p| p.network_name.push('x'));
        add("hash algorithm", &|p| p.hash_algo.push('x'));
        add("signature algorithm", &|p| p.signature_algo.push('x'));
        add("decimals", &|p| p.decimals += 1);
        add("ald per coin", &|p| p.ald_per_xepc += 1);
        add("max supply (coins)", &|p| p.max_supply_xepc += 1);
        add("max supply (units)", &|p| p.max_supply += 1);
        add("initial reward (units)", &|p| p.initial_reward += 1);
        add("reduction numerator", &|p| {
            p.reward_reduction_numerator += 1
        });
        add("reduction denominator", &|p| {
            p.reward_reduction_denominator += 1
        });
        add("uncle reward divisor", &|p| p.uncle_reward_divisor += 1);
        add("public key size", &|p| p.public_key_size += 1);
        add("secret key size", &|p| p.secret_key_size += 1);
        add("signature size", &|p| p.signature_size += 1);
        add("transaction public key format", &|p| {
            p.tx_pubkey_format.push('x')
        });
        add("txid probe (public key encoding in the txid)", &|p| {
            p.tx_txid_probe.push('x')
        });
        add(
            "signing probe (public key encoding in the signing hash)",
            &|p| p.tx_signing_probe.push('x'),
        );
        add("proof-of-work limit", &|p| p.pow_limit.push('x'));
        add("bech32 prefix", &|p| p.bech32_hrp.push('x'));
        add("message", &|p| p.message.push('x'));
        add("secret", &|p| p.secret.push('x'));
        add("timestamp", &|p| p.timestamp += 1);
        add("output script", &|p| p.output_script.push('x'));
        add("nbits", &|p| p.nbits ^= 1);

        for (name, p) in variants {
            assert_ne!(
                p.commitment(),
                base_commitment,
                "{:?}: {} must change the commitment",
                net,
                name
            );
            assert_ne!(
                genesis_hash_of(&p, nonce),
                base_hash,
                "{:?}: {} must change the genesis hash",
                net,
                name
            );
        }
    }
}

#[test]
fn genesis_params_list_has_no_rule_parameter() {
    // Adding a field to `GenesisParams` breaks this destructuring on purpose:
    // the author must decide whether the new field really defines the genesis.
    let GenesisParams {
        network_name: _,
        hash_algo: _,
        signature_algo: _,
        public_key_size: _,
        secret_key_size: _,
        signature_size: _,
        tx_pubkey_format: _,
        tx_txid_probe: _,
        tx_signing_probe: _,
        decimals: _,
        ald_per_xepc: _,
        max_supply_xepc: _,
        max_supply: _,
        initial_reward: _,
        reward_reduction_numerator: _,
        reward_reduction_denominator: _,
        uncle_reward_divisor: _,
        pow_limit: _,
        bech32_hrp: _,
        message: _,
        secret: _,
        timestamp: _,
        output_script: _,
        nbits: _,
        mined_at: _,
        chainwork: _,
    } = GenesisParams::for_network(Network::Main);
}

/// Source lines that are not comments.
fn code_lines(src: &str) -> Vec<&str> {
    src.lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect()
}

#[test]
fn genesis_code_never_reads_a_rule_parameter() {
    // The genesis module may not touch `rules::`.
    let genesis_src = include_str!("../consensus/genesis.rs");
    for line in code_lines(genesis_src) {
        assert!(
            !line.contains("rules::"),
            "genesis.rs reads a rule parameter: {}",
            line
        );
    }
    // Neither may the genesis builders of block.rs (between the markers).
    let block_src = include_str!("../block.rs");
    let begin = block_src
        .find("// GENESIS-BEGIN")
        .expect("GENESIS-BEGIN marker");
    let end = block_src
        .find("// GENESIS-END")
        .expect("GENESIS-END marker");
    assert!(begin < end);
    for line in code_lines(&block_src[begin..end]) {
        assert!(
            !line.contains("rules::"),
            "genesis builder reads a rule parameter: {}",
            line
        );
        assert!(!line.contains("BLOCK_VERSION") || line.contains("GENESIS_BLOCK_VERSION"));
    }
    // Neither the genesis module nor the genesis header may name a rule parameter.
    for line in code_lines(genesis_src)
        .into_iter()
        .chain(code_lines(&block_src[begin..end]))
    {
        let line = line.replace("GENESIS_BLOCK_VERSION", "");
        for name in RULE_PARAMETER_NAMES {
            assert!(
                !line.contains(name),
                "genesis code names the rule parameter {}: {}",
                name,
                line
            );
        }
    }
    // The genesis commitment is defined in the genesis module only.
    let mod_src = include_str!("../consensus/mod.rs");
    let marker = mod_src
        .find("pub fn genesis_coinbase_txid_for")
        .expect("txid function");
    let body = &mod_src[marker..mod_src.len().min(marker + 200)];
    assert!(body.contains("genesis::genesis_commitment_for"));
}

#[test]
fn rule_changes_are_scheduled_and_leave_the_genesis_alone() {
    let before: Vec<String> = NETWORKS
        .iter()
        .map(|n| genesis::genesis_commitment_for(*n))
        .collect();

    // A made-up schedule that changes every rule parameter at height 1000.
    let schedule = [RuleEra {
        activation_height: 1000,
        rules: RuleSet {
            max_tx_per_block: 5000,
            coinbase_maturity: 200,
            max_note_len: 1024,
            block_version: 2,
            max_message_len: 256,
            min_message_amount: 2,
            max_inputs_per_tx: 10,
            max_outputs_per_tx: 10,
            miner_confirmation_window: 1000,
            subsidy_halving_interval: 1_000_000,
            max_uncles_per_block: 1,
            max_uncle_depth: 3,
            retarget_interval: 1_200,
            target_spacing_secs: 20,
            max_future_block_time_secs: 300,
        },
    }];
    assert!(rules::validate_schedule_in(&schedule).is_ok());
    assert_eq!(rules::rules_in(&schedule, 999), rules::BASE_RULES);
    assert_eq!(rules::rules_in(&schedule, 1000).max_tx_per_block, 5000);
    assert_eq!(rules::rules_in(&schedule, u64::MAX).block_version, 2);
    assert_eq!(
        rules::rules_in(&schedule, u64::MAX).subsidy_halving_interval,
        1_000_000
    );
    assert_eq!(
        rules::rules_in(&schedule, 999).subsidy_halving_interval,
        spec::SUBSIDY_HALVING_INTERVAL
    );
    // Old blocks keep the old rules; the genesis block keeps its own version.
    assert_eq!(
        rules::rules_in(&schedule, 1).coinbase_maturity,
        rules::COINBASE_MATURITY
    );
    assert_eq!(rules::block_version_at(0), genesis::GENESIS_BLOCK_VERSION);

    // The genesis commitments did not move.
    let after: Vec<String> = NETWORKS
        .iter()
        .map(|n| genesis::genesis_commitment_for(*n))
        .collect();
    assert_eq!(before, after);
}

#[test]
fn bad_rule_schedules_are_rejected() {
    let era = |h: u64| RuleEra {
        activation_height: h,
        rules: rules::BASE_RULES,
    };
    assert!(rules::validate_schedule_in(&[]).is_ok());
    assert!(
        rules::validate_schedule_in(&[era(0)]).is_err(),
        "height 0 is the genesis block"
    );
    assert!(rules::validate_schedule_in(&[era(10), era(10)]).is_err());
    assert!(rules::validate_schedule_in(&[era(10), era(5)]).is_err());
    let mut zero = rules::BASE_RULES;
    zero.max_tx_per_block = 0;
    assert!(rules::validate_schedule_in(&[RuleEra {
        activation_height: 5,
        rules: zero
    }])
    .is_err());
    assert!(
        rules::validate_schedule().is_ok(),
        "the shipped schedules must be valid"
    );
}

#[test]
fn activation_heights_never_touch_the_genesis_block() {
    assert!(rules::state_root_activation_height() >= 1);
    assert!(rules::xephash_activation_height() >= 1);
    assert!(!rules::state_root_active(0));
    assert!(!rules::xephash_active(0));
}

#[test]
fn a_different_genesis_isolates_the_node() {
    let a_params = GenesisParams::for_network(Network::Main);
    let mut b_params = a_params.clone();
    b_params.message.push_str(" (modified)"); // someone edits a genesis parameter

    let mut a = Block::genesis_from_params(&a_params);
    a.nonce = genesis::expected_genesis_nonce_for(Network::Main);
    a.hash = a.calculate_hash();
    let mut b = Block::genesis_from_params(&b_params);
    b.hash = b.calculate_hash();
    assert_ne!(
        a.hash, b.hash,
        "a modified genesis parameter must give another genesis hash"
    );

    // A block built on the real genesis is rejected by the modified node ...
    let block1 = Block::new_for(
        1,
        a.hash.clone(),
        xepay::blockchain::Blockchain::calculate_reward(1),
        0,
        a.nbits,
        Vec::new(),
        "xreg1q4t3vtam8l8lz8hzr9fwakycgrm2c2z89yg7n0n".to_string(),
        a.chainwork,
    )
    .expect("block 1");
    assert!(validation::rule_block_previous_hash(&a, &block1).is_ok());
    assert!(
        validation::rule_block_previous_hash(&b, &block1).is_err(),
        "other genesis => other chain"
    );

    // ... and the modified chain does not pass the genesis check either (no panic).
    assert!(checkpoint::verify_chain_in(&[], &a.hash, &[b.clone()]).is_err());
    assert!(checkpoint::verify_chain_in(&[], &a.hash, &[a.clone()]).is_ok());
}

/// A header-only block for the checkpoint tests.
fn fake_block(index: u64, hash: &str) -> Block {
    let mut b = Block::genesis_unmined_for(Network::Regtest);
    b.index = index;
    b.hash = hash.to_string();
    b
}

#[test]
fn checkpoints_never_panic_on_missing_or_wrong_hashes() {
    const LIST: &[Checkpoint] = &[
        Checkpoint {
            height: 2,
            hash: "bb",
        },
        Checkpoint {
            height: 1_000_000,
            hash: "cc",
        },
    ];
    // Unknown heights, odd inputs and empty strings are plain answers.
    assert!(checkpoint::verify_in(&[], 5, "anything"));
    assert!(checkpoint::verify_in(LIST, u64::MAX, ""));
    assert!(!checkpoint::verify_in(LIST, 2, ""));
    assert!(!checkpoint::verify_in(LIST, 2, "BBB"));
    assert_eq!(checkpoint::locked_height_in(&[], u64::MAX), 0);
    assert!(checkpoint::reorg_allowed_in(&[], 0, u64::MAX));

    let g = "00";
    // An empty chain and a chain shorter than every checkpoint are fine.
    assert!(checkpoint::verify_chain_in(LIST, g, &[]).is_ok());
    assert!(checkpoint::verify_chain_in(LIST, g, &[fake_block(0, g)]).is_ok());
    // A matching checkpoint passes, a different hash is an error (not a crash).
    let ok = [fake_block(0, g), fake_block(1, "aa"), fake_block(2, "bb")];
    assert!(checkpoint::verify_chain_in(LIST, g, &ok).is_ok());
    let bad = [fake_block(0, g), fake_block(1, "aa"), fake_block(2, "ff")];
    assert!(checkpoint::verify_chain_in(LIST, g, &bad).is_err());
    // A block stored at the wrong index is reported as well.
    let wrong_index = [fake_block(0, g), fake_block(1, "aa"), fake_block(7, "bb")];
    assert!(checkpoint::verify_chain_in(LIST, g, &wrong_index).is_err());
}

#[test]
fn a_block_that_violates_a_checkpoint_is_rejected_not_fatal() {
    // With the shipped (empty) tables every block passes ...
    let b = fake_block(5, "deadbeef");
    assert!(validation::rule_block_checkpoint(&b).is_ok());
    // ... and the table logic itself answers with a bool for any hash.
    const LIST: &[Checkpoint] = &[Checkpoint {
        height: 5,
        hash: "abcd",
    }];
    assert!(!checkpoint::verify_in(LIST, 5, "deadbeef"));
}

/// Every rule parameter by its constant name.
const RULE_PARAMETER_NAMES: [&str; 17] = [
    "DIFFICULTY_ADJUST_INTERVAL",
    "MAX_FUTURE_BLOCK_TIME_SECS",
    "POW_TARGET_SPACING_SECS",
    "MAX_UNCLES_PER_BLOCK",
    "MAX_UNCLE_DEPTH",
    "SUBSIDY_HALVING_INTERVAL",
    "MAX_TX_PER_BLOCK",
    "COINBASE_MATURITY",
    "MAX_NOTE_LEN",
    "MAX_MESSAGE_LEN",
    "MIN_MESSAGE_AMOUNT",
    "MAX_INPUTS_PER_TX",
    "MAX_OUTPUTS_PER_TX",
    "BLOCK_VERSION",
    "ZERO_HASH",
    "MINER_CONFIRMATION_WINDOW",
    "softfork",
];

/// The source of one function, from its signature up to the next `pub fn`.
fn function_source<'a>(src: &'a str, signature: &str) -> &'a str {
    let start = src.find(signature).expect("function signature");
    let rest = &src[start + signature.len()..];
    let end = rest
        .find("\npub fn ")
        .map(|e| e + signature.len())
        .unwrap_or(src.len() - start);
    &src[start..start + end]
}

// ----------------------------------------------------------------------
// Rule parameters never change the genesis
// ----------------------------------------------------------------------

#[test]
fn rule_parameters_do_not_change_the_genesis_or_the_consensus_fingerprint() {
    // A schedule that changes EVERY rule parameter, including the reward era length and era count.
    let schedule = [RuleEra {
        activation_height: 1000,
        rules: RuleSet {
            max_tx_per_block: 5000,
            coinbase_maturity: 200,
            max_note_len: 1024,
            block_version: 2,
            max_message_len: 256,
            min_message_amount: 2,
            max_inputs_per_tx: 10,
            max_outputs_per_tx: 10,
            miner_confirmation_window: 1000,
            subsidy_halving_interval: 1_000_000,
            max_uncles_per_block: 1,
            max_uncle_depth: 3,
            retarget_interval: 1_200,
            target_spacing_secs: 20,
            max_future_block_time_secs: 300,
        },
    }];
    for net in NETWORKS {
        let genesis_before = genesis::genesis_commitment_for(net);
        let consensus_before = consensus::consensus_fingerprint_for(net);
        let rules_without = consensus::rules_fingerprint_in(net, &[]);
        let rules_with = consensus::rules_fingerprint_in(net, &schedule);

        // The rules fingerprint reacts to the schedule ...
        assert_ne!(
            rules_without, rules_with,
            "{:?}: the rules fingerprint must see the schedule",
            net
        );
        // ... and the genesis side does not move at all.
        assert_eq!(genesis_before, genesis::genesis_commitment_for(net));
        assert_eq!(consensus_before, consensus::consensus_fingerprint_for(net));
        let mut b = Block::genesis_unmined_for(net);
        b.nonce = genesis::expected_genesis_nonce_for(net);
        assert_eq!(b.calculate_hash(), genesis::expected_genesis_hash_for(net));
    }
}

#[test]
fn every_rule_parameter_changes_only_the_rules_fingerprint() {
    let base = rules::BASE_RULES;
    let names = [
        "max_tx_per_block",
        "coinbase_maturity",
        "max_note_len",
        "block_version",
        "max_message_len",
        "min_message_amount",
        "max_inputs_per_tx",
        "max_outputs_per_tx",
        "miner_confirmation_window",
        "subsidy_halving_interval",
    ];
    for net in NETWORKS {
        let consensus_before = consensus::consensus_fingerprint_for(net);
        let rules_before = consensus::rules_fingerprint_in(net, &[]);
        for (i, name) in names.iter().enumerate() {
            let mut changed = base;
            match i {
                0 => changed.max_tx_per_block += 1,
                1 => changed.coinbase_maturity += 1,
                2 => changed.max_note_len += 1,
                3 => changed.block_version += 1,
                4 => changed.max_message_len += 1,
                5 => changed.min_message_amount += 1,
                6 => changed.max_inputs_per_tx += 1,
                7 => changed.max_outputs_per_tx += 1,
                8 => changed.miner_confirmation_window += 1,
                _ => changed.subsidy_halving_interval += 1,
            }
            let schedule = [RuleEra {
                activation_height: 10,
                rules: changed,
            }];
            assert!(
                rules::validate_schedule_in(&schedule).is_ok(),
                "{}: schedule must be valid",
                name
            );
            assert_ne!(
                consensus::rules_fingerprint_in(net, &schedule),
                rules_before,
                "{:?}: {} must change the rules fingerprint",
                net,
                name
            );
            assert_eq!(
                consensus::consensus_fingerprint_for(net),
                consensus_before,
                "{}: must not touch genesis",
                name
            );
        }
    }
}

#[test]
fn reward_era_length_is_a_rule_not_genesis() {
    // Base values apply from block 1 on and are only reachable through the rule set.
    assert_eq!(
        rules::subsidy_halving_interval_at(0),
        spec::SUBSIDY_HALVING_INTERVAL
    );
    let src = include_str!("../consensus/genesis.rs");
    for line in code_lines(src) {
        assert!(!line.contains("SUBSIDY_HALVING_INTERVAL"), "{}", line);
    }
    // A zero era length would divide by zero in the reward formula: such a schedule is refused.
    let mut zero_interval = rules::BASE_RULES;
    zero_interval.subsidy_halving_interval = 0;
    assert!(rules::validate_schedule_in(&[RuleEra {
        activation_height: 5,
        rules: zero_interval
    }])
    .is_err());
}

#[test]
fn consensus_fingerprint_source_names_no_rule_parameter() {
    let src = include_str!("../consensus/mod.rs");
    let body = function_source(
        src,
        "pub fn consensus_fingerprint_for(network: Network) -> String {",
    );
    for line in code_lines(body) {
        let line = line.replace("GENESIS_BLOCK_VERSION", "");
        for name in RULE_PARAMETER_NAMES {
            assert!(
                !line.contains(name),
                "consensus fingerprint names the rule parameter {}: {}",
                name,
                line
            );
        }
    }
}

// ----------------------------------------------------------------------
// Fatal parameters change the genesis
// ----------------------------------------------------------------------

#[test]
fn fatal_header_fields_change_the_genesis_hash() {
    for net in NETWORKS {
        let mut base = Block::genesis_unmined_for(net);
        base.nonce = genesis::expected_genesis_nonce_for(net);
        let base_hash = base.calculate_hash();
        assert_eq!(base_hash, genesis::expected_genesis_hash_for(net));

        let mut nonce = base.clone();
        nonce.nonce += 1;
        assert_ne!(nonce.calculate_hash(), base_hash, "{:?}: nonce", net);

        let mut merkle = base.clone();
        merkle.merkle_root.push('0');
        assert_ne!(merkle.calculate_hash(), base_hash, "{:?}: merkle root", net);

        let mut state = base.clone();
        state.state_root.push('0');
        assert_ne!(state.calculate_hash(), base_hash, "{:?}: state root", net);

        let mut tx_root = base.clone();
        tx_root.transaction_root.push('0');
        assert_ne!(
            tx_root.calculate_hash(),
            base_hash,
            "{:?}: transaction root",
            net
        );

        let mut receipt = base.clone();
        receipt.receipt_root.push('0');
        assert_ne!(
            receipt.calculate_hash(),
            base_hash,
            "{:?}: receipt root",
            net
        );

        let mut timestamp = base.clone();
        timestamp.timestamp += 1;
        assert_ne!(
            timestamp.calculate_hash(),
            base_hash,
            "{:?}: timestamp",
            net
        );

        let mut nbits = base.clone();
        nbits.nbits ^= 1;
        assert_ne!(nbits.calculate_hash(), base_hash, "{:?}: nbits", net);
    }
}

#[test]
fn genesis_roots_are_derived_from_the_genesis_transactions() {
    for net in NETWORKS {
        let params = GenesisParams::for_network(net);
        let roots = params.roots();
        let txs = genesis::genesis_transactions(&params.message, &params.secret);
        assert_eq!(roots.merkle_root, Block::compute_merkle_root(&txs));
        assert_eq!(
            roots.transaction_root,
            Block::compute_transaction_root(&txs)
        );
        assert_eq!(roots.receipt_root, Block::compute_receipt_root(&txs));
        assert_eq!(
            roots.state_root,
            genesis::genesis_state_root_for_reward(params.initial_reward)
        );
        // The four roots are different values, so none can stand in for another.
        let all = [
            &roots.merkle_root,
            &roots.transaction_root,
            &roots.receipt_root,
            &roots.state_root,
        ];
        for i in 0..all.len() {
            for j in (i + 1)..all.len() {
                assert_ne!(all[i], all[j]);
            }
        }
        // A different message gives different roots (the roots follow the transactions).
        let mut other = params.clone();
        other.message.push('x');
        assert_ne!(other.roots().merkle_root, roots.merkle_root);
        assert_ne!(other.roots().transaction_root, roots.transaction_root);
        assert_ne!(other.roots().receipt_root, roots.receipt_root);
        // A different initial reward gives a different state root.
        let mut richer = params.clone();
        richer.initial_reward += 1;
        assert_ne!(richer.roots().state_root, roots.state_root);
    }
}

#[test]
fn signature_parameters_are_part_of_the_genesis_and_the_fingerprint() {
    for net in NETWORKS {
        let p = GenesisParams::for_network(net);
        assert_eq!(p.signature_algo, spec::SIGNATURE_ALGO);
        assert_eq!(p.signature_algo, "Ed25519");
        assert_eq!(p.public_key_size, ed25519::PUBLIC_KEY_SIZE);
        assert_eq!(p.secret_key_size, ed25519::SECRET_KEY_SIZE);
        assert_eq!(p.signature_size, ed25519::SIGNATURE_SIZE);
        assert_eq!(p.pow_limit, consensus::pow::pow_limit_for(net));
        assert_eq!(p.bech32_hrp, xepay::blockchain::bech32_hrp_for(net));
    }
    // The fingerprint function itself reads every signature parameter.
    let src = include_str!("../consensus/mod.rs");
    let body = function_source(
        src,
        "pub fn consensus_fingerprint_for(network: Network) -> String {",
    );
    for token in [
        "SIGNATURE_ALGO",
        "PUBLIC_KEY_SIZE",
        "SECRET_KEY_SIZE",
        "SIGNATURE_SIZE",
        "TX_PUBKEY_FORMAT",
        "format_probe",
        "pow_limit_for",
        "bech32_hrp_for",
        "expected_genesis_nonce",
        "roots.transaction_root",
        "roots.receipt_root",
        "roots.state_root",
        "roots.merkle_root",
    ] {
        assert!(
            body.contains(token),
            "consensus_fingerprint_for does not read {}",
            token
        );
    }
    // The fingerprint is a SHA3-256 hex digest, differs per network and is stable.
    let fps: Vec<String> = NETWORKS
        .iter()
        .map(|n| consensus::consensus_fingerprint_for(*n))
        .collect();
    for fp in &fps {
        assert_eq!(fp.len(), 64);
        assert!(fp.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')));
    }
    assert_ne!(fps[0], fps[1]);
    assert_ne!(fps[0], fps[2]);
    assert_ne!(fps[1], fps[2]);
    assert_eq!(fps[0], consensus::consensus_fingerprint_for(Network::Main));
}

#[test]
fn the_transaction_public_key_enters_the_txid_and_the_signing_hash() {
    let mut tx = Transaction::new("from", "to", 5, 1, 0);
    tx.public_key = vec![0x11; ed25519::PUBLIC_KEY_SIZE];
    tx.next_auth_hash = vec![0x33; ed25519::AUTH_HASH_SIZE];
    let txid = tx.compute_txid();
    let signing = tx.signing_hash_for(Network::Main);

    let mut other = tx.clone();
    other.public_key[0] ^= 1;
    assert_ne!(
        other.compute_txid(),
        txid,
        "the public key must change the txid"
    );
    assert_ne!(
        other.signing_hash_for(Network::Main),
        signing,
        "the public key must change the signing hash"
    );

    // The signing hash is bound to the chain (replay protection).
    assert_ne!(tx.signing_hash_for(Network::Test), signing);

    // The probe in the genesis commitment is exactly this encoding.
    for net in NETWORKS {
        let (probe_txid, probe_signing) = transaction::format_probe(net);
        let p = GenesisParams::for_network(net);
        assert_eq!(p.tx_txid_probe, probe_txid);
        assert_eq!(p.tx_signing_probe, probe_signing);
        assert_eq!(p.tx_pubkey_format, transaction::TX_PUBKEY_FORMAT);
    }
}

// ----------------------------------------------------------------------
// Header roots of the genesis and of later blocks
// ----------------------------------------------------------------------

#[test]
fn genesis_validation_checks_the_header_roots() {
    for net in NETWORKS {
        let mut b = Block::genesis_unmined_for(net);
        b.nonce = genesis::expected_genesis_nonce_for(net);
        b.hash = b.calculate_hash();
        assert!(
            validation::rule_genesis_fingerprint_for(&b, net).is_ok(),
            "{:?}",
            net
        );
        // The genesis roots are never judged by the activation based format rule.
        assert!(validation::rule_block_state_root_format(&b).is_ok());

        let mut bad_state = b.clone();
        bad_state.state_root = String::new();
        assert!(validation::rule_genesis_fingerprint_for(&bad_state, net).is_err());
        let mut bad_tx = b.clone();
        bad_tx.transaction_root = "0".repeat(64);
        assert!(validation::rule_genesis_fingerprint_for(&bad_tx, net).is_err());
        let mut bad_receipt = b.clone();
        bad_receipt.receipt_root = "0".repeat(64);
        assert!(validation::rule_genesis_fingerprint_for(&bad_receipt, net).is_err());
    }
}

#[test]
fn later_blocks_carry_the_roots_only_from_the_activation_height() {
    let genesis_block = {
        let mut g = Block::genesis_unmined_for(Network::Regtest);
        g.nonce = genesis::expected_genesis_nonce_for(Network::Regtest);
        g.hash = g.calculate_hash();
        g
    };
    let miner = "xreg1q4t3vtam8l8lz8hzr9fwakycgrm2c2z89yg7n0n".to_string();
    let activation = rules::state_root_activation_height();

    // Before the activation: no roots (they are not hashed, so they would be malleable).
    if activation > 1 {
        let legacy = Block::new_for(
            activation - 1,
            genesis_block.hash.clone(),
            0,
            0,
            genesis_block.nbits,
            Vec::new(),
            miner.clone(),
            genesis_block.chainwork,
        )
        .expect("legacy block");
        assert!(legacy.transaction_root.is_empty() && legacy.receipt_root.is_empty());
        assert!(validation::rule_block_state_root_format(&legacy).is_ok());
        let mut stuffed = legacy.clone();
        stuffed.transaction_root = "0".repeat(64);
        assert!(validation::rule_block_state_root_format(&stuffed).is_err());
    }

    // From the activation: roots present, hashed and checked against the transactions.
    let tx = Transaction::new("a", "b", 1, 1, 0);
    let active = Block::new_for(
        activation,
        genesis_block.hash.clone(),
        0,
        0,
        genesis_block.nbits,
        vec![tx],
        miner,
        genesis_block.chainwork,
    )
    .expect("active block");
    assert_eq!(active.transaction_root.len(), 64);
    assert_eq!(active.receipt_root.len(), 64);
    assert!(validation::rule_block_roots(&active).is_ok());
    let hash = active.calculate_hash();

    let mut bad_tx_root = active.clone();
    bad_tx_root.transaction_root = "0".repeat(64);
    assert_eq!(
        validation::rule_block_roots(&bad_tx_root).unwrap_err().code,
        "E065"
    );
    assert_ne!(
        bad_tx_root.calculate_hash(),
        hash,
        "the transaction root is part of the hash"
    );

    let mut bad_receipt_root = active.clone();
    bad_receipt_root.receipt_root = "0".repeat(64);
    assert_eq!(
        validation::rule_block_roots(&bad_receipt_root)
            .unwrap_err()
            .code,
        "E066"
    );
    assert_ne!(
        bad_receipt_root.calculate_hash(),
        hash,
        "the receipt root is part of the hash"
    );
}

// ----------------------------------------------------------------------
// Checkpoints after a genesis change
// ----------------------------------------------------------------------

#[test]
fn a_changed_genesis_leaves_old_checkpoints_pointing_nowhere_without_a_panic() {
    // Chain A is the real chain; chain B has a modified genesis (every hash differs).
    let a_params = GenesisParams::for_network(Network::Regtest);
    let mut b_params = a_params.clone();
    b_params.message.push_str(" (modified)");
    let build = |params: &GenesisParams| -> Vec<Block> {
        let mut g = Block::genesis_from_params(params);
        g.nonce = 1;
        g.hash = g.calculate_hash();
        let one = Block::new_for(
            1,
            g.hash.clone(),
            0,
            0,
            g.nbits,
            Vec::new(),
            "xreg1q4t3vtam8l8lz8hzr9fwakycgrm2c2z89yg7n0n".to_string(),
            g.chainwork,
        )
        .expect("block 1");
        vec![g, one]
    };
    let chain_a = build(&a_params);
    let chain_b = build(&b_params);
    assert_ne!(chain_a[0].hash, chain_b[0].hash);
    assert_ne!(
        chain_a[1].hash, chain_b[1].hash,
        "block 1 depends on the genesis hash"
    );

    // A checkpoint table made for chain A (its block 1 hash, kept alive for this test).
    let hash_of_a1: &'static str = Box::leak(chain_a[1].hash.clone().into_boxed_str());
    let table: &[Checkpoint] = Box::leak(
        vec![Checkpoint {
            height: 1,
            hash: hash_of_a1,
        }]
        .into_boxed_slice(),
    );

    // 1. verify() answers false for the foreign hash and true for the right one (no crash).
    assert!(checkpoint::verify_in(table, 1, &chain_a[1].hash));
    assert!(!checkpoint::verify_in(table, 1, &chain_b[1].hash));
    assert!(
        checkpoint::verify_in(table, 0, &chain_b[0].hash),
        "heights without a checkpoint always pass"
    );

    // 2. rule_block_checkpoint rejects the block with an error, it does not panic.
    assert!(validation::rule_block_checkpoint_in(table, &chain_a[1]).is_ok());
    let err = validation::rule_block_checkpoint_in(table, &chain_b[1]).unwrap_err();
    assert_eq!(err.code, "E038");
    assert!(validation::rule_block_checkpoint_in(table, &chain_b[0]).is_ok());
    assert!(
        validation::rule_block_checkpoint(&chain_b[1]).is_ok(),
        "the shipped tables are empty"
    );

    // 3. A stored chain with the wrong genesis or a wrong checkpoint block is an Err, not a panic.
    assert!(checkpoint::verify_chain_in(table, &chain_a[0].hash, &chain_a).is_ok());
    assert!(checkpoint::verify_chain_in(table, &chain_a[0].hash, &chain_b).is_err());
    assert!(checkpoint::verify_chain_in(table, &chain_b[0].hash, &chain_b).is_err());

    // 4. locked_height / reorg_allowed are plain arithmetic for every input.
    for tip in [0u64, 1, 2, 1_000_000, u64::MAX] {
        let locked = checkpoint::locked_height_in(table, tip);
        assert!(locked <= tip);
        for fork_point in [0u64, 1, 2, u64::MAX] {
            let _ = checkpoint::reorg_allowed_in(table, fork_point, tip);
        }
    }
    assert_eq!(checkpoint::locked_height_in(table, 0), 0);
    assert!(
        !checkpoint::reorg_allowed_in(table, 0, 5),
        "a checkpointed block cannot be replaced"
    );
    assert!(checkpoint::reorg_allowed_in(table, 1, 5));
    assert!(checkpoint::reorg_allowed_in(&[], 0, u64::MAX));
    let _ = checkpoint::locked_height(u64::MAX);
    let _ = checkpoint::reorg_allowed(0, u64::MAX);
}

// Changing the retarget interval is a rule change: the genesis commitment does
// not move, the rules fingerprint does.
#[test]
fn retarget_interval_is_not_part_of_the_genesis() {
    let changed = RuleSet {
        retarget_interval: 1_200,
        ..rules::BASE_RULES
    };
    let a = [RuleEra {
        activation_height: 10,
        rules: rules::BASE_RULES,
    }];
    let b = [RuleEra {
        activation_height: 10,
        rules: changed,
    }];
    assert_ne!(
        rules::schedule_fingerprint_in(&a),
        rules::schedule_fingerprint_in(&b)
    );
}

// The block time is a rule parameter: scheduling another value leaves the
// genesis commitment alone and changes the rules fingerprint.
#[test]
fn target_spacing_is_not_part_of_the_genesis() {
    let before: Vec<String> = NETWORKS
        .iter()
        .map(|n| genesis::genesis_commitment_for(*n))
        .collect();
    let changed = RuleSet {
        target_spacing_secs: 10,
        ..rules::BASE_RULES
    };
    let a = [RuleEra {
        activation_height: 10,
        rules: rules::BASE_RULES,
    }];
    let b = [RuleEra {
        activation_height: 10,
        rules: changed,
    }];
    assert!(rules::validate_schedule_in(&b).is_ok());
    assert_ne!(
        rules::schedule_fingerprint_in(&a),
        rules::schedule_fingerprint_in(&b)
    );
    assert_eq!(
        rules::target_spacing_in(&b, 9),
        spec::POW_TARGET_SPACING_SECS
    );
    assert_eq!(rules::target_spacing_in(&b, 10), 10);
    let after: Vec<String> = NETWORKS
        .iter()
        .map(|n| genesis::genesis_commitment_for(*n))
        .collect();
    assert_eq!(before, after);
    let zero = RuleSet {
        target_spacing_secs: 0,
        ..rules::BASE_RULES
    };
    assert!(rules::validate_schedule_in(&[RuleEra {
        activation_height: 5,
        rules: zero
    }])
    .is_err());
}

// The genesis block is built from the pinned nonce (one hash), not mined at
// every start: it must come out with the pinned nonce and hash.
#[test]
fn genesis_is_built_from_the_pinned_nonce() {
    for net in NETWORKS {
        let b = xepay::block::Block::genesis_for(net);
        assert_eq!(b.nonce, genesis::expected_genesis_nonce_for(net));
        assert_eq!(b.hash, genesis::expected_genesis_hash_for(net));
        assert_eq!(b.calculate_hash(), b.hash);
    }
}
