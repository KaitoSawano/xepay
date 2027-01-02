# Copyright (c) 2026 Aldianokto
# Distributed under the Apache License, see the accompanying
# file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

"""The formulas in the documents must say what the code says.

The constants are read from the Rust source, the schedule is recomputed here, and the figures that the
documents quote are compared with the result. When a parameter changes, these tests name the document
that has to change with it.
"""

import re
import unittest

from tests.src.repo.common import exists, read


def const(path, name):
    """The integer value of `pub const NAME: type = value;` (underscores allowed)."""
    match = re.search(r"pub const %s:\s*\w+\s*=\s*([0-9_]+)\s*;" % re.escape(name), read(path))
    if match is None:
        raise AssertionError("%s not found in %s" % (name, path))
    return int(match.group(1).replace("_", ""))


SPEC = "consensus/src/spec.rs"
RULES = "consensus/src/rules.rs"


def schedule():
    """Reward of every era and the total the schedule pays, in ALD."""
    ald = const(SPEC, "ALD_PER_XEPC")
    reward = 15 * ald
    length = const(SPEC, "SUBSIDY_HALVING_INTERVAL")
    num = const(SPEC, "REWARD_REDUCTION_NUMERATOR")
    den = const(SPEC, "REWARD_REDUCTION_DENOMINATOR")
    total, eras = 0, []
    while reward > 0:
        eras.append(reward)
        total += reward * length
        reward = reward * num // den
    return eras, total, length


