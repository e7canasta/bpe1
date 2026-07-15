//! Empty ecosystem validation (D-017)
//!
//! An empty ecosystem vacuously satisfies `all_advanced` — the watchdog
//! pings systemd while nothing is monitored. `--check` rejects zero streams.

use crate::config::NormalizedStream;

use super::CheckResult;

impl CheckResult {
    pub(super) fn check_streams_non_empty(&mut self, streams: &[NormalizedStream]) {
        if streams.is_empty() {
            self.errors.push(
                "ecosystem has zero streams — an empty ecosystem has no \
                 supervisors to monitor and the watchdog would ping systemd \
                 vacuously. Add at least one [[ecosystem.streams]] entry."
                    .into(),
            );
        }
    }
}
