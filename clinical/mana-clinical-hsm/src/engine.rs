//! HSM engine — thin orchestrator over scan cycle, adapter, and clinical state.

use mana_clinical_engine::{ClinicalEngine, ClinicalInputs, ClinicalSignalFrame, SceneFrame};
use mana_clinical_states::{capabilities_types::Capabilities, tree::FsmTree, SceneContext};
use mana_pulse::CounterHandle;
use mana_types::clinical_state::ClinicalStateV1;
use mana_types::event::SceneEventV1;

use crate::adapter;
use crate::clinical_state::ClinicalStateTracker;
use crate::clock::MonotonicClock;
use crate::config::{self, PoseSource};
use crate::scan;
use crate::tree;

/// Engine name as matched by the TOML `engine = "hsm"` key.
pub const ENGINE_NAME: &str = "hsm";

/// HSM clinical engine — implements `ClinicalEngine` over the FSM tree.
pub struct HsmEngine {
    tree: FsmTree,
    ctx: SceneContext,
    source_id: u32,
    stream_id: String,
    pending_events: Vec<SceneEventV1>,
    last_frame_id: u64,
    last_timestamp_ns: i64,
    event_mapping: config::EventMappingConfig,
    pose_source: PoseSource,
    guard_policy: config::GuardPolicyType,
    stale_signal_ms: u64,
    min_signal_confidence: f32,
    clinical: ClinicalStateTracker,
    clock: MonotonicClock,
    /// Resident posture carried across ticks (signal-mode). Held through brief
    /// posture-carrier gaps so a transient dropout doesn't fire a false bed-exit;
    /// see `adapter::populate_context_from_signals`.
    last_resident_posture: mana_clinical_states::Posture,
    /// FMEA-018: count of signals (carriers + stimuli) discarded due to staleness.
    pulse_stale_signals: CounterHandle,
}

impl HsmEngine {
    /// Build the FSM tree + a fresh `SceneContext` from config. Shared by `new`
    /// and `reconfigure` so the two cannot diverge in how they wire the bed ROI
    /// and topology (they already had, silently, before this was extracted).
    fn build_tree_and_ctx(cfg: &config::HsmConfig) -> (FsmTree, SceneContext) {
        let mut ctx = SceneContext::new(Capabilities::default());
        if let Some(ref bed) = cfg.monitoring.bed {
            if let Some(roi) = bed.to_roi_def(&cfg.stream_id) {
                ctx.ensure_bed("bed_0", Some(roi));
            }
        }
        let tree = tree::build_tree(&cfg.monitoring, &cfg.stream_id);
        (tree, ctx)
    }

    /// Create a new HSM engine from TOML rules.
    pub fn new(source_id: u32, rules_toml: &toml::Value) -> anyhow::Result<Self> {
        let cfg = config::HsmConfig::from_toml_value(rules_toml)?;

        let (tree, ctx) = Self::build_tree_and_ctx(&cfg);

        Ok(Self {
            tree,
            ctx,
            source_id,
            stream_id: cfg.stream_id,
            pending_events: Vec::new(),
            last_frame_id: 0,
            last_timestamp_ns: 0,
            event_mapping: cfg.events,
            pose_source: cfg.monitoring.room.pose_source,
            guard_policy: cfg.monitoring.room.guard_policy,
            stale_signal_ms: cfg.monitoring.room.stale_signal_ms,
            min_signal_confidence: cfg.monitoring.room.min_signal_confidence,
            clinical: ClinicalStateTracker::new(cfg.monitoring.room.initial_clinical_state),
            clock: MonotonicClock::default(),
            last_resident_posture: mana_clinical_states::Posture::OutOfView,
            pulse_stale_signals: mana_pulse::counter("clinical.stale_signal"),
        })
    }

