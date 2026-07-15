//! Minimal presence-detection FSM for simulation testing.
//!
//! States: `Clear` → `Occupied` → `Crowded` (and reverse).
//!
//! This is the simplest FSM that exercises the full engine pipeline:
//! guards, timers, state transitions, and Alert events.

use std::string::String;
use std::time::Duration;
use std::vec::Vec;

use mana_brain_engine::SceneState;
use mana_fsm::context::FsmContext;
use mana_fsm::events::SceneEvent;
use mana_fsm::fsm::{FsmId, StateMachine};
use mana_fsm::guard::{ChannelKind, Guard, GuardId, GuardPolicy, PerceptionKey, PerceptionRequest};
use mana_fsm::perception::PerceptionResult;
use mana_signal::Ton;

// ── State machine ────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
enum PresenceState {
    Clear,
    Occupied,
    Crowded,
}

impl PresenceState {
    fn display(&self) -> &'static str {
        match self {
            Self::Clear => "Clear",
            Self::Occupied => "Occupied",
            Self::Crowded => "Crowded",
        }
    }
}

/// A presence-detection FSM with debounced entry and exit.
///
/// - `enter_timer`: Ton — person must be present N ms before Clear→Occupied.
/// - `leave_timer`: Ton — scene must be empty N ms before Occupied→Clear.
/// - `crowded_threshold`: person_count >= this → Crowded.
#[derive(Debug)]
pub struct PresenceFsm {
    id: FsmId,
    state: PresenceState,
    active: bool,
    stream_id: String,
    model_id: String,
    crowded_threshold: u32,
    enter_timer: Ton,
    leave_timer: Ton,
    last_feed_time: Duration,
    guard_cache: Option<Guard>,
}

impl PresenceFsm {
    #[must_use]
    pub fn new(
        id: FsmId,
        guard_interval_ms: u64,
        enter_timeout: Duration,
        leave_timeout: Duration,
        crowded_threshold: u32,
        stream_id: &str,
        model_id: &str,
    ) -> Self {
        let guard_cache = Some(Guard::new(
            GuardId("presence_guard".into()),
            GuardPolicy::Periodic(Duration::from_millis(guard_interval_ms)),
            PerceptionRequest {
                key: PerceptionKey {
                    model_id: model_id.into(),
                    roi_id: String::new(),
                    stream_id: stream_id.into(),
                },
                channel_kind: ChannelKind::Person,
                roi: None,
                target_size: (320, 320),
                priority: 0,
            },
        ));
        Self {
            id,
            state: PresenceState::Clear,
            active: true,
            stream_id: stream_id.into(),
            model_id: model_id.into(),
            crowded_threshold,
            enter_timer: Ton::new(enter_timeout),
            leave_timer: Ton::new(leave_timeout),
            last_feed_time: Duration::ZERO,
            guard_cache,
        }
    }

    fn transition(&mut self, next: PresenceState, reason: &str) -> Vec<SceneEvent> {
        if self.state == next {
            return vec![];
        }
        let from = self.state.display();
        let to = next.display();
        self.state = next;
        vec![
            SceneEvent::StateChange {
                fsm: "presence".into(),
                from: from.into(),
                to: to.into(),
            },
            SceneEvent::Alert {
                severity: "info".into(),
                code: reason.into(),
                detail: None,
                shadow: false,
            },
        ]
    }
}

impl StateMachine<SceneState> for PresenceFsm {
    fn id(&self) -> FsmId {
        self.id
    }

    fn name(&self) -> &'static str {
        "presence"
    }

    fn active(&self) -> bool {
        self.active
    }

    fn set_active(&mut self, active: bool) {
        self.active = active;
    }

    fn state_display(&self) -> &'static str {
        self.state.display()
    }

    fn guards(&self, ctx: &dyn FsmContext) -> &[Guard] {
        if !self.active || !ctx.has_stream(&self.stream_id) {
            return &[];
        }
        std::slice::from_ref(self.guard_cache.as_ref().unwrap())
    }

    fn feed(
        &mut self,
        _guard_id: &GuardId,
        _result: Option<&PerceptionResult>,
        ctx: &mut SceneState,
    ) -> Vec<SceneEvent> {
        if !self.active {
            return vec![];
        }

        let count = ctx.person_count();
        let elapsed = ctx.tick_start().saturating_sub(self.last_feed_time);
        self.last_feed_time = ctx.tick_start();

        let has_person = count > 0;
        let is_crowded = count >= self.crowded_threshold;

        self.enter_timer.check(has_person, elapsed);
        self.leave_timer.check(count == 0, elapsed);

        match &self.state {
            PresenceState::Clear => {
                if self.enter_timer.q() {
                    if is_crowded {
                        return self.transition(PresenceState::Crowded, "crowded_detected");
                    }
                    return self.transition(PresenceState::Occupied, "person_detected");
                }
                vec![]
            }
            PresenceState::Occupied => {
                if self.leave_timer.q() {
                    return self.transition(PresenceState::Clear, "scene_clear");
                }
                if is_crowded && self.enter_timer.q() {
                    return self.transition(PresenceState::Crowded, "crowded_detected");
                }
                vec![]
            }
            PresenceState::Crowded => {
                if self.leave_timer.q() {
                    return self.transition(PresenceState::Clear, "scene_clear");
                }
                if !is_crowded {
                    return self.transition(PresenceState::Occupied, "crowd_dispersed");
                }
                vec![]
            }
        }
    }
}

