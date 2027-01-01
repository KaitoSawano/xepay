# Copyright (c) 2026 Aldianokto
# Distributed under the Apache License, see the accompanying
# file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

"""Static regression checks for security fixes, project rules and policy documents."""

import re
import unittest

from tests.src.repo.common import exists, read, rel, tomllib, walk, read_rpc

# Names of other coins must not appear in the project documents and packaging text.
FORBIDDEN_WORDS = re.compile(
    r"\b(bitcoin|ethereum|litecoin|monero|dogecoin|ripple|solana|cardano|btc|ltc|xmr|doge)\b", re.I)
POLICY_SCOPE_PREFIXES = ("docs/", "contrib/", "docker/", "packaging/", "fuzz/", "benches/", "tests/")
POLICY_SCOPE_FILES = {"README.md", "SECURITY.md", "AGENTS.md", "CONTRIBUTING.md", "CODE_OF_CONDUCT.md",
                      "Dockerfile", "docker-compose.yml", "NOTICE"}


class WalletRegressionTests(unittest.TestCase):
    def test_passphrase_field_is_never_serialized(self):
        source = read("wallet/src/wallet.rs")
        match = re.search(r"((?:\s*#\[[^\]]*\]\s*|\s*///[^\n]*\n)*)\s*pub cached_password: Option<String>", source)
        self.assertIsNotNone(match, "cached_password field not found")
        self.assertIn("#[serde(skip)]", match.group(0),
                      "cached_password must be #[serde(skip)]: it used to be written to wallet.dat")

    def test_wallet_uses_the_strict_key_derivation(self):
        source = read("wallet/src/encrypt.rs")
        self.assertNotIn("encryption::derive_key(", source)
        self.assertIn("encryption::try_derive_key(", source)

    def test_key_derivation_parameters(self):
        source = read("crypto/src/encryption.rs")
        self.assertIn("600_000", source)
        self.assertIn("pub const MIN_SALT_LEN: usize = 16;", source)

    def test_regression_tests_exist(self):
        tests = read("tests/src/integration/security_hardening_test.rs")
        for name in ("wallet_file_never_contains_the_passphrase",
                     "wallet_file_of_an_older_version_is_cleaned_on_save",
                     "key_derivation_rejects_a_broken_salt"):
            self.assertIn("fn %s" % name, tests)

    def test_wallet_rpc_commands_are_wired(self):
        rpc = read_rpc()
        for command in ("walletpassphrase", "walletlock", "encryptwallet"):
            self.assertIn('"%s" =>' % command, rpc)
        self.assertIn("MAX_UNLOCK_SECS", rpc)
        cli = read("cmd/src/xepay.rs")
        self.assertIn('"walletlock"', cli)


class ManifestTests(unittest.TestCase):
    @unittest.skipIf(tomllib is None, "Python 3.11 or newer is needed (tomllib)")
    def test_nix_is_unix_only(self):
        data = tomllib.loads(read("Cargo.toml"))
        self.assertNotIn("nix", data.get("dependencies", {}))
        self.assertIn("nix", data["target"]["cfg(unix)"]["dependencies"])

    @unittest.skipIf(tomllib is None, "Python 3.11 or newer is needed (tomllib)")
    def test_toolchain_file(self):
        data = tomllib.loads(read("rust-toolchain.toml"))
        self.assertEqual(data["toolchain"]["channel"], "stable")

    @unittest.skipIf(tomllib is None, "Python 3.11 or newer is needed (tomllib)")
    def test_deny_policy_is_not_loosened(self):
        data = tomllib.loads(read("deny.toml"))
        self.assertEqual(data["advisories"]["yanked"], "deny")
        self.assertEqual(data["bans"]["wildcards"], "deny")
        self.assertEqual(data["sources"].get("unknown-registry"), "deny")
        self.assertEqual(data["sources"].get("unknown-git"), "deny")


class DatadirDocsTests(unittest.TestCase):
    def test_documents_describe_each_platform(self):
        for path in ("docs/GETTING_STARTED.md", "docs/BACKUP_AND_RECOVERY.md"):
            text = read(path)
            self.assertIn("~/.xepay", text, path)
            self.assertIn("Library/Application Support/Xepay", text, path)
            self.assertIn("%APPDATA%", text, path)

    def test_code_and_documents_agree_on_the_unix_names(self):
        spec = read("consensus/src/spec.rs")
        for name in (".xepay", ".xepay-testnet", ".xepay-regtest"):
            self.assertIn('"%s"' % name, spec)
            self.assertIn("~/%s" % name, read("docs/GETTING_STARTED.md"))


