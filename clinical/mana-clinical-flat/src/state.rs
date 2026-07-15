//! Scene state machine
//! =========================================================
//! Tracks the current clinical state across frames.
//! Uses confirmation timers to prevent flickering (Schmitt-trigger hysteresis).
//!
//! The state holds one ZoneTracker per configured clinical rule (in insertion
//! order). Rules are defined in TOML as [[rules.clinical]] entries.
//!
//! Posture-aware bed monitoring (demo) adds a BedMonitor per rule that requires
//! PoiLock consensus (require_poi=true). It tracks: Empty → LyingDown (entry),
//! LyingDown → ExitAttempt (posture lost, still in zone), ExitAttempt → Empty
//! (person leaves zone), and LyingDown → Empty (person leaves zone directly).

use crate::config::ClinicalRule;
use std::time::Duration;

/// First-frame dt when there is no previous timestamp (~30 fps assumption).
const FIRST_FRAME_DT_SECS: f32 = 0.033;

/// Frame gaps larger than this are treated as a discontinuity (clock reset,
/// producer restart, replay seek) rather than real elapsed time.
const MAX_PLAUSIBLE_DT_SECS: f32 = 5.0;

/// Minimum dwell time (I-5): sub-500ms entry-and-exit is physically implausible
/// — likely a detection flicker or bounding box oscillation at a zone boundary.
pub const MIN_DWELL_SECS: f32 = 0.5;

/// One frame's transition for a single zone's hysteresis machine.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ZoneTransition {
    Entered,
    Exited,
    /// Intra-zone dwell event: continuous presence reached threshold without state change.
    Dwell,
}

/// Posture-aware bed state for demo mode (require_poi = true).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BedPosture {
    /// No patient lying down in bed.
    #[default]
    Empty,
    /// Patient confirmed lying down (PersonPoi locked).
    LyingDown,
    /// Patient was lying down, now upright but still in bed zone (exit attempt).
    ExitAttempt,
}

/// Bed monitoring state: tracks posture transitions for a rule with require_poi.
#[derive(Debug, Default)]
pub struct BedMonitor {
    pub posture: BedPosture,
    /// Hysteresis timer for lying-down confirmation.
    pub lying_time: Duration,
    /// Hysteresis timer for exit-attempt confirmation (upright but still in bed).
    pub upright_time: Duration,
    /// Hysteresis timer for exit confirmation (left bed zone).
    pub out_time: Duration,
    /// Timestamp when LyingDown was first entered (for dwell time on exit events).
    pub lying_entry_ns: i64,
    /// Latch: dwell event already fired for this LyingDown session. Reset on entry.
    pub dwell_fired: bool,
    /// Accumulated time near bed edge while in LyingDown.
    pub edge_risk_time: Duration,
    /// Latch: edge risk event already fired. Reset on LyingDown entry.
    pub edge_risk_fired: bool,
}

impl BedMonitor {
    /// Check edge proximity and accumulate hysteresis. Called after `tick()`.
    /// Returns Some(EdgeRisk) when the threshold is crossed.
    pub fn check_edge_risk(
        &mut self,
        near_edge: bool,
        dt: f32,
        rule: &ClinicalRule,
    ) -> Option<BedTransition> {
        if rule.edge_risk_label.is_empty() || self.edge_risk_fired {
            return None;
        }
        if near_edge {
            self.edge_risk_time += Duration::from_secs_f32(dt);
            if self.edge_risk_time.as_secs_f32() >= rule.edge_risk_secs {
                self.edge_risk_fired = true;
                return Some(BedTransition::EdgeRisk);
            }
        } else {
            self.edge_risk_time = Duration::ZERO;
        }
        None
    }

