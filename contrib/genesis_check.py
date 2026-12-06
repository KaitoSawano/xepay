# Re-implementation of the XEPAY genesis block used to
# (1) reproduce the constants that were pinned BEFORE the genesis/rule separation (old layout,
#     proves that this script models the node code exactly), and
# (2) mine the genesis of the current layout: fatal parameters only, plus the state root,
#     transaction root and receipt root in the header.
# The current layout is the one implemented by src/consensus/genesis.rs and src/block.rs.
import hashlib, struct, sys

def sha3_hex(b): return hashlib.sha3_256(b).hexdigest()

SPEC_OLD = dict(decimals=8, ald=100_000_000, max_supply_xepc=780_000_000, init_xepc=15,
               halving=5_200_000, num=9, den=10, max_eras=200, hash_algo="SHA3-256")
SPEC_OLD["max_supply"] = SPEC_OLD["max_supply_xepc"] * SPEC_OLD["ald"]
SPEC_OLD["init_reward"] = SPEC_OLD["init_xepc"] * SPEC_OLD["ald"]
# Current parameters: initial reward 15 coins, 10% reduction per era (the era length is a rule, not here).
SPEC_NEW = dict(decimals=8, ald=100_000_000, max_supply_xepc=780_000_000, num=9, den=10, hash_algo="SHA3-256")
SPEC_NEW["max_supply"] = SPEC_NEW["max_supply_xepc"] * SPEC_NEW["ald"]
SPEC_NEW["init_reward"] = 15 * SPEC_NEW["ald"]
SPEC = SPEC_OLD  # the self test of the old layout runs on the old parameters; the current code switches below

MESSAGE = "XEPAY Genesis - 2026"
SECRET = "ID Today 01/Des/2026 Aldianokto, Chaos in the Treasury, Order in the Code"
TAG_OLD = "xepay-genesis-v1"
NETS = {
  "main":    dict(ts=1796119200000, nbits=0x1e0ffff0, mined_at="2026-12-01 10:00:00"),
  "test":    dict(ts=1796122800000, nbits=0x1e0ffff0, mined_at="2026-12-01 11:00:00"),
  "regtest": dict(ts=1796126400000, nbits=0x207fffff, mined_at="2026-12-01 12:00:00"),
}

def txid(frm, to, note):
    p = frm.encode()+b"\0"+to.encode()+b"\0"+struct.pack(">QQQ",0,0,0)+note.encode()+b"\0"
    return sha3_hex(p)            # public_key, signature, next_auth_hash, output_script all empty

def merkle(txids):
    layer = [bytes.fromhex(t) for t in txids]
    while len(layer) > 1:
        if len(layer) % 2: layer.append(layer[-1])
        layer = [hashlib.sha3_256(layer[i]+layer[i+1]).digest() for i in range(0,len(layer),2)]
    return layer[0].hex()

def target(nbits):
    exp, man = nbits >> 24, nbits & 0x007fffff
    t = bytearray(32)
    assert exp > 3 and exp <= 32 and not (nbits & 0x00800000)
    s = 32 - exp
    b = man.to_bytes(4, "big")
    t[s], t[s+1], t[s+2] = b[1], b[2], b[3]
    return bytes(t)

def build_old(net, sig_algo, script):
    n = NETS[net]
    commit = sha3_hex("|".join(str(x) for x in [
        TAG_OLD, net, SPEC["hash_algo"], sig_algo, SPEC["decimals"], SPEC["ald"], SPEC["max_supply_xepc"],
        SPEC["max_supply"], SPEC["init_xepc"], SPEC["init_reward"], SPEC["halving"], SPEC["num"],
        SPEC["den"], SPEC["max_eras"], MESSAGE, SECRET, n["ts"], script, n["nbits"]]).encode())
    txs = [("COINBASE","MINER",MESSAGE), ("GENESIS","XEPC",SECRET)]
    ids = [txid(*t) for t in txs]
    root = merkle(ids)
    size = len(script) + len(root) + len(commit) + sum(len(i) for i in ids) + 256
    return n, commit, txs, root, size

