//! PerceptorShell — shared perceptor driver base (Linux subsystem pattern).
//!
//! Generic over `C: WireCodec` and `Sig: Pod`. Defaults to `ClinicalCodec` +
//! `ClinicalSignalV1` for backward compatibility with all existing clinical
//! perceptors. A future manufacture vertical opts in by passing its own codec
//! and signal type.

#![forbid(unsafe_code)]

use crate::codec::{ClinicalCodec, WireCodec};
use crate::publish::publish_signal;
use crate::pulse::ClinicalStatePulse;
use crate::reactive_gate::ReactiveGate;
use anyhow::Context;
use bytemuck::Pod;
use iceoryx2::node::Node;
use iceoryx2::service::ipc;
use mana_bus::{SlicePublisher, SliceSubscriber};
use mana_safety::SafetyHandle;
use mana_types::clinical_signal::ClinicalSignalV1;
use std::marker::PhantomData;
use std::time::Instant;

/// Configuration for `ClinicalPerceptorShell::init`.
pub struct PerceptorShellConfig<'a> {
    pub node: &'a Node<ipc::Service>,
    pub prefix: &'a str,
    pub config_path: String,
    pub active_state_strings: &'a [String],
    pub producer_id: [u8; 16],
    pub cadence_ms: u64,
    pub state_topic: &'a str,
    pub signal_topic: &'a str,
    pub qos: &'a crate::QosConfig,
    /// D-024: clinical state TTL in milliseconds. When the last decoded
    /// `ClinicalState` is older than this, the gate fails open. 0 disables
    /// staleness detection (backward-compatible). Default 2000 ms.
    pub state_ttl_ms: Option<u64>,
    /// Component identifier for mana-safety degradation signals (max 31 bytes).
    /// Emitted as the `source_id` field of every `DegradedV1` this shell publishes
    /// on `/Health/degraded` when reconfiguration fails (FMEA-014).
    pub source_id: &'a str,
}

/// Result of a perceptor tick body.
pub enum TickAction<Sig = ClinicalSignalV1> {
    Idle,
    Emit(Sig),
}

/// Shared infrastructure for perceptor drivers.
///
/// Defaults to ClinicalCodec + ClinicalSignalV1 — all existing clinical
/// perceptors compile without any source changes.
pub struct ClinicalPerceptorShell<C: WireCodec = ClinicalCodec, Sig = ClinicalSignalV1> {
    state_sub: SliceSubscriber,
    signal_pub: SlicePublisher,
    gate: ReactiveGate<C>,
    cadence_ms: u64,
    last_emit: Instant,
    config_path: String,
    producer_id: [u8; 16],
    cs_pulse: ClinicalStatePulse,
    pulse_publish_errors: mana_pulse::CounterHandle,
    safety: SafetyHandle,
    /// FMEA safety escalator: increments when `safety.is_alive()` returns false,
    /// meaning `DegradedV1` signals are no longer reaching the bus. The operator
    /// MUST be told that the alarm channel for degradation is dead.
    pulse_safety_publisher_dead: mana_pulse::CounterHandle,
    _phantom: PhantomData<fn() -> Sig>,
}

impl<C: WireCodec, Sig: Pod> ClinicalPerceptorShell<C, Sig> {
    pub fn init(cfg: PerceptorShellConfig) -> anyhow::Result<Self> {
        let state_svc = format!(
            "{}/{state_topic}",
            cfg.prefix,
            state_topic = cfg.state_topic
        );
        let signal_svc = format!(
            "{}/{signal_topic}",
            cfg.prefix,
            signal_topic = cfg.signal_topic
        );

        let state_sub = SliceSubscriber::for_type_with_qos::<C::Wire>(
            cfg.node,
            &state_svc,
            cfg.qos.profile_for(cfg.state_topic),
        )
        .context(format!("subscribe /{}", cfg.state_topic))?;

        let signal_pub = SlicePublisher::for_type_with_qos::<Sig>(
            cfg.node,
            &signal_svc,
            0,
            cfg.qos.profile_for(cfg.signal_topic),
        )
        .context(format!("publish /{}", cfg.signal_topic))?;

        let cs_pulse = ClinicalStatePulse::new();
        let mut gate = ReactiveGate::<C>::new(cfg.active_state_strings, cs_pulse.clone())?;
        if let Some(ttl_ms) = cfg.state_ttl_ms {
            if ttl_ms > 0 {
                gate.set_state_ttl_ms(ttl_ms);
            }
        }
        let safety = SafetyHandle::new(cfg.source_id, cfg.prefix)
            .context("mana-safety: create SafetyHandle")?;

        Ok(Self {
            state_sub,
            signal_pub,
            gate,
            cadence_ms: cfg.cadence_ms,
            last_emit: Instant::now(),
            config_path: cfg.config_path,
            producer_id: cfg.producer_id,
            cs_pulse,
            pulse_publish_errors: mana_pulse::counter("signals.publish_errors"),
            safety,
            pulse_safety_publisher_dead: mana_pulse::counter("safety.publisher_dead"),
            _phantom: PhantomData,
        })
    }

