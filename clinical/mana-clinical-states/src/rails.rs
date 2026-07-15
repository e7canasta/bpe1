//! BedRails FSM — digital twin of 4 bed rail positions.
//!
//! Derived FSM that uses a `Classify` model (`bed_rail_n_224`) to detect
//! rail positions (Raised/Lowered/Covered), with debounce, safety-integrity
//! evaluation, and night-time policy enforcement.
//!
//! # PLC scan cycle
//!
//! 1. READ RAW:   classify model output → per-rail `RailPosition`
//! 2. DEBOUNCE:   confirm after 2 consecutive same readings
//! 3. EVAL NIGHT: if SleepHours, enforce expected RAISED state
//! 4. EVALUATE:   safety integrity truth table
//! 5. EMIT:       `BED_UNSAFE_ALARM`, `RAIL_DOWN_ALERT`

use mana_fsm::context::FsmContext;

use crate::roi::RoiDef;
use crate::PerceptionResult;
use crate::{
    ChannelKind, FsmId, Guard, GuardId, GuardPolicy, PerceptionKey, PerceptionRequest, Posture,
    SceneContext, SceneEvent, StateMachine,
};

// ── Alert codes ─────────────────────────────────────────────────

const RAIL_DOWN_ALERT: &str = "RAIL_DOWN";
const BED_UNSAFE_ALARM: &str = "BED_UNSAFE";
const RAIL_DOWN_GRACE_ALERT: &str = "RAIL_DOWN_GRACE_EXPIRED";
const RAIL_NIGHT_VIOLATION: &str = "RAIL_NIGHT_VIOLATION";

// ── Rail position ───────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RailPosition {
    Raised,
    Lowered,
    Covered,
    Unknown,
}

impl RailPosition {
    fn display(&self) -> &'static str {
        match self {
            Self::Raised => "raised",
            Self::Lowered => "lowered",
            Self::Covered => "covered",
            Self::Unknown => "unknown",
        }
    }

    /// Map a class_id from the classify model to a RailPosition.
    /// Assumes the model was trained with class labels 0=raised, 1=lowered, 2=covered.
    fn from_class_id(class_id: u32) -> Self {
        match class_id {
            0 => Self::Raised,
            1 => Self::Lowered,
            2 => Self::Covered,
            _ => Self::Unknown,
        }
    }
}

// ── Per-rail tracker ─────────────────────────────────────────────

#[derive(Debug, Clone)]
struct RailTracker {
    id: String,
    position: RailPosition,
    raw_position: RailPosition,
    debounce_count: u32,
    alert_emitted: bool,
    /// Tick when rail was first detected lowered — for grace timer.
    lowered_since_tick: Option<u64>,
    /// Grace alert already emitted to avoid re-firing.
    grace_alert_emitted: bool,
}

impl RailTracker {
    fn new(id: String) -> Self {
        Self {
            id,
            position: RailPosition::Unknown,
            raw_position: RailPosition::Unknown,
            debounce_count: 0,
            alert_emitted: false,
            lowered_since_tick: None,
            grace_alert_emitted: false,
        }
    }

    fn feed_raw(&mut self, raw: RailPosition) {
        if raw == self.raw_position {
            self.debounce_count += 1;
        } else {
            self.raw_position = raw;
            self.debounce_count = 1;
        }
        if self.debounce_count >= 2 && self.position != self.raw_position {
            self.position = self.raw_position;
            self.alert_emitted = false;
            self.grace_alert_emitted = false;
            self.lowered_since_tick = None;
        }
    }
}

// ── Safety integrity ────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SafetyIntegrity {
    Safe,
    Degraded,
    Unknown,
    Unsafe,
}

impl SafetyIntegrity {
    fn severity(self) -> u8 {
        match self {
            Self::Safe => 0,
            Self::Degraded => 1,
            Self::Unknown => 2,
            Self::Unsafe => 3,
        }
    }

    fn display(&self) -> &'static str {
        match self {
            Self::Safe => "safe",
            Self::Degraded => "degraded",
            Self::Unknown => "unknown",
            Self::Unsafe => "unsafe",
        }
    }
}

// ── BedRails FSM ────────────────────────────────────────────────

