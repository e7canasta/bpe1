//! Reactive self-gating on `/ClinicalState` (EPIC-F F-1).
//!
//! The gate is generic over `WireCodec` — clinical uses `ClinicalCodec`;
//! a future manufacture vertical provides its own codec with different
//! discriminant/wire types.

#![forbid(unsafe_code)]

use crate::codec::{ClinicalCodec, WireCodec};
use crate::pulse::ClinicalStatePulse;
use mana_bus::SliceSubscriber;
use std::time::Instant;

/// Drain the latest state wire from a subscriber and decode into the discriminant.
pub fn drain_latest_state<C: WireCodec>(
    sub: &SliceSubscriber,
    received: &mana_pulse::CounterHandle,
    receive_drops: &mana_pulse::CounterHandle,
    schema_rejected: &mana_pulse::CounterHandle,
) -> Option<C::Discriminant> {
    let sample = match sub.receive_latest() {
        Ok(Some(s)) => s,
        Ok(None) => {
            receive_drops.inc();
            return None;
        }
        Err(e) => {
            receive_drops.inc();
            tracing::warn!(error = %e, "state receive error — bus may be down");
            return None;
        }
    };
    match C::decode_state(sample.payload()) {
        Some(state) => {
            received.inc();
            Some(state)
        }
        None => {
            schema_rejected.inc();
            if schema_rejected.get().is_power_of_two() {
                tracing::warn!(
                    rejected = schema_rejected.get(),
                    "state decode rejected — possible schema version mismatch or corrupt wire"
                );
            }
            None
        }
    }
}

/// Convenience alias: drain the latest ClinicalStateV1 from a subscriber.
/// Equivalent to `drain_latest_state::<ClinicalCodec>(...)`.
pub fn drain_latest_clinical_state(
    sub: &SliceSubscriber,
    received: &mana_pulse::CounterHandle,
    receive_drops: &mana_pulse::CounterHandle,
    schema_rejected: &mana_pulse::CounterHandle,
) -> Option<mana_types::clinical_state::ClinicalState> {
    drain_latest_state::<ClinicalCodec>(sub, received, receive_drops, schema_rejected)
}

/// Parse `active_states` config strings into discriminant values.
///
/// Empty input means "always active" (no gating). Unknown values cause an error.
/// FMEA-014: silently disabled gating is a clinical false negative —
/// unknown values must reject startup.
pub fn parse_active_states_generic<C: WireCodec>(
    strings: &[String],
) -> anyhow::Result<Vec<C::Discriminant>> {
    if strings.is_empty() {
        return Ok(Vec::new());
    }
    let mut parsed = Vec::with_capacity(strings.len());
    for s in strings {
        match C::parse_state(s) {
            Some(state) => parsed.push(state),
            None => {
                anyhow::bail!(
                    "unknown state '{s}' in active_states config — valid values: {}",
                    C::valid_state_names()
                );
            }
        }
    }
    Ok(parsed)
}

/// Convenience alias: parse ClinicalState strings from config.
/// Equivalent to `parse_active_states_generic::<ClinicalCodec>(strings)`.
pub fn parse_active_states(
    strings: &[String],
) -> anyhow::Result<Vec<mana_types::clinical_state::ClinicalState>> {
    parse_active_states_generic::<ClinicalCodec>(strings)
}

/// Reactive gate: drains a state topic and tracks transitions.
///
/// Defaults to `ClinicalCodec` for backward compatibility with all existing
/// clinical perceptor code.
///
/// D-024: when the brain dies, the last `ClinicalStateV1` sample persists in
/// shared memory indefinitely (iceoryx2 does not expire samples). Without a
/// TTL, a perceptor whose `active_states` does not include the latched state
/// stays gated forever — the "eternal latch" blind spot. `state_ttl_ms`
/// (configurable physical units, ms) cuts the latch: when no fresh state
/// arrives within the window, the gate fails open, the `gating.state_stale`
/// counter increments, and a power-of-two warning alerts the operator.
pub struct ReactiveGate<C: WireCodec = ClinicalCodec> {
    active_states: Vec<C::Discriminant>,
    last_state: Option<C::Discriminant>,
    pulse: ClinicalStatePulse,
    /// D-024: maximum age of the last decoded state before the gate fails open.
    /// 0 = disabled (backward-compatible — the eternal latch is in effect).
    state_ttl_ms: u64,
    /// D-024: wall-clock instant of the last successful state decode. Used to
    /// detect staleness independently of the wire's own timestamp (which may
    /// also be stale if the brain crashed mid-publish).
    last_fresh_reception: Option<Instant>,
}

