use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::time::Duration;

use mana_brain_engine::SceneState;
use mana_fsm::context::FsmContext;
use mana_fsm::events::SceneEvent;
use mana_fsm::fsm::{FsmId, StateMachine};
use mana_fsm::guard::{ChannelKind, Guard, GuardId, GuardPolicy, PerceptionKey, PerceptionRequest};
use mana_fsm::perception::PerceptionResult;
use mana_fsm::types::BBox;
use mana_signal::Ton;

#[derive(Debug, Clone, PartialEq, Eq)]
enum RoomState {
    Empty,
    Occupied,
    Resident,
    ResidentWithCompanion,
}

impl RoomState {
    fn display(&self) -> &'static str {
        match self {
            Self::Empty => "Empty",
            Self::Occupied => "Occupied",
            Self::Resident => "Resident",
            Self::ResidentWithCompanion => "ResidentWithCompanion",
        }
    }
}

#[derive(Debug)]
pub struct RoomOccupancy {
    id: FsmId,
    state: RoomState,
    active: bool,
    stream_id: String,
    bed_roi: Option<BBox>,
    empty_timer: Ton,
    bed_id_timer: Ton,
    last_feed_time: Duration,
    guard_cache: Option<Guard>,
}

impl RoomOccupancy {
    #[must_use]
    pub fn new(
        id: FsmId,
        person_detect_interval_ms: u64,
        model_id: &str,
        stream_id: &str,
        empty_timeout: Duration,
        bed_identification_timeout: Duration,
        bed_roi: Option<BBox>,
    ) -> Self {
        let guard_cache = Some(Guard::new(
            GuardId("person_detect".into()),
            GuardPolicy::Periodic(Duration::from_millis(person_detect_interval_ms)),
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
            state: RoomState::Empty,
            active: true,
            stream_id: stream_id.into(),
            bed_roi,
            empty_timer: Ton::new(empty_timeout),
            bed_id_timer: Ton::new(bed_identification_timeout),
            last_feed_time: Duration::ZERO,
            guard_cache,
        }
    }

    fn person_in_bed(&self, bboxes: &[BBox]) -> bool {
        let Some(ref bed) = self.bed_roi else {
            return false;
        };
        bboxes
            .iter()
            .any(|p| mana_fsm::spatial::aabb_overlap(p, bed))
    }

    fn transition(&mut self, next: RoomState) -> Vec<SceneEvent> {
        if self.state != next {
            let event = SceneEvent::StateChange {
                fsm: "room_occupancy".into(),
                from: self.state.display().into(),
                to: next.display().into(),
            };
            self.state = next;
            return vec![event];
        }
        vec![]
    }
}

impl StateMachine<SceneState> for RoomOccupancy {
    fn id(&self) -> FsmId {
        self.id
    }

    fn name(&self) -> &'static str {
        "room_occupancy"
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
        core::slice::from_ref(self.guard_cache.as_ref().unwrap())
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
        let bboxes = ctx.person_bboxes();
        let in_bed = self.person_in_bed(bboxes);

        // Real elapsed time since last feed — not per-tick delta
        let elapsed = ctx.tick_start().saturating_sub(self.last_feed_time);
        self.last_feed_time = ctx.tick_start();

        // Evaluate PLC timers with current sensory inputs
        self.empty_timer.check(count == 0, elapsed);
        self.bed_id_timer.check(in_bed, elapsed);

        let is_empty = self.empty_timer.q();
        let is_identified = self.bed_id_timer.q();