#[derive(Debug)]
pub struct BedRails {
    id: FsmId,
    active: bool,
    bed_id: String,
    rails: Vec<RailTracker>,
    integrity: SafetyIntegrity,
    unsafe_alarm_emitted: bool,
    /// Clinical grace period (in ticks) a rail may stay lowered with the bed
    /// occupied before a warning fires. POLICY — per-deployment (how long a
    /// lowered rail is tolerated). Threaded from `[monitoring.bed.rails]` TOML.
    grace_ticks: u64,
    /// Guard for the classify model perception request.
    guard_id: GuardId,
    guard: Guard,
}

impl BedRails {
    #[must_use]
    pub fn new(
        id: FsmId,
        bed_id: String,
        rail_rois: &[RoiDef],
        model_id: &str,
        stream_id: &str,
        grace_ticks: u64,
    ) -> Self {
        let rails: Vec<RailTracker> = rail_rois
            .iter()
            .map(|r| RailTracker::new(r.id.clone()))
            .collect();
        let guard_id = GuardId(format!("bed_rails_{bed_id}"));
        let guard = Guard {
            id: guard_id.clone(),
            policy: GuardPolicy::Cron(std::time::Duration::from_millis(500)),
            request: PerceptionRequest {
                key: PerceptionKey {
                    model_id: model_id.into(),
                    roi_id: String::new(),
                    stream_id: stream_id.into(),
                },
                channel_kind: ChannelKind::Person,
                roi: None,
                target_size: (224, 224),
                priority: 2,
            },
        };
        Self {
            id,
            active: false,
            bed_id,
            rails,
            integrity: SafetyIntegrity::Safe,
            unsafe_alarm_emitted: false,
            grace_ticks,
            guard_id,
            guard,
        }
    }

    #[must_use]
    pub fn rail_count(&self) -> usize {
        self.rails.len()
    }
}

impl StateMachine<SceneContext> for BedRails {
    fn id(&self) -> FsmId {
        self.id
    }

