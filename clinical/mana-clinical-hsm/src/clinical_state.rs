//! Clinical state tracking — `/ClinicalState` publication and provenance (EPIC-C/E).

use mana_clinical_engine::MAX_CARRIER_KINDS;
use mana_clinical_states::SceneContext;
use mana_types::clinical_signal::{CaptureMonoNs, ClinicalSignalV1, Provenance, SignalKind};
use mana_types::clinical_state::{ClinicalState, ClinicalStateV1};
use mana_types::event::{CustomData, SceneEventPayload, SceneEventType, SceneEventV1};

/// Tracks clinical workflow state and carrier provenance for E-3 forensics.
pub(crate) struct ClinicalStateTracker {
    pub clinical_state: ClinicalState,
    pub pending_clinical_state: Option<ClinicalStateV1>,
    pub last_person_count: u32,
    pub last_posture: SignalKind,
    pub carrier_provenance: [Option<(CaptureMonoNs, Provenance)>; MAX_CARRIER_KINDS],
}

impl ClinicalStateTracker {
    pub(crate) fn new(initial: ClinicalState) -> Self {
        Self {
            clinical_state: initial,
            pending_clinical_state: None,
            last_person_count: 0,
            last_posture: SignalKind::Occupancy,
            carrier_provenance: [const { None }; MAX_CARRIER_KINDS],
        }
    }

    pub(crate) fn drain_v1(&mut self) -> Option<ClinicalStateV1> {
        self.pending_clinical_state.take()
    }

    pub(crate) fn record_carrier_provenance(
        &mut self,
        active_carriers: &[Option<ClinicalSignalV1>; MAX_CARRIER_KINDS],
    ) {
        for (i, carrier) in active_carriers.iter().enumerate() {
            if let Some(signal) = carrier {
                self.carrier_provenance[i] = Some((signal.capture_mono_ns, signal.provenance));
            }
        }
    }

    /// Filter carriers by **staleness only** — the temporal gate that is the
    /// engine's responsibility (it owns `capture_mono_ns` age + `stale_signal_ms`).
    ///
    /// Confidence is deliberately NOT filtered here: the boundary node's frame
    /// `ingest` is the single confidence gate (synced via `signal_confidence_floor`).
    /// A carrier with `capture_mono_ns == 0` is a synthetic/test signal with no
    /// monotonic info — accepted unconditionally (staleness cannot be judged).
    pub(crate) fn filter_stale_carriers(
        &self,
        carriers: &[Option<ClinicalSignalV1>; MAX_CARRIER_KINDS],
        stale_threshold_us: i64,
    ) -> [Option<ClinicalSignalV1>; MAX_CARRIER_KINDS] {
        let mut filtered: [Option<ClinicalSignalV1>; MAX_CARRIER_KINDS] =
            [const { None }; MAX_CARRIER_KINDS];
        for (i, slot) in carriers.iter().enumerate() {
            if let Some(signal) = slot {
                if signal.capture_mono_ns.0 == 0 {
                    filtered[i] = Some(*signal);
                } else if let Some(age_us) = mana_types::elapsed_us_mono(signal.capture_mono_ns.0) {
                    if age_us < stale_threshold_us as u64 {
                        filtered[i] = Some(*signal);
                    }
                }
            }
        }
        filtered
    }