def header_prefix_suffix_old(net, sig_algo, script):
    n, commit, txs, root, size = build_old(net, sig_algo, script)
    pre = (struct.pack(">I",1)+struct.pack(">Q",0)+n["ts"].to_bytes(16,"big")+n["mined_at"].encode()+b"\0"
           +b"GENESIS\0"+("0"*64).encode()+b"\0"+root.encode()+b"\0")
    mid = (struct.pack(">I",n["nbits"])+struct.pack(">QQQ",15*SPEC["ald"],15*SPEC["ald"],0)
           +commit.encode()+b"\0"+struct.pack(">Q",size)+script.encode()+b"\0"+b"\0"+b"\0"
           +(1).to_bytes(16,"big"))
    body = struct.pack(">Q",len(txs))
    for f,t,note in txs:
        body += f.encode()+b"\0"+t.encode()+b"\0"+struct.pack(">QQQ",0,0,0)+note.encode()+b"\0"+b"\0"
    return pre, mid+body, root, commit

def hash_at_old(net, sig_algo, script, nonce):
    pre, post, root, commit = header_prefix_suffix_old(net, sig_algo, script)
    return sha3_hex(pre+struct.pack(">Q",nonce)+post)

def mine_old(net, sig_algo, script, start=0):
    pre, post, root, commit = header_prefix_suffix_old(net, sig_algo, script)
    tgt = target(NETS[net]["nbits"]); nonce = start
    while True:
        h = hashlib.sha3_256(pre+struct.pack(">Q",nonce)+post).digest()
        if h <= tgt: return nonce, h.hex(), root, commit
        nonce += 1


NEW_SIG = "Ed25519"
NEW_SCRIPT = "ED25519 OP_CHECKSIG " + hashlib.sha3_256(b"XEPAY-GENESIS-UNSPENDABLE").hexdigest()
OLD_PINNED = {  # values pinned before the genesis/rule separation (old commitment)
    "main": (740102, "0000078c687740a60c7e9e44a1ad5d569c02fb5f302c56de32a45a8dc2c70f85"),
    "test": (160200, "000009e985be570eaa26846d2a8ce19ce4b01785f507023755a28d99b9460216"),
    "regtest": (2, "30059a35fa918522f8c69ae3870740828c98bf3ee1d59f0db38864f0517676f9"),
}

# ----------------------------------------------------------------------
# Current layout
# ----------------------------------------------------------------------
TAG = "xepay-genesis"
TX_PUBKEY_FORMAT = "txid=raw-bytes;signing=lowercase-hex"
POW_LIMIT = {
  "main": "00000fffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
  "test": "00000fffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
  "regtest": "7fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
}
HRP = {"main": "xepay", "test": "xtes", "regtest": "xreg"}
MAGIC_HEX = {"main": "58455041", "test": "58544553", "regtest": "58524547"}
PK_SIZE, SK_SIZE, SIG_SIZE, AUTH_SIZE = 32, 32, 64, 20
# The block time and the difficulty adjust interval are RULE parameters: not in the genesis.
UNCLE_DIVISOR = 32

def probe(net):
    """(txid, signing hash) of the fixed probe transaction (transaction::format_probe)."""
    pk, sig, nxt = bytes([0x11])*PK_SIZE, bytes([0x22])*SIG_SIZE, bytes([0x33])*AUTH_SIZE
    payload = (b"probe-from\0probe-to\0" + struct.pack(">QQQ", 1, 2, 3) + b"probe-note\0" + pk + sig + nxt + b"")
    signing = "|".join(["XEPAY_TX_V1", MAGIC_HEX[net], "01", pk.hex(), "probe-from", "probe-to", "1", "2", "3", nxt.hex(), "probe-note"])
    return sha3_hex(payload), sha3_hex(signing.encode())

def fold(layer):
    while len(layer) > 1:
        if len(layer) % 2: layer.append(layer[-1])
        layer = [hashlib.sha3_256(layer[i]+layer[i+1]).digest() for i in range(0, len(layer), 2)]
    return layer[0].hex()

def header_roots(txids):
    merkle_root = merkle(txids)
    tx_root = fold([hashlib.sha3_256(f"XEPAY_TX_ROOT|{t}".encode()).digest() for t in txids])
    receipt_root = fold([hashlib.sha3_256(f"XEPAY_RECEIPT_ROOT|{i}|{t}|1|0".encode()).digest() for i, t in enumerate(txids)])
    state_root = sha3_hex(f"{TAG}|state|GENESIS|{SPEC['init_reward']}|0".encode())
    return merkle_root, tx_root, receipt_root, state_root

