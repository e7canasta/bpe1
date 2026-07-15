//! mana-metrics/src/counter.rs — A monotonic atomic counter.
//!
//! `Counter` holds a `&'static str` label and an [`AtomicU64`] value.
//! `CounterHandle` is an [`Arc`]-based shared handle — cheap to clone,
//! single `Relaxed` atomic op on the hot path (~10 ns on x86).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// A monotonic u64 counter with a static label.
///
/// Hot path: `inc()` is a single `Relaxed` atomic fetch-add.
pub struct Counter {
    /// Static label this counter was registered with.
    pub label: &'static str,
    value: AtomicU64,
}

impl Counter {
    /// Create a new counter zeroed at `label`.
    pub fn new(label: &'static str) -> Self {
        Self {
            label,
            value: AtomicU64::new(0),
        }
    }

    /// Consume this counter and return a shared [`CounterHandle`].
    pub fn into_handle(self) -> CounterHandle {
        CounterHandle {
            inner: Arc::new(self),
        }
    }

    /// Read the current counter value.
    pub fn get(&self) -> u64 {
        self.value.load(Ordering::Relaxed)
    }
}

/// A handle to a counter — cheap to clone (Arc bump).
///
/// Hold a local handle and call `.inc()` in the hot path. The handle
/// points to the same `Counter` across clones.
#[derive(Clone)]
pub struct CounterHandle {
    inner: Arc<Counter>,
}

impl CounterHandle {
    /// Create a handle from an already-shared [`Arc<Counter>`].
    ///
    /// Prefer [`Counter::into_handle`] for new counters; use this when
    /// you already have an `Arc<Counter>` (e.g. from a registry lookup).
    pub fn from_arc(inner: Arc<Counter>) -> Self {
        Self { inner }
    }

    /// Increment the counter by 1.
    ///
    /// Single `Relaxed` atomic fetch-add — the hot-path primitive.
    #[inline]
    pub fn inc(&self) {
        self.inner.value.fetch_add(1, Ordering::Relaxed);
    }

    /// Add `n` to the counter.
    ///
    /// Use for batched updates (e.g. bytes ingested, frames decoded in batch).
    #[inline]
    pub fn add(&self, n: u64) {
        self.inner.value.fetch_add(n, Ordering::Relaxed);
    }

    /// Read the current counter value.
    ///
    /// Snapshot-style load — use sparingly in hot paths.
    pub fn get(&self) -> u64 {
        self.inner.value.load(Ordering::Relaxed)
    }

    /// The label this counter was created with.
    pub fn label(&self) -> &'static str {
        self.inner.label
    }
}

impl std::fmt::Debug for CounterHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CounterHandle")
            .field("label", &self.inner.label)
            .field("value", &self.get())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inc_and_get() {
        let c = Counter::new("test.inc").into_handle();
        assert_eq!(c.get(), 0);
        c.inc();
        c.inc();
        assert_eq!(c.get(), 2);
    }

    #[test]
    fn add_batched() {
        let c = Counter::new("test.add").into_handle();
        c.add(100);
        c.add(200);
        assert_eq!(c.get(), 300);
    }

    #[test]
    fn handle_shares_inner() {
        let c = Counter::new("test.share").into_handle();
        let d = c.clone();
        c.inc();
        assert_eq!(d.get(), 1);
    }
}
