# Copyright (c) 2026 Aldianokto
# Distributed under the Apache License, see the accompanying
# file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

"""Fixes found by reading the code again (no Rust is compiled here).

* the list of addresses is rebuilt with a set, not with `Vec::contains` (it was quadratic, and a
  reorganization did it while holding the write lock of the chain);
* a block that "cannot be judged yet" (E901) is not a reason to punish the peer that sent it.
"""

import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]


def read(rel):
    return (ROOT / rel).read_text(encoding="utf-8")


class AddressListTests(unittest.TestCase):
    def test_no_rebuild_loop_uses_vec_contains(self):
        # The two rebuilds after a reorganization and the one at start-up all call the helper.
        sync = read("p2p/src/relay/sync.rs")
        self.assertEqual(sync.count("crate::chain::addresses::of_chain(&chain.chain)"), 2)
        self.assertNotIn("addresses.contains(", sync)
        storage = read("storage/src/mod.rs")
        self.assertIn("crate::chain::addresses::collect(&chain.chain, seed)", storage)
        self.assertNotIn("chain.addresses.contains(", storage)

    def test_the_helper_is_wired_and_documented(self):
        self.assertIn("pub mod addresses;", read("chain/src/mod.rs"))
        self.assertIn("| `addresses.rs` |", read("chain/README.md"))
        src = read("chain/src/addresses.rs")
        self.assertIn("HashSet", src)
        self.assertNotIn(".contains(&", src.replace("seen.contains(address)", ""))
        self.assertIn("mod address_list_test;", read("tests/src/integration/mod.rs"))

    def test_first_appearance_order_model(self):
        # The same algorithm in Python, on the cases of address_list_test.rs.
        def collect(blocks, seed):
            out, seen = list(seed), set(seed)
            for miner, txs in blocks:
                for a in [miner] + [x for tx in txs if tx[0] not in ("COINBASE", "GENESIS") for x in tx]:
                    if a and a not in seen:
                        seen.add(a)
                        out.append(a)
            return out

        blocks = [
            ("miner1", [("alice", "bob")]),
            ("miner2", [("bob", "alice"), ("carol", "miner1")]),
            ("miner1", []),
        ]
        self.assertEqual(
            collect(blocks, ["GENESIS"]),
            ["GENESIS", "miner1", "alice", "bob", "miner2", "carol"],
        )


class PunishmentTests(unittest.TestCase):
    def test_e901_is_not_punished(self):
        net = read("p2p/src/network.rs")
        m = re.search(r"const STATE_MISMATCH_CODES: &\[&str\] = &\[(.*?)\];", net)
        self.assertIsNotNone(m)
        codes = re.findall(r'"(E\d+)"', m.group(1))
        self.assertIn("E901", codes)
        # and E901 is what the "branch not fully known yet" case returns
        self.assertIn('"E901"', read("p2p/src/relay/sync.rs"))


class SupplyIndexTests(unittest.TestCase):
    """The per-block supply check must not add the whole chain up (O(n^2) sync)."""

    def test_the_per_block_paths_use_the_running_total(self):
        self.assertIn("circulating_supply_fast()", read("chain/src/validation.rs"))
        self.assertIn("circulating_supply_fast()", read("rpc/src/handlers/mining.rs"))
        bc = read("chain/src/blockchain.rs")
        self.assertIn("pub fn circulating_supply_fast", bc)
        # validate_block must not call the plain sum any more
        val = read("chain/src/validation.rs")
        block = val[val.index("Verify total supply does not exceed MAX_MONEY"):]
        block = block[: block.index("Ok(())")]
        self.assertNotIn(".circulating_supply()", block)

    def test_the_whole_chain_check_and_the_tests_keep_the_plain_sum(self):
        self.assertIn("chain.circulating_supply()", read("chain/src/validation.rs"))
        self.assertIn("pub fn circulating_supply(&self)", read("chain/src/blockchain.rs"))

    def test_every_constructor_of_blockchain_sets_the_index(self):
        for rel in ("chain/src/blockchain.rs", "storage/src/mod.rs"):
            with self.subTest(rel=rel):
                self.assertIn("supply_index:", read(rel))


if __name__ == "__main__":
    unittest.main()
