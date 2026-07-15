//! Replay framework — record FSM inputs/outputs, replay and assert identity.
//!
//! # Recording
//!
//! ```rust,ignore
//! let mut runner = ReplayRunner::standard();
//! let scenario = runner.record(&[
//!     ReplayInput::person(bbox_standing(100, 50, 80, 200)),
//!     ReplayInput::person(bbox_standing(100, 50, 80, 200)),
//!     ReplayInput::empty(),
//! ]);
//! scenario.save("tests/data/replay/room_empty.json");
//! ```
//!
//! # Validation
//!
//! ```rust,ignore
//! let original = ReplayScenario::load("tests/data/replay/room_empty.json");
//! let mut runner = ReplayRunner::standard();
//! let divergences = runner.validate(&original);
//! assert!(divergences.is_empty(), "{divergences:#?}");
//! ```

use crate::config::{RoiDef, RoiKind, ServiceConfig};
use crate::states::timers::{self, well_known, TimerDef, TimerKind};
use crate::states::tree::FsmTree;
use crate::states::{PerceptionResult, SceneContext, SceneEvent, StateMachine};
use serde::{Deserialize, Serialize};

// ── Replay data types ─────────────────────────────────────────────

/// A single tick: the perception result injected and the events it produced.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplayTick {
    /// The perception result that was fed to the FSM tree.
    pub input: PerceptionResult,
    /// SceneEvents produced by feeding + timer evaluation + composites.
    pub events: Vec<SceneEvent>,
}

/// A complete recorded scenario — sequence of ticks.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplayScenario {
    /// Semantic label for the scenario (e.g. "room_becomes_empty").
    pub name: String,
    /// Tick sequence.
    pub ticks: Vec<ReplayTick>,
    /// The config snapshot used during recording (for cross-version validation).
    #[serde(default)]
    pub config_hash: String,
}

impl ReplayScenario {
    pub fn save(&self, path: &str) -> std::io::Result<()> {
        let json = serde_json::to_string_pretty(self)?;
        if let Some(parent) = std::path::Path::new(path).parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, json)
    }

    pub fn load(path: &str) -> std::io::Result<Self> {
        let json = std::fs::read_to_string(path)?;
        Ok(serde_json::from_str(&json)?)
    }
}

// ── ReplayRunner ──────────────────────────────────────────────────

/// Creates an FSM tree + SceneContext, feeds perception results, and
/// collects SceneEvents — all without Zenoh or mana-bus dependencies.
pub struct ReplayRunner {
    pub ctx: SceneContext,
    pub tree: FsmTree,
    config_hash: String,
}

impl ReplayRunner {
    /// Standard setup: RoomOccupancy → ResidentActivity → BedState
    /// with default FSM config and a single bed ROI.
    #[must_use]
    pub fn standard() -> Self {
        let roi = RoiDef {
            id: "bed_0".into(),
            camera: "main".into(),
            kind: RoiKind::Bed,
            x: 50,
            y: 50,
            w: 200,
            h: 300,
            polygon: None,
        };
        Self::with_rois(vec![roi])
    }

    /// Create a runner with explicit ROI definitions (legacy FSM tree).
    #[must_use]
    pub fn with_rois(rois: Vec<RoiDef>) -> Self {
        let config = ServiceConfig {
            site_id: "replay".into(),
            room_id: "replay_room".into(),
            tick_idle_ms: 10,
            rois,
            ..Default::default()
        };
        let config_hash = hash_config(&config);
        let mut ctx = SceneContext::new(crate::types::capabilities_from_config(&config));
        let tree = build_fsm_tree(&config, &mut ctx);
        register_standard_timers(&mut ctx);
        ctx.set_mode(crate::types::SystemMode::Monitoring);
        Self {
            ctx,
            tree,
            config_hash,
        }
    }

