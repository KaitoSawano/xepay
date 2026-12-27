# Versioning

XEPAY has one file that says which version the software is: **`version/version.rs`**. It plays
the role that a client-version header plays in other node software.

```rust
pub const VERSION: &str = "0.3.0";   // MAJOR.MINOR.PATCH
```

Everything that shows a version reads it from there: `getinfo`, `getmetrics`,
`xepayd --version`, the start-up log line and (through a unit test that keeps them equal) the P2P
user agent `/xepay:0.3.0/`. `consensus::spec::VERSION` and `consensus::version()` are re-exports,
so existing code keeps working.

## Three different numbers

| Number | Where | Changes when |
|---|---|---|
| Software version (`VERSION`) | `version/version.rs` | any release (fix, feature, packaging) |
| Protocol version (`PROTOCOL_VERSION`) | `consensus/src/spec.rs` and `p2p/src/wire/message.rs` | the P2P messages change in a way old peers cannot read |
| Rule schedule | `consensus/src/rules.rs` | a consensus rule starts at a block height (a flag-day activation) |

A new software version **never** changes the chain by itself. Only an entry in the rule schedule
does, and that needs an activation height that the maintainer approves. The genesis hash is fixed
in `consensus/src/genesis.rs` and does not depend on the software version.

## Changing the version

```text
python3 scripts/src/bump-version.py 0.3.0
```

The script edits `version/version.rs` together with the three `Cargo.toml` files, `Cargo.lock`, the P2P
user agent, `docs/SPECIFICATION.md`, `AGENTS.md`, the packaging files and the manual pages (26
places), checks them again and puts every file back if one check fails. `--check` only checks.
Do not edit the number by hand: `tests/src/repo/test_versions.py` and a Rust unit test
(`cargo_and_this_file_agree`) fail when the places differ.

Rules for the number (semantic versioning): MAJOR for something that breaks users or operators,
MINOR for features that stay compatible, PATCH for fixes. The number has no suffix.
