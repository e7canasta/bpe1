//! mana-pulse/src/registry.rs — The metric registry: the producer-side store
//! of all counters and histograms for this process.
//!
//! `Registry` is a self-contained, directly-constructible type (tests build
//! their own instance). A single process-global instance — `REGISTRY` — backs
//! the free functions `counter()` / `histogram()` so any component can register
//! a metric from anywhere without threading a handle through (the /proc/stat
//! design intent).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use mana_types::pulse::{label_key, HistogramSnapshotV1, MAX_PULSE_COUNTERS, MAX_PULSE_HISTOGRAMS};

use crate::metric::{Counter, CounterHandle, Histogram, HistogramHandle};

// ── Capacity-overflow diagnostics ──────────────────────────
//
// Counters and histograms rejected because MAX_PULSE_{COUNTERS,HISTOGRAMS}
// was exceeded. Exposed via public getters so SCADA dashboards and CI
// tripwires can monitor them without consuming wire snapshot slots.
static COUNTERS_OVER_CAPACITY: AtomicU64 = AtomicU64::new(0);
static HISTOGRAMS_OVER_CAPACITY: AtomicU64 = AtomicU64::new(0);

// The wire struct reports `counter_count`/`histogram_count` as u8, so the
// registry capacity must stay addressable in a single byte.
const _: () = {
    assert!(MAX_PULSE_COUNTERS <= u8::MAX as usize);
    assert!(MAX_PULSE_HISTOGRAMS <= u8::MAX as usize);
};

/// A point-in-time copy of all metric values, ready to be assembled into a
/// `PulseSnapshotV1` by [`crate::snapshot::snapshot`].
pub(crate) struct MetricsSnapshot {
    pub source_id: [u8; 32],
    pub sequence: u64,
    pub counters: [u64; MAX_PULSE_COUNTERS],
    pub keys: [u64; MAX_PULSE_COUNTERS],
    pub counter_count: u8,
    pub histograms: [HistogramSnapshotV1; MAX_PULSE_HISTOGRAMS],
    pub histogram_keys: [u64; MAX_PULSE_HISTOGRAMS],
    pub histogram_count: u8,
}

pub(crate) struct Registry {
    source_id: [u8; 32],
    counters: Vec<Arc<Counter>>,
    histograms: Vec<Arc<Histogram>>,
    sequence: AtomicU64,
}

impl Registry {
    /// Create an empty registry tagged with `source_id`.
    pub(crate) fn new(source_id: [u8; 32]) -> Self {
        Self {
            source_id,
            counters: Vec::with_capacity(MAX_PULSE_COUNTERS),
            histograms: Vec::with_capacity(MAX_PULSE_HISTOGRAMS),
            sequence: AtomicU64::new(0),
        }
    }

    /// Register or retrieve a counter by label. Idempotent.
    pub(crate) fn register_counter(&mut self, label: &'static str) -> CounterHandle {
        if let Some(c) = self.counters.iter().find(|c| c.label == label) {
            return CounterHandle::from_arc(Arc::clone(c));
        }
        if self.counters.len() >= MAX_PULSE_COUNTERS {
            COUNTERS_OVER_CAPACITY.fetch_add(1, Ordering::Relaxed);
            tracing::warn!(
                label,
                registered = self.counters.len() + 1,
                capacity = MAX_PULSE_COUNTERS,
                "pulse counter exceeds wire capacity — will not appear on /Pulse (raise MAX_PULSE_COUNTERS)"
            );
        }
        // The wire identifies metrics by FNV-1a-64 of the label (`keys`). Two
        // distinct labels that collide would make `PulseSnapshotV1::counter()`
        // silently return the wrong value — always check at registration
        // (labels are static, so a collision is a programmer error caught at
        // startup, not a runtime input).
        assert!(
            self.counters
                .iter()
                .all(|c| label_key(c.label) != label_key(label)),
            "pulse counter label-key (FNV-1a-64) collision for {label:?} — rename the metric"
        );
        let c = Arc::new(Counter::new(label));
        self.counters.push(Arc::clone(&c));
        CounterHandle::from_arc(c)
    }

    /// Register or retrieve a histogram by label. Idempotent.
    pub(crate) fn register_histogram(&mut self, label: &'static str) -> HistogramHandle {
        if let Some(h) = self.histograms.iter().find(|h| h.label == label) {
            return HistogramHandle::from_arc(Arc::clone(h));
        }
        if self.histograms.len() >= MAX_PULSE_HISTOGRAMS {
            HISTOGRAMS_OVER_CAPACITY.fetch_add(1, Ordering::Relaxed);
            tracing::warn!(
                label,
                registered = self.histograms.len() + 1,
                capacity = MAX_PULSE_HISTOGRAMS,
                "pulse histogram exceeds wire capacity — will not appear on /Pulse (raise MAX_PULSE_HISTOGRAMS)"
            );
        }
        // See `register_counter`: guard against silent FNV-1a-64 key collisions.
        assert!(
            self.histograms
                .iter()
                .all(|h| label_key(h.label) != label_key(label)),
            "pulse histogram label-key (FNV-1a-64) collision for {label:?} — rename the metric"
        );
        let h = Arc::new(Histogram::new(label));
        self.histograms.push(Arc::clone(&h));
        HistogramHandle::from_arc(h)
    }

