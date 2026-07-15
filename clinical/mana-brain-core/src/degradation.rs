//! DegradationCounter — shared failure-tracking and recovery logic.
//!
//! Both the watchdog and spec-publish subsystems use the same counter
//! pattern: count consecutive failures, degrade when a threshold is hit,
//! recover after N healthy ticks.
//!
//! The counter is pure state — the caller decides *when* a failure occurs
//! and *what* to do on degradation/recovery.

/// Monotonic failure counter with automatic recovery after sustained
/// healthy ticks.
#[derive(Debug, Clone)]
pub struct DegradationCounter {
    /// Number of consecutive failures needed to enter degraded state.
    failure_threshold: u32,
    /// Number of consecutive healthy ticks needed to exit degraded state.
    recovery_ticks: u32,
    /// Current consecutive failure count. Reset on success.
    failures: u32,
    /// Current consecutive healthy tick count while degraded. Reset on failure.
    healthy_ticks: u32,
    /// Whether the subsystem is currently in degraded state.
    pub degraded: bool,
}

impl DegradationCounter {
    #[must_use]
    pub fn new(failure_threshold: u32, recovery_ticks: u32) -> Self {
        assert!(failure_threshold > 0, "failure_threshold must be >= 1");
        assert!(recovery_ticks > 0, "recovery_ticks must be >= 1");
        Self {
            failure_threshold,
            recovery_ticks,
            failures: 0,
            healthy_ticks: 0,
            degraded: false,
        }
    }

    /// Record a failure. Returns `true` if the threshold was just reached
    /// and the caller should transition the subsystem to Degraded.
    pub fn record_failure(&mut self) -> bool {
        self.failures = self.failures.saturating_add(1);
        self.healthy_ticks = 0;
        if !self.degraded && self.failures >= self.failure_threshold {
            self.degraded = true;
            return true;
        }
        false
    }

    /// Record a success. If degraded, this is a single healthy tick;
    /// returns `true` if recovery threshold reached and the caller should
    /// exit Degraded.
    pub fn record_success(&mut self) -> bool {
        self.failures = 0;
        if self.degraded {
            self.healthy_ticks = self.healthy_ticks.saturating_add(1);
            if self.healthy_ticks >= self.recovery_ticks {
                self.degraded = false;
                self.healthy_ticks = 0;
                return true;
            }
        }
        false
    }

    /// Full reset — clears all state. Used on mode transitions.
    pub fn reset(&mut self) {
        self.failures = 0;
        self.healthy_ticks = 0;
        self.degraded = false;
    }

    #[must_use]
    pub fn failures(&self) -> u32 {
        self.failures
    }

    /// Consecutive cycles the data plane has been silent.
    #[must_use]
    pub fn cycles_silent(&self) -> u64 {
        u64::from(self.failures)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn does_not_degrade_before_threshold() {
        let mut dc = DegradationCounter::new(5, 3);
        for _ in 0..4 {
            assert!(!dc.record_failure());
        }
        assert!(!dc.degraded);
    }

    #[test]
    fn degrades_at_threshold() {
        let mut dc = DegradationCounter::new(5, 3);
        for _ in 0..4 {
            dc.record_failure();
        }
        assert!(dc.record_failure()); // 5th → degradation
        assert!(dc.degraded);
    }

    #[test]
    fn recovery_requires_consecutive_healthy_ticks() {
        let mut dc = DegradationCounter::new(2, 3);
        assert!(!dc.record_failure());
        assert!(dc.record_failure()); // degraded

        assert!(!dc.record_success()); // 1/3
        assert!(!dc.record_success()); // 2/3
        assert!(dc.record_success()); // 3/3 → recovered
        assert!(!dc.degraded);
    }

    #[test]
    fn recovery_resets_on_failure() {
        let mut dc = DegradationCounter::new(2, 3);
        dc.record_failure();
        dc.record_failure(); // degraded

        dc.record_success(); // 1/3
        dc.record_success(); // 2/3
                             // Fresh failure resets recovery, stays degraded
        assert!(!dc.record_failure()); // already degraded, no new transition
        assert!(dc.degraded);
        assert_eq!(dc.healthy_ticks, 0);
    }

    #[test]
    fn reset_clears_all() {
        let mut dc = DegradationCounter::new(2, 3);
        dc.record_failure();
        dc.record_failure();
        assert!(dc.degraded);
        dc.reset();
        assert!(!dc.degraded);
        assert_eq!(dc.failures(), 0);
    }
}
