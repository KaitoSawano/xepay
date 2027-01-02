# Copyright (c) 2026 Aldianokto
# Distributed under the Apache License, see the accompanying
# file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

"""Python client for the RPC interface of a XEPAY node.

Standard library only, Python 3.8 or newer. Copy this one file next to your script, or add the
folder to PYTHONPATH.

    from xepay_rpc import XepayRpc, parse_xepc, format_xepc

    rpc = XepayRpc.from_datadir()            # finds the cookie file or xepay.conf of the node
    print(rpc.getblockcount())
    info = rpc.getinfo()
    rpc.sendtoaddress("1.5", "X...", fee=1000000)

The node answers on 127.0.0.1 only. For another machine use an SSH tunnel and point the client at
the local end of the tunnel. This client refuses an address that is not a loopback address unless
`allow_remote=True` is given, because the login would travel over plain HTTP.

Amounts. The node counts in Aldian (ALD), a whole number: 1 XEPC = 100,000,000 ALD. Use
`parse_xepc("1.5")` and `format_xepc(150000000)` to convert; they follow the rules of the node
(at most 8 decimals, no sign, no exponent). Whole-number amounts are never floats here: pass text or
int, a float is refused because 0.1 + 0.2 is not 0.3.

Errors. Everything this module raises is a subclass of `RpcError`:
    RpcConnectionError  the node cannot be reached (not running, wrong port, timeout)
    RpcAuthError        the node refused the login (HTTP 401) or no login could be found
    RpcResponseError    the node answered with an error text (wrong parameters, unknown address, ...)
    RpcProtocolError    the answer is not what a XEPAY node sends
"""

import base64
import http.client
import ipaddress
import json
import os
import re
import sys
from pathlib import Path

__all__ = [
    "ALD_PER_XEPC", "METHODS", "XepayRpc", "RpcError", "RpcConnectionError", "RpcAuthError",
    "RpcResponseError", "RpcProtocolError", "parse_xepc", "format_xepc", "default_datadir",
    "parse_config", "NETWORKS",
]

ALD_PER_XEPC = 100_000_000
U64_MAX = 2**64 - 1

# Largest answer that is read (bytes). The node's own limit for a request is 32 MiB.
MAX_RESPONSE_BYTES = 64 * 1024 * 1024

# network -> (default RPC port, folder name on Linux/Unix)
NETWORKS = {
    "main": (7554, ".xepay"),
    "test": (12254, ".xepay-testnet"),
    "regtest": (18443, ".xepay-regtest"),
}

COOKIE_FILE = ".cookie"
CONFIG_FILE = "xepay.conf"

# Every method that a node answers (rpc/src/rpc.rs, `dispatch`). tests/src/repo/test_clients.py compares this
# list with the Rust source, so a method that is added to the node is reported here.
METHODS = (
    "getinfo", "getsupplyinfo", "getblockchaininfo", "getnetworkinfo", "getpeerinfo",
    "addnode", "getaddnode", "getaddednodeinfo", "disconnectnode", "getconnectioncount",
    "getcheckpoints", "getcheckpoint", "generatecheckpoints", "getblocktemplate", "submitblock",
    "getbalance", "getblockhash", "getblock", "getblockheader", "getblockcount", "getbestblockhash",
    "getdifficulty", "getnetworkhashrate", "getchaintips", "verifychain", "getgenesishash", "getgenesis",
    "getlistwallet", "dumpprivkey", "dumpwallet", "importprivkey", "getcreatewallet",
    "getcreatewalletbech32", "encryptwallet", "walletpassphrase", "walletlock", "getaddressinfo",
    "setlabel", "backupwallet", "getaddtowallet", "getaddtoaddress", "generatetoaddress",
    "sendtoaddress", "sendmessage", "getmessages", "stop", "getrawtransaction",
    "decoderawtransaction", "testmempoolaccept", "getmempoolinfo", "getmetrics", "dumpsnapshot", "verifysnapshot", "getaccountproof", "getaddresstxs", "getrichlist", "txpoolstatus", "txpoolcontent", "estimatefee",
    "validatemempool", "getnonce",
)


# ---------------------------------------------------------------------------------------------
# Errors
# ---------------------------------------------------------------------------------------------

class RpcError(Exception):
    """Base class of every error of this module."""


class RpcConnectionError(RpcError):
    """The node could not be reached."""