    fn name(&self) -> &'static str {
        "bed_rails"
    }

    fn active(&self) -> bool {
        self.active
    }

    fn set_active(&mut self, active: bool) {
        self.active = active;
        if !active {
            for rail in &mut self.rails {
                rail.position = RailPosition::Unknown;
                rail.raw_position = RailPosition::Unknown;
                rail.debounce_count = 0;
                rail.alert_emitted = false;
                rail.lowered_since_tick = None;
                rail.grace_alert_emitted = false;
            }
            self.integrity = SafetyIntegrity::Safe;
            self.unsafe_alarm_emitted = false;
        }
    }

    fn state_display(&self) -> &'static str {
        self.integrity.display()
    }

    fn guards(&self, _ctx: &dyn FsmContext) -> &[Guard] {
        if !self.active || self.rails.is_empty() {
            return &[];
        }
        std::slice::from_ref(&self.guard)
    }

    fn feed(
        &mut self,
        guard_id: &GuardId,
        result: Option<&PerceptionResult>,
        ctx: &mut SceneContext,
    ) -> Vec<SceneEvent> {
        if !self.active {
            return vec![];
        }

        let bed_occupied = self.bed_occupied(ctx);
        let posture = ctx.resident_posture();
        let tick = ctx.temporal().tick_count;
        let is_night = matches!(
            ctx.temporal().phase_of_day,
            crate::context::PhaseOfDay::SleepHours
        );
        let mut events = Vec::new();

        // ── 1. READ RAW: classify model output → RailPosition ──
        if let Some(result) = result {
            if *guard_id == self.guard_id && !result.class_predictions.is_empty() {
                self.read_raw_from_classify(result);
            }
        }

        // ── 2. DEBOUNCE & TIMER TICK ──
        for rail in &mut self.rails {
            // Track lowered duration for grace timer
            if rail.position == RailPosition::Lowered && bed_occupied {
                if rail.lowered_since_tick.is_none() {
                    rail.lowered_since_tick = Some(tick);
                }
            } else {
                rail.lowered_since_tick = None;
                if !bed_occupied {
                    rail.grace_alert_emitted = false;
                }
            }

            // ── 3. GRACE TIMER: rail lowered beyond the configured grace ──
            if let Some(lowered_at) = rail.lowered_since_tick {
                if tick.saturating_sub(lowered_at) >= self.grace_ticks
                    && !rail.grace_alert_emitted
                    && bed_occupied
                {
                    rail.grace_alert_emitted = true;
                    events.push(SceneEvent::Alert {
                        severity: "warning".into(),
                        code: RAIL_DOWN_GRACE_ALERT.into(),
                        detail: Some(format!(
                            "bed {} rail {} remained lowered for {} ticks",
                            self.bed_id,
                            rail.id,
                            tick.saturating_sub(lowered_at)
                        )),
                        shadow: false,
                    });
                }
            }

            // ── 4. NIGHT POLICY: Rail should be RAISED during SleepHours ──
            if is_night
                && rail.position != RailPosition::Raised
                && rail.position != RailPosition::Unknown
                && !rail.alert_emitted
            {
                rail.alert_emitted = true;
                events.push(SceneEvent::Alert {
                    severity: "warning".into(),
                    code: RAIL_NIGHT_VIOLATION.into(),
                    detail: Some(format!(
                        "bed {} rail {} is {} during night hours (expected raised)",
                        self.bed_id,
                        rail.id,
                        rail.position.display()
                    )),
                    shadow: false,
                });
            }
        }

        // ── 5. EVALUATE SAFETY ──
        let positions: Vec<RailPosition> = self.rails.iter().map(|r| r.position).collect();
        self.integrity = evaluate_safety_integrity(&positions, bed_occupied, posture);

        // ── 6. EMIT ALERTS ──
        if self.integrity == SafetyIntegrity::Unsafe && !self.unsafe_alarm_emitted {
            self.unsafe_alarm_emitted = true;
            events.push(SceneEvent::Alert {
                severity: "critical".into(),
                code: BED_UNSAFE_ALARM.into(),
                detail: Some(format!(
                    "bed {} bed_rails unsafe: integrity={} positions=[{}]",
                    self.bed_id,
                    self.integrity.display(),
                    positions
                        .iter()
                        .map(RailPosition::display)
                        .collect::<Vec<_>>()
                        .join(", ")
                )),
                shadow: false,
            });
        } else if self.integrity != SafetyIntegrity::Unsafe {
            self.unsafe_alarm_emitted = false;
        }

        for rail in &mut self.rails {
            if rail.position == RailPosition::Lowered && !rail.alert_emitted && bed_occupied {
                rail.alert_emitted = true;
                events.push(SceneEvent::Alert {
                    severity: "warning".into(),
                    code: RAIL_DOWN_ALERT.into(),
                    detail: Some(format!(
                        "bed {} rail {} is lowered while bed occupied",
                        self.bed_id, rail.id
                    )),
                    shadow: false,
                });
            }
        }

        events
    }
}

impl BedRails {
    fn bed_occupied(&self, ctx: &SceneContext) -> bool {
        ctx.bed_occupied()
    }

    /// Map the classify model's output to per-rail raw positions.
    ///
    /// The `bed_rail_n_224` model is expected to output one prediction
    /// per rail (4 rails per bed). If fewer predictions are returned,
    /// remaining rails stay at Unknown. Extra predictions are ignored.
    fn read_raw_from_classify(&mut self, result: &PerceptionResult) {
        for (i, rail) in self.rails.iter_mut().enumerate() {
            let raw = if let Some(pred) = result.class_predictions.get(i) {
                RailPosition::from_class_id(pred.class_id)
            } else {
                RailPosition::Unknown
            };
            rail.feed_raw(raw);
        }
    }
}

// ── Safety integrity truth table ────────────────────────────────

/// Pure function: given 4 rail positions, bed occupancy, and resident posture,
/// return the safety integrity level.
pub(crate) fn evaluate_safety_integrity(
    positions: &[RailPosition],
    bed_occupied: bool,
    posture: Posture,
) -> SafetyIntegrity {
    if !bed_occupied || positions.is_empty() {
        return SafetyIntegrity::Safe;
    }

    let mut worst = SafetyIntegrity::Safe;

    for &pos in positions {
        let contrib = match pos {
            RailPosition::Raised => SafetyIntegrity::Safe,
            RailPosition::Lowered => match posture {
                Posture::Lying => SafetyIntegrity::Unsafe,
                Posture::Sitting => SafetyIntegrity::Degraded,
                _ => SafetyIntegrity::Safe,
            },
            RailPosition::Covered => SafetyIntegrity::Unknown,
            RailPosition::Unknown => SafetyIntegrity::Unknown,
        };
        if contrib.severity() > worst.severity() {
            worst = contrib;
        }
    }

    worst
}

