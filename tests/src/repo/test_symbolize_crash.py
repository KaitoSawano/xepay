# Copyright (c) 2026 Aldianokto
# Distributed under the Apache License, see the accompanying
# file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.
"""scripts/src/symbolize-crash.py and the fault report of node/src/segv_trace.rs."""
import importlib.util
import os
import tempfile
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__)))))


def load():
    spec = importlib.util.spec_from_file_location("symbolize_crash", os.path.join(ROOT, "scripts", "src", "symbolize-crash.py"))
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


class SymbolizeTests(unittest.TestCase):
    def test_a_rust_name_loses_its_hash_and_keeps_its_path(self):
        m = load()
        self.assertEqual(m.demangle("_ZN4core3fmt5Write9write_fmt17h0123456789abcdefE"), "core::fmt::Write::write_fmt")
        self.assertEqual(m.demangle("main"), "main")

    def test_lookup_gives_the_function_and_the_offset(self):
        m = load()
        syms = [(0x1000, 0x100, "alpha"), (0x1100, 0x80, "beta")]
        self.assertEqual(m.lookup(syms, 0x1010), "alpha +0x10")
        self.assertEqual(m.lookup(syms, 0x1100), "beta +0x0")
        self.assertEqual(m.lookup(syms, 0x500), "?")
        self.assertEqual(m.lookup(syms, 0x1200), "? (after beta)")

    def test_the_last_report_wins_and_keeps_only_its_own_map(self):
        m = load()
        with tempfile.NamedTemporaryFile("w", suffix=".log", delete=False) as f:
            f.write("old FAULT signal=11 address=0x1 thread=a frames=1 0x10\n")
            f.write("FAULT-MAP 1000-2000 r-xp 00000000 08:01 7 /x/xepayd\n")
            f.write("FAULT signal=11 address=0x2 thread=b frames=2 0x20 0x30\n")
            f.write("FAULT-MAP 5000-6000 r-xp 00000000 08:01 7 /x/xepayd\n")
            path = f.name
        try:
            report, maps = m.last_report(path)
        finally:
            os.unlink(path)
        self.assertTrue(report.startswith("11 address=0x2 thread=b frames=2"))
        self.assertEqual(maps, ["5000-6000 r-xp 00000000 08:01 7 /x/xepayd"])

    def test_the_handler_is_installed_on_linux_only_and_after_the_panic_hook(self):
        with open(os.path.join(ROOT, "cmd", "src", "xepayd.rs"), encoding="utf-8") as f:
            src = f.read()
        self.assertLess(src.index("install_panic_hook();"), src.index("segv_trace::install();"))
        self.assertIn('#[cfg(target_os = "linux")]\n    xepay::node::segv_trace::install();', src)
        with open(os.path.join(ROOT, "node", "src", "mod.rs"), encoding="utf-8") as f:
            self.assertIn('#[cfg(target_os = "linux")]\npub mod segv_trace;', f.read())

    def test_32_bit_arm_does_not_link_to_the_unwind_macro(self):
        # On 32-bit ARM `_Unwind_GetIP` is a C macro, so linking to it fails (the armhf build did).
        with open(os.path.join(ROOT, "node", "src", "segv_trace.rs"), encoding="utf-8") as f:
            src = f.read()
        self.assertIn('#[cfg(not(target_arch = "arm"))]\n    fn _Unwind_GetIP', src)
        self.assertIn('#[cfg(target_arch = "arm")]\n    fn _Unwind_VRS_Get', src)
        self.assertEqual(src.count("_Unwind_GetIP(ctx)"), 1)


if __name__ == "__main__":
    unittest.main()