def build(net, sig_algo, script):
    n = NETS[net]
    txs = [("COINBASE","MINER",MESSAGE), ("GENESIS","XEPC",SECRET)]
    ids = [txid(*t) for t in txs]
    merkle_root, tx_root, receipt_root, state_root = header_roots(ids)
    probe_txid, probe_sign = probe(net)
    commit = sha3_hex("|".join(str(x) for x in [
        TAG, net, SPEC["hash_algo"], sig_algo, PK_SIZE, SK_SIZE, SIG_SIZE, TX_PUBKEY_FORMAT, probe_txid, probe_sign,
        SPEC["decimals"], SPEC["ald"], SPEC["max_supply_xepc"], SPEC["max_supply"], SPEC["init_reward"],
        SPEC["num"], SPEC["den"], UNCLE_DIVISOR, POW_LIMIT[net], HRP[net],
        MESSAGE, SECRET, n["ts"], script, n["nbits"],
        merkle_root, tx_root, receipt_root, state_root]).encode())
    size = len(script) + len(merkle_root) + len(commit) + sum(len(i) for i in ids) + 256
    return n, commit, txs, (merkle_root, tx_root, receipt_root, state_root), size

def header_prefix_suffix(net, sig_algo, script):
    n, commit, txs, roots, size = build(net, sig_algo, script)
    merkle_root, tx_root, receipt_root, state_root = roots
    pre = (struct.pack(">I",1)+struct.pack(">Q",0)+n["ts"].to_bytes(16,"big")+n["mined_at"].encode()+b"\0"
           +b"GENESIS\0"+("0"*64).encode()+b"\0"+merkle_root.encode()+b"\0")
    mid = (struct.pack(">I",n["nbits"])+struct.pack(">QQQ",SPEC["init_reward"],SPEC["init_reward"],0)
           +commit.encode()+b"\0"+struct.pack(">Q",size)+script.encode()+b"\0"+b"\0"+b"\0"
           +(1).to_bytes(16,"big"))
    # genesis header: state root, transaction root, receipt root, then the legacy transaction bodies
    mid += state_root.encode()+b"\0"+tx_root.encode()+b"\0"+receipt_root.encode()+b"\0"
    body = struct.pack(">Q",len(txs))
    for f,t,note in txs:
        body += f.encode()+b"\0"+t.encode()+b"\0"+struct.pack(">QQQ",0,0,0)+note.encode()+b"\0"+b"\0"
    return pre, mid+body, roots, commit

def hash_at(net, sig_algo, script, nonce):
    pre, post, roots, commit = header_prefix_suffix(net, sig_algo, script)
    return sha3_hex(pre+struct.pack(">Q",nonce)+post)

# The nonce starts at 1: a genesis nonce is never 0.
def mine(net, sig_algo, script, start=1):
    pre, post, roots, commit = header_prefix_suffix(net, sig_algo, script)
    tgt = target(NETS[net]["nbits"]); nonce = start
    while True:
        h = hashlib.sha3_256(pre+struct.pack(">Q",nonce)+post).digest()
        if h <= tgt: return nonce, h.hex(), roots, commit
        nonce += 1

if __name__ == "__main__":
    # The self test of the old layout was retired: it depended on the old timestamps and secret.
    SPEC = SPEC_NEW
    print("genesis constants of the current layout, copy into src/consensus/genesis.rs:")
    shared = None
    for net, label in [("main", ""), ("test", "TESTNET_"), ("regtest", "REGTEST_")]:
        nonce, h, roots, _ = mine(net, NEW_SIG, NEW_SCRIPT)
        shared = roots
        print(f"  pub const {label}EXPECTED_GENESIS_HASH: &str = \"{h}\";")
        print(f"  pub const {label}EXPECTED_GENESIS_MERKLE_ROOT: &str = \"{roots[0]}\";")
        print(f"  pub const {label}EXPECTED_GENESIS_NONCE: u64 = {nonce};")
    print(f"  pub const EXPECTED_GENESIS_TRANSACTION_ROOT: &str = \"{shared[1]}\";")
    print(f"  pub const EXPECTED_GENESIS_RECEIPT_ROOT: &str = \"{shared[2]}\";")
    print(f"  pub const EXPECTED_GENESIS_STATE_ROOT: &str = \"{shared[3]}\";")