    /// Record a scenario by feeding the given perception results one tick at a time.
    ///
    /// Each `PerceptionResult` is fed through the FSM tree as if it came from mana-bus.
    /// Timers are evaluated each tick, composite rules are checked, and events are collected.
    pub fn record(&mut self, inputs: &[PerceptionResult]) -> ReplayScenario {
        let mut ticks = Vec::with_capacity(inputs.len());

        for input in inputs {
            // Phase 1: TIMERS
            self.ctx.evaluate_timers();

            // Phase 2: Mark stream fresh, update detections
            self.ctx.mark_result_fresh("main");
            self.ctx.update_detections(&input.bboxes);

            // Phase 3: FEED — feed the root FSM
            if let Some(root) = self.tree.root_fsm() {
                let root_id = root.id();
                let events = self.tree.feed(
                    root_id,
                    &crate::states::GuardId("replay".into()),
                    Some(input),
                    &mut self.ctx,
                );
                self.ctx.emit(events);
            }

            // Phase 4: COMPOSITES (basic: check timers for alerts)
            self.eval_composites();

            // Collect events before draining
            let events = self.ctx.drain_events();

            ticks.push(ReplayTick {
                input: input.clone(),
                events,
            });
        }

        ReplayScenario {
            name: "recorded".into(),
            ticks,
            config_hash: self.config_hash.clone(),
        }
    }

    /// Replay a recorded scenario and return divergences (empty = pass).
    pub fn validate(&mut self, scenario: &ReplayScenario) -> Vec<ReplayDivergence> {
        let mut divergences = Vec::new();

        for (i, expected_tick) in scenario.ticks.iter().enumerate() {
            // Phase 1: TIMERS
            self.ctx.evaluate_timers();

            // Phase 2: mark fresh, update detections
            self.ctx.mark_result_fresh("main");
            self.ctx.update_detections(&expected_tick.input.bboxes);

            // Phase 3: FEED
            let actual_events = if let Some(root) = self.tree.root_fsm() {
                let root_id = root.id();
                let events = self.tree.feed(
                    root_id,
                    &crate::states::GuardId("replay".into()),
                    Some(&expected_tick.input),
                    &mut self.ctx,
                );
                self.ctx.emit(events);
                self.ctx.drain_events()
            } else {
                self.ctx.drain_events()
            };

            if actual_events != expected_tick.events {
                divergences.push(ReplayDivergence {
                    tick: i,
                    expected: expected_tick.events.clone(),
                    actual: actual_events,
                });
            }
        }

        divergences
    }

    fn eval_composites(&mut self) {
        let is_night = timers::conditions::is_night(&self.ctx);
        let edge_active = self
            .ctx
            .timer_registry()
            .output(&well_known::edge_duration());

        if is_night && edge_active {
            self.ctx.emit(vec![SceneEvent::Alert {
                severity: "critical".into(),
                code: "BED_EXIT_IMMINENT".into(),
                detail: Some("night + edge ≥ 180 ticks".into()),
                shadow: false,
            }]);
        }
    }
}

// ── Divergence ────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct ReplayDivergence {
    pub tick: usize,
    pub expected: Vec<SceneEvent>,
    pub actual: Vec<SceneEvent>,
}

// ── FSM tree construction (mirrors service/mod.rs) ────────────────

fn build_fsm_tree(config: &ServiceConfig, ctx: &mut SceneContext) -> FsmTree {
    use crate::states::bed::BedState;
    use crate::states::resident::ResidentActivity;
    use crate::states::room::RoomOccupancy;
    use crate::states::FsmId;

    crate::service::builder::populate_zones(config, ctx);

    let mut tree = FsmTree::new();
    let mut next_id = 0u32;
    let mut id = || {
        let i = next_id;
        next_id += 1;
        FsmId(i)
    };
    let bed_roi = config.rois.iter().find(|r| r.kind == RoiKind::Bed).cloned();

    let mut room = RoomOccupancy::new(
        id(),
        config.fsm.empty_timeout_ticks,
        &config.fsm.models.person_detect,
        &config.fsm.streams.room_occupancy,
        crate::states::GuardPolicy::Periodic(std::time::Duration::from_millis(
            config.fsm.person_detect_interval_ms,
        )),
    );

    let mut resident = ResidentActivity::new(
        id(),
        bed_roi.clone(),
        config.fsm.fall_confirm_ticks,
        &config.fsm.models.pose,
        &config.fsm.streams.resident_activity,
    );

    if let Some(ref roi) = bed_roi {
        let mut bed = BedState::new(
            id(),
            roi.id.clone(),
            Some(roi.clone()),
            config.fsm.edge_alert_ticks,
        );
        bed.set_active(true);
        resident.add_child(Box::new(bed));
    }

    room.add_child(Box::new(resident));
    tree.set_root(Box::new(room));
    tree
}

