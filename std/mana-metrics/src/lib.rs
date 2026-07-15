//! mana-metrics — Zero-dependency metrics primitives
//! =====================================================
//!
//! Self-contained counters, histograms, and a freshness-based readiness
//! state machine. These types are **mechanism** — they track values and
//! liveness but know nothing of buses, publishers, snapshots, or wire
//! schemas. Crates like `mana-pulse` layer policy and transport on top.
//!
//! # Architecture
//!
//! ```text
//! CounterHandle::inc()  → single Relaxed atomic (~10 ns on x86)
//! HistogramHandle::observe(value) → sum / count / min / max atomics
//! Readiness::is_ready() → freshness-window liveness + production check
//! ```
//!
//! # Quickstart
//!
//! ```
//! use mana_metrics::{Counter, Histogram, Readiness};
//!
//! // Standalone counters (no bus, no pulse, no iceoryx2):
//! let frames = Counter::new("frames").into_handle();
//! frames.inc();
//! assert_eq!(frames.get(), 1);
//!
//! let latency = Histogram::new("decode_us").into_handle();
//! latency.observe(1_200);
//!
//! // Readiness: freshness-based liveness + production signals
//! let r = Readiness::new();
//! r.main_loop_ping();
//! r.mark_produced();
//! assert!(r.is_ready());
//! ```
//!
//! | Module | Purpose | Key items |
//! |--------|---------|-----------|
//! | `counter` | Monotonic atomic counter | `Counter`, `CounterHandle` |
//! | `histogram` | Sum / count / min / max | `Histogram`, `HistogramHandle` |
//! | `readiness` | Freshness-based liveness + production | `Readiness` |
//!
//! See `examples/metrics_demo.rs` for a runnable demo.

#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![deny(rustdoc::broken_intra_doc_links)]

mod counter;
mod histogram;
mod readiness;

pub use counter::{Counter, CounterHandle};
pub use histogram::{Histogram, HistogramHandle};
pub use readiness::Readiness;
