//! mana-pulse/src/metric.rs — Re-exports from [`mana_metrics`].
//!
//! The counter and histogram primitives live in `mana-metrics`
//! (pure mechanism, zero agency dependencies). This module re-exports
//! them so `crate::registry` and `crate::lib` see the same names.

pub use mana_metrics::{Counter, CounterHandle, Histogram, HistogramHandle};
