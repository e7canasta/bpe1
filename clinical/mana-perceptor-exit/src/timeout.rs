//! Bed-exit timeout logic (pure).

use std::time::Instant;

/// Returns `true` when PostureLying has been absent longer than `exit_timeout_ms`.
///
/// Requires `has_seen_lying` to prevent false BedExit on startup.
pub fn should_emit_bed_exit(
    has_seen_lying: bool,
    last_lying: Option<Instant>,
    exit_timeout_ms: u64,
) -> bool {
    if !has_seen_lying {
        return false;
    }
    let absent_ms = last_lying
        .map(|t| t.elapsed().as_millis())
        .unwrap_or(u128::MAX);
    absent_ms > exit_timeout_ms as u128
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn no_emit_without_prior_lying() {
        assert!(!should_emit_bed_exit(false, None, 1000));
    }

    #[test]
    fn no_emit_within_timeout() {
        let last = Instant::now();
        assert!(!should_emit_bed_exit(true, Some(last), 5000));
    }

    #[test]
    fn emit_after_timeout() {
        let last = Instant::now() - Duration::from_millis(4000);
        assert!(should_emit_bed_exit(true, Some(last), 3000));
    }
}
