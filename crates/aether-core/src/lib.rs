//! `aether-core` — shared, UI-agnostic core for Aether Clash.
//!
//! Modules (all pure Rust: no network sockets except loopback HTTP in
//! [`controller`], no platform FFI, `#![forbid(unsafe_code)]`):
//!
//! * [`profile::store`] — immutable version directories (`versions/vNNN/`), the
//!   single-pointer `state.json` (`{active, last_good, seq}`) + `state.bak.json`
//!   atomic writes (`tmp → fsync → rename`) and startup consistency recovery.
//! * [`profile::manager`] — profile metadata (`profiles.json`), subscription
//!   response-header parsing, override file handling.
//! * [`profile::render`] — subscription classification (Clash YAML vs node-list
//!   payload), skeleton generation, override merge, runtime-key injection.
//! * [`profile::staging`] — staging mirror plan + derived staging config +
//!   whitelisted structural diff.
//! * [`state`] — the kernel lifecycle state machine and the mutually exclusive
//!   proxy-mode machine.
//! * [`redact`] — the diagnostic/log redaction engine.
//! * [`controller`] — minimal HTTP/1.1 client for mihomo's `external-controller`
//!   (loopback only).

#![forbid(unsafe_code)]

pub mod controller;
pub mod error;
pub mod hash;
pub mod profile;
pub mod redact;
pub mod state;

#[cfg(test)]
#[path = "../../../tests/support/temp_dir.rs"]
mod temp_dir;

/// Version of the core crate (exposed to the UI as `core_version`).
pub const CORE_VERSION: &str = env!("CARGO_PKG_VERSION");

pub use error::{CoreError, CoreResult};