    /// Copy all current metric values into a [`MetricsSnapshot`], advancing
    /// the per-process sequence counter by one.
    pub(crate) fn collect(&self) -> MetricsSnapshot {
        let sequence = self.sequence.fetch_add(1, Ordering::Relaxed);

        let mut counters = [0u64; MAX_PULSE_COUNTERS];
        let mut keys = [0u64; MAX_PULSE_COUNTERS];
        for (i, c) in self.counters.iter().enumerate().take(MAX_PULSE_COUNTERS) {
            counters[i] = c.get();
            keys[i] = label_key(c.label);
        }
        let counter_count = (self.counters.len() as u8).min(MAX_PULSE_COUNTERS as u8);

        let mut histograms = [HistogramSnapshotV1::default(); MAX_PULSE_HISTOGRAMS];
        let mut histogram_keys = [0u64; MAX_PULSE_HISTOGRAMS];
        for (i, h) in self
            .histograms
            .iter()
            .enumerate()
            .take(MAX_PULSE_HISTOGRAMS)
        {
            histograms[i] = HistogramSnapshotV1 {
                sum: h.sum(),
                count: h.count(),
                min: h.min(),
                max: h.max(),
            };
            histogram_keys[i] = label_key(h.label);
        }
        let histogram_count = (self.histograms.len() as u8).min(MAX_PULSE_HISTOGRAMS as u8);

        MetricsSnapshot {
            source_id: self.source_id,
            sequence,
            counters,
            keys,
            counter_count,
            histograms,
            histogram_keys,
            histogram_count,
        }
    }
}

impl std::fmt::Debug for Registry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Registry")
            .field("source_id", &self.source_id)
            .field("counters", &self.counters.len())
            .field("histograms", &self.histograms.len())
            .field("sequence", &self.sequence.load(Ordering::Relaxed))
            .finish()
    }
}

/// The process-global registry, initialized by [`crate::init`].
pub(crate) static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();

/// Lock the global registry, recovering from a poisoned mutex (a prior thread
/// panicked while holding it — the counters themselves are still consistent).
pub(crate) fn lock_registry() -> Option<std::sync::MutexGuard<'static, Registry>> {
    let reg = REGISTRY.get()?;
    Some(reg.lock().unwrap_or_else(|poisoned| {
        tracing::warn!("pulse registry lock poisoned — recovering (prior thread panicked)");
        poisoned.into_inner()
    }))
}

/// Register or retrieve a counter by label.
///
/// Idempotent: returns the same counter for the same label every time.
/// If `init()` was not called, returns a *detached* handle that works locally
/// but is never published — observability must degrade, not crash the node.
pub fn counter(label: &'static str) -> CounterHandle {
    let Some(mut reg) = lock_registry() else {
        tracing::warn!(
            label,
            "mana_pulse::counter() before init() — detached handle (not on /Pulse)"
        );
        return CounterHandle::from_arc(Arc::new(Counter::new(label)));
    };
    reg.register_counter(label)
}

/// Register or retrieve a histogram by label.
///
/// Idempotent: returns the same histogram for the same label every time.
/// If `init()` was not called, returns a *detached* handle that works locally
/// but is never published — observability must degrade, not crash the node.
pub fn histogram(label: &'static str) -> HistogramHandle {
    let Some(mut reg) = lock_registry() else {
        tracing::warn!(
            label,
            "mana_pulse::histogram() before init() — detached handle (not on /Pulse)"
        );
        return HistogramHandle::from_arc(Arc::new(Histogram::new(label)));
    };
    reg.register_histogram(label)
}

/// Number of counters rejected because [`MAX_PULSE_COUNTERS`] was exceeded.
///
/// Monotonic within a process lifetime. SCADA dashboards can alert when this
/// is non-zero; CI tripwires can assert it stays at 0 for a given config.
pub fn counters_over_capacity() -> u64 {
    COUNTERS_OVER_CAPACITY.load(Ordering::Relaxed)
}

/// Number of histograms rejected because [`MAX_PULSE_HISTOGRAMS`] was exceeded.
pub fn histograms_over_capacity() -> u64 {
    HISTOGRAMS_OVER_CAPACITY.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_counter_idempotent() {
        let mut reg = Registry::new([0u8; 32]);
        let a = reg.register_counter("test.same");
        let b = reg.register_counter("test.same");
        a.inc();
        assert_eq!(b.get(), 1, "same label must share the same counter");
    }

    #[test]
    fn register_distinct_labels() {
        let mut reg = Registry::new([0u8; 32]);
        let a = reg.register_counter("test.a");
        let b = reg.register_counter("test.b");
        a.inc();
        b.add(5);
        assert_eq!(a.get(), 1);
        assert_eq!(b.get(), 5);
    }

    #[test]
    fn register_histogram_idempotent() {
        let mut reg = Registry::new([0u8; 32]);
        let a = reg.register_histogram("test.h");
        let b = reg.register_histogram("test.h");
        a.observe(42);
        let snap = reg.collect();
        let found = snap
            .histograms
            .iter()
            .take(snap.histogram_count as usize)
            .find(|hs| hs.count == 1)
            .expect("histogram not found in snapshot");
        assert_eq!(found.sum, 42);
        let _ = b;
    }

    #[test]
    fn collect_increments_sequence() {
        let reg = Registry::new([0u8; 32]);
        let a = reg.collect();
        let b = reg.collect();
        assert_eq!(b.sequence, a.sequence + 1);
    }

    #[test]
    fn collect_carries_source_id() {
        let mut sid = [0u8; 32];
        sid[..4].copy_from_slice(b"node");
        let reg = Registry::new(sid);
        assert_eq!(reg.collect().source_id, sid);
    }
}
