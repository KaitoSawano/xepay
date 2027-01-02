# Copyright (c) 2026 Aldianokto
# Distributed under the Apache License, see the accompanying
# file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.
"""The rich list (docs/RICH_LIST.md): wiring and the rules of the code.

The Rust tests are in tests/src/integration/rpc_richlist_test.rs; nothing here compiles Rust.
"""
import re
import unittest

from tests.src.repo.common import read


def percent(num, den):
    """The same whole-number percentage as `richlist::percent`."""
    if den == 0:
        return "0.00"
    hundredths = num * 10_000 // den
    return "%d.%02d" % (hundredths // 100, hundredths % 100)


class WiringTests(unittest.TestCase):
    def test_the_command_is_wired_everywhere(self):
        self.assertIn('"getrichlist" => self.m_getrichlist(req)', read("rpc/src/rpc.rs"))
        self.assertIn("fn m_getrichlist", read("rpc/src/handlers/richlist.rs"))
        self.assertIn("pub(super) mod richlist;", read("rpc/src/handlers/mod.rs"))
        self.assertIn("pub mod richlist;", read("rpc/src/rpc.rs"))
        for rel in ("cmd/src/xepay.rs", "man/src/xepay.1", "contrib/completions/bash/xepay",
                    "contrib/completions/zsh/_xepay", "contrib/completions/fish/xepay.fish",
                    "clients/python/xepay_rpc.py", "docs/RPC_API.md", "rpc/README.md"):
            with self.subTest(rel=rel):
                self.assertIn("getrichlist", read(rel))

    def test_the_rpc_file_has_no_handler_of_its_own(self):
        self.assertNotIn("fn m_getrichlist", read("rpc/src/rpc.rs"))


class RulesOfTheCodeTests(unittest.TestCase):
    def test_the_limit_is_in_the_documents(self):
        code = read("rpc/src/richlist.rs")
        limit = int(re.search(r"MAX_LIMIT: usize = (\d+)", code).group(1))
        default = int(re.search(r"DEFAULT_LIMIT: usize = (\d+)", code).group(1))
        self.assertIn("1 to %d" % limit, read("docs/RICH_LIST.md"))
        self.assertIn("default %d" % default, read("docs/RICH_LIST.md"))
        self.assertIn("1 to %d" % limit, read("docs/RPC_API.md"))

    def test_the_uncle_reward_divisor_is_the_one_of_the_rules(self):
        # the document says "subsidy / 32"; the code must take it from the block rules
        spec = read("consensus/src/spec.rs")
        self.assertRegex(spec, r"UNCLE_REWARD_DIVISOR: u64 = 32")
        self.assertIn("Block::uncle_reward_for", read("rpc/src/richlist.rs"))

    def test_the_sums_cannot_overflow_or_panic(self):
        code = read("rpc/src/richlist.rs")
        # the totals are 128 bit; the coins of one account are a saturating sum
        self.assertIn("saturating_add", code)
        self.assertNotIn(".unwrap()", code.split("#[cfg(test)]")[0])
        self.assertNotIn(".expect(", code.split("#[cfg(test)]")[0])

    def test_the_split_follows_the_maturity_rule_of_the_state(self):
        code = read("rpc/src/richlist.rs")
        self.assertIn("coinbase_maturity_at", code)
        self.assertIn("credited_at.saturating_add(maturity)", code)
        state = read("storage/src/accounts/state.rs")
        self.assertIn("current_height >= height.saturating_add(maturity)", state)
        self.assertIn("spendable", read("docs/RICH_LIST.md"))

    def test_the_answer_says_it_is_not_a_verdict(self):
        self.assertIn("not a verdict", read("docs/RICH_LIST.md"))
        self.assertIn("verdict", read("rpc/src/richlist.rs"))

    def test_percent_example_of_the_test_matches_the_rust_formula(self):
        # 2910 + 1690 of 6000 ALD: the value the Rust test expects
        self.assertEqual(percent(2910 + 1690, 6000), "76.66")
        self.assertEqual(percent(1, 3), "33.33")
        self.assertEqual(percent(5, 0), "0.00")

    def test_the_list_is_not_a_consensus_change(self):
        doc = read("docs/RICH_LIST.md")
        self.assertIn("needs no activation height", doc)
        # it only reads: nothing that writes the state or a block is called
        code = read("rpc/src/richlist.rs").split("#[cfg(test)]")[0]
        for writer in ("credit_reward", "update_account", "apply_transaction", "commit_block",
                       "rollback_block", "set_tip", "import_all"):
            with self.subTest(writer=writer):
                self.assertNotIn(writer, code)
        handler = read("rpc/src/handlers/richlist.rs")
        self.assertIn("blocking_read()", handler)
        self.assertNotIn("blocking_write", handler)


if __name__ == "__main__":
    unittest.main()