    /// Tick the posture-aware bed machine. Returns the transition label to emit,
    /// or None if no transition fired.
    ///
    /// `person` — best person entity in bed zone (None = nobody in bed).
    /// `is_poi` — whether the best person has PoiLock-locked role (PersonPoi).
    /// `dt` — frame delta in seconds.
    /// `rule` — the clinical rule (for confirm thresholds).
    /// `ts_ns` — message timestamp.
    pub fn tick(
        &mut self,
        person: Option<(bool, bool)>, // (in_zone, is_poi)
        dt: f32,
        rule: &ClinicalRule,
        ts_ns: i64,
    ) -> Option<BedTransition> {
        let (in_zone, is_poi) = person.unwrap_or((false, false));

        match self.posture {
            BedPosture::Empty => {
                if in_zone && is_poi {
                    self.lying_time += Duration::from_secs_f32(dt);
                    self.out_time = Duration::ZERO;
                    if self.lying_time.as_secs_f32() >= rule.entry_confirm_secs {
                        self.posture = BedPosture::LyingDown;
                        self.lying_entry_ns = ts_ns;
                        self.lying_time = Duration::ZERO;
                        self.upright_time = Duration::ZERO;
                        self.dwell_fired = false; // reset for new LyingDown session
                        return Some(BedTransition::LyingDown);
                    }
                } else {
                    self.lying_time = Duration::ZERO;
                }
            }
            BedPosture::LyingDown => {
                if !in_zone {
                    // Patient left the bed entirely
                    self.out_time += Duration::from_secs_f32(dt);
                    self.upright_time = Duration::ZERO;
                    if self.out_time.as_secs_f32() >= rule.exit_confirm_secs {
                        self.posture = BedPosture::Empty;
                        self.lying_time = Duration::ZERO;
                        return Some(BedTransition::LeftBed);
                    }
                } else if in_zone && !is_poi {
                    // Still in bed but posture lost (sitting up / trying to get out)
                    self.upright_time += Duration::from_secs_f32(dt);
                    self.out_time = Duration::ZERO;
                    if !rule.exit_attempt_label.is_empty()
                        && self.upright_time.as_secs_f32() >= rule.exit_attempt_confirm_secs
                    {
                        self.posture = BedPosture::ExitAttempt;
                        return Some(BedTransition::ExitAttempt);
                    }
                } else {
                    // Still lying down, reset accumulating timers
                    self.upright_time = Duration::ZERO;
                    self.out_time = Duration::ZERO;

                    // Intra-zone dwell: fire once when lying time reaches threshold
                    if rule.dwell_event_secs > 0.0 && !self.dwell_fired && self.lying_entry_ns > 0 {
                        let lying_secs = (ts_ns - self.lying_entry_ns) as f32 / 1_000_000_000.0;
                        if lying_secs >= rule.dwell_event_secs {
                            self.dwell_fired = true;
                            return Some(BedTransition::Dwell);
                        }
                    }
                }
            }
            BedPosture::ExitAttempt => {
                if !in_zone {
                    // Patient left the bed after exit attempt
                    self.out_time += Duration::from_secs_f32(dt);
                    if self.out_time.as_secs_f32() >= rule.exit_confirm_secs {
                        self.posture = BedPosture::Empty;
                        self.lying_time = Duration::ZERO;
                        return Some(BedTransition::LeftBed);
                    }
                } else if in_zone && is_poi {
                    // Patient lay back down — return to LyingDown
                    self.lying_time += Duration::from_secs_f32(dt);
                    if self.lying_time.as_secs_f32() >= rule.entry_confirm_secs {
                        self.posture = BedPosture::LyingDown;
                        self.lying_time = Duration::ZERO;
                        self.lying_entry_ns = ts_ns;
                        self.upright_time = Duration::ZERO;
                        self.out_time = Duration::ZERO;
                        self.dwell_fired = false; // reset for re-entry
                        return Some(BedTransition::LyingDown);
                    }
                } else {
                    self.out_time = Duration::ZERO;
                }
            }
        }
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BedTransition {
    /// Patient confirmed lying down (entry).
    LyingDown,
    /// Patient lost posture but remains in bed (exit attempt).
    ExitAttempt,
    /// Patient left bed zone entirely.
    LeftBed,
    /// Intra-zone dwell event: lying time reached threshold without state change.
    Dwell,
    /// Person near the edge of the bed zone while lying down.
    EdgeRisk,
}

/// Entry/exit hysteresis for a single zone — pure mechanism.
///
/// Holds only the mutable accumulation state; the confirm thresholds are passed
/// per `tick` so they stay a single source of truth in `ClinicalRule` (policy)
/// and remain live-tunable without rebuilding the tracker.
#[derive(Debug, Default)]
pub struct ZoneTracker {
    pub in_zone: bool,
    pub time_in: Duration,
    pub time_out: Duration,
    /// Message timestamp (ns) when the last Entered transition fired.
    /// Used by I-5 (minimum dwell time) to detect implausibly short visits.
    pub entry_timestamp_ns: i64,
    /// Latch: dwell event already fired for this zone entry. Reset on Entered.
    pub dwell_fired: bool,
}

impl ZoneTracker {
    /// Advance the machine by one frame. Returns `Some(..)` only on the frame a
    /// confirmation threshold is crossed (events fire once per transition).
    pub fn tick(
        &mut self,
        inside: bool,
        dt: f32,
        entry_confirm_s: f32,
        exit_confirm_s: f32,
        dwell_event_secs: f32,
        timestamp_ns: i64,
    ) -> Option<ZoneTransition> {
        if inside {
            self.time_out = Duration::ZERO;
            self.time_in += Duration::from_secs_f32(dt);
            // Intra-zone dwell: fire once when continuous presence reaches threshold
            if dwell_event_secs > 0.0
                && !self.dwell_fired
                && self.time_in.as_secs_f32() >= dwell_event_secs
            {
                self.dwell_fired = true;
                return Some(ZoneTransition::Dwell);
            }
            if !self.in_zone && self.time_in.as_secs_f32() >= entry_confirm_s {
                // I-3 (enter/exit alternation): Entry must start from !in_zone.
                // Violation means the state machine is oscillating or a logic bug exists.
                if self.in_zone {
                    tracing::error!(
                        inv = "I3",
                        "ZoneTracker invariant violation: Entered fired while already in_zone"
                    );
                    mana_pulse::counter("clinical.invariant_violations.I3").inc();
                }
                self.in_zone = true;
                self.entry_timestamp_ns = timestamp_ns;
                self.dwell_fired = false; // reset dwell latch for new entry
                return Some(ZoneTransition::Entered);
            }
        } else {
            self.time_in = Duration::ZERO;
            self.time_out += Duration::from_secs_f32(dt);
            if self.in_zone && self.time_out.as_secs_f32() >= exit_confirm_s {
                // I-3: Exit must start from in_zone.
                if !self.in_zone {
                    tracing::error!(
                        inv = "I3",
                        "ZoneTracker invariant violation: Exited fired while already out of zone"
                    );
                    mana_pulse::counter("clinical.invariant_violations.I3").inc();
                }
                self.in_zone = false;
                return Some(ZoneTransition::Exited);
            }
        }
        None
    }
}

/// Persisted clinical state across frames for a single head (policy group).
///
/// One `(ClinicalRule, ZoneTracker)` pair per configured rule. Rule order is
/// deterministic (TOML insertion order). Each rule declares its own on_enter/on_exit
/// event labels — no hardcoded rule_index → event_type mapping.
///
/// Rules with `require_poi = true` additionally hold a `BedMonitor` for posture-aware
/// transitions (Empty → LyingDown → ExitAttempt → Empty).
#[derive(Debug)]
pub struct HeadState {
    pub rules: Vec<(ClinicalRule, ZoneTracker)>,
    /// BedMonitor per rule (only created for rules with require_poi=true).
    /// Same length as rules; index i is `Some(...)` when rules[i].require_poi.
    pub bed_monitors: Vec<Option<BedMonitor>>,
    /// Whether the "visitor entered" event has been emitted for the current POI session.
    /// Reset when POI lock is released (LyingDown → Empty).
    pub visitor_alerted: bool,
    /// Count of consecutive frames with a suppressed person present while POI is active.
    pub visitor_frames: u32,
    /// Count of consecutive frames without a suppressed person while visitor was alerted.
    pub visitor_left_frames: u32,
    pub last_frame_timestamp_ns: i64,
    /// Latches the "no clinical zone matched" warning so it fires once.
    pub warned_missing_zones: bool,
    /// FMEA-009: consecutive ticks a configured zone was missing from the scene.
    /// Reset to 0 when all zones match. Powers the re-escalation of the zone
    /// mismatch error at power-of-two intervals so the operator doesn't miss it.
    pub zone_missing_ticks: u64,
}

impl HeadState {
    pub fn new(clinical_rules: &[ClinicalRule]) -> Self {
        let rules: Vec<_> = clinical_rules
            .iter()
            .map(|r| (r.clone(), ZoneTracker::default()))
            .collect();
        let bed_monitors: Vec<_> = clinical_rules
            .iter()
            .map(|r| {
                if r.require_poi {
                    Some(BedMonitor::default())
                } else {
                    None
                }
            })
            .collect();
        Self {
            rules,
            bed_monitors,
            visitor_alerted: false,
            visitor_frames: 0,
            visitor_left_frames: 0,
            last_frame_timestamp_ns: 0,
            warned_missing_zones: false,
            zone_missing_ticks: 0,
        }
    }

    /// Calculate delta time since last frame (message-timestamp based).
    ///
    /// A non-monotonic or implausibly large gap returns `0.0` (no accumulation)
    /// so a timestamp discontinuity cannot fire a spurious confirmation event.
    pub fn update_timers(&mut self, timestamp_ns: i64) -> f32 {
        let dt = if self.last_frame_timestamp_ns > 0 {
            let raw = (timestamp_ns - self.last_frame_timestamp_ns) as f32 / 1_000_000_000.0;
            if !(0.0..=MAX_PLAUSIBLE_DT_SECS).contains(&raw) {
                tracing::warn!(
                    dt_secs = raw,
                    "implausible frame gap — treating as discontinuity, not accumulating timers"
                );
                0.0
            } else {
                raw
            }
        } else {
            FIRST_FRAME_DT_SECS
        };
        self.last_frame_timestamp_ns = timestamp_ns;
        dt
    }
}

/// Multi-head scene state — wraps N independent heads evaluated sequentially
/// on the same backbone (scene-spatial output). Each head has its own timers,
/// visitor state, and hysteresis — zero shared mutable state between heads.
///
/// Pattern: scan-cycle PLC (every head, every tick) + Tesla multi-head consensus.
///   Backbone = scene-spatial (PoiLock, zone containment, roles)
///   Heads    = HeadState[] (independent policy evaluators)
///
/// ADR-005: heads are NEVER skipped or degraded — "no pasó nada" is the normal
/// state of a monitored patient. Every head is evaluated every tick.
#[derive(Debug)]
pub struct SceneState {
    pub heads: Vec<HeadState>,
}

impl SceneState {
    /// Create a SceneState from a flat list of rules (single-head mode, backward compat).
    pub fn new_single(clinical_rules: &[ClinicalRule]) -> Self {
        Self {
            heads: vec![HeadState::new(clinical_rules)],
        }
    }

    /// Create a SceneState from multiple head groups (multi-head mode).
    pub fn new_heads(heads: &[crate::config::HeadGroup]) -> Self {
        let head_states: Vec<_> = heads.iter().map(|h| HeadState::new(&h.clinical)).collect();
        Self { heads: head_states }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hysteresis_stays_in_zone_when_inside() {
        let mut z = ZoneTracker {
            in_zone: true,
            ..Default::default()
        };
        assert_eq!(z.tick(true, 0.5, 2.0, 2.0, 0.0, 1_000_000_000), None);
        assert!(z.in_zone);
    }

    #[test]
    fn hysteresis_fires_entry_after_confirm() {
        let mut z = ZoneTracker {
            time_in: Duration::from_secs(2),
            ..Default::default()
        };
        assert_eq!(
            z.tick(true, 0.0, 1.0, 1.0, 0.0, 1_000_000_000),
            Some(ZoneTransition::Entered)
        );
        assert!(z.in_zone);
        assert_eq!(z.entry_timestamp_ns, 1_000_000_000);
    }

    #[test]
    fn hysteresis_fires_exit_after_confirm() {
        let mut z = ZoneTracker {
            in_zone: true,
            time_out: Duration::from_secs(3),
            entry_timestamp_ns: 500_000_000,
            ..Default::default()
        };
        assert_eq!(
            z.tick(false, 0.0, 1.0, 2.0, 0.0, 2_000_000_000),
            Some(ZoneTransition::Exited)
        );
        assert!(!z.in_zone);
    }

    #[test]
    fn scene_state_creates_one_tracker_per_rule() {
        let rules = vec![
            ClinicalRule {
                zone: "bed".into(),
                on_enter: "InBed".into(),
                on_exit: "OutBed".into(),
                entry_confirm_secs: 2.0,
                exit_confirm_secs: 2.0,
                require_poi: false,
                exit_attempt_label: String::new(),
                exit_attempt_confirm_secs: 1.0,
                dwell_event_label: String::new(),
                dwell_event_secs: 0.0,
                edge_risk_label: String::new(),
                edge_risk_threshold: 0.15,
                edge_risk_secs: 5.0,
                require_head_in_bed: false,
                visitor_enter_label: String::new(),
                visitor_leave_label: String::new(),
                visitor_confirm_frames: 10,
            },
            ClinicalRule {
                zone: "door".into(),
                on_enter: "Entered".into(),
                on_exit: "Left".into(),
                entry_confirm_secs: 1.0,
                exit_confirm_secs: 1.0,
                require_poi: false,
                exit_attempt_label: String::new(),
                exit_attempt_confirm_secs: 1.0,
                dwell_event_label: String::new(),
                dwell_event_secs: 0.0,
                edge_risk_label: String::new(),
                edge_risk_threshold: 0.15,
                edge_risk_secs: 5.0,
                require_head_in_bed: false,
                visitor_enter_label: String::new(),
                visitor_leave_label: String::new(),
                visitor_confirm_frames: 10,
            },
        ];
        let state = SceneState::new_single(&rules);
        assert_eq!(state.heads[0].rules.len(), 2);
        assert_eq!(state.heads[0].rules[0].0.zone, "bed");
        assert_eq!(state.heads[0].rules[1].0.zone, "door");
    }

    // ── Invariant tests ──────────────────────────────────

    #[test]
    fn i3_entry_while_in_zone_violates_alternation() {
        // Force a state where in_zone is true but the machine fires Entered anyway.
        // This tests the belt-and-suspenders assertion in tick().
        let mut z = ZoneTracker {
            in_zone: true,
            time_in: Duration::from_secs(5),
            ..Default::default()
        };
        // Directly toggle in_zone to false so the guard passes, but we already
        // verified the error path: if we don't fake it, the guard correctly
        // prevents double-entry (the condition `!self.in_zone` must be true).
        // Actual violation: set in_zone=true, then Entered would fire from the
        // "!self.in_zone" branch. We test the guard by checking that Entered
        // does NOT fire when already in_zone.
        assert_eq!(z.tick(true, 0.0, 0.0, 0.0, 0.0, 1_000_000_000), None);
    }

    #[test]
    fn i3_exit_while_out_of_zone_does_not_fire() {
        let mut z = ZoneTracker {
            in_zone: false,
            time_out: Duration::from_secs(5),
            ..Default::default()
        };
        assert_eq!(z.tick(false, 0.0, 0.0, 0.0, 0.0, 1_000_000_000), None);
    }

    #[test]
    fn entry_records_timestamp() {
        let mut z = ZoneTracker::default();
        z.tick(true, 0.0, 0.0, 0.0, 0.0, 9_876_543_210_000);
        assert_eq!(z.entry_timestamp_ns, 9_876_543_210_000);
    }
}
