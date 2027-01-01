# `node/`

Node plumbing: configuration, data directory, logging, metrics, crash handling and tracing.

`crash.rs`, `segv_trace.rs`, `trace.rs` and `threads.rs` exist to find the cause of crashes (`docs/CRASH_RECOVERY.md`); `scripts/src/symbolize-crash.py` turns a fault report into function names.

The data directory layout is in `datadir.rs`; the options of the configuration file are in `config.rs` (`man/src/xepay.conf.5` must list the same keys).

## Files

| File | What it holds |
|---|---|
| `config.rs` | Configuration file parsing and persistence. |
| `crash.rs` | Crash handling |
| `datadir.rs` | Data directory layout and path helpers. |
| `log.rs` | Leveled, structured logging for the node. |
| `metrics.rs` | Node metrics |
| `mod.rs` | Node plumbing |
| `seal.rs` | Sealing of the data directory: the key `data.key`, the sealed files, the sealed block records and database values. |
| `segv_trace.rs` | Names the code that was running when the process hit a stack overflow or another fatal memory fault (SIGSEGV / SIGBUS). |
| `threads.rs` | Stack sizes of the threads that do the heavy work. |
| `trace.rs` | Step trace for finding where the node dies. |
| `utils.rs` | Utility functions shared across the crate. |

Tests: `tests/src/integration/` (Rust, run with `cargo test --features skip-pow --release --test integration`), and the unit tests inside the files.