impl<C: WireCodec> ReactiveGate<C> {
    pub fn new(active_state_strings: &[String], pulse: ClinicalStatePulse) -> anyhow::Result<Self> {
        Ok(Self {
            active_states: parse_active_states_generic::<C>(active_state_strings)?,
            last_state: None,
            pulse,
            state_ttl_ms: 0,
            last_fresh_reception: None,
        })
    }

    pub fn from_states(active_states: Vec<C::Discriminant>, pulse: ClinicalStatePulse) -> Self {
        Self {
            active_states,
            last_state: None,
            pulse,
            state_ttl_ms: 0,
            last_fresh_reception: None,
        }
    }

    /// D-024: set the state TTL in milliseconds. 0 disables staleness
    /// detection (backward-compatible). When non-zero, a state that hasn't
    /// been refreshed within this window is treated as absent — the gate
    /// fails open rather than blocking emission.
    pub fn set_state_ttl_ms(&mut self, ms: u64) {
        self.state_ttl_ms = ms;
    }

    pub fn active_states(&self) -> &[C::Discriminant] {
        &self.active_states
    }

    /// Drain the state topic when gating is configured. Returns the **latched**
    /// state (z⁻¹ — ADR-016 D1): `receive_latest` consumes the queue, so on
    /// ticks where no fresh sample arrived the last decoded state still gates.
    /// Without the latch, gating only acts on the exact tick a sample lands —
    /// any perceptor ticking faster than the brain leaks signals in gated
    /// states (false-alarm vector in `Empty`).
    ///
    /// Returns `None` (→ fail-open in `allows_emission`) when:
    /// - gating is disabled (`active_states` empty),
    /// - no state was ever received (D-024 cold start), or
    /// - **D-024**: the latch is older than `state_ttl_ms` — stale context is
    ///   no context; the latch is dropped, never trusted forever.
    pub fn drain(&mut self, sub: &SliceSubscriber) -> Option<C::Discriminant> {
        if self.active_states.is_empty() {
            return None;
        }
        let s = drain_latest_state::<C>(
            sub,
            &self.pulse.received,
            &self.pulse.receive_drops,
            &self.pulse.schema_rejected,
        );
        self.apply_drained(s)
    }

    /// Latch + TTL core, split from the bus drain so tests exercise the
    /// semantics without a subscriber. A fresh decode refreshes latch and
    /// clock; absence of a sample keeps the latch (that is the z⁻¹); a latch
    /// beyond the TTL is dropped and the gate fails open (D-024).
    fn apply_drained(&mut self, s: Option<C::Discriminant>) -> Option<C::Discriminant> {
        if let Some(new) = s {
            if self.last_state != Some(new) {
                self.pulse.transitions.inc();
            }
            self.last_state = Some(new);
            self.last_fresh_reception = Some(Instant::now());
        }
        if self.is_state_stale() {
            self.pulse.state_stale.inc();
            if self.pulse.state_stale.get().is_power_of_two() {
                tracing::warn!(
                    stale_count = self.pulse.state_stale.get(),
                    state_ttl_ms = self.state_ttl_ms,
                    "D-024: ClinicalState is stale — latch dropped, gate fail-open. \
                     Check brain health. (counter: gating.state_stale)"
                );
            }
            self.last_state = None;
            return None;
        }
        self.last_state
    }

    /// Returns whether emission is allowed for the current state.
    ///
    /// When gating is disabled (`active_states` empty), always returns `true`.
    /// When gating is enabled, `state` must be `Some` and in `active_states`.
    pub fn allows_emission(&mut self, state: Option<C::Discriminant>) -> bool {
        if self.active_states.is_empty() {
            return true;
        }
        let Some(state) = state else {
            return true;
        };
        if self.active_states.contains(&state) {
            true
        } else {
            self.pulse.gated.inc();
            false
        }
    }

    pub fn pulse(&self) -> &ClinicalStatePulse {
        &self.pulse
    }

    /// D-024: returns true when a TTL is configured and no fresh state
    /// has been received within the window.
    fn is_state_stale(&self) -> bool {
        if self.state_ttl_ms == 0 {
            return false;
        }
        match self.last_fresh_reception {
            Some(fresh) => fresh.elapsed().as_millis() > self.state_ttl_ms as u128,
            None => false,
        }
    }

