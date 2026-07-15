//! External watcher config validation (ADR12.2)
//!
//! Validates `external_timeout_secs` range [5, 300] — silently accepting
//! 0 (instant kill) or 999999 (never fires) subverts the fail-visible
//! contract of external channel monitoring.

use crate::config::NormalizedStream;

use super::CheckResult;

impl CheckResult {
    /// ADR12.2: validate `external_timeout_secs` range when watchers are active.
    /// Silently accepting 0 (instant kill) or 999999 (never fires) subverts the
    /// fail-visible contract of external channel monitoring.
    pub(super) fn check_external_watcher_config(&mut self, streams: &[NormalizedStream]) {
        const MIN_EXTERNAL_TIMEOUT_SECS: u64 = 5;
        const MAX_EXTERNAL_TIMEOUT_SECS: u64 = 300;
        for stream in streams {
            if !stream.expects_external.is_empty() {
                let t = stream.external_timeout_secs;
                if t < MIN_EXTERNAL_TIMEOUT_SECS {
                    self.errors.push(format!(
                        "stream '{}': external_timeout_secs = {} is below minimum {} s — \
                         external channels need at least {} s of grace before warning",
                        stream.id, t, MIN_EXTERNAL_TIMEOUT_SECS, MIN_EXTERNAL_TIMEOUT_SECS,
                    ));
                }
                if t > MAX_EXTERNAL_TIMEOUT_SECS {
                    self.errors.push(format!(
                        "stream '{}': external_timeout_secs = {} exceeds maximum {} s — \
                         a value this high effectively disables external channel monitoring",
                        stream.id, t, MAX_EXTERNAL_TIMEOUT_SECS,
                    ));
                }
            }
        }
    }
}