    /// Derive clinical state from FSM context; emit `ClinicalStateV1` on change.
    pub(crate) fn update_from_context(&mut self, ctx: &SceneContext, wall_ns: i64) {
        use mana_types::clinical_signal::{CaptureMonoNs, WallNs, TRACK_ID_AGGREGATE};

        let person_count = ctx.person_count();
        // `resident_posture` is retained ONLY for provenance attribution below
        // (which carrier triggered the change) — NOT to derive the state itself.
        let resident_posture = ctx.resident_posture();

        // Single source of truth: derive `/ClinicalState` from the FSM's bed leaf,
        // which has hysteresis/confirmation applied. Re-inferring from instantaneous
        // posture (the previous behaviour) diverged from the FSM — and from the
        // `/SceneEvent`s it emits — during transitions (e.g. a one-frame upright
        // blip flipped this to ExitAttempt while the FSM stayed in Sleeping). For a
        // SaMD, `/ClinicalState` (coreografía + gemelo world1 + auditoría E-3) MUST
        // match the state machine that makes the decisions.
        let new_state = if person_count == 0 {
            ClinicalState::Empty
        } else if person_count > 1 {
            ClinicalState::Idle
        } else {
            match mana_clinical_states::bed_phase(ctx.bed_leaf()) {
                mana_clinical_states::BedPhase::Lying => ClinicalState::Monitoring,
                mana_clinical_states::BedPhase::Exiting => ClinicalState::ExitAttempt,
                mana_clinical_states::BedPhase::OffBed => ClinicalState::Idle,
            }
        };

        if new_state != self.clinical_state {
            let prev = self.clinical_state;
            self.clinical_state = new_state;

            let (trigger_kind, trigger_capture_ns, trigger_prov) =
                if person_count != self.last_person_count {
                    let (cap_ns, prov) = self
                        .carrier_provenance
                        .get(SignalKind::Occupancy.to_u16() as usize)
                        .and_then(|slot| *slot)
                        .unwrap_or((CaptureMonoNs(0), Provenance::default()));
                    let new_posture = match resident_posture {
                        mana_clinical_states::Posture::Lying => SignalKind::PostureLying,
                        _ => SignalKind::PostureUpright,
                    };
                    self.last_posture = new_posture;
                    (SignalKind::Occupancy, cap_ns, prov)
                } else {
                    let new_posture = match resident_posture {
                        mana_clinical_states::Posture::Lying => SignalKind::PostureLying,
                        _ => SignalKind::PostureUpright,
                    };
                    if new_posture != self.last_posture {
                        let (cap_ns, prov) = self
                            .carrier_provenance
                            .get(new_posture.to_u16() as usize)
                            .and_then(|slot| *slot)
                            .unwrap_or((CaptureMonoNs(0), Provenance::default()));
                        self.last_posture = new_posture;
                        (new_posture, cap_ns, prov)
                    } else {
                        let (cap_ns, prov) = self
                            .carrier_provenance
                            .get(SignalKind::Occupancy.to_u16() as usize)
                            .and_then(|slot| *slot)
                            .unwrap_or((CaptureMonoNs(0), Provenance::default()));
                        (SignalKind::Occupancy, cap_ns, prov)
                    }
                };

            self.last_person_count = person_count;

            let capture_ns = mana_types::now_mono_boot_ns();
            self.pending_clinical_state = Some(ClinicalStateV1::new(
                new_state,
                prev,
                TRACK_ID_AGGREGATE,
                CaptureMonoNs(capture_ns),
                WallNs(wall_ns),
                wall_ns,
                trigger_capture_ns.0,
                trigger_kind,
                trigger_prov,
            ));
        }
    }

    /// Emit exit events before reconfigure so downstream sees the transition.
    pub(crate) fn drain_reconfigure_events(
        &self,
        ctx: &SceneContext,
        frame_id: u64,
        timestamp_ns: i64,
        source_id: u32,
    ) -> Vec<SceneEventV1> {
        let mut events = Vec::new();

        if ctx.bed_occupied() {
            events.push(SceneEventV1 {
                frame_id,
                timestamp_ns,
                schema_version: SceneEventV1::CURRENT_SCHEMA_VERSION,
                source_id,
                event_type: SceneEventType::PatientLeftBed,
                payload: SceneEventPayload {
                    custom: CustomData {
                        event_label: [0u8; 16],
                        confidence: 1.0,
                    },
                },
            });
        }

        if ctx.person_count() > 0 {
            events.push(SceneEventV1 {
                frame_id,
                timestamp_ns,
                schema_version: SceneEventV1::CURRENT_SCHEMA_VERSION,
                source_id,
                event_type: SceneEventType::RoomEmpty,
                payload: SceneEventPayload {
                    custom: CustomData {
                        event_label: [0u8; 16],
                        confidence: 1.0,
                    },
                },
            });
        }

        events
    }

