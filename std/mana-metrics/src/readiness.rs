//! mana-metrics/src/readiness.rs — Freshness-based liveness + production state machine.
//!
//! `Readiness` combines two *freshness* signals once a component's loop is
//! active:
//!   - **liveness**:  the loop is iterating at all      (`main_loop_ping`)
//!   - **readiness**: it produced fresh output recently (`mark_produced`)
//!
//! Both are freshness windows, NOT instantaneous per-tick flags: a bursty
//! component (publishes once per frame, idle in between) stays ready as
//! long as it produced within the window. An instantaneous flag sampled at
//! 1 Hz would read not-ready during idle gaps and trigger false watchdog
//! escalation.
//!
//! This type is pure mechanism — no global state, no bus integration.
//! `mana-pulse` layers a process-global instance and a [`Tick`] guard on top.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Instant;

/// The readiness / liveness state for one component (or one test).
///
/// All methods are `&self` — the struct is `Sync` and can be shared
/// behind an `Arc` or a `static`. Construct with [`Readiness::new`].
pub struct Readiness {
    /// Monotonic timer epoch shared by the two freshness signals.
    /// Initialised on the first `main_loop_ping` OR `mark_produced`.
    ///
    /// While unset (no managed loop has ticked yet) the component is
    /// reported READY: a one-shot or pre-loop process that publishes
    /// pulse but never runs a managed loop must appear ready.
    ///
    /// DESIGN NOTE (deferred): this means a component with a long
    /// warm-up (e.g. model load before the first tick) reports ready
    /// during warm-up. A fail-safe "not-ready until first produce"
    /// would need an explicit opt-in API — intentionally not added here.
    epoch: OnceLock<Instant>,

    /// Nanoseconds since `epoch` of the last `main_loop_ping` — the
    /// **liveness** signal (is the loop iterating at all?).
    main_loop_last_ns: AtomicU64,

    /// Seconds without a `main_loop_ping` before the loop is considered
    /// hung. Default 5 s.
    main_loop_stale_secs: AtomicU32,

    /// Nanoseconds since `epoch` of the last `mark_produced` — the
    /// **readiness** signal (is the component producing fresh output?).
    /// `0` (the initial value) gives a startup grace window of exactly
    /// `readiness_stale_secs` before the component must have produced.
    last_produced_ns: AtomicU64,

    /// Seconds without a `mark_produced` before the component is reported
    /// not-ready (alive but not producing — starved / degraded).
    /// Default 5 s.
    readiness_stale_secs: AtomicU32,
}

impl Readiness {
    /// Create a new readiness state machine with default 5 s windows.
    pub const fn new() -> Self {
        Self {
            epoch: OnceLock::new(),
            main_loop_last_ns: AtomicU64::new(0),
            main_loop_stale_secs: AtomicU32::new(5),
            last_produced_ns: AtomicU64::new(0),
            readiness_stale_secs: AtomicU32::new(5),
        }
    }

    /// Record that the component produced fresh output (the **readiness** signal).
    pub fn mark_produced(&self) {
        let epoch = self.epoch.get_or_init(Instant::now);
        let ns = epoch.elapsed().as_nanos() as u64;
        self.last_produced_ns.store(ns, Ordering::Release);
    }

    /// Record that the main loop completed one full iteration (**liveness**).
    pub fn main_loop_ping(&self) {
        let epoch = self.epoch.get_or_init(Instant::now);
        let ns = epoch.elapsed().as_nanos() as u64;
        self.main_loop_last_ns.store(ns, Ordering::Release);
    }

    /// Set the liveness staleness threshold (seconds). 0 keeps the default.
    pub fn set_main_loop_timeout_secs(&self, secs: u32) {
        if secs > 0 {
            self.main_loop_stale_secs.store(secs, Ordering::Relaxed);
        }
    }

    /// Set the readiness staleness threshold (seconds). 0 keeps the default.
    pub fn set_readiness_timeout_secs(&self, secs: u32) {
        if secs > 0 {
            self.readiness_stale_secs.store(secs, Ordering::Relaxed);
        }
    }

    /// Compute the current readiness.
    ///
    /// Once the loop epoch exists, readiness is liveness AND production
    /// freshness. Before the epoch exists (pre-loop / one-shot), returns
    /// `true`.
    pub fn is_ready(&self) -> bool {
        match self.epoch.get() {
            Some(epoch) => {
                let now = epoch.elapsed().as_nanos() as u64;

                let live_threshold_ns =
                    self.main_loop_stale_secs.load(Ordering::Relaxed) as u64 * 1_000_000_000;
                let last_ping = self.main_loop_last_ns.load(Ordering::Acquire);
                let main_loop_ok = now.saturating_sub(last_ping) < live_threshold_ns;

                let prod_threshold_ns =
                    self.readiness_stale_secs.load(Ordering::Relaxed) as u64 * 1_000_000_000;
                let last_prod = self.last_produced_ns.load(Ordering::Acquire);
                let produced_ok = now.saturating_sub(last_prod) < prod_threshold_ns;

                main_loop_ok && produced_ok
            }
            None => true,
        }
    }
}

impl Default for Readiness {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ready_before_epoch() {
        let r = Readiness::new();
        assert!(r.is_ready());
    }

    #[test]
    fn freshness_window_immunity() {
        let r = Readiness::new();
        r.set_main_loop_timeout_secs(3600);
        r.set_readiness_timeout_secs(3600);

        r.main_loop_ping();
        r.mark_produced();
        assert!(
            r.is_ready(),
            "must be ready immediately after mark_produced"
        );
        assert!(
            r.is_ready(),
            "must stay ready during freshness window — oscillation immunity"
        );

        r.set_readiness_timeout_secs(1);
        r.readiness_stale_secs.store(0, Ordering::Relaxed);
        std::thread::sleep(std::time::Duration::from_millis(10));
        assert!(
            !r.is_ready(),
            "must be not-ready after freshness window expires"
        );

        r.set_readiness_timeout_secs(3600);
        r.mark_produced();
        assert!(r.is_ready(), "must be ready after a fresh mark_produced");
    }

    #[test]
    fn stale_liveness_reports_not_ready() {
        let r = Readiness::new();
        r.set_readiness_timeout_secs(3600);
        r.main_loop_ping();
        r.mark_produced();
        assert!(r.is_ready());

        r.main_loop_stale_secs.store(0, Ordering::Relaxed);
        std::thread::sleep(std::time::Duration::from_millis(10));
        assert!(!r.is_ready(), "stale liveness must report not-ready");
    }
}