class ScheduleFiguresTests(unittest.TestCase):
    def test_the_supply_figures_of_the_documents_are_the_schedule(self):
        eras, total, length = schedule()
        ald = const(SPEC, "ALD_PER_XEPC")
        self.assertEqual(len(eras), 185, "the reward is 0 from era 185 on")
        self.assertEqual(total // ald, 779_999_957)
        self.assertLess(total, const(SPEC, "MAX_SUPPLY_XEPC") * ald)
        self.assertEqual(length, 5_200_000)
        for path in ("docs/SPECIFICATION.md", "docs/CONSENSUS.md"):
            text = read(path)
            self.assertIn("779,999,957.88", text, path)
            self.assertIn("5,200,000", text, path)
        self.assertEqual(total % ald, 88_000_000)                 # .88 XEPC

    def test_the_first_reduction_and_the_example_block(self):
        eras, _, length = schedule()
        ald = const(SPEC, "ALD_PER_XEPC")
        self.assertEqual(eras[1], 13 * ald + ald // 2)          # 13.5 XEPC, quoted in SPECIFICATION.md
        self.assertEqual(48_922 // length, 0)                     # the worked example
        self.assertEqual(48_923 * 15, 733_845)
        text = read("docs/SPECIFICATION.md")
        self.assertIn("733,845", text)
        self.assertIn("13.5 XEPC", text)

    def test_the_uncle_and_maturity_figures(self):
        self.assertEqual(const(SPEC, "UNCLE_REWARD_DIVISOR"), 32)
        self.assertEqual(const(RULES, "MAX_UNCLES_PER_BLOCK"), 2)
        self.assertEqual(const(RULES, "MAX_UNCLE_DEPTH"), 6)
        self.assertEqual(const(RULES, "COINBASE_MATURITY"), 100)
        text = read("docs/CONSENSUS.md")
        for needle in ("floor(s / 32)", "<= 6", "COINBASE_MATURITY", "h + 100"):
            self.assertIn(needle, text)


class DifficultyFiguresTests(unittest.TestCase):
    def test_the_window_and_the_expected_time(self):
        window = const(SPEC, "DIFFICULTY_ADJUST_INTERVAL")
        spacing = const(SPEC, "POW_TARGET_SPACING_SECS")
        self.assertEqual((window, spacing, window * spacing), (2_400, 15, 36_000))
        text = read("docs/CONSENSUS.md")
        self.assertIn("I * T", text)
        self.assertIn("36,000 s", text)
        self.assertIn("clamp( floor(actual * 256 / expected),  64,  1024 )", text)

    def test_the_retarget_heights_named_in_the_documents(self):
        window = const(SPEC, "DIFFICULTY_ADJUST_INTERVAL")
        xephash = const(RULES, "XEPHASH_ACTIVATION_MAIN")
        self.assertEqual(xephash, 60_000)
        before = [h for h in range(window, xephash, window)]
        self.assertEqual((before[0], before[-1], len(before)), (2_400, 57_600, 24))
        self.assertEqual(xephash + window, 62_400)
        text = read("docs/CONSENSUS.md")
        self.assertIn("2,400, 4,800, ..., 57,600", text)
        self.assertIn("62,400", text)
        self.assertEqual(const(RULES, "STATE_ROOT_ACTIVATION_MAIN"), 50_000)

    def test_the_genesis_difficulty_figures(self):
        def target(nbits):
            exp, mant = nbits >> 24, nbits & 0x7FFFFF
            return mant >> (8 * (3 - exp)) if exp <= 3 else mant * 256 ** (exp - 3)

        self.assertEqual(2 ** 256 // (target(0x1E0FFFF0) + 1), 1_048_592)
        self.assertEqual(2 ** 256 // (target(0x207FFFFF) + 1), 2)
        self.assertEqual(round(1_048_592 / 15), 69_906)
        text = read("docs/HARD_FORK_ED25519.md")
        self.assertIn("1,048,592", text)
        self.assertIn("69.9 kH/s", text)

    def test_the_recovery_table_follows_the_closed_form(self):
        """docs/DIFFICULTY_AUDIT.md, section 3: windows and days until the block time is within 25 %."""
        rows = {0.5: (1, 0.8), 0.25: (1, 1.7), 0.1: (2, 5.2), 0.05: (2, 10.4), 0.01: (4, 55.3), 0.001: (5, 555.0)}
        for f, (windows, days) in rows.items():
            ease, seconds, k = 1.0, 0.0, 0
            while True:
                k += 1
                duration = 36_000 / (f * ease)
                seconds += duration
                ease *= min(duration / 36_000, 4.0)
                if f * ease >= 0.8 - 1e-9:
                    break
            self.assertEqual(k, windows, f)
            self.assertAlmostEqual(seconds / 86_400, days, delta=0.06, msg=f)
        self.assertIn("f * E_k >= 0.8", read("docs/DIFFICULTY_AUDIT.md"))


class WireFiguresTests(unittest.TestCase):
    def test_the_scoring_and_the_fingerprint_marker(self):
        text = read("docs/P2P_NETWORK.md")
        for needle in ("seconds_since_update / 30", "hex16(net_fp)", "USER_AGENT", "first 4 bytes of SHA3-256( SHA3-256(payload) )"):
            self.assertIn(needle, text)
        handshake = read("p2p/src/session/handshake.rs")
        self.assertIn('"[net="', handshake)
        self.assertIn('",rules="', handshake)

    def test_the_transaction_digest_names_the_same_fields_as_the_code(self):
        text = read("docs/KEY_ROTATION.md")
        code = read("chain/src/types/transaction.rs")
        self.assertIn("XEPAY_TX_V1", code)
        self.assertIn("XEPAY_TX_V1", text)
        self.assertIn('"XEPAY_KDF_V1"', text)
        self.assertIn("XEPAY_KDF_V1", read("crypto/src/ed25519/mod.rs"))


class NoSeparateMathFileTests(unittest.TestCase):
    def test_the_formulas_live_in_the_documents_they_belong_to(self):
        self.assertFalse(exists("docs/PROTOCOL_MATH.md"))
        for path in ("docs/CONSENSUS.md", "docs/SPECIFICATION.md", "docs/KEY_ROTATION.md", "docs/TXPOOL.md",
                     "docs/XEPHASH.md", "docs/P2P_NETWORK.md", "docs/P2P_ENCRYPTION.md", "docs/WALLET.md",
                     "docs/STRATUM.md", "docs/CHECKPOINTS.md", "docs/REORG_DEPTH_LIMIT.md",
                     "docs/CRASH_RECOVERY.md", "docs/LIGHT_CLIENT_PROOFS.md", "docs/ADDRESS_INDEX.md",
                     "docs/GENESIS_AND_RULES.md", "docs/TIMESTAMP_AUDIT.md", "docs/DIFFICULTY_AUDIT.md"):
            self.assertIn("```text", read(path), path + " has no formula block")


if __name__ == "__main__":
    unittest.main()