class PolicyDocumentTests(unittest.TestCase):
    def test_root_security_policy(self):
        text = read("SECURITY.md")
        for needle in ("Supported versions", "Reporting a vulnerability", "Do not open a public issue",
                       "docs/SECURITY.md", "walletlock"):
            self.assertIn(needle, text)
        self.assertRegex(text, r"[\w.+-]+@[\w-]+\.[\w.]+", "the policy needs a contact address")

    def test_technical_security_document_points_to_the_policy(self):
        self.assertIn("SECURITY.md", read("docs/SECURITY.md"))

    def test_agents_file_keeps_the_project_rules(self):
        text = read("AGENTS.md")
        for needle in ("Genesis and consensus are frozen", "Never weaken validation",
                       "No commits or pushes", "checked arithmetic", "`#[serde(skip)]`",
                       "Do not run `cargo"):
            self.assertIn(needle, text)

    def test_contributing_names_the_make_targets_that_exist(self):
        makefile = read("Makefile")
        text = read("CONTRIBUTING.md")
        for target in re.findall(r"`make ([a-z-]+)`", text):
            self.assertRegex(makefile, r"(?m)^%s:" % re.escape(target), "make %s does not exist" % target)

    def test_no_other_coin_names_in_project_documents(self):
        offenders = []
        for path in walk(suffixes={".md", ".yml", ".yaml", ".json", ".rb", ".spec", ".sh", ".service",
                                   ".example", ".toml", ".py", ".rs"},
                         names={"Dockerfile", "Dockerfile.alpine", "control.in"}):
            name = rel(path)
            if name == "tests/src/repo/test_security.py":
                continue  # this file holds the list of forbidden words
            if name.startswith("tests/src/integration/"):
                continue  # Rust tests: test names may mention the reference node by name
            if not (name in POLICY_SCOPE_FILES or name.startswith(POLICY_SCOPE_PREFIXES)):
                continue
            for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
                if FORBIDDEN_WORDS.search(line):
                    offenders.append("%s:%d" % (name, number))
        self.assertEqual(offenders, [], "other coin names in the documents")

    def test_release_note_says_there_is_no_consensus_change(self):
        from tests.src.repo.common import cargo_version
        text = read("docs/release-history/release-v%s.md" % cargo_version())
        self.assertIn("no consensus change", text.lower())