    pub fn config_path(&self) -> &str {
        &self.config_path
    }

    /// The 16-byte producer identifier stamped into every signal this
    /// perceptor emits. Immutable after `init()` — perceptors read it
    /// to populate the `producer_id` field of their output wire types.
    pub fn producer_id(&self) -> [u8; 16] {
        self.producer_id
    }

    pub fn set_cadence_ms(&mut self, ms: u64) {
        self.cadence_ms = ms;
    }

    pub fn cadence_ms(&self) -> u64 {
        self.cadence_ms
    }

    pub fn signal_pub(&self) -> &SlicePublisher {
        &self.signal_pub
    }

    pub fn clinical_state_pulse(&self) -> &ClinicalStatePulse {
        &self.cs_pulse
    }

    pub fn gate(&self) -> &ReactiveGate<C> {
        &self.gate
    }

    pub fn gate_mut(&mut self) -> &mut ReactiveGate<C> {
        &mut self.gate
    }

    pub fn poll_reconfigure(&self) -> Option<String> {
        if !mana_pulse::is_reconfigure_requested() {
            return None;
        }
        let read = std::fs::read_to_string(&self.config_path);
        mana_pulse::clear_reconfigure();
        match read {
            Ok(toml_str) => Some(toml_str),
            Err(e) => {
                tracing::warn!(error = %e, config = %self.config_path, "reconfigure read failed");
                None
            }
        }
    }

    /// Emit a degradation signal on `/Health/degraded` via mana-safety.
    ///
    /// Fire-and-forget — if the publisher thread has died, the safety handle
    /// traces an error and returns silently. Callable from the tick loop
    /// after a reconfigure parse failure or `active_states` validation error.
    pub fn emit_safety(&self, reason: u32, severity: u8, detail: &str) {
        if !self.safety.is_alive() {
            self.pulse_safety_publisher_dead.inc();
            if self.pulse_safety_publisher_dead.get().is_power_of_two() {
                tracing::error!(
                    total_dead_emits = self.pulse_safety_publisher_dead.get(),
                    "mana-safety: publisher thread is DEAD — all degradation signals \
                     (including this one) are silently lost. Check /Health/degraded \
                     from another component to confirm. (counter: safety.publisher_dead)"
                );
            }
            return;
        }
        self.safety.emit(reason, severity, detail);
    }

    /// Drain the state topic for reactive gating. `None` when gating disabled.
    pub fn drain_clinical_state(&mut self) -> Option<C::Discriminant> {
        self.gate.drain(&self.state_sub)
    }

    /// Returns `true` when enough time has passed since the last emission
    /// to honor the perceptor's configured cadence. The caller MUST check
    /// this before calling `commit_emit()` — cadence is not enforced internally.
    pub fn cadence_ready(&self) -> bool {
        self.last_emit.elapsed().as_millis() >= self.cadence_ms as u128
    }

    /// Reactive self-gating (EPIC-F F-1): gated AFTER input drain.
    pub fn gate_allows(&mut self, state: Option<C::Discriminant>) -> bool {
        self.gate.allows_emission(state)
    }

    /// Publish a signal wire on the bus. Advances `last_emit` — cadence
    /// tracking is the caller's responsibility via `cadence_ready()`.
    pub fn commit_emit(&mut self, wire: &Sig) -> anyhow::Result<()> {
        publish_signal(&self.signal_pub, wire)?;
        self.last_emit = Instant::now();
        Ok(())
    }

    /// Log the current safe-state (inactive) component condition to Pulse.
    /// Called by perceptor tick bodies when the reactive gate blocks emission.
    pub fn log_clinical_state_safe_state(&self, component: &str) {
        self.cs_pulse.log_safe_state(component);
    }

    /// Apply cadence + reactive gate + publish for a tick body result.
    pub fn finalize_action(
        &mut self,
        current_state: Option<C::Discriminant>,
        action: TickAction<Sig>,
    ) -> anyhow::Result<bool> {
        match action {
            TickAction::Idle => Ok(false),
            TickAction::Emit(wire) => {
                if !self.cadence_ready() {
                    return Ok(false);
                }
                if !self.gate_allows(current_state) {
                    return Ok(false);
                }
                match self.commit_emit(&wire) {
                    Ok(()) => Ok(true),
                    Err(e) => {
                        self.pulse_publish_errors.inc();
                        if self.pulse_publish_errors.get().is_power_of_two() {
                            tracing::warn!(
                                error = %e,
                                total = self.pulse_publish_errors.get(),
                                "signal publish failed (transient back-pressure) — dropped, will re-emit"
                            );
                        }
                        Ok(false)
                    }
                }
            }
        }
    }
}