class RpcAuthError(RpcError):
    """The login was refused, or there is no login to send."""


class RpcResponseError(RpcError):
    """The node answered with an error. `message` is the text of the node, `method` the call."""

    def __init__(self, message, method=None, status=None):
        super().__init__("%s: %s" % (method, message) if method else message)
        self.message = message
        self.method = method
        self.status = status


class RpcProtocolError(RpcError):
    """The answer is not a XEPAY RPC answer."""


# ---------------------------------------------------------------------------------------------
# Amounts (node/src/utils.rs: parse_xepc, format_xepc)
# ---------------------------------------------------------------------------------------------

_DIGITS = re.compile(r"[0-9]*")

# The characters that Rust's str::trim() removes (the Unicode White_Space property). Python's own
# strip() also removes a few control characters (U+001C .. U+001F) that the node keeps.
_RUST_WHITESPACE = ("\u0009\u000a\u000b\u000c\u000d\u0020\u0085\u00a0\u1680\u2000\u2001\u2002\u2003"
                    "\u2004\u2005\u2006\u2007\u2008\u2009\u200a\u2028\u2029\u202f\u205f\u3000")


def parse_xepc(text):
    """Aldian (int) from text such as "15.5", "0.00000001", "7", ".5" or "3.".

    The same rules as the node: surrounding spaces are removed; digits and at most one decimal point;
    no sign, no exponent, no thousands separators; at most 8 decimals; the result must fit in 64 bits.
    """
    if isinstance(text, bool) or not isinstance(text, (str, int)):
        raise ValueError("amount must be text or a whole number, not %s" % type(text).__name__)
    s = str(text).strip(_RUST_WHITESPACE)
    if not s:
        raise ValueError("empty amount")
    if s.startswith("-"):
        raise ValueError("amount must not be negative")
    whole_s, _, frac_s = s.partition(".")
    if not whole_s and not frac_s:
        raise ValueError("empty amount")
    if not (_DIGITS.fullmatch(whole_s) and _DIGITS.fullmatch(frac_s)):
        raise ValueError("amount must contain only digits and one decimal point")
    if len(frac_s) > 8:
        raise ValueError("too many fractional digits: %d (maximum is 8)" % len(frac_s))
    total = int(whole_s or "0") * ALD_PER_XEPC + int(frac_s.ljust(8, "0"))
    if total > U64_MAX:
        raise ValueError("amount overflows u64")
    return total


def format_xepc(aldian):
    """Text with 8 decimals for an amount in Aldian: 150000000 -> "1.50000000"."""
    if isinstance(aldian, bool) or not isinstance(aldian, int):
        raise TypeError("an amount in Aldian is a whole number")
    if not 0 <= aldian <= U64_MAX:
        raise ValueError("amount is outside 0 .. 2**64 - 1")
    return "%d.%08d" % divmod(aldian, ALD_PER_XEPC)


# ---------------------------------------------------------------------------------------------
# Data directory, configuration and login (node/src/datadir.rs, node/src/config.rs)
# ---------------------------------------------------------------------------------------------

def _platform_dir_name(unix_name):
    """.xepay-testnet -> Xepay-testnet"""
    trimmed = unix_name.lstrip(".")
    return trimmed[:1].upper() + trimmed[1:]


def default_datadir(network="main", platform=None, environ=None, exists=os.path.exists):
    """Default data directory of the node, without looking at -datadir (see node/src/datadir.rs).

    Linux and other Unix: ~/.xepay. macOS: ~/Library/Application Support/Xepay. Windows:
    %APPDATA%\\Xepay. Testnet and regtest add -testnet / -regtest. On macOS and Windows an older
    ~/.xepay folder is used as long as the new folder does not exist. The environment variable
    XEPC_DATADIR wins over all of this.
    """
    if network not in NETWORKS:
        raise ValueError("network must be one of %s" % ", ".join(sorted(NETWORKS)))
    env = os.environ if environ is None else environ
    custom = env.get("XEPC_DATADIR")
    if custom:
        return Path(custom)
    platform = platform or ("macos" if sys.platform == "darwin" else "windows" if os.name == "nt" else "unix")
    unix_name = NETWORKS[network][1]
    home = env.get("HOME") or env.get("USERPROFILE")
    home = Path(home) if home else None
    legacy = (home or Path(".")) / unix_name
    if platform == "unix":
        return legacy
    if platform == "macos":
        base = home / "Library" / "Application Support" if home else None
    elif platform == "windows":
        appdata = env.get("APPDATA")
        base = Path(appdata) if appdata else (home / "AppData" / "Roaming" if home else None)
    else:
        raise ValueError("platform must be unix, macos or windows")
    if base is None:
        return legacy
    native = base / _platform_dir_name(unix_name)
    if not exists(native) and exists(legacy):
        return legacy
    return native


