//! mana-metrics/src/histogram.rs — A simple histogram tracking sum, count, min, max.
//!
//! `Histogram` holds a `&'static str` label and four atomics: sum, count, min, max.
//! All values are raw u64 — the caller scales units (nanoseconds, microseconds, millis).
//! Hot path: `observe(value)` updates all four atomics with lock-free CAS for min/max.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// Store `value` into `slot` if it is below the current minimum.
///
/// Lock-free CAS loop with `Relaxed` ordering — suitable for
/// monotone-once-written signals like histogram bounds.
#[inline]
pub fn atomic_fetch_min_relaxed(slot: &AtomicU64, value: u64) {
    let mut current = slot.load(Ordering::Relaxed);
    while value < current {
        match slot.compare_exchange_weak(current, value, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => break,
            Err(prev) => {
                std::hint::spin_loop();
                current = prev;
            }
        }
    }
}

/// Store `value` into `slot` if it is above the current maximum.
#[inline]
pub fn atomic_fetch_max_relaxed(slot: &AtomicU64, value: u64) {
    let mut current = slot.load(Ordering::Relaxed);
    while value > current {
        match slot.compare_exchange_weak(current, value, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => break,
            Err(prev) => {
                std::hint::spin_loop();
                current = prev;
            }
        }
    }
}

/// A simple histogram tracking sum, count, min, max as u64.
///
/// All values are stored as raw u64 — the caller decides the unit
/// (nanoseconds, microseconds, millis). Hot path: `observe(value)`.
pub struct Histogram {
    /// Static label this histogram was registered with.
    pub label: &'static str,
    sum: AtomicU64,
    count: AtomicU64,
    min: AtomicU64,
    max: AtomicU64,
}

impl Histogram {
    /// Create a fresh histogram for `label`.
    ///
    /// `min` is seeded to `u64::MAX` so the first observation always
    /// wins; it is only meaningful when `count > 0` (an unobserved
    /// histogram reports `u64::MAX`).
    pub fn new(label: &'static str) -> Self {
        Self {
            label,
            sum: AtomicU64::new(0),
            count: AtomicU64::new(0),
            min: AtomicU64::new(u64::MAX),
            max: AtomicU64::new(0),
        }
    }

    /// Consume this histogram and return a shared [`HistogramHandle`].
    pub fn into_handle(self) -> HistogramHandle {
        HistogramHandle {
            inner: Arc::new(self),
        }
    }

    /// Sum of all observed values.
    pub fn sum(&self) -> u64 {
        self.sum.load(Ordering::Relaxed)
    }

    /// Number of observations recorded.
    pub fn count(&self) -> u64 {
        self.count.load(Ordering::Relaxed)
    }

    /// Minimum observed value, or `u64::MAX` if unobserved.
    pub fn min(&self) -> u64 {
        self.min.load(Ordering::Relaxed)
    }

    /// Maximum observed value, or `0` if unobserved.
    pub fn max(&self) -> u64 {
        self.max.load(Ordering::Relaxed)
    }
}

/// A handle to a registered histogram — cheap to clone (Arc bump).
///
/// Hold a local handle and call `.observe(value)` in the hot path.
/// The handle points to the same `Histogram` across clones.
#[derive(Clone)]
pub struct HistogramHandle {
    inner: Arc<Histogram>,
}

impl HistogramHandle {
    /// Create a handle from an already-shared [`Arc<Histogram>`].
    pub fn from_arc(inner: Arc<Histogram>) -> Self {
        Self { inner }
    }

    /// Record an observation. `value` is a raw u64 (caller-scales units).
    ///
    /// Lock-free: atomics for sum/count, monotone CAS for min/max.
    /// `min` is seeded to `u64::MAX` (see [`Histogram::new`]), so it
    /// needs no "unset" sentinel — a real 0 observation is a valid
    /// minimum. Note: the four atomics are not updated as one
    /// transaction; a concurrent reader may see a torn aggregate
    /// (acceptable for /proc-style stats).
    #[inline]
    pub fn observe(&self, value: u64) {
        self.inner.sum.fetch_add(value, Ordering::Relaxed);
        self.inner.count.fetch_add(1, Ordering::Relaxed);
        atomic_fetch_min_relaxed(&self.inner.min, value);
        atomic_fetch_max_relaxed(&self.inner.max, value);
    }

    /// The label this histogram was registered with.
    pub fn label(&self) -> &'static str {
        self.inner.label
    }

    /// Number of observations recorded.
    pub fn count(&self) -> u64 {
        self.inner.count.load(Ordering::Relaxed)
    }

    /// Sum of all observed values.
    pub fn sum(&self) -> u64 {
        self.inner.sum.load(Ordering::Relaxed)
    }

    /// Minimum observed value, or `u64::MAX` if unobserved.
    ///
    /// Callers MUST check [`count`](Self::count) `> 0` before
    /// interpreting this value — an unobserved histogram reports
    /// `u64::MAX` as its min.
    pub fn min(&self) -> u64 {
        self.inner.min.load(Ordering::Relaxed)
    }

    /// Maximum observed value, or `0` if unobserved.
    pub fn max(&self) -> u64 {
        self.inner.max.load(Ordering::Relaxed)
    }
}

impl std::fmt::Debug for HistogramHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HistogramHandle")
            .field("label", &self.inner.label)
            .field("count", &self.inner.count.load(Ordering::Relaxed))
            .field("sum", &self.inner.sum.load(Ordering::Relaxed))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observe_min_max() {
        let h = Histogram::new("test.latency").into_handle();
        h.observe(10_000);
        h.observe(5_000);
        h.observe(20_000);
        assert_eq!(h.inner.sum.load(Ordering::Relaxed), 35_000);
        assert_eq!(h.inner.count.load(Ordering::Relaxed), 3);
        assert_eq!(h.inner.min.load(Ordering::Relaxed), 5_000);
        assert_eq!(h.inner.max.load(Ordering::Relaxed), 20_000);
    }

    #[test]
    fn zero_is_valid_min() {
        let h = Histogram::new("test.zero_min").into_handle();
        h.observe(50);
        h.observe(0);
        assert_eq!(h.inner.count.load(Ordering::Relaxed), 2);
        assert_eq!(h.inner.max.load(Ordering::Relaxed), 50);
        assert_eq!(
            h.inner.min.load(Ordering::Relaxed),
            0,
            "a real 0 observation is the minimum"
        );
    }

    #[test]
    fn unobserved_min_is_u64_max() {
        let h = Histogram::new("test.unobserved").into_handle();
        assert_eq!(h.inner.count.load(Ordering::Relaxed), 0);
        assert_eq!(h.inner.min.load(Ordering::Relaxed), u64::MAX);
        assert_eq!(h.inner.max.load(Ordering::Relaxed), 0);
    }
}
