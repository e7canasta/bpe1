//! # mana-telemetry — Supervisor telemetry primitives
//!
//! Background threads that monitor component health and publish alarms
//! without blocking the supervisor's async event loop.
//!
//! ## Modules
//!
//! | Module | Role |
//! |--------|------|
//! | PulseMonitor | Subscribes to `{prefix}/Pulse`, tracks liveness + readiness per source_id |
//! | AlarmSink | Fire-and-forget alarm queue, wraps `AlarmPublisher` |
//! | AlarmPublisher | Background thread owning the iceoryx2 `SlicePublisher<AlarmV1>` |
//!
//! ## Constants
//!
//! | Constant | Value | Role |
//! |----------|-------|------|
//! | `KILL_REAP_TIMEOUT` | 5 s | Thread join timeout (Drop safety net) |
//! | `POLL_INTERVAL` | 200 ms | Spin-loop sleep when no pulse/alarm available |
//!
//! ## Integration
//!
//! The engine re-exports these modules.  See the supervisor's `lib.rs` for
//! how `PulseMonitor` and `AlarmSink` plug into the health-check loop.

use std::time::Duration;

/// After a thread receives the stop signal, it should join within this
/// window.  If it doesn't, the thread is abandoned to prevent blocking
/// the supervisor's shutdown.
///
/// NB: duplicated in the engine — each crate owns its timeout semantics
/// so a change in telemetry never silently alters engine behaviour.
pub const KILL_REAP_TIMEOUT: Duration = Duration::from_secs(5);

/// Spin-loop sleep interval when no pulse or alarm is available.
pub const POLL_INTERVAL: Duration = Duration::from_millis(200);

mod alarm_publisher;
mod alarm_sink;
mod pulse_monitor;

pub use alarm_sink::AlarmSink;
pub use pulse_monitor::PulseMonitor;