// ── Tests for the FSM itself ──────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use mana_fsm::events::SceneEvent;
    use mana_fsm::types::BBox;

    fn person_bbox() -> BBox {
        BBox {
            x: 100,
            y: 100,
            w: 50,
            h: 80,
            conf: 0.9,
        }
    }

    struct Fixture {
        fsm: PresenceFsm,
        ctx: SceneState,
        tick_idx: u32,
    }

    impl Fixture {
        fn new(enter_ms: u64, leave_ms: u64, crowded_threshold: u32) -> Self {
            Self {
                fsm: PresenceFsm::new(
                    FsmId(0),
                    200,
                    Duration::from_millis(enter_ms),
                    Duration::from_millis(leave_ms),
                    crowded_threshold,
                    "test_cam",
                    "person_model",
                ),
                ctx: SceneState::new(),
                tick_idx: 0,
            }
        }

        fn advance_tick(&mut self) {
            self.tick_idx += 1;
            self.ctx
                .mark_tick(Duration::from_millis(self.tick_idx as u64 * 200));
        }

        fn tick(&mut self, bboxes: Vec<BBox>) -> Vec<SceneEvent> {
            self.advance_tick();
            let mut det = PerceptionResult::default();
            det.bboxes = bboxes;
            self.ctx.ingest_perception(&det);
            self.fsm
                .feed(&GuardId("presence_guard".into()), None, &mut self.ctx)
        }

        fn tick_empty(&mut self) -> Vec<SceneEvent> {
            self.tick(vec![])
        }
        fn tick_person(&mut self) -> Vec<SceneEvent> {
            self.tick(vec![person_bbox()])
        }

        fn state(&self) -> &str {
            self.fsm.state_display()
        }
    }

    #[test]
    fn starts_clear() {
        assert_eq!(Fixture::new(400, 600, 5).state(), "Clear");
    }

    #[test]
    fn clear_stays_clear_without_enough_enter_ticks() {
        let mut f = Fixture::new(600, 600, 5);
        let events = f.tick_person(); // 200ms < 600ms enter threshold
        assert_eq!(f.state(), "Clear");
        assert!(events.is_empty());
    }

    #[test]
    fn clear_to_occupied_after_enter_debounce() {
        let mut f = Fixture::new(400, 600, 5);
        f.tick_person(); // 200ms accumulated
        assert_eq!(f.state(), "Clear");
        f.tick_person(); // 400ms >= 400ms → enter_timer.q = true
        assert_eq!(f.state(), "Occupied");
    }

    #[test]
    fn occupied_to_clear_after_leave_debounce() {
        let mut f = Fixture::new(400, 600, 5);
        f.tick_person();
        f.tick_person();
        assert_eq!(f.state(), "Occupied");
        f.tick_empty(); // 200ms empty
        assert_eq!(f.state(), "Occupied");
        f.tick_empty(); // 400ms empty
        assert_eq!(f.state(), "Occupied");
        f.tick_empty(); // 600ms >= 600ms → leave_timer.q = true
        assert_eq!(f.state(), "Clear");
    }

    #[test]
    fn emits_state_change_and_alert() {
        let mut f = Fixture::new(400, 600, 5);
        f.tick_person();
        let events = f.tick_person();
        assert_eq!(events.len(), 2);
        matches!(&events[0], SceneEvent::StateChange { fsm, from, to }
            if fsm == "presence" && from == "Clear" && to == "Occupied");
        matches!(&events[1], SceneEvent::Alert { code, .. } if code == "person_detected");
    }

    #[test]
    fn crowded_on_excess_persons() {
        let mut f = Fixture::new(400, 600, 3);
        // 2 persons: Occupied
        let mut det = PerceptionResult::default();
        det.bboxes = vec![person_bbox(), person_bbox()];
        f.advance_tick();
        f.ctx.ingest_perception(&det);
        f.fsm
            .feed(&GuardId("presence_guard".into()), None, &mut f.ctx);
        assert_eq!(f.state(), "Clear");
        f.advance_tick();
        f.ctx.ingest_perception(&det);
        f.fsm
            .feed(&GuardId("presence_guard".into()), None, &mut f.ctx);
        assert_eq!(f.state(), "Occupied");
        // 4 persons: Crowded — fires immediately since enter_timer.q is already true
        let det4 = PerceptionResult {
            bboxes: (0..4)
                .map(|i| BBox {
                    x: 100 + i * 20,
                    y: 100,
                    w: 30,
                    h: 60,
                    conf: 0.9,
                })
                .collect(),
            ..PerceptionResult::default()
        };
        f.advance_tick();
        f.ctx.ingest_perception(&det4);
        let events = f
            .fsm
            .feed(&GuardId("presence_guard".into()), None, &mut f.ctx);
        assert_eq!(
            f.state(),
            "Crowded",
            "should transition directly to Crowded since enter_timer.q=true and count≥3"
        );
        assert!(events
            .iter()
            .any(|e| matches!(e, SceneEvent::Alert { code, .. } if code == "crowded_detected")));
    }

    #[test]
    fn flicker_resets_enter_timer() {
        let mut f = Fixture::new(600, 600, 5);
        f.tick_person(); // 200ms enter accumulated
        f.tick_empty(); // person left → enter_timer resets
        f.tick_person(); // 200ms fresh accumulation
        assert_eq!(f.state(), "Clear");
        f.tick_person(); // 400ms
        assert_eq!(f.state(), "Clear");
        f.tick_person(); // 600ms >= 600ms → q=true
        assert_eq!(f.state(), "Occupied");
    }
}