    /// D-024: set the internal reception clock for use by tests that need
    /// to simulate staleness without a real ClinicalState publisher.
    #[cfg(test)]
    fn set_last_fresh_reception(&mut self, at: Option<Instant>) {
        self.last_fresh_reception = at;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::ClinicalCodec;
    use mana_types::clinical_state::ClinicalState;

    type Gate = ReactiveGate<ClinicalCodec>;

    #[test]
    fn parse_active_states_all_known() {
        let states = parse_active_states_generic::<ClinicalCodec>(&[
            "idle".into(),
            "monitoring".into(),
            "exit_attempt".into(),
            "empty".into(),
        ])
        .unwrap();
        assert_eq!(states.len(), 4);
        assert!(states.contains(&ClinicalState::Idle));
        assert!(states.contains(&ClinicalState::Monitoring));
    }

    #[test]
    fn parse_active_states_unknown_rejected() {
        let result = parse_active_states_generic::<ClinicalCodec>(&["walking".into()]);
        assert!(result.is_err());
    }

    /// Guard against the typo FMEA-014 is named after: misspelling "monitoring"
    /// as "monitoringg" silently disables ALL clinical signal emission. Empty
    /// active_states means "always active" (no gating). A single-entry typo
    /// means "active only for unknown state" — the gate blocks everything.
    #[test]
    fn fmea_014_monitoringg_typo_rejected_at_startup() {
        let result = parse_active_states_generic::<ClinicalCodec>(&["monitoringg".into()]);
        assert!(
            result.is_err(),
            "FMEA-014: 'monitoringg' typo must reject startup, not silently disable monitoring"
        );
        let msg = result.unwrap_err().to_string();
        assert!(
            msg.contains("monitoringg"),
            "error message must cite the offending string"
        );
        assert!(
            msg.contains("valid values"),
            "error message must list valid values so operator can fix the typo"
        );
    }

    #[test]
    fn parse_active_states_empty_means_no_gating() {
        let states = parse_active_states_generic::<ClinicalCodec>(&[]).unwrap();
        assert!(states.is_empty());
    }

    #[test]
    fn gate_allows_when_disabled() {
        let mut gate = Gate::new(&[], ClinicalStatePulse::new()).unwrap();
        assert!(gate.allows_emission(None));
        assert!(gate.allows_emission(Some(ClinicalState::Idle)));
    }

    #[test]
    fn gate_blocks_when_not_in_active() {
        let mut gate = Gate::new(&["monitoring".into()], ClinicalStatePulse::new()).unwrap();
        assert!(!gate.allows_emission(Some(ClinicalState::Idle)));
        assert!(gate.allows_emission(Some(ClinicalState::Monitoring)));
    }

    // ── D-024 staleness tests ─────────────────────────────────

    /// Helper: create a gate with a short TTL and advance the internal
    /// reception clock backward by `age`, simulating a stale state.
    fn gate_with_ttl_and_age(ttl_ms: u64, age: std::time::Duration) -> ReactiveGate<ClinicalCodec> {
        let mut gate = Gate::new(&["monitoring".into()], ClinicalStatePulse::new()).unwrap();
        gate.set_state_ttl_ms(ttl_ms);
        gate.set_last_fresh_reception(Some(std::time::Instant::now() - age));
        gate
    }

    #[test]
    fn d024_cold_start_no_state_ever_seen_emits() {
        let mut gate = Gate::new(&["monitoring".into()], ClinicalStatePulse::new()).unwrap();
        gate.set_state_ttl_ms(2000);
        // No state ever received — last_fresh_reception is None.
        // allows_emission(None) should return true (fail-open).
        assert!(gate.allows_emission(None));
    }

    #[test]
    fn d024_fresh_state_gate_works() {
        let gate = gate_with_ttl_and_age(2000, std::time::Duration::from_millis(100));
        // 100ms < 2000ms TTL → not stale
        assert!(!gate.is_state_stale());
    }

    #[test]
    fn d024_stale_state_fails_open() {
        let gate = gate_with_ttl_and_age(200, std::time::Duration::from_millis(300));
        // 300ms > 200ms TTL → stale
        assert!(gate.is_state_stale());
    }

    #[test]
    fn d024_staleness_disabled_when_ttl_is_zero() {
        let mut gate = Gate::new(&["monitoring".into()], ClinicalStatePulse::new()).unwrap();
        // TTL defaults to 0 → staleness detection is off
        gate.set_last_fresh_reception(Some(
            std::time::Instant::now() - std::time::Duration::from_secs(3600),
        ));
        assert!(!gate.is_state_stale());
    }

    #[test]
    fn d024_stale_counter_increments() {
        let mut gate = Gate::new(&["monitoring".into()], ClinicalStatePulse::new()).unwrap();
        gate.set_state_ttl_ms(1);
        gate.set_last_fresh_reception(Some(
            std::time::Instant::now() - std::time::Duration::from_secs(10),
        ));
        // Simulate what drain() does when stale:
        assert!(gate.is_state_stale());
        gate.pulse.state_stale.inc();
        assert_eq!(gate.pulse.state_stale.get(), 1);
        gate.pulse.state_stale.inc();
        assert_eq!(gate.pulse.state_stale.get(), 2);
        // 2 is power of two — the warn path triggers here
        assert!(gate.pulse.state_stale.get().is_power_of_two());
    }

    #[test]
    fn d024_brain_dead_mid_session() {
        // Scenario: gate was receiving Monitoring state, then brain dies.
        // The last_fresh_reception ages past the TTL. On next drain(),
        // the gate returns None (fail-open). The perceptor not in the
        // active set would previously have been blocked forever
        // ("eternal latch" — eliminated by D-024).
        let mut gate = Gate::new(&["monitoring".into()], ClinicalStatePulse::new()).unwrap();
        gate.set_state_ttl_ms(1000);
        // Fresh state: not stale
        gate.set_last_fresh_reception(Some(std::time::Instant::now()));
        assert!(!gate.is_state_stale());
        // Brain dead for 2 seconds: stale
        gate.set_last_fresh_reception(Some(
            std::time::Instant::now() - std::time::Duration::from_secs(2),
        ));
        assert!(gate.is_state_stale());
        // Gate fails open → allow emission even though Idle is not in active_states
        assert!(gate.allows_emission(None));
    }

    // ── Latch semantics (review post-C2): the z⁻¹ is real ────────

    #[test]
    fn latch_holds_between_samples() {
        // receive_latest CONSUMES the queue: quiet ticks drain None. The gate
        // must keep gating on the latched state, or any perceptor ticking
        // faster than the brain leaks signals in gated states (Empty!).
        let mut gate = Gate::new(&["monitoring".into()], ClinicalStatePulse::new()).unwrap();
        gate.set_state_ttl_ms(60_000);
        assert_eq!(
            gate.apply_drained(Some(ClinicalState::Empty)),
            Some(ClinicalState::Empty)
        );
        // Quiet tick — no fresh sample. The latch answers, not None.
        assert_eq!(gate.apply_drained(None), Some(ClinicalState::Empty));
        // And Empty is not in active_states → emission stays gated.
        assert!(!gate.allows_emission(Some(ClinicalState::Empty)));
    }

    #[test]
    fn latch_drops_when_stale_and_fails_open() {
        let mut gate = Gate::new(&["monitoring".into()], ClinicalStatePulse::new()).unwrap();
        gate.set_state_ttl_ms(10);
        gate.apply_drained(Some(ClinicalState::Empty));
        gate.set_last_fresh_reception(Some(
            std::time::Instant::now() - std::time::Duration::from_millis(100),
        ));
        // Stale: the latch is dropped (stale context is no context) and the
        // gate fails open — D-024, never a mute perceptor.
        assert_eq!(gate.apply_drained(None), None);
        assert!(gate.allows_emission(None));
        assert!(gate.pulse().state_stale.get() >= 1);
    }

    #[test]
    fn transitions_count_only_real_changes() {
        let mut gate = Gate::new(&["monitoring".into()], ClinicalStatePulse::new()).unwrap();
        gate.set_state_ttl_ms(60_000);
        gate.apply_drained(Some(ClinicalState::Empty));
        gate.apply_drained(None); // quiet tick — NOT a transition
        gate.apply_drained(Some(ClinicalState::Empty)); // repeated — NOT a transition
        assert_eq!(gate.pulse().transitions.get(), 1);
        gate.apply_drained(Some(ClinicalState::Monitoring));
        assert_eq!(gate.pulse().transitions.get(), 2);
    }
}
