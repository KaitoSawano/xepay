// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Node plumbing: configuration file, data directory, logging, metrics and small helpers.

pub mod config;
pub mod crash;
pub mod datadir;
pub mod log;
pub mod metrics;
pub mod seal;
#[cfg(target_os = "linux")]
pub mod segv_trace;
pub mod threads;
pub mod trace;
pub mod utils;
