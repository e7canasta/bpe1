//! SustainedAlert — generic debounce helper.
//!
//! Accumulates consecutive ticks of a condition; fires when the count
//! reaches a configurable threshold. Resets when the condition becomes
//! false or when explicitly reset.

/// A debounce helper that counts consecutive ticks a condition holds
/// and fires when the count reaches `threshold`.
#[derive(Debug)]
pub struct SustainedAlert {
    threshold: u32,
    count: u32,
    fired: bool,
}

impl SustainedAlert {
    /// Create a new alert with the given activation threshold.
    ///
    /// # Panics (in dev builds)
    /// Will panic if `threshold` is 0.
    #[must_use]
    pub fn new(threshold: u32) -> Self {
        assert!(threshold > 0, "threshold must be positive");
        Self {
            threshold,
            count: 0,
            fired: false,
        }
    }

    /// Feed one tick. Returns `true` when the threshold is reached.
    /// Once fired, subsequent ticks return `false` until [`reset`](Self::reset).
    pub fn tick(&mut self, condition: bool) -> bool {
        if self.fired {
            return false;
        }
        if condition {
            self.count += 1;
            if self.count >= self.threshold {
                self.fired = true;
                return true;
            }
        } else {
            self.count = 0;
        }
        false
    }

    /// Reset the alert so it can fire again.
    pub fn reset(&mut self) {
        self.count = 0;
        self.fired = false;
    }

    /// Current tick count (for status display).
    #[must_use]
    pub fn count(&self) -> u32 {
        self.count
    }

    /// Whether the alert has been triggered.
    #[must_use]
    pub fn is_fired(&self) -> bool {
        self.fired
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fires_at_threshold() {
        let mut alert = SustainedAlert::new(3);
        assert!(!alert.tick(true));
        assert!(!alert.tick(true));
        assert!(alert.tick(true));
    }

    #[test]
    fn resets_when_condition_becomes_false() {
        let mut alert = SustainedAlert::new(10);
        assert!(!alert.tick(true));
        assert!(!alert.tick(true));
        assert!(!alert.tick(false));
        assert_eq!(alert.count(), 0);
    }

    #[test]
    fn does_not_refire_until_reset() {
        let mut alert = SustainedAlert::new(2);
        assert!(!alert.tick(true)); // count=1, threshold=2 → not yet
        assert!(alert.tick(true)); // count=2, threshold=2 → fires
        assert!(!alert.tick(true)); // already fired, no re-fire
        alert.reset();
        assert!(!alert.tick(false)); // condition false → count stays 0
        assert!(!alert.tick(true)); // count=1, threshold=2 → not yet
        assert!(alert.tick(true)); // count=2 → fires again
    }

    #[test]
    fn is_fired_returns_true_after_threshold() {
        let mut alert = SustainedAlert::new(2);
        assert!(!alert.is_fired());
        alert.tick(true);
        alert.tick(true);
        assert!(alert.is_fired());
    }
}