def parse_config(text):
    """Settings of the RPC part of an xepay.conf: dict with rpc_addr, rpc_user, rpc_password, network.

    Mirrors Config::parse: one `key=value` per line, `#` starts a comment line, values may be quoted,
    unknown keys are ignored. The order matters as in the node: `network` resets the RPC address to the
    default of that network, `rpcport` keeps the host, `rpcbind` takes `host:port` or an IP address
    that keeps the port.
    """
    cfg = {"network": "main", "rpc_addr": "127.0.0.1:%d" % NETWORKS["main"][0], "rpc_user": "", "rpc_password": ""}
    for raw in text.splitlines():
        line = raw.strip()
        if not line or line.startswith("#") or "=" not in line:
            continue
        key, _, value = line.partition("=")
        key = key.strip()
        value = value.strip().strip('"')
        if key == "network":
            if value in NETWORKS:
                cfg["network"] = value
                cfg["rpc_addr"] = "127.0.0.1:%d" % NETWORKS[value][0]
        elif key == "rpcport":
            host = cfg["rpc_addr"].rpartition(":")[0] or "127.0.0.1"
            cfg["rpc_addr"] = "%s:%s" % (host, value)
        elif key == "rpcuser":
            cfg["rpc_user"] = value
        elif key == "rpcpassword":
            cfg["rpc_password"] = value
        elif key == "rpcbind":
            port = cfg["rpc_addr"].rpartition(":")[2]
            try:
                ip = ipaddress.ip_address(value)
            except ValueError:
                cfg["rpc_addr"] = value  # host:port as it is
            else:
                cfg["rpc_addr"] = ("[%s]:%s" if ip.version == 6 else "%s:%s") % (ip, port)
    return cfg


def _basic_header(user, password):
    return "Basic " + base64.b64encode(("%s:%s" % (user, password)).encode("utf-8")).decode("ascii")


def _split_address(address):
    """(host, port) of "host:port" or "[v6]:port"."""
    match = (re.fullmatch(r"\[(?P<h>[^\]]+)\]:(?P<p>[0-9]+)", address)
             or re.fullmatch(r"(?P<h>[^:\[\]]+):(?P<p>[0-9]+)", address))
    if not match or not 1 <= int(match.group("p")) <= 65535:
        raise ValueError("address must be host:port, got %r" % (address,))
    return match.group("h"), int(match.group("p"))


def _is_loopback(host):
    try:
        return ipaddress.ip_address(host).is_loopback
    except ValueError:
        return host.lower() == "localhost"


# ---------------------------------------------------------------------------------------------
# The client
# ---------------------------------------------------------------------------------------------

