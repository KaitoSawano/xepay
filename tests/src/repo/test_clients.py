# Copyright (c) 2026 Aldianokto
# Distributed under the Apache License, see the accompanying
# file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

"""Tests of the Python client in clients/python (xepay_rpc.py and the examples).

The client talks to a stand-in node (tests/src/repo/fake_node.py) that follows the protocol of
rpc/src/rpc.rs. Some checks read the Rust source, so the client cannot silently drift away from the
node: the list of methods, the amount rules, the data directory and the login.
"""

import base64
import importlib.util
import io
import json
import random
import re
import socket
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path

from tests.src.repo.common import ROOT, read, read_rpc
from tests.src.repo.fake_node import FakeNode

CLIENT_DIR = ROOT / "clients" / "python"


def load_module(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


x = load_module("xepay_rpc", CLIENT_DIR / "xepay_rpc.py")
U64_MAX = 2**64 - 1


def run(function, *args, **kwargs):
    out, err = io.StringIO(), io.StringIO()
    with redirect_stdout(out), redirect_stderr(err):
        try:
            code = function(*args, **kwargs)
        except SystemExit as exit_:
            code = exit_.code
    return code, out.getvalue(), err.getvalue()


def closed_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


# ---------------------------------------------------------------------------------------------
# Amounts
# ---------------------------------------------------------------------------------------------

class AmountTests(unittest.TestCase):
    VALID = {
        "1": 100_000_000, "1.5": 150_000_000, "0.00000001": 1, "0": 0, "0.0": 0, "007": 700_000_000,
        "1.": 100_000_000, ".5": 50_000_000, " 2 ": 200_000_000, "1.12345678": 112_345_678,
        "184467440737.09551615": U64_MAX, "00184467440737.09551615": U64_MAX,
        "1\u00a0": 100_000_000, "\u30001.5\u2003": 150_000_000, "\t2\n": 200_000_000,
    }
    INVALID = ["", " ", ".", "-1", "-0", "+1", "1.+5", "1,5", "1e5", "1.2.3", "1 .5", "0x10", "abc",
               "1.123456789", "184467440737.09551616", "184467440738", "99999999999999999999999",
               "\u0661", "\x1c1", "\x1f1", "1_0", "1\n2", "--1", "- 1", "NaN", "inf"]

    def test_valid_amounts(self):
        for text, expected in self.VALID.items():
            self.assertEqual(x.parse_xepc(text), expected, repr(text))

    def test_invalid_amounts(self):
        for text in self.INVALID:
            with self.assertRaises(ValueError, msg=repr(text)):
                x.parse_xepc(text)

    def test_only_text_and_int_are_amounts(self):
        self.assertEqual(x.parse_xepc(7), 700_000_000)
        for bad in (1.5, None, True, [], b"1"):
            with self.assertRaises(ValueError, msg=repr(bad)):
                x.parse_xepc(bad)

    def test_format(self):
        self.assertEqual(x.format_xepc(0), "0.00000000")
        self.assertEqual(x.format_xepc(1), "0.00000001")
        self.assertEqual(x.format_xepc(150_000_000), "1.50000000")
        self.assertEqual(x.format_xepc(U64_MAX), "184467440737.09551615")
        for bad in (-1, U64_MAX + 1):
            with self.assertRaises(ValueError):
                x.format_xepc(bad)
        for bad in (1.0, "1", None, True):
            with self.assertRaises(TypeError):
                x.format_xepc(bad)

    def test_round_trip(self):
        rng = random.Random(7)
        values = [0, 1, 99_999_999, 100_000_000, U64_MAX, U64_MAX - 1] + [rng.randrange(0, U64_MAX) for _ in range(500)]
        for value in values:
            self.assertEqual(x.parse_xepc(x.format_xepc(value)), value)

    def test_agrees_with_the_rust_unit_tests(self):
        """The cases that the Rust tests assert for parse_xepc give the same answer here."""
        checked = 0
        for path in (ROOT / "tests" / "src" / "integration").glob("*.rs"):
            text = path.read_text(encoding="utf-8")
            for literal in re.findall(r'parse_xepc\("([^"]*)"\)(?:\.is_err\(\)\)|\.expect_err\()', text):
                with self.assertRaises(ValueError, msg=literal):
                    x.parse_xepc(literal)
                checked += 1
            for literal, number in re.findall(r'assert_eq!\(parse_xepc\("([^"]*)"\)\.unwrap\(\), ([0-9_]+)\)', text):
                self.assertEqual(x.parse_xepc(literal), int(number.replace("_", "")), literal)
                checked += 1
        self.assertGreaterEqual(checked, 5, "the Rust tests have fewer parse_xepc cases than expected")

    def test_the_rules_of_the_node_are_still_what_the_client_assumes(self):
        utils = read("node/src/utils.rs")
        self.assertIn("100_000_000", utils)
        self.assertIn("frac_str.len() > 8", utils)
        self.assertIn('starts_with(\'-\')', utils)
        self.assertIn('format!("{}.{:08}", whole, frac)', utils)


# ---------------------------------------------------------------------------------------------
# Data directory and configuration
# ---------------------------------------------------------------------------------------------

class DatadirTests(unittest.TestCase):
    HOME = {"HOME": "/home/ann"}

    def test_unix(self):
        self.assertEqual(x.default_datadir("main", "unix", self.HOME), Path("/home/ann/.xepay"))
        self.assertEqual(x.default_datadir("test", "unix", self.HOME), Path("/home/ann/.xepay-testnet"))
        self.assertEqual(x.default_datadir("regtest", "unix", self.HOME), Path("/home/ann/.xepay-regtest"))

    def test_macos(self):
        none = lambda p: False
        self.assertEqual(x.default_datadir("main", "macos", self.HOME, none),
                         Path("/home/ann/Library/Application Support/Xepay"))
        self.assertEqual(x.default_datadir("test", "macos", self.HOME, none),
                         Path("/home/ann/Library/Application Support/Xepay-testnet"))

    def test_windows(self):
        env = {"USERPROFILE": "C:/Users/ann", "APPDATA": "C:/Users/ann/AppData/Roaming"}
        none = lambda p: False
        self.assertEqual(x.default_datadir("main", "windows", env, none), Path("C:/Users/ann/AppData/Roaming/Xepay"))
        self.assertEqual(x.default_datadir("regtest", "windows", env, none),
                         Path("C:/Users/ann/AppData/Roaming/Xepay-regtest"))
        self.assertEqual(x.default_datadir("main", "windows", {"USERPROFILE": "C:/Users/ann"}, none),
                         Path("C:/Users/ann/AppData/Roaming/Xepay"))

    def test_an_old_folder_is_kept_until_the_new_one_exists(self):
        legacy = Path("/home/ann/.xepay")
        native = Path("/home/ann/Library/Application Support/Xepay")
        self.assertEqual(x.default_datadir("main", "macos", self.HOME, lambda p: p == legacy), legacy)
        self.assertEqual(x.default_datadir("main", "macos", self.HOME, lambda p: p in (legacy, native)), native)
        self.assertEqual(x.default_datadir("main", "macos", self.HOME, lambda p: p == native), native)

    def test_environment_variable_wins(self):
        env = dict(self.HOME, XEPC_DATADIR="/data/xepay")
        for platform in ("unix", "macos", "windows"):
            self.assertEqual(x.default_datadir("main", platform, env), Path("/data/xepay"))

    def test_without_a_home_folder_the_working_directory_is_used(self):
        self.assertEqual(x.default_datadir("main", "unix", {}), Path(".xepay"))

    def test_bad_arguments(self):
        with self.assertRaises(ValueError):
            x.default_datadir("mainnet", "unix", self.HOME)
        with self.assertRaises(ValueError):
            x.default_datadir("main", "plan9", self.HOME)

    def test_names_and_ports_match_the_node(self):
        spec = read("consensus/src/spec.rs")
        for network, (port, folder) in x.NETWORKS.items():
            upper = network.upper()
            self.assertIn("pub const DEFAULT_RPC_PORT_%s: u16 = %d;" % (upper, port), spec)
        text = read("consensus/src/spec.rs")
        for _, (_, folder) in x.NETWORKS.items():
            self.assertIn('"%s"' % folder, text, folder)
        self.assertIn('pub const COOKIE_FILE: &str = "%s";' % x.COOKIE_FILE, read("node/src/datadir.rs"))
        self.assertIn('pub const CONFIG_FILE: &str = "%s";' % x.CONFIG_FILE, read("node/src/datadir.rs"))


class ConfigTests(unittest.TestCase):
    def test_defaults(self):
        cfg = x.parse_config("")
        self.assertEqual((cfg["network"], cfg["rpc_addr"], cfg["rpc_user"], cfg["rpc_password"]),
                         ("main", "127.0.0.1:7554", "", ""))

    def test_keys(self):
        cfg = x.parse_config('# comment\n\nrpcuser = ann\nrpcpassword="secret pass"\nrpcport=9000\nnoise\nunknown=1\n')
        self.assertEqual(cfg["rpc_user"], "ann")
        self.assertEqual(cfg["rpc_password"], "secret pass")
        self.assertEqual(cfg["rpc_addr"], "127.0.0.1:9000")

    def test_network_sets_the_default_port_and_later_lines_win(self):
        self.assertEqual(x.parse_config("network=test\n")["rpc_addr"], "127.0.0.1:12254")
        self.assertEqual(x.parse_config("network=regtest\n")["rpc_addr"], "127.0.0.1:18443")
        self.assertEqual(x.parse_config("network=test\nrpcport=1234\n")["rpc_addr"], "127.0.0.1:1234")
        # network after rpcport resets the port, as in the node
        self.assertEqual(x.parse_config("rpcport=1234\nnetwork=test\n")["rpc_addr"], "127.0.0.1:12254")
        self.assertEqual(x.parse_config("network=bogus\n")["network"], "main")

    def test_rpcbind(self):
        self.assertEqual(x.parse_config("rpcbind=127.0.0.2\n")["rpc_addr"], "127.0.0.2:7554")
        self.assertEqual(x.parse_config("rpcport=9\nrpcbind=127.0.0.2\n")["rpc_addr"], "127.0.0.2:9")
        self.assertEqual(x.parse_config("rpcbind=127.0.0.1:8000\n")["rpc_addr"], "127.0.0.1:8000")
        self.assertEqual(x.parse_config("rpcbind=::1\n")["rpc_addr"], "[::1]:7554")
        self.assertEqual(x.parse_config("rpcbind=localhost:7000\nrpcport=7001\n")["rpc_addr"], "localhost:7001")

    def test_config_keys_exist_in_the_node(self):
        config = read("node/src/config.rs")
        for key in ("network", "rpcport", "rpcuser", "rpcpassword", "rpcbind"):
            self.assertIn('"%s"' % key, config)


# ---------------------------------------------------------------------------------------------
# The client against a stand-in node
# ---------------------------------------------------------------------------------------------

class ClientTests(unittest.TestCase):
    def setUp(self):
        self.node = FakeNode()
        self.node.__enter__()
        self.addCleanup(self.node.__exit__)
        self.rpc = x.XepayRpc(self.node.address, cookie=self.node.cookie, timeout=5)

    # --- calls ---------------------------------------------------------------------------------

    def test_call_returns_the_result_and_sends_the_documented_request(self):
        self.node.results["getblockcount"] = 42
        self.assertEqual(self.rpc.call("getblockcount"), 42)
        command, path, headers = self.node.requests[-1]
        self.assertEqual((command, path), ("POST", "/"))
        self.assertEqual(headers["Content-Type"], "application/json")
        self.assertEqual(headers["Authorization"], self.node.cookie)
        self.assertEqual(self.node.calls[-1][:2], ("getblockcount", []))

    def test_methods_are_attributes_and_pass_their_parameters(self):
        self.node.results["getblockhash"] = "ab" * 32
        self.assertEqual(self.rpc.getblockhash(5), "ab" * 32)
        self.assertEqual(self.node.calls[-1][:2], ("getblockhash", [5]))
        self.node.results["generatetoaddress"] = ["h1"]
        self.rpc.generatetoaddress(1, "Xaddr")
        self.assertEqual(self.node.calls[-1][:2], ("generatetoaddress", [1, "Xaddr"]))

    def test_every_method_name_works(self):
        for name in x.METHODS:
            self.node.results[name] = name
            self.assertEqual(getattr(self.rpc, name)(), name)

    def test_unicode_and_large_parameters(self):
        text = "caf\u00e9 \u4f60\u597d " + "x" * 100_000
        self.node.results["sendmessage"] = lambda params: params[0]
        self.assertEqual(self.rpc.sendmessage(text), text)

    def test_structured_parameters(self):
        block = {"index": 1, "transactions": [{"a": [1, 2, {"b": None}]}]}
        self.node.results["submitblock"] = lambda params: params[0]
        self.assertEqual(self.rpc.submitblock(block), block)

    def test_an_error_of_the_node(self):
        self.node.errors["getblock"] = "block not found"
        with self.assertRaises(x.RpcResponseError) as raised:
            self.rpc.getblock("00")
        error = raised.exception
        self.assertEqual((error.message, error.method, error.status), ("block not found", "getblock", 200))
        self.assertIn("getblock", str(error))
        self.assertIsInstance(error, x.RpcError)

    def test_unknown_method(self):
        with self.assertRaises(x.RpcResponseError) as raised:
            self.rpc.call("nosuchmethod")
        self.assertEqual(raised.exception.message, "unknown method")

    def test_bad_requests_never_reach_the_network(self):
        for bad in ("", "GetInfo", "get info", "get-info", "getinfo\n", "\ngetinfo", "../x", None, 5):
            with self.assertRaises(ValueError, msg=repr(bad)):
                self.rpc.call(bad)
        with self.assertRaises(TypeError):
            self.rpc.call("getbalance", 1.5)
        with self.assertRaises(ValueError):
            self.rpc.call("submitblock", {"x": float("nan")})
        with self.assertRaises(ValueError):
            self.rpc.call("submitblock", object())
        self.assertEqual(self.node.requests, [])

    # --- login ---------------------------------------------------------------------------------

    def test_wrong_cookie_is_an_auth_error(self):
        rpc = x.XepayRpc(self.node.address, cookie="__cookie__:wrong")
        with self.assertRaises(x.RpcAuthError) as raised:
            rpc.getinfo()
        self.assertIn("authentication", str(raised.exception))

    def test_no_login_is_an_auth_error(self):
        with self.assertRaises(x.RpcAuthError):
            x.XepayRpc(self.node.address).getinfo()

    def test_user_and_password(self):
        self.node.basic = "Basic " + base64.b64encode(b"ann:s3cret").decode()
        self.node.results["getinfo"] = {"ok": 1}
        rpc = x.XepayRpc(self.node.address, user="ann", password="s3cret")
        self.assertEqual(rpc.getinfo(), {"ok": 1})
        self.assertEqual(self.node.calls[-1][2], "Basic YW5uOnMzY3JldA==")
        with self.assertRaises(x.RpcAuthError):
            x.XepayRpc(self.node.address, user="ann", password="other").getinfo()

    def test_login_format_is_the_one_of_the_node(self):
        self.assertEqual(x._basic_header("user", "pass"), "Basic dXNlcjpwYXNz")
        self.assertIn('"Basic {}"', read("rpc/src/auth.rs"))
        self.assertIn('format!("{}:{}", user, password)', read("rpc/src/auth.rs"))

    def test_cookie_is_trimmed(self):
        self.node.results["getinfo"] = 1
        self.assertEqual(x.XepayRpc(self.node.address, cookie="  %s\n" % self.node.cookie).getinfo(), 1)

    def test_login_arguments_are_checked(self):
        address = "127.0.0.1:7554"
        for kwargs in ({"cookie": "c", "user": "u", "password": "p"}, {"user": "u"}, {"password": "p"},
                       {"user": "a:b", "password": "p"}, {"user": "", "password": "p"}, {"cookie": "  "},
                       {"timeout": 0}, {"timeout": -1}, {"cookie": "c", "timeout": None}):
            with self.assertRaises(ValueError, msg=str(kwargs)):
                x.XepayRpc(address, **kwargs)

    def test_the_login_is_never_in_repr_or_errors(self):
        self.assertNotIn(self.node.cookie, repr(self.rpc))
        rpc = x.XepayRpc(self.node.address, user="ann", password="topsecret")
        self.assertNotIn("topsecret", repr(rpc))
        with self.assertRaises(x.RpcAuthError) as raised:
            rpc.getinfo()
        self.assertNotIn("topsecret", str(raised.exception))

    # --- addresses -----------------------------------------------------------------------------

    def test_only_loopback_addresses_without_allow_remote(self):
        for good in ("127.0.0.1:7554", "127.1.2.3:7554", "localhost:7554", "[::1]:7554"):
            x.XepayRpc(good, cookie="c")
        for bad in ("192.168.1.5:7554", "10.0.0.1:7554", "example.com:7554", "0.0.0.0:7554", "127.0.0.1.evil.com:7554"):
            with self.assertRaises(ValueError, msg=bad):
                x.XepayRpc(bad, cookie="c")
        x.XepayRpc("192.168.1.5:7554", cookie="c", allow_remote=True)

    def test_malformed_addresses(self):
        for bad in ("", "7554", "localhost", "127.0.0.1:", "127.0.0.1:0", "127.0.0.1:65536", "127.0.0.1:abc",
                    "[::1]", "http://127.0.0.1:7554", "127.0.0.1:7554/x", "a:b:c"):
            with self.assertRaises(ValueError, msg=repr(bad)):
                x.XepayRpc(bad, cookie="c", allow_remote=True)

    # --- failures of the connection ------------------------------------------------------------

    def test_nobody_listens(self):
        rpc = x.XepayRpc("127.0.0.1:%d" % closed_port(), cookie="c", timeout=2)
        with self.assertRaises(x.RpcConnectionError):
            rpc.getinfo()

    def test_timeout(self):
        self.node.delay = 1.0
        rpc = x.XepayRpc(self.node.address, cookie=self.node.cookie, timeout=0.2)
        with self.assertRaises(x.RpcConnectionError):
            rpc.getinfo()

    def test_connection_cut_without_an_answer(self):
        self.node.cut = True
        with self.assertRaises(x.RpcConnectionError):
            self.rpc.getinfo()

    def test_answers_that_are_not_xepay_answers(self):
        cases = {
            "html": (200, b"<html>hello</html>"),
            "empty": (200, b""),
            "list": (200, b"[1,2]"),
            "no ok": (200, b'{"result": 1}'),
            "ok not bool": (200, b'{"ok": 1, "result": 1}'),
            "bad utf8": (200, b"\xff\xfe{}"),
            "401 html": (401, b"Unauthorized"),
            "500 html": (500, b"<h1>oops</h1>"),
            "ok with 400": (400, b'{"ok": true, "result": 1, "error": ""}'),
        }
        for label, raw in cases.items():
            self.node.raw = raw
            with self.assertRaises(x.RpcProtocolError, msg=label):
                self.rpc.getinfo()

    def test_error_statuses_with_a_json_body(self):
        self.node.raw = (400, b'{"ok": false, "result": null, "error": "invalid request"}')
        with self.assertRaises(x.RpcResponseError) as raised:
            self.rpc.getinfo()
        self.assertEqual((raised.exception.message, raised.exception.status), ("invalid request", 400))
        self.node.raw = (503, b'{"ok": false, "result": null, "error": "too many RPC connections"}')
        with self.assertRaises(x.RpcResponseError) as raised:
            self.rpc.getinfo()
        self.assertEqual(raised.exception.status, 503)
        self.node.raw = (401, b'{"ok": false, "result": null, "error": "RPC authentication failed"}')
        with self.assertRaises(x.RpcAuthError):
            self.rpc.getinfo()

    def test_error_without_text(self):
        self.node.raw = (200, b'{"ok": false, "result": null, "error": ""}')
        with self.assertRaises(x.RpcResponseError) as raised:
            self.rpc.getinfo()
        self.assertTrue(raised.exception.message)

    def test_a_huge_answer_is_refused(self):
        original = x.MAX_RESPONSE_BYTES
        x.MAX_RESPONSE_BYTES = 1000
        self.addCleanup(setattr, x, "MAX_RESPONSE_BYTES", original)
        self.node.huge = 5000
        with self.assertRaises(x.RpcProtocolError):
            self.rpc.getinfo()

    def test_a_null_result_is_a_valid_answer(self):
        self.node.results["walletlock"] = None
        self.assertIsNone(self.rpc.walletlock())

    # --- helpers -------------------------------------------------------------------------------

    def params(self):
        return self.node.calls[-1][1]

    def test_send_to_address(self):
        self.node.results["sendtoaddress"] = "txid"
        self.assertEqual(self.rpc.send_to_address("1.5", "Xto"), "txid")
        self.assertEqual(self.params(), ["1.5", "Xto"])
        self.rpc.send_to_address(2, "Xto")
        self.assertEqual(self.params(), ["2", "Xto"])
        self.rpc.send_to_address("sendall", "Xto")
        self.assertEqual(self.params(), ["sendall", "Xto"])
        self.rpc.send_to_address("1", "Xto", fee=5000)
        self.assertEqual(self.params(), ["1", "Xto", None, 5000], "no from address is sent as null, never as ''")
        self.rpc.send_to_address("1", "Xto", from_address="Xfrom")
        self.assertEqual(self.params(), ["1", "Xto", "Xfrom"])
        self.rpc.send_to_address("1", "Xto", "Xfrom", 7)
        self.assertEqual(self.params(), ["1", "Xto", "Xfrom", 7])

    def test_send_to_address_refuses_bad_values_before_sending(self):
        before = len(self.node.requests)
        with self.assertRaises(TypeError):
            self.rpc.send_to_address(1.5, "Xto")
        for fee in (-1, 1.5, "5000", True, U64_MAX + 1):
            with self.assertRaises(ValueError, msg=repr(fee)):
                self.rpc.send_to_address("1", "Xto", fee=fee)
        self.assertEqual(len(self.node.requests), before)

    def test_send_message_and_get_messages(self):
        self.node.results["sendmessage"] = "txid"
        self.node.results["getmessages"] = []
        self.rpc.send_message("hello")
        self.assertEqual(self.params(), ["hello"])
        self.rpc.send_message("hello", fee=9)
        self.assertEqual(self.params(), ["hello", None, 9])
        self.rpc.send_message("hello", "Xfrom", 9)
        self.assertEqual(self.params(), ["hello", "Xfrom", 9])
        self.rpc.get_messages()
        self.assertEqual(self.params(), [None])
        self.rpc.get_messages("Xaddr")
        self.assertEqual(self.params(), ["Xaddr"])
        self.rpc.get_messages(None, 10, 20)
        self.assertEqual(self.params(), [None, 10, 20])
        self.rpc.get_messages("Xaddr", end_height=20)
        self.assertEqual(self.params(), ["Xaddr", 0, 20])
        for bad in ({"start_height": -1}, {"end_height": "20"}, {"start_height": 1.0}):
            with self.assertRaises(ValueError):
                self.rpc.get_messages(None, **bad)

    def test_balance(self):
        self.node.results["getbalance"] = {"address": "Xa", "balance_ald": "150000000", "mature_balance_ald": "100"}
        self.assertEqual(self.rpc.balance_ald("Xa"), 150_000_000)
        self.assertEqual(self.params(), ["Xa"])
        self.assertEqual(self.rpc.balance_ald("Xa", mature=True), 100)
        self.node.results["getbalance"] = {"wallet_total_balance_ald": "7", "addresses": 1}
        self.assertEqual(self.rpc.balance_ald(), 7)
        self.assertEqual(self.params(), [])
        requests = len(self.node.requests)
        with self.assertRaises(ValueError):
            self.rpc.balance_ald(mature=True)
        self.assertEqual(len(self.node.requests), requests)

    def test_balance_with_a_wrong_answer(self):
        for answer in (None, 5, "7", {}, {"balance_ald": "-1"}, {"balance_ald": "1.5"}, {"balance_ald": "01"},
                       {"balance_ald": str(U64_MAX + 1)}, {"balance_ald": True}, {"balance_ald": 1.5}):
            self.node.results["getbalance"] = answer
            with self.assertRaises(x.RpcProtocolError, msg=repr(answer)):
                self.rpc.balance_ald("Xa")


class FromDatadirTests(unittest.TestCase):
    def setUp(self):
        self.node = FakeNode()
        self.node.__enter__()
        self.addCleanup(self.node.__exit__)
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.dir = Path(self._tmp.name)
        self.node.results["getblockcount"] = 9

    def port_conf(self, extra=""):
        (self.dir / "xepay.conf").write_text("rpcport=%d\n%s" % (self.node.port, extra))

    def test_cookie_from_the_data_directory(self):
        (self.dir / ".cookie").write_text(self.node.cookie + "\n")
        self.port_conf()
        rpc = x.XepayRpc.from_datadir(datadir=self.dir, timeout=5)
        self.assertEqual(rpc.getblockcount(), 9)

    def test_login_from_the_config_file(self):
        self.node.basic = "Basic " + base64.b64encode(b"ann:pw").decode()
        self.port_conf("rpcuser=ann\nrpcpassword=pw\n")
        (self.dir / ".cookie").write_text("__cookie__:stale")
        rpc = x.XepayRpc.from_datadir(datadir=self.dir, timeout=5)
        self.assertEqual(rpc.getblockcount(), 9, "rpcpassword is preferred to the cookie")

    def test_no_cookie_no_login(self):
        with self.assertRaises(x.RpcAuthError) as raised:
            x.XepayRpc.from_datadir(datadir=self.dir)
        self.assertIn(".cookie", str(raised.exception))

    def test_empty_cookie(self):
        (self.dir / ".cookie").write_text("  \n")
        with self.assertRaises(x.RpcAuthError):
            x.XepayRpc.from_datadir(datadir=self.dir)

    def test_environment_selects_the_folder_and_the_conf(self):
        (self.dir / ".cookie").write_text(self.node.cookie)
        (self.dir / "other.conf").write_text("rpcport=%d\n" % self.node.port)
        env = {"XEPC_DATADIR": str(self.dir), "XEPAY_CONF": "other.conf"}
        rpc = x.XepayRpc.from_datadir(environ=env, timeout=5)
        self.assertEqual(rpc.getblockcount(), 9)

    def test_network_chooses_the_default_port(self):
        (self.dir / ".cookie").write_text("c")
        self.assertEqual(x.XepayRpc.from_datadir(datadir=self.dir).port, 7554)
        self.assertEqual(x.XepayRpc.from_datadir(datadir=self.dir, network="test").port, 12254)
        self.assertEqual(x.XepayRpc.from_datadir(datadir=self.dir, network="regtest").port, 18443)
        (self.dir / "xepay.conf").write_text("network=test\n")
        self.assertEqual(x.XepayRpc.from_datadir(datadir=self.dir).port, 12254)
        (self.dir / "xepay.conf").write_text("rpcport=4321\n")
        self.assertEqual(x.XepayRpc.from_datadir(datadir=self.dir, network="test").port, 4321,
                         "a port in the file is not overruled")
        with self.assertRaises(ValueError):
            x.XepayRpc.from_datadir(datadir=self.dir, network="mainnet")

    def test_a_remote_address_in_the_config_is_refused(self):
        (self.dir / ".cookie").write_text("c")
        (self.dir / "xepay.conf").write_text("rpcbind=192.168.1.5\n")
        with self.assertRaises(ValueError):
            x.XepayRpc.from_datadir(datadir=self.dir)

    def test_broken_config_file_is_ignored_like_the_node_does(self):
        (self.dir / ".cookie").write_text("c")
        (self.dir / "xepay.conf").write_bytes(b"\xff\xfe\x00 not utf8")
        self.assertEqual(x.XepayRpc.from_datadir(datadir=self.dir).port, 7554)


class CommandLineTests(unittest.TestCase):
    def setUp(self):
        self.node = FakeNode()
        self.node.__enter__()
        self.addCleanup(self.node.__exit__)
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.dir = Path(self._tmp.name)
        (self.dir / ".cookie").write_text(self.node.cookie)
        (self.dir / "xepay.conf").write_text("rpcport=%d\n" % self.node.port)

    def test_prints_the_result_as_json(self):
        self.node.results["getblockcount"] = 12
        code, out, err = run(x.main, ["--datadir", str(self.dir), "getblockcount"])
        self.assertEqual((code, json.loads(out)), (0, 12), err)

    def test_whole_numbers_are_sent_as_numbers_and_the_rest_as_text(self):
        self.node.results["getmessages"] = []
        run(x.main, ["--datadir", str(self.dir), "getmessages", "Xaddr", "10", "007", "18446744073709551616"])
        self.assertEqual(self.node.calls[-1][1], ["Xaddr", 10, "007", "18446744073709551616"])

    def test_errors_give_exit_code_1_and_no_traceback(self):
        code, out, err = run(x.main, ["--datadir", str(self.dir), "nosuchmethod"])
        self.assertEqual(code, 1)
        self.assertIn("unknown method", err)
        self.assertNotIn("Traceback", err)
        code, out, err = run(x.main, ["--datadir", str(self.dir / "missing"), "getinfo"])
        self.assertEqual(code, 1)

    def test_usage(self):
        for argv in ([], ["--bogus"], ["--network"], ["--datadir"]):
            code, out, err = run(x.main, argv)
            self.assertEqual(code, 2, argv)
            self.assertIn("usage", err)


class ExampleTests(unittest.TestCase):
    EXAMPLES = ["getinfo", "balance", "watch_blocks", "send"]

    def setUp(self):
        self.node = FakeNode()
        self.node.__enter__()
        self.addCleanup(self.node.__exit__)
        self.rpc = x.XepayRpc(self.node.address, cookie=self.node.cookie, timeout=5)
        self.mods = {name: load_module("example_" + name, CLIENT_DIR / "examples" / (name + ".py"))
                     for name in self.EXAMPLES}

    def test_getinfo(self):
        self.node.results.update({"getinfo": {"version": "0.2.0"}, "getblockcount": 3, "getbestblockhash": "ab",
                                  "getconnectioncount": 2})
        code, out, err = run(self.mods["getinfo"].main, [], rpc=self.rpc)
        self.assertEqual(code, 0, err)
        self.assertEqual(json.loads(out), {"info": {"version": "0.2.0"}, "height": 3, "best_block": "ab", "connections": 2})

    def test_balance(self):
        self.node.results["getbalance"] = {"balance_ald": "150000000", "mature_balance_ald": "50000000"}
        code, out, err = run(self.mods["balance"].main, ["Xaddr"], rpc=self.rpc)
        self.assertEqual(code, 0, err)
        self.assertIn("1.50000000 XEPC (150000000 ALD)", out)
        self.assertIn("spendable now: 0.50000000 XEPC", out)

    def test_balance_error(self):
        self.node.errors["getbalance"] = "invalid address format"
        code, out, err = run(self.mods["balance"].main, ["bad"], rpc=self.rpc)
        self.assertEqual(code, 1)
        self.assertIn("invalid address format", err)

    def test_watch_blocks(self):
        counts = iter([5, 5, 6, 6, 4, 7, 7, 7, 8])
        self.node.results["getblockcount"] = lambda params: next(counts)
        self.node.results["getbestblockhash"] = "cd"
        lines = []
        seen = self.mods["watch_blocks"].watch(self.rpc, 0.01, 4, sleep=lambda s: None, out=lines.append)
        self.assertEqual(seen, 4)
        self.assertEqual(lines, ["height 6  best block cd", "the chain is shorter now: 6 -> 4 (reorganisation)",
                                 "height 7  best block cd"])

    def test_watch_blocks_arguments(self):
        for argv in (["--interval", "0"], ["--interval", "-1"], ["--count", "0"], ["--count", "x"]):
            code, out, err = run(self.mods["watch_blocks"].main, argv, rpc=self.rpc)
            self.assertEqual(code, 2, argv)

    def test_send_is_a_preview_without_yes(self):
        code, out, err = run(self.mods["send"].main, ["1.5", "Xto"], rpc=self.rpc)
        self.assertEqual(code, 0, err)
        self.assertIn("preview only", out)
        self.assertEqual(self.node.requests, [], "nothing may reach the node without --yes")

    def test_send_with_yes(self):
        self.node.results["sendtoaddress"] = "txid123"
        code, out, err = run(self.mods["send"].main, ["1.5", "Xto", "--fee", "5000", "--yes"], rpc=self.rpc)
        self.assertEqual(code, 0, err)
        self.assertIn("txid123", out)
        self.assertEqual(self.node.calls[-1][1], ["1.50000000", "Xto", None, 5000])

    def test_send_refuses_bad_input_before_anything_is_sent(self):
        for argv in (["0", "Xto", "--yes"], ["-1", "Xto", "--yes"], ["1.123456789", "Xto", "--yes"],
                     ["abc", "Xto", "--yes"], ["1", "Xto", "--fee", "0", "--yes"]):
            code, out, err = run(self.mods["send"].main, argv, rpc=self.rpc)
            self.assertIn(code, (2,), argv)
        self.assertEqual(self.node.requests, [])


# ---------------------------------------------------------------------------------------------
# The client against the source of the node
# ---------------------------------------------------------------------------------------------

class NodeSourceTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        text = read_rpc()
        block = text[text.index("match req.method.as_str() {"):text.index('_ => RpcResponse::err("unknown method")')]
        cls.dispatch = set()
        for arm in re.findall(r'^\s*((?:"[a-z0-9]+"\s*\|?\s*)+)=>', block, re.M):
            cls.dispatch.update(re.findall(r'"([a-z0-9]+)"', arm))

    def test_the_methods_of_the_client_are_the_methods_of_the_node(self):
        self.assertGreater(len(self.dispatch), 40)
        self.assertEqual(set(x.METHODS), self.dispatch,
                         "METHODS in clients/python/xepay_rpc.py differs from dispatch() in rpc/src/rpc.rs")
        self.assertEqual(len(set(x.METHODS)), len(x.METHODS), "a method is listed twice")

    def test_the_command_line_client_only_uses_known_methods(self):
        used = set(re.findall(r'call_and_print\(\s*"([a-z0-9]+)"', read("cmd/src/xepay.rs")))
        self.assertGreater(len(used), 30)
        self.assertEqual(used - set(x.METHODS), set())

    def test_the_wallet_file_is_never_replaced_by_an_empty_wallet_and_never_written_in_parallel(self):
        """A wallet that cannot be read must stop the call, and the calls that save wallet.dat take one lock."""
        text = read("rpc/src/handlers/wallet.rs")
        self.assertNotIn("unwrap_or_else(|_| Wallet {", text)
        self.assertIn("fn load_wallet_for_change()", text)
        self.assertIn("path.try_exists()", text)
        # Five calls change the wallet; the first unlock also seals a wallet file of an older release.
        self.assertEqual(text.count("w.save_default()"), 6)
        self.assertEqual(text.count("let _wallet_guard = wallet_write_guard();"), 6)
        for name in ("m_getcreatewallet(", "m_getcreatewalletbech32(", "m_importprivkey(",
                     "m_encryptwallet(", "m_setlabel("):
            start = text.index("fn " + name)
            self.assertIn("wallet_write_guard()", text[start:start + 300], name)
        start = text.index("fn m_walletpassphrase(")
        self.assertIn("wallet_write_guard()", text[start:start + 900], "m_walletpassphrase(")

    def test_the_protocol_has_not_changed(self):
        rpc = read_rpc()
        self.assertIn("pub struct RpcResponse", rpc)
        for field in ("pub ok: bool", "pub result: Value", "pub error: String"):
            self.assertIn(field, rpc)
        self.assertIn("pub method: String", rpc)
        self.assertIn("pub params: Vec<Value>", rpc)
        self.assertIn("POST / HTTP/1.1", rpc)
        self.assertIn("Authorization: {}", rpc)
        self.assertIn("MAX_RPC_BODY: usize = 32 * 1024 * 1024", rpc)

    def test_the_cookie_is_sent_as_it_is_and_not_as_basic(self):
        """The node compares the Authorization header with the cookie text itself."""
        rpc = read_rpc()
        self.assertIn("ct_eq(auth_header.as_bytes(), self.state.cookie.as_bytes())", rpc)
        self.assertIn('format!("__cookie__:{}", random)', rpc)

    def test_the_node_is_only_reachable_on_loopback(self):
        rpc = read_rpc()
        self.assertIn("if !is_loopback_rpc_addr(&cfg.rpc_addr)", rpc)
        # a prefix test lets `localhost.example.com` through
        self.assertNotIn("rpc_addr.starts_with(", rpc)

    def test_whole_number_parameters_are_read_by_the_helper_that_accepts_text(self):
        """The client sends fees and heights as numbers, the CLI as text: the node reads both."""
        rpc = read_rpc()
        # four fee/height/start parameters, `height` of getnetworkhashrate and the `verbosity`
        # of getblock
        self.assertEqual(rpc.count("optional_u64_param(req.params.get("), 6)
        self.assertNotIn("req.params.get(3).and_then(|v| v.as_u64())", rpc)
        self.assertNotIn("req.params.get(2).and_then(|v| v.as_u64())", rpc)


class ClientHygieneTests(unittest.TestCase):
    def test_python_files_compile_and_are_executable_examples(self):
        for path in [CLIENT_DIR / "xepay_rpc.py"] + sorted((CLIENT_DIR / "examples").glob("*.py")):
            compile(path.read_text(encoding="utf-8"), str(path), "exec")
        import os
        if os.name != "nt":
            for path in (CLIENT_DIR / "examples").glob("*.py"):
                self.assertTrue(os.access(path, os.X_OK), "%s is not executable" % path.name)

    def test_the_client_uses_only_the_standard_library(self):
        text = (CLIENT_DIR / "xepay_rpc.py").read_text(encoding="utf-8")
        imported = set(re.findall(r"^(?:import|from)\s+([a-zA-Z_][a-zA-Z0-9_]*)", text, re.M))
        standard = set(sys.stdlib_module_names) if hasattr(sys, "stdlib_module_names") else imported
        self.assertEqual(imported - standard, set())
        self.assertNotIn("requests", imported)

    def test_the_client_never_logs_or_prints_a_login(self):
        text = (CLIENT_DIR / "xepay_rpc.py").read_text(encoding="utf-8")
        for number, line in enumerate(text.splitlines(), 1):
            if "print(" in line:
                self.assertNotRegex(line, r"cookie|password|_auth", "xepay_rpc.py:%d prints a secret" % number)

    def test_examples_use_only_methods_that_exist(self):
        for path in (CLIENT_DIR / "examples").glob("*.py"):
            for name in re.findall(r"\brpc\.([a-z0-9]+)\(", path.read_text(encoding="utf-8")):
                self.assertTrue(name in x.METHODS or hasattr(x.XepayRpc, name), "%s uses rpc.%s" % (path.name, name))


if __name__ == "__main__":
    unittest.main()