    pub(crate) fn reset_provenance(&mut self) {
        self.last_person_count = 0;
        self.last_posture = SignalKind::Occupancy;
        self.carrier_provenance = [const { None }; MAX_CARRIER_KINDS];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mana_types::clinical_signal::{ClinicalSignalV1, WallNs};

    fn occupancy_signal(count: u32, confidence: f32) -> ClinicalSignalV1 {
        ClinicalSignalV1::occupancy(
            count,
            confidence,
            0,
            CaptureMonoNs(0),
            WallNs(1_000_000_000),
            *b"occupancy-percpt",
            [0u8; 16],
        )
    }

    #[test]
    fn filter_accepts_synthetic_carriers_with_zero_mono() {
        // capture_mono_ns == 0 is the synthetic/test sentinel — staleness cannot
        // be judged, so it passes unconditionally.
        let tracker = ClinicalStateTracker::new(ClinicalState::Idle);
        let mut carriers: [Option<ClinicalSignalV1>; MAX_CARRIER_KINDS] =
            [const { None }; MAX_CARRIER_KINDS];
        carriers[SignalKind::Occupancy.to_u16() as usize] = Some(occupancy_signal(1, 0.9));

        let filtered = tracker.filter_stale_carriers(&carriers, 5_000_000);
        assert!(
            filtered[SignalKind::Occupancy.to_u16() as usize].is_some(),
            "sentinel mono=0 carrier should pass (no staleness to judge)"
        );
    }

    #[test]
    fn filter_rejects_stale_carriers() {
        use mana_types::clinical_signal::CaptureMonoNs;
        let tracker = ClinicalStateTracker::new(ClinicalState::Idle);
        let mut carriers: [Option<ClinicalSignalV1>; MAX_CARRIER_KINDS] =
            [const { None }; MAX_CARRIER_KINDS];
        // A carrier captured well in the past (mono=1ns since boot) against a tiny
        // stale window → older than threshold → filtered out.
        let mut sig = occupancy_signal(1, 0.9);
        sig.capture_mono_ns = CaptureMonoNs(1);
        carriers[SignalKind::Occupancy.to_u16() as usize] = Some(sig);

        let filtered = tracker.filter_stale_carriers(&carriers, 1_000); // 1ms window
        assert!(
            filtered[SignalKind::Occupancy.to_u16() as usize].is_none(),
            "a carrier captured at boot+1ns should be stale against a 1ms window"
        );
    }

    /// `/ClinicalState` is derived from the FSM bed leaf, NOT instantaneous
    /// posture — so it cannot diverge from the state machine during transitions.
    /// This pins the single-source-of-truth invariant: every bed leaf the FSM can
    /// occupy maps to a defined ClinicalState via the FSM crate's `bed_phase`.
    #[test]
    fn clinical_state_maps_from_fsm_bed_leaf_not_posture() {
        use mana_clinical_states::{bed_phase, BedPhase};

        // Lying leaves → Monitoring (bed_phase Lying)
        for leaf in ["sleeping", "restless"] {
            assert_eq!(
                bed_phase(leaf),
                BedPhase::Lying,
                "leaf {leaf} should be Lying"
            );
        }
        // Getting-up leaves → ExitAttempt (bed_phase Exiting). Crucially,
        // `trying_to_sit_up` is a *confirmed* FSM state with hysteresis — a
        // one-frame upright posture blip does NOT reach here.
        for leaf in [
            "trying_to_sit_up",
            "sitting",
            "sitting_back",
            "sitting_edge",
            "standing_edge",
        ] {
            assert_eq!(
                bed_phase(leaf),
                BedPhase::Exiting,
                "leaf {leaf} should be Exiting"
            );
        }
        // Empty / unknown → OffBed (→ Idle), fail-safe.
        assert_eq!(bed_phase("empty"), BedPhase::OffBed);
        assert_eq!(bed_phase("some_future_leaf"), BedPhase::OffBed);
    }
}