        match &self.state {
            RoomState::Empty => {
                if count == 0 {
                    return vec![];
                }
                if is_identified {
                    if count >= 2 {
                        return self.transition(RoomState::ResidentWithCompanion);
                    }
                    return self.transition(RoomState::Resident);
                }
                self.transition(RoomState::Occupied)
            }
            RoomState::Occupied => {
                if is_empty {
                    return self.transition(RoomState::Empty);
                }
                if is_identified {
                    if count >= 2 {
                        return self.transition(RoomState::ResidentWithCompanion);
                    }
                    return self.transition(RoomState::Resident);
                }
                vec![]
            }
            RoomState::Resident => {
                if is_empty {
                    return self.transition(RoomState::Empty);
                }
                if count == 1 && !in_bed {
                    return self.transition(RoomState::Occupied);
                }
                if count >= 2 {
                    return self.transition(RoomState::ResidentWithCompanion);
                }
                vec![]
            }
            RoomState::ResidentWithCompanion => {
                if is_empty {
                    return self.transition(RoomState::Empty);
                }
                if count == 1 {
                    if in_bed {
                        return self.transition(RoomState::Resident);
                    }
                    return self.transition(RoomState::Occupied);
                }
                vec![]
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mana_fsm::events::SceneEvent;

    const TICK_MS: u64 = 200;

    fn empty_timeout() -> Duration {
        Duration::from_millis(600)
    }
    fn bed_id_timeout() -> Duration {
        Duration::from_millis(400)
    }

    // ── Test data ──────────────────────────────────────────────

    fn bed_roi() -> BBox {
        BBox {
            x: 100,
            y: 100,
            w: 200,
            h: 200,
            conf: 1.0,
        }
    }

    fn person_in_bed() -> BBox {
        BBox {
            x: 150,
            y: 150,
            w: 50,
            h: 100,
            conf: 0.9,
        }
    }

    fn person_outside() -> BBox {
        BBox {
            x: 500,
            y: 500,
            w: 50,
            h: 100,
            conf: 0.9,
        }
    }

    // ── Fixture ────────────────────────────────────────────────

    struct Fixture {
        room: RoomOccupancy,
        ctx: SceneState,
        tick_idx: u32,
    }

    impl Fixture {
        fn new(room: RoomOccupancy) -> Self {
            Self {
                room,
                ctx: SceneState::new(),
                tick_idx: 0,
            }
        }

        fn with_bed() -> Self {
            Self::new(RoomOccupancy::new(
                FsmId(0),
                2000,
                "person_model",
                "camera_1",
                empty_timeout(),
                bed_id_timeout(),
                Some(bed_roi()),
            ))
        }

        fn without_bed() -> Self {
            Self::new(RoomOccupancy::new(
                FsmId(0),
                2000,
                "person_model",
                "camera_1",
                empty_timeout(),
                bed_id_timeout(),
                None,
            ))
        }

        fn deactivate(mut self) -> Self {
            self.room.set_active(false);
            self
        }

        fn advance_tick(&mut self) {
            self.tick_idx += 1;
            let now = Duration::from_millis(self.tick_idx as u64 * TICK_MS);
            self.ctx.mark_tick(now);
        }

        fn tick(mut self, _count: u32, mut bboxes: Vec<BBox>) -> (Self, Vec<SceneEvent>) {
            self.advance_tick();
            let mut result = PerceptionResult::default();
            result.bboxes = core::mem::take(&mut bboxes);
            self.ctx.ingest_perception(&result);
            let events = self.room.feed(&GuardId("test".into()), None, &mut self.ctx);
            (self, events)
        }

        fn tick_empty(self) -> (Self, Vec<SceneEvent>) {
            self.tick(0, vec![])
        }

        fn tick_outside(self) -> (Self, Vec<SceneEvent>) {
            self.tick(1, vec![person_outside()])
        }

        fn tick_in_bed(self) -> (Self, Vec<SceneEvent>) {
            self.tick(1, vec![person_in_bed()])
        }

        fn tick_two(self) -> (Self, Vec<SceneEvent>) {
            self.tick(2, vec![person_in_bed(), person_outside()])
        }

        fn tick_n(mut self, n: u32, count: u32, bboxes: Vec<BBox>) -> (Self, Vec<SceneEvent>) {
            let mut last = vec![];
            for _ in 0..n {
                (self, last) = self.tick(count, bboxes.clone());
            }
            (self, last)
        }

        fn tick_empty_n(self, n: u32) -> (Self, Vec<SceneEvent>) {
            self.tick_n(n, 0, vec![])
        }

        fn go_to_occupied(mut self) -> Self {
            (self, _) = self.tick_outside();
            self
        }

        fn go_to_resident(mut self) -> Self {
            (self, _) = self.tick_in_bed();
            (self, _) = self.tick_in_bed();
            self
        }

        fn go_to_with_companion(mut self) -> Self {
            self = self.go_to_resident();
            (self, _) = self.tick_two();
            self
        }

        fn state(&self) -> &str {
            self.room.state_display()
        }

        fn assert_state(self, expected: &str) -> Self {
            assert_eq!(self.state(), expected);
            self
        }

        fn guards(&self) -> &[Guard] {
            self.room.guards(&self.ctx)
        }
    }

    // ── Init ───────────────────────────────────────────────────

    #[test]
    fn starts_empty() {
        assert_eq!(Fixture::with_bed().state(), "Empty");
    }

    #[test]
    fn active_by_default() {
        assert!(Fixture::with_bed().room.active());
    }

    #[test]
    fn has_name() {
        assert_eq!(Fixture::with_bed().room.name(), "room_occupancy");
    }

    #[test]
    fn emits_person_detect_guard() {
        let f = Fixture::with_bed();
        let guards = f.guards();
        assert_eq!(guards.len(), 1);
        assert_eq!(guards[0].id.0, "person_detect");
    }

    // ── Empty → Occupied ───────────────────────────────────────

    #[test]
    fn empty_to_occupied_on_person() {
        let f = Fixture::with_bed();
        assert_eq!(f.state(), "Empty");
        let (f, events) = f.tick_outside();
        let f = f.assert_state("Occupied");
        assert_eq!(events.len(), 1);
        drop(f);
    }

    #[test]
    fn stays_empty_with_zero_count() {
        let f = Fixture::with_bed();
        assert_eq!(f.state(), "Empty");
        let (f, events) = f.tick_empty();
        let f = f.assert_state("Empty");
        assert!(events.is_empty());
        drop(f);
    }

    #[test]
    fn empty_stays_empty_on_zero_count() {
        let f = Fixture::with_bed();
        let (f, events) = f.tick(0, vec![]);
        let f = f.assert_state("Empty");
        assert!(events.is_empty());
        drop(f);
    }

    // ── Occupied → Empty (debounce) ────────────────────────────

    #[test]
    fn occupied_to_empty_after_debounce() {
        let f = Fixture::with_bed().go_to_occupied();
        let f = f.assert_state("Occupied");

        let (f, _) = f.tick_empty_n(2);
        let f = f.assert_state("Occupied");

        let (f, events) = f.tick_empty();
        let f = f.assert_state("Empty");
        assert_eq!(events.len(), 1);
        drop(f);
    }

    #[test]
    fn person_flicker_within_debounce_window_does_not_transition() {
        // Occupied room, person flickers out/in within debounce window.
        // The empty timer should reset and never trigger Empty.
        let f = Fixture::with_bed().go_to_occupied();
        let f = f.assert_state("Occupied");

        // Person leaves
        let (f, _) = f.tick_empty();
        let f = f.assert_state("Occupied");
        // Person returns immediately (flicker)
        let (f, _) = f.tick_outside();
        let f = f.assert_state("Occupied");
        // Person leaves again
        let (f, _) = f.tick_empty();
        let f = f.assert_state("Occupied");
        // Still Occupied — timer accumulated < threshold, then reset, then started over.
        // Transition should happen on the 2nd empty tick after the restart.
        let (f, _) = f.tick_empty();
        let f = f.assert_state("Occupied");
        let (f, events) = f.tick_empty();
        let f = f.assert_state("Empty");
        assert_eq!(events.len(), 1);
        drop(f);
    }

    // ── Occupied → Resident (bed identification) ───────────────

    #[test]
    fn occupied_to_resident_after_bed_identification() {
        let f = Fixture::with_bed().go_to_occupied();

        let (f, _) = f.tick_in_bed();
        let f = f.assert_state("Occupied");
        let (f, events) = f.tick_in_bed();
        let f = f.assert_state("Resident");
        assert_eq!(events.len(), 1);
        drop(f);
    }

    #[test]
    fn empty_to_resident_after_bed_identification() {
        let f = Fixture::with_bed();

        let (f, _) = f.tick_in_bed();
        let f = f.assert_state("Occupied");
        let (f, events) = f.tick_in_bed();
        let f = f.assert_state("Resident");
        assert_eq!(events.len(), 1);
        drop(f);
    }

    #[test]
    fn bed_identification_resets_on_leave() {
        let f = Fixture::with_bed();
        let (f, _) = f.tick_in_bed();
        let f = f.assert_state("Occupied");
        let (f, _) = f.tick_outside();
        let f = f.assert_state("Occupied");
        let (f, _) = f.tick_in_bed();
        let f = f.assert_state("Occupied");
        let (f, _) = f.tick_in_bed();
        let f = f.assert_state("Resident");
        drop(f);
    }

    #[test]
    fn no_bed_roi_never_identifies_resident() {
        let f = Fixture::without_bed();
        let (f, _) = f.tick_n(10, 1, vec![person_in_bed()]);
        let f = f.assert_state("Occupied");
        drop(f);
    }

    // ── Resident → Occupied (out of bed) ───────────────────────

    #[test]
    fn resident_to_occupied_when_out_of_bed() {
        let f = Fixture::with_bed().go_to_resident();
        let f = f.assert_state("Resident");

        let (f, events) = f.tick_outside();
        let f = f.assert_state("Occupied");
        assert_eq!(events.len(), 1);
        drop(f);
    }

    // ── Resident → ResidentWithCompanion ───────────────────────

    #[test]
    fn resident_to_with_companion_on_second_person() {
        let f = Fixture::with_bed().go_to_resident();
        let f = f.assert_state("Resident");

        let (f, events) = f.tick_two();
        let f = f.assert_state("ResidentWithCompanion");
        assert_eq!(events.len(), 1);
        drop(f);
    }

    // ── ResidentWithCompanion → Resident / Occupied ──────────

    #[test]
    fn with_companion_to_resident_when_companion_leaves() {
        let f = Fixture::with_bed().go_to_with_companion();
        let f = f.assert_state("ResidentWithCompanion");

        let (f, events) = f.tick_in_bed();
        let f = f.assert_state("Resident");
        assert_eq!(events.len(), 1);
        drop(f);
    }

    #[test]
    fn with_companion_to_occupied_when_both_out_of_bed() {
        let f = Fixture::with_bed().go_to_with_companion();
        let f = f.assert_state("ResidentWithCompanion");

        let (f, events) = f.tick_outside();
        let f = f.assert_state("Occupied");
        assert_eq!(events.len(), 1);
        drop(f);
    }

    // ── ResidentWithCompanion → Empty ──────────────────────────

    #[test]
    fn with_companion_to_empty_after_debounce() {
        let f = Fixture::with_bed().go_to_with_companion();
        let f = f.assert_state("ResidentWithCompanion");

        let (f, _) = f.tick_empty_n(3);
        let f = f.assert_state("Empty");
        drop(f);
    }

    // ── Direct: Empty → ResidentWithCompanion ──────────────────

    #[test]
    fn empty_to_with_companion_direct() {
        let f = Fixture::with_bed();
        let (f, _) = f.tick_two();
        let f = f.assert_state("Occupied");
        let (f, _) = f.tick_two();
        let f = f.assert_state("ResidentWithCompanion");
        drop(f);
    }

    // ── Event contents ─────────────────────────────────────────

    #[test]
    fn events_contain_from_and_to() {
        let (_, events) = Fixture::with_bed().tick_outside();
        assert_eq!(events.len(), 1);
        match &events[0] {
            SceneEvent::StateChange { fsm, from, to } => {
                assert_eq!(fsm, "room_occupancy");
                assert_eq!(from, "Empty");
                assert_eq!(to, "Occupied");
            }
            _ => unreachable!(),
        }
    }

    // ── Deactivation ───────────────────────────────────────────

    #[test]
    fn inactive_fsm_returns_no_guards() {
        let f = Fixture::with_bed().deactivate();
        assert!(f.guards().is_empty());
    }

    #[test]
    fn inactive_fsm_stays_in_state() {
        let f = Fixture::with_bed().deactivate();
        let (f, events) = f.tick_outside();
        let f = f.assert_state("Empty");
        assert!(events.is_empty());
        drop(f);
    }

    // ── No bed ROI ─────────────────────────────────────────────

    #[test]
    fn room_without_bed_roi_can_still_detect_occupancy() {
        let f = Fixture::without_bed();
        let (f, _) = f.tick_outside();
        let f = f.assert_state("Occupied");
        let (f, _) = f.tick_empty_n(3);
        let f = f.assert_state("Empty");
        drop(f);
    }
}
