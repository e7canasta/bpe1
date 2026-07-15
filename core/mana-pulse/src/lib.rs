//! mana-pulse — System observability for the Mana OS
//! ====================================================
//! Analogous to Linux `/proc/stat`: raw counters, zero interpretation.
//! Sinks (`mana-supervisor`, `mana-recorder`, dashboards) subscribe to
//! `/Pulse` and decide alerting policy.
//!
//! # Architecture
//!
//! ```text
//! init("my-source", &pulse_service)
//!   └─ spawns PulsePublisher thread → publishes /Pulse every 1s
//!
//! counter("frames.ingested").inc()   ← single Relaxed atomic op (~10 ns)
//! histogram("rtsp.decode_us").observe(1234)  ← records into sum/count/min/max
//!
//! Tick guard → liveness (main_loop_ping on Drop) + readiness (mark_produced)
//! ```
//!
//! This file is a thin facade. The implementation is split by responsibility:
//!
//! | Module | Purpose | Key items |
//! |--------|---------|-----------|
//! | `metric` | Counter / Histogram primitives | `Counter`, `Histogram`, `CounterHandle`, `HistogramHandle` |
//! | `registry` | Producer-side registration | `counter()`, `histogram()`, `counters_over_capacity()`, `histograms_over_capacity()` |
//! | `readiness` | Liveness state machine + Tick guard | `Tick::begin()`, `mark_produced()` |
//! | `lifecycle` | Process lifecycle (init/shutdown/reconfigure/snapshot) | `init()`, `shutdown()`, `PulseHandle`, `is_shutdown_requested()`, `request_reconfigure()`, `request_snapshot()`, `set_watchdog_timeout_secs()`, `set_max_missed_intervals()`, `publisher_skipped_cycles()` |
//! | `snapshot` | Assembles wire `PulseSnapshotV1` | `snapshot()` |
//! | `publisher` | Background publish + watchdog threads | (internal) |
//! | `collect` | Consumer side: subscribe + dedup | `collect_snapshots()` |
//!
//! # Quickstart
//!
//! ```ignore
//! let pulse_service = "mana/pulse".to_string();
//! let _handle = mana_pulse::init("my-component", &pulse_service);
//! let frames = mana_pulse::counter("my.frames");
//!
//! loop {
//!     let mut tick = mana_pulse::Tick::begin();
//!     // ... do work ...
//!     frames.inc();
//!     tick.produced();
//! }
//! ```
//!
//! Metrics registered before `init()` return *detached* handles that work
//! locally but are never published — observability degrades, the node does not
//! crash.
//!
//! See `examples/counter_demo.rs` for a runnable demo.
//!
//! # Full pipeline (production)
//!
//! ```no_run
//! # fn main() -> anyhow::Result<()> {
//! // One-time setup at process start.
//! let _pulse = mana_pulse::init("ingest-cam4", "mana/Pulse");
//!
//! // Optional: tune the watchdog for a component with >5s cycles.
//! mana_pulse::set_max_missed_intervals(5);
//!
//! // Register metrics once (idempotent — safe to call before or after init).
//! let frames = mana_pulse::counter("ingest.frames");
//! let decode_us = mana_pulse::histogram("ingest.decode_us");
//!
//! // Main loop — Tick guard makes liveness + readiness impossible to forget.
//! loop {
//!     if mana_pulse::is_shutdown_requested() { break; }
//!
//!     let mut tick = mana_pulse::Tick::begin();
//!
//!     // ... decode a frame ...
//!     frames.inc();
//!     decode_us.observe(1_200);
//!
//!     // ... publish output ...
//!     tick.produced(); // ← without this, supervisor sees ready=0
//!
//!     // tick drops here → main_loop_ping() fires unconditionally.
//!     // If produced() was called, mark_produced() fires too.
//! }
//!
//! // On shutdown: snapshot() is called one last time by the publisher
//! // thread before _pulse is dropped. No manual flush needed.
//! # Ok(())
//! # }
//! ```
//!
//! # Diagnostics
//!
//! ```no_run
//! // Operator tools query these independently of the /Pulse snapshot:
//! let dropped = mana_pulse::counters_over_capacity();
//! let h_dropped = mana_pulse::histograms_over_capacity();
//! let skipped = mana_pulse::publisher_skipped_cycles();
//! assert_eq!(dropped, 0, "counters dropped — raise MAX_PULSE_COUNTERS");
//! # Ok::<(), anyhow::Error>(())
//! ```

#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![deny(rustdoc::broken_intra_doc_links)]

mod collect;
mod lifecycle;
mod metric;
mod publisher;
mod readiness;
mod registry;
mod snapshot;

// ── Public API ──────────────────────────────────────────────

pub use metric::{Counter, CounterHandle, Histogram, HistogramHandle};

pub use registry::{counter, counters_over_capacity, histogram, histograms_over_capacity};

pub use snapshot::snapshot;

#[allow(deprecated)]
pub use readiness::set_ready;
pub use readiness::{
    main_loop_ping, mark_produced, set_main_loop_timeout_secs, set_readiness_timeout_secs, Tick,
};

pub use lifecycle::{
    clear_reconfigure, clear_snapshot_request, init, is_reconfigure_requested,
    is_shutdown_requested, is_snapshot_requested, publisher_skipped_cycles, request_reconfigure,
    request_snapshot, set_max_missed_intervals, set_watchdog_timeout_secs, shutdown, PulseHandle,
};

pub use collect::collect_snapshots;
