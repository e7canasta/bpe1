//! mana-pulse/src/snapshot.rs — Assemble the wire snapshot.
//!
//! `snapshot()` is the producer-side join point: it stitches together the
//! registry's metric values, the readiness state machine's verdict, and a
//! wall-clock timestamp into a single `PulseSnapshotV1` for publication.

use std::sync::atomic::{AtomicI64, Ordering};

use mana_types::pulse::{PulseReady, PulseSnapshotV1, PULSE_CURRENT_SCHEMA_VERSION};

use crate::readiness::READINESS;
use crate::registry::lock_registry;

/// Weakly-monotonic guard for [`PulseSnapshotV1::timestamp_ns`].
///
/// `SystemTime::now()` can jump backwards on NTP step adjustment. Since we
/// own the single publisher thread, a simple store/load with a `max` clamp
/// is sufficient — no CAS needed.
static LAST_TIMESTAMP_NS: AtomicI64 = AtomicI64::new(0);

/// Take a snapshot of all counters and histograms for wire publication.
///
/// Called by the PulsePublisher thread. Acquires the registry lock briefly
/// to copy atomic values into the wire struct.
///
/// # Timestamp monotonicity
///
/// `timestamp_ns` uses [`std::time::SystemTime::now()`] (wall-clock), which can
/// jump backwards on NTP adjustment. Consumers that need strict monotonic
/// ordering MUST use the `sequence` field instead. The sequence is a
/// per-process atomic counter that never wraps in practice (u64 at 1 Hz = 584
/// billion years).
///
/// Within a single publisher session, `timestamp_ns` is *weakly monotonic*:
/// if the wall clock jumps backwards, we clamp to `prev_timestamp_ns + 1` so
/// dashboards never see a negative age. A sustained backward jump still shows
/// as a flatline (timestamps stop advancing), which the operator can
/// investigate.
///
/// TRIPWIRE (D-025): clinical deployments MUST use NTP slew mode (ntpd -x or
/// chrony `maxslew`), never step mode. Step mode defeats even the weak
/// monotonicity guard (timestamps freeze until real time catches up).
/// See the deploy runbook.
///
/// TRIPWIRE (D-026): the `ready` byte is binary (0/1) — a future schema
/// (PulseSnapshotV2) should split this into separate liveness and readiness
/// bits so the supervisor can distinguish "loop hung" from "pipeline starved"
/// without inferring from freshness windows.
pub fn snapshot() -> PulseSnapshotV1 {
    let now_ns = {
        use std::time::SystemTime;
        let now = SystemTime::now();
        match now.duration_since(SystemTime::UNIX_EPOCH) {
            Ok(dur) => i64::try_from(dur.as_nanos()).unwrap_or(i64::MAX),
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    "system clock is before UNIX_EPOCH (1970-01-01) — \
                     pulse timestamps will be invalid; fix the system clock"
                );
                0
            }
        }
    };

    // Weak monotonicity: clamp to at least prev + 1 so dashboards don't
    // see negative ages. Single-threaded (publisher owns this), so a
    // simple store/load is sufficient.
    let prev = LAST_TIMESTAMP_NS.load(Ordering::Acquire);
    let timestamp_ns = now_ns.max(prev.saturating_add(1));
    LAST_TIMESTAMP_NS.store(timestamp_ns, Ordering::Release);

    let metrics = {
        // INVARIANT: `snapshot()` is only ever called from the publisher thread,
        // which `lifecycle::init()` spawns *after* `REGISTRY.set()`. A `None`
        // here is therefore a broken internal invariant (programmer error), not
        // a runtime/external fault — so we panic loud rather than emit a
        // nameless degraded snapshot. The "degrade, don't crash" rule applies to
        // external faults (bad input, missing peer, SHM corruption), not to
        // init-ordering bugs we want surfaced immediately.
        let reg = lock_registry()
            .expect("pulse registry not initialized — snapshot() called before lifecycle::init()");
        reg.collect()
    };

    // The producer's verdict is binary; the supervisor layers its own
    // escalation states (2..=5) onto synthetic pulses. Route through
    // `PulseReady` so the enum is the single source of the wire byte mapping
    // on both producer and consumer sides (no bare 0/1 literal here).
    let ready: u8 = if READINESS.is_ready() {
        PulseReady::Ready
    } else {
        PulseReady::NotReady
    }
    .into();

    PulseSnapshotV1 {
        timestamp_ns,
        sequence: metrics.sequence,
        source_id: metrics.source_id,
        schema_version: PULSE_CURRENT_SCHEMA_VERSION,
        counter_count: metrics.counter_count,
        histogram_count: metrics.histogram_count,
        ready,
        _pad: [0u8; 4],
        counters: metrics.counters,
        keys: metrics.keys,
        histograms: metrics.histograms,
        histogram_keys: metrics.histogram_keys,
        _trailing_pad: [0u8; 8],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{Registry, REGISTRY};
    use std::sync::{Mutex, Once};

    static INIT: Once = Once::new();

    fn ensure_init() {
        INIT.call_once(|| {
            let _ = REGISTRY.set(Mutex::new(Registry::new([0u8; 32])));
        });
    }

    #[test]
    fn snapshot_increments_sequence() {
        ensure_init();
        let a = snapshot();
        let b = snapshot();
        // Shared global registry — parallel tests may interleave
        // collect() calls, so we only assert strict monotonicity.
        assert!(b.sequence > a.sequence);
    }

    #[test]
    fn snapshot_schema_version() {
        ensure_init();
        let snap = snapshot();
        assert_eq!(snap.schema_version, PULSE_CURRENT_SCHEMA_VERSION);
    }

    #[test]
    fn snapshot_is_valid_pod() {
        ensure_init();
        crate::counter("test.pod_unique").inc();
        let snap = snapshot();
        let bytes = bytemuck::bytes_of(&snap);
        let roundtrip: &PulseSnapshotV1 = bytemuck::from_bytes(bytes);
        assert_eq!(roundtrip.schema_version, snap.schema_version);
        assert_eq!(roundtrip.sequence, snap.sequence);
    }

    #[test]
    fn snapshot_reflects_registered_counter() {
        ensure_init();
        crate::counter("test.snapshot_counter_unique").add(7);
        let snap = snapshot();
        let found = snap
            .counters
            .iter()
            .take(snap.counter_count as usize)
            .any(|&v| v == 7);
        assert!(
            found,
            "registered counter value must appear in the snapshot"
        );
    }

    #[test]
    fn histogram_count_zero_means_unobserved() {
        // An unobserved histogram reports min=u64::MAX (seed value).
        // Consumers MUST check `count > 0` before displaying min/max —
        // otherwise operators see "18446744073709551615" and open a ticket.
        // This test locks in that invariant for the wire snapshot.
        ensure_init();
        let _h = crate::histogram("test.unobserved");
        let snap = snapshot();
        for hs in snap.histograms.iter().take(snap.histogram_count as usize) {
            if hs.count == 0 {
                // Unobserved — min/max are meaningless. The producer does NOT
                // zero them: that would lose the "never observed" signal vs
                // "observed a genuine zero" (e.g. 0 ns decode latency).
                // The invariant is on the CONSUMER: check count first.
                assert_eq!(
                    hs.min,
                    u64::MAX,
                    "unobserved histogram min must be u64::MAX (seed)"
                );
                assert_eq!(hs.max, 0, "unobserved histogram max must be 0 (seed)");
                assert_eq!(hs.sum, 0);
            }
        }
    }
}