class XepayRpc(object):
    """One node. Every node method is a method of this object: `rpc.getblockcount()`."""

    def __init__(self, address="127.0.0.1:7554", cookie=None, user=None, password=None,
                 timeout=30.0, allow_remote=False):
        """`address` is host:port of the node. Give the content of the cookie file as `cookie`, or
        `user` and `password` (the rpcuser and rpcpassword of xepay.conf)."""
        self.host, self.port = _split_address(address)
        if not allow_remote and not _is_loopback(self.host):
            raise ValueError("%s is not a loopback address: the login would travel in clear text. "
                             "Use an SSH tunnel to 127.0.0.1, or allow_remote=True." % self.host)
        if cookie is not None and (user is not None or password is not None):
            raise ValueError("give a cookie or a user and password, not both")
        if cookie is not None:
            cookie = cookie.strip()
            if not cookie:
                raise ValueError("the cookie is empty")
            self._auth = cookie
        elif user is not None or password is not None:
            if not user or not password:
                raise ValueError("user and password must both be given")
            if ":" in user:
                raise ValueError("the user name must not contain ':'")
            self._auth = _basic_header(user, password)
        else:
            self._auth = None
        if not timeout or timeout <= 0:
            raise ValueError("timeout must be a positive number of seconds")
        self.timeout = float(timeout)

    def __repr__(self):
        # Never show the login.
        return "XepayRpc(%s:%d)" % (self.host, self.port)

    @classmethod
    def from_datadir(cls, network=None, datadir=None, timeout=30.0, allow_remote=False, environ=None):
        """Client for the node that uses `datadir` (default: the default folder of this system).

        The login is `rpcuser` and `rpcpassword` of xepay.conf when both are set, otherwise the
        cookie file. `network` ("main", "test" or "regtest") selects the folder and the default port;
        if it is not given, `network=` in xepay.conf is used, else main.
        """
        env = os.environ if environ is None else environ
        if network is not None and network not in NETWORKS:
            raise ValueError("network must be one of %s" % ", ".join(sorted(NETWORKS)))
        folder = Path(datadir) if datadir else default_datadir(network or "main", environ=env)
        conf_name = env.get("XEPAY_CONF") or CONFIG_FILE
        conf_path = Path(conf_name)
        if not conf_path.is_absolute():
            conf_path = folder / conf_path
        text = ""
        try:
            text = conf_path.read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError):
            pass
        cfg = parse_config(text)
        if network is not None and network != cfg["network"] and "rpcport" not in text and "rpcbind" not in text:
            cfg["rpc_addr"] = "127.0.0.1:%d" % NETWORKS[network][0]
        if cfg["rpc_password"]:
            return cls(cfg["rpc_addr"], user=cfg["rpc_user"], password=cfg["rpc_password"],
                       timeout=timeout, allow_remote=allow_remote)
        cookie_path = folder / COOKIE_FILE
        try:
            cookie = cookie_path.read_text(encoding="utf-8").strip()
        except OSError as error:
            raise RpcAuthError("cannot read the cookie file %s (%s). Is the node running, and is this its "
                               "data directory? Or set rpcuser and rpcpassword in %s."
                               % (cookie_path, error.strerror or error, conf_path))
        if not cookie:
            raise RpcAuthError("the cookie file %s is empty" % cookie_path)
        return cls(cfg["rpc_addr"], cookie=cookie, timeout=timeout, allow_remote=allow_remote)

    def call(self, method, *params):
        """Call a node method and return its result."""
        if not isinstance(method, str) or not re.fullmatch(r"[a-z0-9]+", method):
            raise ValueError("method name must be lowercase letters and digits: %r" % (method,))
        for value in params:
            if isinstance(value, float):
                raise TypeError("a float is not allowed as a parameter (amounts: use text or parse_xepc())")
        try:
            body = json.dumps({"method": method, "params": list(params)}, allow_nan=False).encode("utf-8")
        except (TypeError, ValueError) as error:
            raise ValueError("parameters cannot be sent as JSON: %s" % error)
        headers = {"Content-Type": "application/json", "Connection": "close"}
        if self._auth:
            headers["Authorization"] = self._auth

        connection = http.client.HTTPConnection(self.host, self.port, timeout=self.timeout)
        try:
            try:
                connection.request("POST", "/", body=body, headers=headers)
                response = connection.getresponse()
                status = response.status
                raw = response.read(MAX_RESPONSE_BYTES + 1)
            except (OSError, http.client.HTTPException) as error:
                raise RpcConnectionError("cannot reach the node at %s:%d (%s)" % (self.host, self.port, error))
        finally:
            connection.close()
        if len(raw) > MAX_RESPONSE_BYTES:
            raise RpcProtocolError("the answer is larger than %d bytes" % MAX_RESPONSE_BYTES)

        try:
            answer = json.loads(raw.decode("utf-8"))
        except (UnicodeDecodeError, ValueError):
            raise RpcProtocolError("the node at %s:%d did not answer with JSON (HTTP %d); is it a XEPAY node?"
                                   % (self.host, self.port, status))
        if not isinstance(answer, dict) or not isinstance(answer.get("ok"), bool):
            raise RpcProtocolError("unexpected answer (HTTP %d): %.200r" % (status, answer))
        text = answer.get("error") if isinstance(answer.get("error"), str) else ""
        if status == 401:
            raise RpcAuthError(text or "RPC authentication failed")
        if answer["ok"]:
            if status != 200:
                raise RpcProtocolError("HTTP %d with ok=true" % status)
            return answer.get("result")
        raise RpcResponseError(text or "unknown error", method, status)

    # --- helpers with checked parameters -----------------------------------------------------

    def send_to_address(self, amount, to, from_address=None, fee=None):
        """Send `amount` (text such as "1.5", an int is taken as XEPC, or "sendall") to `to`.

        `fee` is in Aldian (a whole number); without it the node chooses the fee. A float is refused.
        """
        if isinstance(amount, float):
            raise TypeError("amount must be text or an int, not a float")
        if isinstance(amount, int) and not isinstance(amount, bool):
            amount = str(amount)
        params = [amount, to]
        if fee is not None or from_address is not None:
            params.append(from_address)  # None is sent as null: the node chooses the address
        if fee is not None:
            params.append(self._whole_number(fee, "fee"))
        return self.call("sendtoaddress", *params)

    def send_message(self, message, from_address=None, fee=None):
        params = [message]
        if fee is not None or from_address is not None:
            params.append(from_address)  # None is sent as null: the default address of the wallet
        if fee is not None:
            params.append(self._whole_number(fee, "fee"))
        return self.call("sendmessage", *params)

    def get_messages(self, address=None, start_height=None, end_height=None):
        params = [address]  # None is sent as null: messages of every address
        if start_height is not None or end_height is not None:
            params.append(self._whole_number(start_height if start_height is not None else 0, "start_height"))
        if end_height is not None:
            params.append(self._whole_number(end_height, "end_height"))
        return self.call("getmessages", *params)

    def balance_ald(self, address=None, mature=False):
        """Balance in Aldian (int). Of `address`, or of the whole wallet when no address is given.

        With `mature=True` only the part that can be spent now (mature_balance_ald; an address only).
        """
        if mature and not address:
            raise ValueError("mature=True needs an address")
        result = self.call("getbalance", *([address] if address else []))
        key = ("mature_balance_ald" if mature else "balance_ald") if address else "wallet_total_balance_ald"
        return _digits_to_int(result, key)

    @staticmethod
    def _whole_number(value, name):
        if isinstance(value, bool) or not isinstance(value, int) or not 0 <= value <= U64_MAX:
            raise ValueError("%s must be a whole number from 0 to 2**64 - 1" % name)
        return value


