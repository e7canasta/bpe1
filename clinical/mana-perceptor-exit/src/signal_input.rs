//! PostureLying carrier drain from `/ClinicalSignal`.

use mana_bus::SliceSubscriber;
use mana_pulse::CounterHandle;
use mana_types::clinical_signal::{ClinicalSignalV1, SignalKind};
use std::time::Instant;

/// Maximum number of ClinicalSignal frames to drain per tick.
pub const MAX_DRAIN_SIGNALS: usize = 16;

/// Result of draining posture-lying carriers from the signal bus.
#[derive(Debug, Default)]
pub struct LyingDrainResult {
    pub got_data: bool,
    pub saw_lying: bool,
    pub last_lying: Option<Instant>,
    pub receive_drops: u64,
}

/// Drain `/ClinicalSignal` and update lying posture tracking.
pub fn drain_posture_lying(
    sub: &SliceSubscriber,
    min_confidence: f32,
    mut last_lying: Option<Instant>,
    mut has_seen_lying: bool,
    receive_drops: &CounterHandle,
) -> LyingDrainResult {
    let mut got_data = false;
    let mut drops = 0u64;
    for _ in 0..MAX_DRAIN_SIGNALS {
        let sample = match sub.receive() {
            Ok(Some(s)) => s,
            Ok(None) => {
                drops += 1;
                break;
            }
            Err(e) => {
                drops += 1;
                tracing::warn!(error = %e, "/ClinicalSignal receive error");
                break;
            }
        };
        let payload = sample.payload();
        let sig: &ClinicalSignalV1 = match bytemuck::try_from_bytes(payload) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(error = %e, "/ClinicalSignal cast failed");
                continue;
            }
        };
        got_data = true;

        if sig.kind == SignalKind::PostureLying
            && sig.is_carrier()
            && sig.confidence >= min_confidence
        {
            last_lying = Some(Instant::now());
            has_seen_lying = true;
        }
    }

    receive_drops.add(drops);

    LyingDrainResult {
        got_data,
        saw_lying: has_seen_lying,
        last_lying,
        receive_drops: drops,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn max_drain_signals_is_bounded() {
        assert!(MAX_DRAIN_SIGNALS > 0);
        assert!(MAX_DRAIN_SIGNALS <= 64);
    }
}