    fn tick_inner(&mut self, frame: &SceneFrame) -> Vec<SceneEventV1> {
        let now = self.clock.advance(frame.scene.timestamp_ns);

        adapter::populate_context(&mut self.ctx, frame, now, self.pose_source);

        let events = scan::run_scan_cycle(
            &mut self.tree,
            &mut self.ctx,
            self.guard_policy,
            &self.stream_id,
            crate::event_map::FrameMeta {
                frame_id: frame.scene.frame_id,
                timestamp_ns: frame.scene.timestamp_ns,
            },
            self.source_id,
            &self.event_mapping,
        );

        self.last_frame_id = frame.scene.frame_id;
        self.last_timestamp_ns = frame.scene.timestamp_ns;
        self.clinical
            .update_from_context(&self.ctx, frame.scene.timestamp_ns);

        events
    }

    fn tick_inner_signals(&mut self, signals: &ClinicalSignalFrame) -> Vec<SceneEventV1> {
        // Two clocks, two purposes (Tesla review):
        //  - `newest_mono_ns` (BC-009 capture-monotonic) drives the FSM timer
        //    accumulator — the correct ego-time source: immune to NTP steps that
        //    would otherwise inflate a dwell. `capture_mono_ns == 0` is the sentinel
        //    for synthetic/test signals with no monotonic info.
        //  - `newest_wall_ns` is truthful wall-clock, used only for event metadata
        //    (downstream consumers want real times).
        let mut newest_mono_ns: i64 = 0;
        let mut newest_wall_ns: i64 = 0;
        for sig in signals
            .carriers
            .iter()
            .flatten()
            .chain(signals.stimuli.iter())
        {
            newest_mono_ns = newest_mono_ns.max(sig.capture_mono_ns.0);
            newest_wall_ns = newest_wall_ns.max(sig.wall_ns.0);
        }

        // Prefer the monotonic clock; fall back to wall only when no signal carries
        // monotonic info (sentinel 0 — synthetic/test). A deployment is uniformly
        // one or the other, so epochs never mix mid-stream; the clock's forward-jump
        // clamp bounds any one-off boundary transition anyway.
        let clock_src = if newest_mono_ns > 0 {
            newest_mono_ns
        } else {
            newest_wall_ns
        };
        let now = self.clock.advance(clock_src);

        // Staleness is the engine's gate (needs capture_mono_ns + stale_signal_ms
        // config). Confidence is NOT re-checked here — the boundary node's frame
        // ingest is the single confidence gate (synced via signal_confidence_floor),
        // so re-filtering it here would be redundant and a future desync trap.
        let stale_threshold_us = (self.stale_signal_ms * 1000) as i64;
        let active_carriers = self
            .clinical
            .filter_stale_carriers(&signals.carriers, stale_threshold_us);
        // FMEA-018: count stale carriers — present in the frame but absent after
        // filtering, meaning they were rejected by the staleness gate. The counter
        // surfaces silent carrier loss (perceptor frozen, clock skew, queue lag).
        let stale_carrier_count = signals
            .carriers
            .iter()
            .zip(active_carriers.iter())
            .filter(|(before, after)| before.is_some() && after.is_none())
            .count();
        // FMEA-018: filter stale stimuli — a BedExit stimulus carrying an old
        // capture_mono_ns (delayed queue, perceptor stall) must never feed the
        // FSM. Discard it with the same staleness threshold as carriers.
        // The safe-default rule: if elapsed_us_mono returns None (implausibly old
        // or future stamp), treat as stale (can't judge = don't trust).
        let stale_stimuli_count = signals
            .stimuli
            .iter()
            .filter(|s| {
                s.capture_mono_ns.0 != 0
                    && mana_types::elapsed_us_mono(s.capture_mono_ns.0)
                        .is_none_or(|age_us| age_us >= stale_threshold_us as u64)
            })
            .count();
        if stale_carrier_count > 0 || stale_stimuli_count > 0 {
            let stale_total = stale_carrier_count + stale_stimuli_count;
            for _ in 0..stale_total {
                self.pulse_stale_signals.inc();
            }
            if self.pulse_stale_signals.get().is_power_of_two() {
                let count = self.pulse_stale_signals.get();
                let threshold = self.stale_signal_ms;
                tracing::warn!(
                    total_stale = count,
                    threshold_ms = threshold,
                    stale_carriers = stale_carrier_count,
                    stale_stimuli = stale_stimuli_count,
                    "stale signals discarded — {stale_carriers} carriers + {stale_stimuli} stimuli \
                     older than {threshold} ms. Upstream perceptor may be frozen \
                     or the bus queue is backed up. (FMEA-018: counter clinical.stale_signal)",
                    stale_carriers = stale_carrier_count,
                    stale_stimuli = stale_stimuli_count,
                    threshold = threshold,
                );
            }
        }
        self.clinical.record_carrier_provenance(&active_carriers);

        // A BedExit stimulus this tick (edge-triggered, exit-detector's timeout)
        // is the fail-safe input to the adapter — see populate_context_from_signals.
        // Stale stimuli (capture_mono_ns older than stale_threshold_us) are
        // excluded: a delayed BedExit from a backed-up queue must not trigger a
        // transition the FSM already processed (FMEA-018).
        let bed_exit_stimulus = signals.stimuli.iter().any(|s| {
            s.kind == mana_types::clinical_signal::SignalKind::BedExit
                && (s.capture_mono_ns.0 == 0
                    || mana_types::elapsed_us_mono(s.capture_mono_ns.0)
                        .is_some_and(|age_us| age_us < stale_threshold_us as u64))
        });

        self.last_resident_posture = adapter::populate_context_from_signals(
            &mut self.ctx,
            &active_carriers,
            self.last_resident_posture,
            bed_exit_stimulus,
            now,
        );

        self.last_frame_id = self.last_frame_id.wrapping_add(1);
        self.last_timestamp_ns = newest_wall_ns;

        let events = scan::run_scan_cycle(
            &mut self.tree,
            &mut self.ctx,
            self.guard_policy,
            &self.stream_id,
            crate::event_map::FrameMeta {
                frame_id: self.last_frame_id,
                timestamp_ns: newest_wall_ns,
            },
            self.source_id,
            &self.event_mapping,
        );

        self.clinical.update_from_context(&self.ctx, newest_wall_ns);

        events
    }
}

