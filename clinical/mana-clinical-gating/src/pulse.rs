//! Standard `/ClinicalState` pulse counters for perceptor drivers.

#![forbid(unsafe_code)]

use mana_pulse::CounterHandle;

/// Bundle of counters every perceptor driver registers for reactive gating (EPIC-F F-1).
#[derive(Clone)]
pub struct ClinicalStatePulse {
    pub received: CounterHandle,
    pub receive_drops: CounterHandle,
    pub schema_rejected: CounterHandle,
    pub gated: CounterHandle,
    pub transitions: CounterHandle,
    /// D-024: incremented when the latest decoded ClinicalState is older than
    /// `state_ttl_ms` — the gate fails open (emits) to prevent silent cortical
    /// blindness after brain crash ("eternal latch").
    pub state_stale: CounterHandle,
    /// FMEA-014: incremented when `active_states` config contains unknown values.
    /// Surfaces a silent clinical false negative (monitoring disabled by typo).
    pub active_states_invalid: CounterHandle,
}

impl ClinicalStatePulse {
    pub fn new() -> Self {
        Self {
            received: mana_pulse::counter("clinical_state.received"),
            receive_drops: mana_pulse::counter("clinical_state.receive_drops"),
            schema_rejected: mana_pulse::counter("clinical_state.schema_rejected"),
            gated: mana_pulse::counter("clinical_state.gated"),
            transitions: mana_pulse::counter("clinical_state.transitions"),
            state_stale: mana_pulse::counter("gating.state_stale"),
            active_states_invalid: mana_pulse::counter("active_states.invalid"),
        }
    }

    pub fn log_safe_state(&self, component: &str) {
        tracing::info!(
            cs_received = self.received.get(),
            cs_schema_rejected = self.schema_rejected.get(),
            cs_gated = self.gated.get(),
            cs_transitions = self.transitions.get(),
            active_states_invalid = self.active_states_invalid.get(),
            "{component} entering safe state (clinical_state pulse)"
        );
    }
}

impl Default for ClinicalStatePulse {
    fn default() -> Self {
        Self::new()
    }
}