class SourceGuardTests(unittest.TestCase):
    """Static guards for bugs that were found by reading (nothing is compiled here)."""

    def test_backupwallet_never_truncates_or_overwrites(self):
        rpc = read_rpc()
        body = rpc[rpc.index("fn m_backupwallet"):]
        body = body[: body.index("\npub(in crate::rpc) fn ", 1)]
        self.assertIn("create_new(true)", body)
        self.assertNotIn("fs::copy", body, "fs::copy truncates the destination (it could be wallet.dat)")

    def test_p2p_loop_never_waits_for_one_peer(self):
        net = read("p2p/src/network.rs")
        # a peer that never reads must not freeze the single task that serves all peers
        body = net[net.index("async fn flush_write"):]
        body = body[: body.index("async fn drain_read_buffer")]
        self.assertNotIn("write_all", body)
        self.assertIn("try_write", body)
        self.assertIn("WRITE_STALL_TIMEOUT", body)
        self.assertNotIn("write_all", net, "a blocking write on one connection stalls all of them")
        # an idle connection costs this long in every pass of the loop (about 120 connections)
        m = re.search(r"const IDLE_READ_POLL: Duration = Duration::from_millis\((\d+)\)", net)
        self.assertIsNotNone(m)
        self.assertLessEqual(int(m.group(1)), 5)

    def test_rpc_panic_stops_the_node(self):
        # a panic in the RPC thread must not leave a half-dead node (P2P up, RPC gone)
        d = read("cmd/src/xepayd.rs")
        i = d.index("spawn_blocking(move ||")
        block = d[i:i + 700]
        self.assertIn("catch_unwind", block)
        self.assertIn("process::exit(1)", block)

    def test_the_node_never_expects_on_rpc_or_network_data(self):
        rpc = read_rpc()
        i = rpc.index("try_add_new_address")
        self.assertNotIn(".expect(", rpc[i - 600:i + 1200], "key generation can fail: answer with an error")
        self.assertNotIn("KeyPair::generate().expect", rpc)
        self.assertIn("try_add_new_address", rpc)
        self.assertNotIn("peer_registry.lock().unwrap()", rpc)
        self.assertNotIn("peer_registry.lock().unwrap()", read("p2p/src/network.rs"))

    def test_headers_replies_carry_no_bodies(self):
        net = read("p2p/src/network.rs")
        body = net[net.index("fn build_headers_response"):]
        body = body[: body.index("\npub fn spawn(")]
        self.assertIn("header_only()", body)
        self.assertNotIn("transactions.clear()", body, "clearing only the transactions keeps the uncles")
        blk = read("chain/src/types/block.rs")
        f = blk[blk.index("pub fn header_only"):]
        f = f[: f.index("\n    }\n")]
        self.assertNotIn(".clone();", f.split("Block {")[0], "do not clone the whole block first")
        self.assertIn("uncles: Vec::new()", f)
        self.assertIn("transactions: Vec::new()", f)

    def test_remembered_hashes_are_bounded(self):
        inv = read("p2p/src/relay/inv.rs")
        self.assertIn("MAX_KNOWN_BLOCKS", inv)
        self.assertIn("MAX_KNOWN_TXS", inv)
        self.assertNotIn("known_blocks: HashSet", inv)
        self.assertNotIn("known_txs: HashSet", inv)

    def test_inv_getdata_notfound_are_capped_and_use_the_hash_index(self):
        net = read("p2p/src/network.rs")
        self.assertIn("const MAX_ITEMS_PER_INV_MESSAGE", net)
        for name in ("Message::Inv(items) =>", "Message::GetData(items) =>", "Message::NotFound(items) =>"):
            i = net.index(name)
            self.assertIn("MAX_ITEMS_PER_INV_MESSAGE", net[i:i + 1500], name)
        i = net.index("Message::GetData(items) =>")
        j = net.index("Message::GetHeaders(loc) =>")
        handler = net[i:j]
        self.assertNotIn("to_send", handler, "answers must be queued one by one, not collected first")
        self.assertNotIn("chain.chain.iter()", handler)
        # notfound must not write into the cache that all peers share
        k = handler.index("Message::NotFound")
        self.assertNotIn("self.inv.add_", handler[k:])
        self.assertIn("is_in_flight", handler[k:])
        for path in ("p2p/src/network.rs", "p2p/src/relay/sync.rs"):
            src = read(path)
            self.assertNotIn("chain.chain.iter().any(|b| b.hash", src, path)
            self.assertNotIn("chain.chain.iter().find(|b| b.hash", src, path)
            self.assertNotIn("chain.chain.iter().find(|b| &b.hash", src, path)

    def test_read_buffer_is_cut_once_per_batch_and_the_handshake_gates_messages(self):
        net = read("p2p/src/network.rs")
        d = net[net.index("async fn drain_read_buffer"):]
        d = d[: d.index("async fn handle_message")]
        self.assertEqual(d.count(".drain("), 1, "one drain per batch, not one per frame (quadratic)")
        self.assertNotIn("drain(..consumed)", d)
        h = net[net.index("async fn handle_message"):]
        gate = h.index("before the handshake")
        self.assertLess(gate, h.index("Message::deserialize(cmd"), "drop before decoding")
        self.assertIn("is_connected()", h[:gate + 600])
        g = h[h.index("Message::GetAddr =>"):]
        self.assertIn("addr_sent", g[:400])

    def test_known_headers_are_not_validated_again(self):
        net = read("p2p/src/network.rs")
        f = net[net.index("async fn handle_headers"):]
        f = f[: f.index("async fn handle_block")]
        self.assertIn("header_tree.get(&h.hash)", f)
        self.assertIn("block_by_hash(&h.hash)", f)
        self.assertNotIn(".iter()\n                .find(", f, "the parent is found by height, not by a scan")

    def test_orphan_release_does_not_copy_the_chain(self):
        sync = read("p2p/src/relay/sync.rs")
        self.assertNotIn("chain.chain.iter().map(|b| b.hash.clone())", sync)
        self.assertNotIn("chain.chain.iter().find", sync)

    def test_the_hash_index_is_part_of_both_blockchain_constructors(self):
        self.assertIn("hash_index:", read("chain/src/blockchain.rs"))
        self.assertIn("hash_index:", read("storage/src/mod.rs"))

    def test_cheap_block_checks_run_before_merkle_and_proof_of_work(self):
        src = read("chain/src/validation.rs")
        body = src[src.index("pub fn validate_block(\n"):]
        body = body[:body.index("validate_block_transactions(")]
        order = re.findall(r"^\s*(rule_\w+)\(", body, re.M)
        cheap = ["rule_block_tx_count", "rule_block_timestamp_monotonic", "rule_block_checkpoint",
                 "rule_block_nbits", "rule_block_chainwork"]
        walking = ["rule_block_merkle_root", "rule_block_roots"]
        for c in cheap:
            for w in walking + ["rule_block_pow"]:
                self.assertLess(order.index(c), order.index(w), c + " must run before " + w)
        # the proof of work is the last stateless rule, before the signature checks
        self.assertEqual(order[-1], "rule_block_pow")
        # every rule still runs: nothing was dropped by the reordering
        self.assertEqual(len(order), len(set(order)))
        self.assertEqual(len(order), 20)
        side = read("p2p/src/relay/sync.rs")
        side = side[side.index("fn validate_block_structural("):]
        side = side[:side.index("fn branch_nbits_after")]
        self.assertLess(side.index("rule_block_tx_count"), side.index("rule_block_merkle_root"))
        self.assertLess(side.index("rule_block_timestamp_monotonic"), side.index("rule_block_merkle_root"))
        self.assertLess(side.index("rule_block_nbits") if "rule_block_nbits" in side else side.index("E902"),
                        side.index("rule_block_pow"))

    def test_header_rules_check_timestamp_and_chainwork_before_the_proof_of_work(self):
        src = read("chain/src/validation.rs")
        body = src[src.index("pub fn validate_header_only("):]
        body = body[:body.index("\n}\n")]
        order = re.findall(r"^\s*(rule_\w+)\(", body, re.M)
        for cheap in ("rule_block_timestamp_monotonic", "rule_block_chainwork", "rule_block_checkpoint",
                      "rule_header_nbits_path"):
            self.assertLess(order.index(cheap), order.index("rule_block_pow"), cheap)

    def test_save_chain_does_not_swallow_storage_errors(self):
        src = read("storage/src/mod.rs")
        body = src[src.index("pub fn save_chain("):]
        body = body[:body.index("\n}\n")]
        self.assertNotIn("if let Ok(store)", body)
        self.assertNotIn("WARNING", body)
        self.assertIn("BlockStore::open_default()", body)
        self.assertGreaterEqual(body.count(".map_err("), 3)

    def test_block_persistence_errors_in_p2p_are_not_dropped(self):
        src = read("p2p/src/relay/sync.rs")
        for name in ("save_block_only", "save_side_chain_block", "set_block_status"):
            self.assertNotRegex(src, r"let _ = storage::%s\(" % name)
        self.assertIn("persistence_fault(", src)
        self.assertIn("chain.raise_fault(", src)

    def test_the_start_refuses_a_broken_block_store_and_trusts_no_unmarked_state(self):
        src = read("storage/src/mod.rs")
        self.assertNotIn("XEPAY_STRICT_CHAIN", src)
        self.assertNotIn("state_matches_chain_tip", src)
        # the missing-marker branch compares with the root the tip block commits to
        branch = src[src.index("fn recover_state("):]
        branch = branch[:branch.index("let root_ok")]
        self.assertIn("tip.state_root", branch)
        self.assertNotIn("chain.state.state_root(),\n                    });", branch)

    def test_block_rules_for_messages_use_the_height_of_the_block(self):
        src = read("chain/src/validation.rs")
        self.assertNotIn("_latest()", src)
        self.assertNotIn("rule_self_send(tx)?", src)
        self.assertNotIn("rule_message_format(tx)?", src)
        self.assertIn("rule_self_send_at(tx, height)?", src)
        self.assertIn("rule_message_format_at(tx, height)?", src)

    def test_supply_info_follows_the_reward_schedule(self):
        src = read_rpc()
        body = src[src.index("fn m_getsupplyinfo("):]
        body = body[:body.index("fn m_getblockchaininfo(")]
        self.assertIn("rewarded_blocks_after_in", body)
        self.assertIn("current_era()", body)
        self.assertNotIn("initial_reward()", body)
        self.assertNotIn("era_reward", body)

    def test_verifychain_recomputes_the_fees_and_checks_the_state_root_format(self):
        src = read("chain/src/validation.rs")
        body = src[src.index("pub fn validate_chain("):]
        body = body[:body.index("pub fn validate_mempool(")]
        self.assertIn("rule_block_total_fees(cur)?;", body)
        self.assertIn("rule_block_state_root_format(cur)?;", body)
        # the cheap fee check runs before the proof of work, like in validate_block
        self.assertLess(body.index("rule_block_total_fees(cur)?;"), body.index("pow::block_meets_pow(cur)"))

    def test_every_block_builder_floors_the_timestamp_at_the_parent(self):
        # A block earlier than its parent is E032; the parent may be ahead of the miner's clock.
        self.assertIn("pub fn with_min_timestamp(", read("chain/src/types/block.rs"))
        mine = read("chain/src/blockchain.rs")
        mine = mine[mine.index("pub fn mine_pending("):]
        self.assertIn(".with_min_timestamp(prev.timestamp)", mine[:mine.index("pow::mine(")])
        rpc = read_rpc()
        self.assertIn(".with_min_timestamp(previous_timestamp)", rpc)
        self.assertIn('"previous_timestamp"', rpc)
        miner = read("cmd/src/xepay-miner.rs")
        self.assertIn(".with_min_timestamp(previous_timestamp)", miner)
        self.assertIn('template["previous_timestamp"]', miner)

    def test_header_nbits_range_is_exactly_the_retarget_clamp(self):
        src = read("chain/src/validation.rs")
        body = src[src.index("pub fn rule_header_nbits_path("):]
        body = body[:body.index("pub fn rule_genesis_fingerprint(")]
        self.assertIn("retarget_bounds(prev.nbits)", body)
        self.assertNotIn("1040", body)  # the old slack
        self.assertNotIn(", 48)", body)

    def test_no_emergency_difficulty_rule_is_in_the_code(self):
        # docs/EDA_PROPOSAL.md is a proposal. Nothing may implement it without a decision.
        for path in walk(suffixes={".rs"}):
            name = rel(path)
            if name.startswith(("tests/", "target/")):
                continue
            text = path.read_text(encoding="utf-8").lower()
            self.assertNotIn("emergency_difficulty", text, name)
            self.assertNotIn("fn eda_", text, name)
        self.assertIn("not implemented", read("docs/EDA_PROPOSAL.md").lower())

    def test_difficulty_scenarios_are_registered_and_the_model_checks_itself(self):
        self.assertIn("mod difficulty_scenarios_test;", read("tests/src/integration/mod.rs"))
        import subprocess
        import sys
        from tests.src.repo.common import ROOT
        out = subprocess.run([sys.executable, "-I", str(ROOT / "scripts" / "src" / "difficulty_sim.py"), "--check"],
                             capture_output=True, text=True)
        self.assertEqual(out.returncode, 0, out.stdout + out.stderr)

    def test_early_blocks_wait_instead_of_punishing_the_peer(self):
        sync = read("p2p/src/relay/sync.rs")
        body = sync[sync.index("pub fn process_block("):]
        body = body[:body.index("let parent_is_active_tip")]
        self.assertIn("FutureVerdict::Wait", body)
        # only blocks with work are kept: the cheap rules include the proof of work
        self.assertIn("admission::cheap_checks(&block).is_ok()", body)
        self.assertIn("validation::rule_block_pow(block)", read("p2p/src/relay/admission.rs"))
        self.assertIn("BlockOutcome::Deferred", body)
        net = read("p2p/src/network.rs")
        self.assertIn("BlockOutcome::Deferred", net)
        self.assertIn("take_due_future_blocks", net)
        self.assertIn("process_due_future_blocks().await", net[net.index("async fn on_tick"):])
        self.assertIn("forgivable", net)
        # The consensus limit is not touched by this policy.
        self.assertIn("MAX_FUTURE_BLOCK_TIME_SECS: u64 = 600;", read("consensus/src/spec.rs"))
        self.assertIn("pub const FUTURE_BLOCK_WAIT_SECS: u64 = 7_200;", sync)
        self.assertIn("mod timestamp_protection_test;", read("tests/src/integration/mod.rs"))

    def test_dependency_pairs_that_must_match(self):
        crypto = read("crypto/Cargo.toml")
        pbkdf2 = re.search(r'^pbkdf2 = \{ version = "([^"]+)"', crypto, re.M).group(1)
        sha2 = re.search(r'^sha2 = \{ version = "([^"]+)"', crypto, re.M).group(1)
        # pbkdf2 0.12 works with digest 0.10 (sha2 0.10); pbkdf2 0.13 needs digest 0.11 (sha2 0.11)
        self.assertEqual({"0.12": "0.10", "0.13": "0.11"}[pbkdf2], sha2)

    def test_bincode_is_not_the_compile_error_stub(self):
        # bincode 3.0 only contains compile_error!("https://xkcd.com/2347/")
        manifest = read("Cargo.toml")
        version = re.search(r'^bincode = "([^"]+)"', manifest, re.M).group(1)
        self.assertFalse(version.startswith("3"), version)
        lock = read("Cargo.lock")
        m = re.search(r'name = "bincode"\nversion = "([^"]+)"', lock)
        if m:
            self.assertFalse(m.group(1).startswith("3"), "Cargo.lock still has bincode " + m.group(1) +
                             ": run cargo update -p bincode --precise 1.3.3")


    def test_an_outbound_connection_attempt_has_a_time_limit(self):
        # The attempt runs in the single network loop: a TcpStream::connect without a time limit
        # stopped the node for about two minutes on an address that never answers.
        source = read("p2p/src/network.rs")
        self.assertEqual(source.count("TcpStream::connect("), 1)
        self.assertIn("tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(addr))", source)


    def test_sending_picks_the_nonce_under_the_same_write_lock_that_adds_the_transaction(self):
        # RPC calls run in parallel. A nonce chosen under one lock and a mempool insert under
        # another gave two simultaneous sends from one address the same nonce.
        source = read("rpc/src/handlers/transactions.rs")
        self.assertEqual(source.count("next_nonce_for("), 2)
        for method in ("m_sendtoaddress", "m_sendmessage"):
            body = source[source.index("fn " + method):]
            body = body[:body.index("add_transaction_checked(")]
            lock = body.index("blocking_write()")
            self.assertLess(lock, body.index("next_nonce_for("), method)
            self.assertNotIn("blocking_read()", body[lock:], method)


    def test_a_peer_cannot_be_banned_in_place_or_survive_a_full_write_buffer(self):
        network = read("p2p/src/network.rs")
        self.assertNotIn(".add_misbehavior(", network)
        self.assertIn("close_requested = true", network)
        manager = read("p2p/src/session/peer_manager.rs")
        self.assertIn("PeerState::Banned =>", manager)
        self.assertIn("peer.connected_at", manager)
        peer = read("p2p/src/session/peer.rs")
        self.assertIn("if self.pending_ping.is_some()", peer)

    def test_the_handshake_announces_and_checks_the_consensus_marker(self):
        handshake = read("p2p/src/session/handshake.rs")
        self.assertIn("announced_user_agent(chain.height())", handshake)
        self.assertIn("check_consensus_tag(&msg.user_agent, msg.start_height)?;", handshake)
        # The check runs before anything of the peer is recorded.
        self.assertLess(
            handshake.index("check_consensus_tag(&msg.user_agent"),
            handshake.index("peer.protocol_version = msg.protocol_version;"),
        )
        # No new wire field: the version message still refuses trailing bytes.
        message = read("p2p/src/wire/message.rs")
        self.assertIn("unused trailing byte(s)", message)
        consensus = read("consensus/src/mod.rs")
        self.assertIn("pub fn rules_in_force_fingerprint_for", consensus)
        self.assertIn("activation_height <= height", consensus)

    def test_an_encrypted_wallet_file_is_sealed_as_a_whole(self):
        wallet_file = read("wallet/src/file.rs")
        self.assertIn('const SEALED_MAGIC: &[u8; 8] = b"XEPAYWL', wallet_file)
        self.assertIn("aes_encrypt_bytes", wallet_file)
        # A fresh salt and nonce for every save, a size limit for every read.
        self.assertIn("random_hex(SEAL_SALT_LEN)", wallet_file)
        self.assertIn("random_hex(SEAL_NONCE_LEN)", wallet_file)
        self.assertIn("MAX_WALLET_FILE_BYTES", wallet_file)
        # A readable file never replaces a sealed one.
        self.assertIn("the wallet file is sealed", wallet_file)
        # The passphrase is kept in memory only: it is set at unlock and dropped at lock/timeout.
        handlers = read("rpc/src/handlers/wallet.rs")
        self.assertIn("Wallet::remember_passphrase(Some(pass.clone()))", handlers)
        self.assertEqual(handlers.count("Wallet::remember_passphrase(None)"), 2)

    def test_the_data_directory_is_sealed_in_every_place_that_keeps_data(self):
        seal = read("node/src/seal.rs")
        self.assertIn('b"XEPAYSL', seal)
        self.assertIn("aes_encrypt_aad", seal)
        self.assertIn("random_hex(NONCE_LEN)", seal)
        # The node reads or makes the key before it opens any store.
        daemon = read("cmd/src/xepayd.rs")
        self.assertLess(
            daemon.index("xepay::seal::init("), daemon.index("storage::load_chain()")
        )
        self.assertIn("std::process::exit(1)", daemon[daemon.index("xepay::seal::init(") :])
        # Small files go through write_sealed / read_sealed ...
        for path in (
            "storage/src/blocks/undo.rs",
            "storage/src/blocks/reorg_journal.rs",
            "p2p/src/discovery/anchors.rs",
            "p2p/src/session/banman.rs",
        ):
            text = read(path)
            self.assertIn("write_sealed(", text, path)
            self.assertIn("read_sealed", text, path)
            self.assertNotIn("write_atomic(", text, path)
        storage = read("storage/src/mod.rs")
        self.assertEqual(storage.count("write_sealed("), 2)
        self.assertNotIn("write_atomic(", storage)
        # ... and the block records and the database values are sealed on every path.
        store = read("storage/src/blocks/block_store.rs")
        self.assertIn("seal_chain(BLOCK_AAD", store)
        self.assertIn("unseal_chain(BLOCK_AAD", store)
        self.assertIn("unseal_chain", read("storage/src/blocks/repair.rs"))
        kv = read("storage/src/kv/mod.rs")
        self.assertIn("self.sealed_batch(batch)?", kv)
        self.assertGreaterEqual(kv.count("self.open_value("), 3)

    def test_mempool_passes_of_inv_and_getdata_have_a_budget(self):
        network = read("p2p/src/network.rs")
        self.assertEqual(network.count("self.take_mempool_scan()"), 2)
        self.assertIn("MAX_MEMPOOL_SCANS_PER_SECOND", network)

    def test_getblock_shows_hex_and_not_raw_text(self):
        render = read("rpc/src/render.rs")
        for needle in ("fn text_hex", "fn tx_json", "fn block_json", "fn block_hex"):
            self.assertIn(needle, render)
        # the default view has no raw text field; verbosity 3 adds it
        self.assertIn('"note_hex"', render)
        self.assertIn("if readable {", render)
        chain = read("rpc/src/handlers/chain.rs")
        self.assertIn("render::block_json(", chain)
        self.assertIn("render::block_hex(", chain)
        self.assertNotIn('"transactions": block.transactions', chain)
        self.assertNotIn('"transactions": g.transactions,', chain)
        self.assertIn("verbosity must be 0, 1, 2 or 3", chain)
        self.assertIn("pub mod render;", read("rpc/src/rpc.rs"))
        self.assertIn("render.rs", read("rpc/README.md"))
        self.assertIn("[verbosity]", read("docs/RPC_API.md") + read("cmd/src/xepay.rs"))


if __name__ == "__main__":
    unittest.main()