fn register_standard_timers(ctx: &mut SceneContext) {
    let reg = ctx.timer_registry_mut();

    reg.register(TimerDef {
        id: well_known::is_night(),
        kind: TimerKind::Duration,
        condition: timers::conditions::is_night,
    });
    reg.register(TimerDef {
        id: well_known::edge_duration(),
        kind: TimerKind::Duration,
        condition: timers::conditions::resident_at_edge,
    });
    reg.register(TimerDef {
        id: well_known::on_floor_duration(),
        kind: TimerKind::Duration,
        condition: timers::conditions::is_on_floor,
    });
    reg.register(TimerDef {
        id: well_known::occupied_duration(),
        kind: TimerKind::Duration,
        condition: timers::conditions::bed_occupied,
    });
    reg.register(TimerDef {
        id: well_known::stillness_duration(),
        kind: TimerKind::Duration,
        condition: timers::conditions::is_sleeping,
    });
    reg.register(TimerDef {
        id: well_known::restlessness_duration(),
        kind: TimerKind::Duration,
        condition: timers::conditions::is_restless,
    });
}

fn hash_config(config: &ServiceConfig) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut h = DefaultHasher::new();
    config.site_id.hash(&mut h);
    config.room_id.hash(&mut h);
    config.fsm.fall_confirm_ticks.hash(&mut h);
    config.fsm.edge_alert_ticks.hash(&mut h);
    config.rois.len().hash(&mut h);
    format!("{:016x}", h.finish())
}