impl ClinicalEngine for HsmEngine {
    fn name(&self) -> &'static str {
        ENGINE_NAME
    }

    fn required_inputs(&self) -> ClinicalInputs {
        ClinicalInputs {
            needs_scene: true,
            needs_entity: self.pose_source == PoseSource::Keypoints,
            // Capability, not a per-tick requirement: the HSM can run signal-mode
            // (via tick_signals) and also scene-mode. The node gates on this for
            // `source = "signals"`.
            supports_signals: true,
        }
    }

    fn tick(&mut self, frame: &SceneFrame) -> Vec<SceneEventV1> {
        let mut events: Vec<SceneEventV1> = self.pending_events.drain(..).collect();
        events.extend(self.tick_inner(frame));
        events
    }

    fn tick_signals(&mut self, signals: &ClinicalSignalFrame) -> Vec<SceneEventV1> {
        let mut events: Vec<SceneEventV1> = self.pending_events.drain(..).collect();
        events.extend(self.tick_inner_signals(signals));
        events
    }

    fn reconfigure(&mut self, rules_toml: &toml::Value) -> anyhow::Result<()> {
        let cfg = config::HsmConfig::from_toml_value(rules_toml)?;

        self.pending_events = self.clinical.drain_reconfigure_events(
            &self.ctx,
            self.last_frame_id,
            self.last_timestamp_ns,
            self.source_id,
        );

        let (tree, ctx) = Self::build_tree_and_ctx(&cfg);
        self.tree = tree;
        self.ctx = ctx;

        // NOTE: `self.clock` is deliberately NOT reset. A hot-reconfigure changes
        // policy (thresholds, tree topology) but the patient's timeline is
        // continuous — resetting the monotonic accumulator would zero the FSM's
        // dwell/hysteresis timers mid-session (e.g. restart a lying-down dwell),
        // which is clinically wrong. The clock survives reconfigure by design.
        self.stream_id = cfg.stream_id;
        self.event_mapping = cfg.events;
        self.pose_source = cfg.monitoring.room.pose_source;
        self.guard_policy = cfg.monitoring.room.guard_policy;
        self.stale_signal_ms = cfg.monitoring.room.stale_signal_ms;
        self.min_signal_confidence = cfg.monitoring.room.min_signal_confidence;
        self.clinical.clinical_state = cfg.monitoring.room.initial_clinical_state;
        self.clinical.pending_clinical_state = None;
        self.clinical.reset_provenance();
        Ok(())
    }

    fn drain_clinical_state(&mut self) -> Option<ClinicalStateV1> {
        self.clinical.drain_v1()
    }

    fn signal_confidence_floor(&self) -> f32 {
        self.min_signal_confidence
    }

    fn stale_threshold_us(&self) -> Option<i64> {
        Some((self.stale_signal_ms * 1000) as i64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mana_types::clinical_signal::{
        CaptureMonoNs, ClinicalSignalV1, SignalKind, SignalNature, WallNs,
    };

    fn stale_engine(stale_signal_ms: u64) -> HsmEngine {
        let toml = format!(
            r#"
            stream_id = "test-stale"
            [monitoring.room]
            stale_signal_ms = {stale_signal_ms}
            "#,
            stale_signal_ms = stale_signal_ms,
        );
        let value: toml::Value = toml::from_str(&toml).unwrap();
        HsmEngine::new(0, &value).unwrap()
    }

    fn old_carrier(kind: SignalKind, mono_ns: i64) -> ClinicalSignalV1 {
        let mut sig = ClinicalSignalV1::occupancy(
            1,
            0.8,
            0,
            CaptureMonoNs(mono_ns),
            WallNs(mono_ns),
            *b"test-producer___",
            [0u8; 16],
        );
        sig.kind = kind;
        sig
    }

    #[test]
    fn stale_signal_counter_increments_for_old_carriers() {
        let mut engine = stale_engine(5000);
        let mut frame = ClinicalSignalFrame::empty();

        // fresh carrier
        let fresh = old_carrier(SignalKind::Occupancy, mana_types::now_mono_boot_ns());
        frame.carriers[SignalKind::Occupancy.to_u16() as usize] = Some(fresh);

        // stale carrier (boot+1ns → >5s old now)
        let stale = old_carrier(SignalKind::PostureLying, 1);
        frame.carriers[SignalKind::PostureLying.to_u16() as usize] = Some(stale);

        let _ = engine.tick_signals(&frame);

        assert_eq!(
            engine.pulse_stale_signals.get(),
            1,
            "one stale carrier should be counted"
        );
    }

    #[test]
    fn stale_signal_synthetic_passes_unconditionally() {
        let mut engine = stale_engine(1000);
        let mut frame = ClinicalSignalFrame::empty();

        // capture_mono_ns == 0 is synthetic/test sentinel → passes
        let synthetic = old_carrier(SignalKind::Occupancy, 0);
        frame.carriers[SignalKind::Occupancy.to_u16() as usize] = Some(synthetic);

        let _ = engine.tick_signals(&frame);

        assert_eq!(
            engine.pulse_stale_signals.get(),
            0,
            "synthetic signals (mono=0) should not be counted as stale"
        );
    }

    #[test]
    fn stale_signal_counter_increments_for_stale_stimuli() {
        let mut engine = stale_engine(5000);
        let mut frame = ClinicalSignalFrame::empty();

        // A BedExit stimulus capture at boot+1ns → stale
        let mut stale_stim = old_carrier(SignalKind::BedExit, 1);
        stale_stim.nature = SignalNature::Stimulus;
        frame.stimuli.push(stale_stim);

        let fresh = old_carrier(SignalKind::Occupancy, mana_types::now_mono_boot_ns());
        frame.carriers[SignalKind::Occupancy.to_u16() as usize] = Some(fresh);

        let _ = engine.tick_signals(&frame);

        assert_eq!(
            engine.pulse_stale_signals.get(),
            1,
            "one stale stimulus should be counted"
        );
    }
}