// ── Tests ──────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::empty_result;
    use crate::ClassPrediction;

    // ── Safety integrity truth table ──

    #[test]
    fn safe_when_all_raised_and_lying() {
        let positions = vec![
            RailPosition::Raised,
            RailPosition::Raised,
            RailPosition::Raised,
            RailPosition::Raised,
        ];
        assert_eq!(
            evaluate_safety_integrity(&positions, true, Posture::Lying),
            SafetyIntegrity::Safe
        );
    }

    #[test]
    fn safe_when_bed_empty_regardless_of_rails() {
        let positions = vec![
            RailPosition::Lowered,
            RailPosition::Lowered,
            RailPosition::Lowered,
            RailPosition::Lowered,
        ];
        assert_eq!(
            evaluate_safety_integrity(&positions, false, Posture::Lying),
            SafetyIntegrity::Safe
        );
    }

    #[test]
    fn safe_when_no_rails() {
        assert_eq!(
            evaluate_safety_integrity(&[], true, Posture::Lying),
            SafetyIntegrity::Safe
        );
    }

    #[test]
    fn unsafe_when_one_rail_lowered_and_lying() {
        let positions = vec![
            RailPosition::Raised,
            RailPosition::Lowered,
            RailPosition::Raised,
            RailPosition::Raised,
        ];
        assert_eq!(
            evaluate_safety_integrity(&positions, true, Posture::Lying),
            SafetyIntegrity::Unsafe
        );
    }

    #[test]
    fn unsafe_when_all_lowered_and_lying() {
        let positions = vec![
            RailPosition::Lowered,
            RailPosition::Lowered,
            RailPosition::Lowered,
            RailPosition::Lowered,
        ];
        assert_eq!(
            evaluate_safety_integrity(&positions, true, Posture::Lying),
            SafetyIntegrity::Unsafe
        );
    }

    #[test]
    fn degraded_when_lowered_and_sitting() {
        let positions = vec![
            RailPosition::Raised,
            RailPosition::Lowered,
            RailPosition::Raised,
            RailPosition::Raised,
        ];
        assert_eq!(
            evaluate_safety_integrity(&positions, true, Posture::Sitting),
            SafetyIntegrity::Degraded
        );
    }

    #[test]
    fn unknown_when_covered_but_no_lowered() {
        let positions = vec![
            RailPosition::Raised,
            RailPosition::Covered,
            RailPosition::Raised,
            RailPosition::Raised,
        ];
        assert_eq!(
            evaluate_safety_integrity(&positions, true, Posture::Lying),
            SafetyIntegrity::Unknown
        );
    }

    #[test]
    fn unsafe_takes_priority_over_unknown() {
        let positions = vec![
            RailPosition::Lowered,
            RailPosition::Covered,
            RailPosition::Raised,
            RailPosition::Raised,
        ];
        assert_eq!(
            evaluate_safety_integrity(&positions, true, Posture::Lying),
            SafetyIntegrity::Unsafe
        );
    }

    // ── Debounce ──

    #[test]
    fn debounce_confirms_after_2_consecutive() {
        let mut rail = RailTracker::new("rail_lu".into());
        assert_eq!(rail.position, RailPosition::Unknown);
        rail.feed_raw(RailPosition::Lowered);
        assert_eq!(rail.position, RailPosition::Unknown);
        rail.feed_raw(RailPosition::Lowered);
        assert_eq!(rail.position, RailPosition::Lowered);
    }

    #[test]
    fn debounce_resets_on_different_reading() {
        let mut rail = RailTracker::new("rail_lu".into());
        rail.feed_raw(RailPosition::Lowered);
        rail.feed_raw(RailPosition::Raised);
        assert_eq!(rail.position, RailPosition::Unknown);
        rail.feed_raw(RailPosition::Raised);
        assert_eq!(rail.position, RailPosition::Raised);
    }

    #[test]
    fn debounce_no_re_confirmation_for_same_position() {
        let mut rail = RailTracker::new("rail_lu".into());
        rail.feed_raw(RailPosition::Lowered);
        rail.feed_raw(RailPosition::Lowered);
        assert_eq!(rail.position, RailPosition::Lowered);
        rail.feed_raw(RailPosition::Lowered);
        assert_eq!(rail.position, RailPosition::Lowered);
    }

    #[test]
    fn from_class_id_maps_correctly() {
        assert_eq!(RailPosition::from_class_id(0), RailPosition::Raised);
        assert_eq!(RailPosition::from_class_id(1), RailPosition::Lowered);
        assert_eq!(RailPosition::from_class_id(2), RailPosition::Covered);
        assert_eq!(RailPosition::from_class_id(99), RailPosition::Unknown);
    }

    // ── Classify output parsing ──

    #[test]
    fn reads_raw_from_classify_predictions() {
        let mut rails = BedRails::new(
            FsmId(0),
            "bed_0".into(),
            &[
                RoiDef {
                    id: "lu".into(),
                    camera: "main".into(),
                    kind: crate::roi::RoiKind::Rail,
                    x: 0,
                    y: 0,
                    w: 10,
                    h: 10,
                    polygon: None,
                },
                RoiDef {
                    id: "ld".into(),
                    camera: "main".into(),
                    kind: crate::roi::RoiKind::Rail,
                    x: 10,
                    y: 10,
                    w: 10,
                    h: 10,
                    polygon: None,
                },
            ],
            "test",
            "main",
            300,
        );
        let result = PerceptionResult {
            class_predictions: vec![
                ClassPrediction {
                    class_id: 1,
                    confidence: 0.95,
                },
                ClassPrediction {
                    class_id: 0,
                    confidence: 0.87,
                },
            ],
            ..Default::default()
        };
        rails.read_raw_from_classify(&result);
        // First tick: feed_raw stores but doesn't confirm (needs 2 ticks)
        rails.read_raw_from_classify(&result);
        // Second tick: debounce confirms
        assert_eq!(rails.rails[0].position, RailPosition::Lowered);
        assert_eq!(rails.rails[1].position, RailPosition::Raised);
    }

    // ── BedRails FSM ──

    #[test]
    fn starts_safe() {
        let rails = BedRails::new(FsmId(0), "bed_0".into(), &[], "test", "main", 300);
        assert_eq!(rails.state_display(), "safe");
    }

    #[test]
    fn inactive_by_default() {
        let rails = BedRails::new(FsmId(0), "bed_0".into(), &[], "test", "main", 300);
        assert!(!rails.active());
    }

    #[test]
    fn registers_guards_when_active_with_rails() {
        let mut rails = BedRails::new(
            FsmId(0),
            "bed_0".into(),
            &[RoiDef {
                id: "lu".into(),
                camera: "main".into(),
                kind: crate::roi::RoiKind::Rail,
                x: 0,
                y: 0,
                w: 10,
                h: 10,
                polygon: None,
            }],
            "test",
            "main",
            300,
        );
        rails.active = true;
        let ctx = SceneContext::new(Default::default());
        let guards = rails.guards(&ctx);
        assert_eq!(guards.len(), 1);
        assert_eq!(guards[0].request.key.model_id, "test");
    }

    #[test]
    fn emits_unsafe_alarm_when_occupied_and_lowered() {
        let mut rails = BedRails::new(FsmId(0), "bed_0".into(), &[], "test", "main", 300);
        rails.active = true;
        rails.rails.push(RailTracker::new("rail_lu".into()));

        // Manually set rail to lowered (bypassing classify)
        rails.rails[0].position = RailPosition::Lowered;

        let mut ctx = crate::test_helpers::ctx_with_resident();
        ctx.ensure_bed("bed_0", None);
        ctx.set_resident_state(crate::Posture::Lying, crate::Location::InBed);
        ctx.set_bed_occupied(true);

        let events = rails.feed(&GuardId("derived".into()), Some(&empty_result()), &mut ctx);
        assert!(events
            .iter()
            .any(|e| matches!(e, SceneEvent::Alert { code, .. }
            if code == BED_UNSAFE_ALARM)));
    }
}