// ── Tests ─────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::states::BBox;

    /// Helper: create a standing person bbox (h > w).
    fn bbox_standing(x: u32, y: u32, w: u32, h: u32) -> BBox {
        BBox {
            x,
            y,
            w,
            h,
            conf: 0.9,
        }
    }

    fn input_standing() -> PerceptionResult {
        PerceptionResult {
            bboxes: vec![bbox_standing(100, 50, 80, 200)],
            ..Default::default()
        }
    }

    fn input_lying() -> PerceptionResult {
        PerceptionResult {
            bboxes: vec![BBox {
                x: 100,
                y: 200,
                w: 180,
                h: 60,
                conf: 0.9,
            }],
            ..Default::default()
        }
    }

    fn input_empty() -> PerceptionResult {
        PerceptionResult::default()
    }

    // ── Room occupancy scenarios ────────────────────────────────

    #[test]
    fn replay_room_goes_from_unknown_to_person_present() {
        let mut runner = ReplayRunner::standard();
        let scenario = runner.record(&[input_standing()]);

        assert!(!scenario.ticks.is_empty());
        // First tick with person should transition UNKNOWN → PERSON_PRESENT
        let state_changes: Vec<_> = scenario.ticks[0]
            .events
            .iter()
            .filter(|e| matches!(e, SceneEvent::StateChange { .. }))
            .collect();
        assert!(
            !state_changes.is_empty(),
            "expected at least one StateChange event"
        );
    }

    #[test]
    fn replay_is_deterministic() {
        let mut runner = ReplayRunner::standard();
        let scenario = runner.record(&[input_standing(), input_standing()]);

        let mut runner2 = ReplayRunner::standard();
        let divergences = runner2.validate(&scenario);

        assert!(divergences.is_empty(), "replay diverged: {divergences:#?}");
    }

    #[test]
    fn replay_serialization_roundtrip() {
        let mut runner = ReplayRunner::standard();
        let scenario = runner.record(&[input_standing(), input_lying(), input_empty()]);

        let tmp = "/tmp/replay_test.json";
        scenario.save(tmp).expect("save");
        let loaded = ReplayScenario::load(tmp).expect("load");

        assert_eq!(scenario.ticks.len(), loaded.ticks.len());
        for (i, (a, b)) in scenario.ticks.iter().zip(loaded.ticks.iter()).enumerate() {
            assert_eq!(
                a.events.len(),
                b.events.len(),
                "tick {i}: event count mismatch"
            );
        }
    }

    #[test]
    fn replay_standing_person_stays_in_person_present_state() {
        let mut runner = ReplayRunner::standard();
        // Prime: standing person
        runner.record(&[input_standing()]);
        // Second tick: still a person present
        let scenario = runner.record(&[input_standing()]);
        // Room occupancy should stay in PersonPresent (no change)
        let state_changes: Vec<_> = scenario.ticks[0]
            .events
            .iter()
            .filter(|e| matches!(e, SceneEvent::StateChange { .. }))
            .collect();
        assert!(
            state_changes.is_empty(),
            "no state change expected when person count stays at 1"
        );
    }

    #[test]
    fn replay_empty_room_produces_state_change() {
        let mut runner = ReplayRunner::standard();
        // Prime: person present
        runner.record(&[input_standing(), input_standing()]);
        // Then: empty (0 persons for many ticks)
        let many_empty: Vec<_> = (0..12).map(|_| input_empty()).collect();
        let scenario = runner.record(&many_empty);

        let state_changes: Vec<_> = scenario
            .ticks
            .iter()
            .enumerate()
            .flat_map(|(i, t)| {
                t.events.iter().filter_map(move |e| match e {
                    SceneEvent::StateChange { to, .. } if to == "empty" => Some((i, e.clone())),
                    _ => None,
                })
            })
            .collect();
        // After empty_timeout_ticks (default 10), room should go to Empty
        assert!(
            !state_changes.is_empty(),
            "expected room to transition to empty after timeout"
        );
    }

    #[test]
    fn replay_diverges_when_output_changes() {
        let mut runner = ReplayRunner::standard();
        let scenario = runner.record(&[input_standing()]);

        // Tamper with the recorded data
        let mut tampered = scenario.clone();
        if let Some(tick) = tampered.ticks.first_mut() {
            tick.events.clear(); // remove all events
        }

        let mut runner2 = ReplayRunner::standard();
        let divergences = runner2.validate(&tampered);
        assert!(
            !divergences.is_empty(),
            "should detect divergence when output is tampered"
        );
    }

    #[test]
    fn replay_room_occupancy_person_present_activated() {
        let mut runner = ReplayRunner::standard();
        let scenario = runner.record(&[input_standing()]);

        let state_changes: Vec<_> = scenario.ticks[0]
            .events
            .iter()
            .filter(|e| matches!(e, SceneEvent::StateChange { .. }))
            .collect();
        assert!(
            !state_changes.is_empty(),
            "should have state change from unknown to person_present"
        );

        let has_person_present = state_changes
            .iter()
            .any(|e| matches!(e, SceneEvent::StateChange { to, .. } if to == "person_present"));
        assert!(has_person_present, "room should be person_present");
    }

    // ── Golden baseline ───────────────────────────────────────────

    /// Regenerate the baseline golden file (run when expectations change).
    #[test]
    #[ignore = "opt-in: regenerates golden files in tests/data/replay/"]
    fn generate_baseline_golden() {
        let mut runner = ReplayRunner::standard();
        let scenario = runner.record(&[
            input_standing(),
            input_standing(),
            input_standing(),
            input_empty(),
            input_empty(),
            input_empty(),
            input_empty(),
            input_empty(),
            input_empty(),
            input_empty(),
            input_empty(),
            input_empty(),
            input_empty(),
        ]);
        scenario
            .save("tests/data/replay/occupancy_baseline.json")
            .expect("save baseline golden");
    }

    /// Validate current behaviour against the baseline golden.
    #[test]
    fn baseline_golden_passes() {
        let golden = ReplayScenario::load("tests/data/replay/occupancy_baseline.json")
            .expect("load baseline golden");
        let mut runner = ReplayRunner::standard();
        let divergences = runner.validate(&golden);
        assert!(
            divergences.is_empty(),
            "baseline diverged: {divergences:#?}"
        );
    }

    // ── Harness diferencial: golden scenarios pre-unificación ─────
    //
    // Cada escenario se genera AHORA (pre-unificación del fork).
    // Después de B1-T3/T4 (brain-core depende de clinical-states,
    // src/states/ borrado), todos deben validarse con cero divergencias.
    //
    // Esto es el harness diferencial en su forma más simple:
    // ReplayScenario JSON + ReplayRunner::validate().

    /// Empty room → person enters → forced empty timeout → person enters again.
    /// Tests the EMPTY → PERSON_PRESENT → EMPTY → PERSON_PRESENT cycle.
    #[test]
    #[ignore = "opt-in: regenerates golden files in tests/data/replay/"]
    fn generate_room_reentry_golden() {
        let mut runner = ReplayRunner::standard();
        let scenario = runner.record(&[
            // Beat 1-3: person present
            input_standing(),
            input_standing(),
            input_standing(),
            // Beat 4-14: empty (11 ticks = beyond DEFAULT_EMPTY_TIMEOUT of 10)
            input_empty(),
            input_empty(),
            input_empty(),
            input_empty(),
            input_empty(),
            input_empty(),
            input_empty(),
            input_empty(),
            input_empty(),
            input_empty(),
            input_empty(),
            // Beat 15-16: person re-enters
            input_standing(),
            input_standing(),
        ]);
        scenario
            .save("tests/data/replay/room_reentry.json")
            .expect("save room_reentry golden");
    }

    #[test]
    fn room_reentry_golden_passes() {
        let golden = ReplayScenario::load("tests/data/replay/room_reentry.json")
            .expect("load room_reentry golden");
        let mut runner = ReplayRunner::standard();
        let divergences = runner.validate(&golden);
        assert!(
            divergences.is_empty(),
            "room_reentry diverged: {divergences:#?}"
        );
    }

    /// 1 person → 2 persons → MULTIPLE → 1 person → PERSON_PRESENT.
    /// Tests cardinality-driven state machine branching.
    #[test]
    #[ignore = "opt-in: regenerates golden files in tests/data/replay/"]
    fn generate_room_multiple_golden() {
        let mut runner = ReplayRunner::standard();
        let scenario = runner.record(&[
            // Beat 1-2: person enters
            input_standing(),
            input_standing(),
            // Beat 3-6: 2 persons (visitor)
            PerceptionResult {
                bboxes: vec![
                    bbox_standing(100, 50, 80, 200),
                    bbox_standing(220, 70, 70, 180),
                ],
                ..Default::default()
            },
            PerceptionResult {
                bboxes: vec![
                    bbox_standing(100, 50, 80, 200),
                    bbox_standing(220, 70, 70, 180),
                ],
                ..Default::default()
            },
            PerceptionResult {
                bboxes: vec![
                    bbox_standing(100, 50, 80, 200),
                    bbox_standing(220, 70, 70, 180),
                ],
                ..Default::default()
            },
            PerceptionResult {
                bboxes: vec![
                    bbox_standing(100, 50, 80, 200),
                    bbox_standing(220, 70, 70, 180),
                ],
                ..Default::default()
            },
            // Beat 7-8: back to 1 person
            input_standing(),
            input_standing(),
        ]);
        scenario
            .save("tests/data/replay/room_multiple.json")
            .expect("save room_multiple golden");
    }

    #[test]
    fn room_multiple_golden_passes() {
        let golden = ReplayScenario::load("tests/data/replay/room_multiple.json")
            .expect("load room_multiple golden");
        let mut runner = ReplayRunner::standard();
        let divergences = runner.validate(&golden);
        assert!(
            divergences.is_empty(),
            "room_multiple diverged: {divergences:#?}"
        );
    }

    /// PERSON_PRESENT → 2 persons immediately → MULTIPLE → 0 → Empty.
    /// Tests the path where Multiple state is entered and exited cleanly.
    #[test]
    #[ignore = "opt-in: regenerates golden files in tests/data/replay/"]
    fn generate_multiple_to_empty_golden() {
        let mut runner = ReplayRunner::standard();
        let scenario = runner.record(&[
            // Beat 1: person enters
            input_standing(),
            // Beat 2-3: 2 persons
            PerceptionResult {
                bboxes: vec![
                    bbox_standing(100, 50, 80, 200),
                    bbox_standing(220, 70, 70, 180),
                ],
                ..Default::default()
            },
            PerceptionResult {
                bboxes: vec![
                    bbox_standing(100, 50, 80, 200),
                    bbox_standing(220, 70, 70, 180),
                ],
                ..Default::default()
            },
            // Beat 4-14: empty (11 ticks for timeout)
            input_empty(),
            input_empty(),
            input_empty(),
            input_empty(),
            input_empty(),
            input_empty(),
            input_empty(),
            input_empty(),
            input_empty(),
            input_empty(),
            input_empty(),
        ]);
        scenario
            .save("tests/data/replay/multiple_to_empty.json")
            .expect("save multiple_to_empty golden");
    }

    #[test]
    fn multiple_to_empty_golden_passes() {
        let golden = ReplayScenario::load("tests/data/replay/multiple_to_empty.json")
            .expect("load multiple_to_empty golden");
        let mut runner = ReplayRunner::standard();
        let divergences = runner.validate(&golden);
        assert!(
            divergences.is_empty(),
            "multiple_to_empty diverged: {divergences:#?}"
        );
    }

    /// Person lying in bed zone (w>h bbox) over sustained period.
    /// Tests BedOccupancy HSM: Empty→Occupied→Lying→Sleeping transition.
    #[test]
    #[ignore = "opt-in: regenerates golden files in tests/data/replay/"]
    fn generate_bed_lying_stable_golden() {
        let mut runner = ReplayRunner::standard();
        let scenario = runner.record(&[
            // Beat 1-2: prime with person present
            input_standing(),
            input_standing(),
            // Beat 3-15: lying in bed zone (w>h, inside bed ROI)
            // This many ticks lets the stillness timer accumulate
            input_lying(),
            input_lying(),
            input_lying(),
            input_lying(),
            input_lying(),
            input_lying(),
            input_lying(),
            input_lying(),
            input_lying(),
            input_lying(),
            input_lying(),
            input_lying(),
            input_lying(),
        ]);
        scenario
            .save("tests/data/replay/bed_lying_stable.json")
            .expect("save bed_lying_stable golden");
    }

    #[test]
    fn bed_lying_stable_golden_passes() {
        let golden = ReplayScenario::load("tests/data/replay/bed_lying_stable.json")
            .expect("load bed_lying_stable golden");
        let mut runner = ReplayRunner::standard();
        let divergences = runner.validate(&golden);
        assert!(
            divergences.is_empty(),
            "bed_lying_stable diverged: {divergences:#?}"
        );
    }

    // ── Regenerate all golden files (run after intentional behaviour changes) ──

    /// Regenerate all golden files in one shot.
    /// Run with: cargo test -p mana-brain-core -- replay::tests::generate_all_goldens --nocapture --ignored
    #[test]
    #[ignore = "opt-in: regenerates golden files in tests/data/replay/"]
    fn generate_all_goldens() {
        dbg!("regenerating all golden files...");
        generate_baseline_golden();
        generate_room_reentry_golden();
        generate_room_multiple_golden();
        generate_multiple_to_empty_golden();
        generate_bed_lying_stable_golden();
        dbg!("done.");
    }
}