def _digits_to_int(result, key):
    """The whole number in result[key], which the node writes as text of digits."""
    value = result.get(key) if isinstance(result, dict) else None
    if isinstance(value, str) and re.fullmatch(r"0|[1-9][0-9]*", value) and int(value) <= U64_MAX:
        return int(value)
    if isinstance(value, int) and not isinstance(value, bool) and 0 <= value <= U64_MAX:
        return value
    raise RpcProtocolError("the answer has no valid '%s': %.200r" % (key, result))


def _make_method(name):
    def method(self, *params):
        return self.call(name, *params)
    method.__name__ = name
    method.__qualname__ = "XepayRpc." + name
    method.__doc__ = "Call the node method '%s' with the given parameters and return its result." % name
    return method


for _name in METHODS:
    if hasattr(XepayRpc, _name):
        raise RuntimeError("XepayRpc already has an attribute called %s" % _name)
    setattr(XepayRpc, _name, _make_method(_name))
del _name


def main(argv=None):
    """`python3 xepay_rpc.py <method> [parameter ...]`: a small command line to try the client.

    Parameters that are whole numbers are sent as numbers, everything else as text.
    Options before the method: --network main|test|regtest, --datadir DIR.
    """
    args = list(sys.argv[1:] if argv is None else argv)
    network, datadir = None, None
    while args and args[0].startswith("--"):
        option = args.pop(0)
        if option in ("--network", "--datadir") and args:
            value = args.pop(0)
            if option == "--network":
                network = value
            else:
                datadir = value
        else:
            print("usage: xepay_rpc.py [--network main|test|regtest] [--datadir DIR] <method> [parameter ...]",
                  file=sys.stderr)
            return 2
    if not args:
        print("usage: xepay_rpc.py [--network main|test|regtest] [--datadir DIR] <method> [parameter ...]",
              file=sys.stderr)
        return 2
    method, rest = args[0], [int(a) if re.fullmatch(r"0|[1-9][0-9]*", a) and int(a) <= U64_MAX else a for a in args[1:]]
    try:
        rpc = XepayRpc.from_datadir(network=network, datadir=datadir)
        print(json.dumps(rpc.call(method, *rest), indent=2))
        return 0
    except (RpcError, ValueError) as error:
        print("error: %s" % error, file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
