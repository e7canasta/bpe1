//! RoomOccupancy FSM.
//!
//! Detects whether the room is EMPTY, contains a single PERSON_PRESENT,
//! or has MULTIPLE persons. Starts in UNKNOWN until first perception result.
//!
//! # States
//!
//! ```text
//! UNKNOWN → EMPTY (person_count == 0 for empty_timeout_ticks)
//!         → PERSON_PRESENT (person_count == 1)
//!         → MULTIPLE (person_count >= 2, disables ResidentActivity)
//! ```
//!
//! # Invariants
//!
//! - `ticks_empty` is reset to 0 whenever `person_count > 0`.
//! - UNKNOWN → EMPTY transition: after `empty_timeout_ticks` consecutive 0-count ticks.
//! - EMPTY → PERSON_PRESENT: first tick with count == 1 (immediate, no debounce).
//! - PERSON_PRESENT → MULTIPLE: first tick with count >= 2 (immediate).
//! - MULTIPLE → EMPTY: requires full debounce again.
//! - State changes produce `SceneEvent::StateChange` events.
//! - `ticks_empty` is monotonic (only increments, reset on nonzero count).

use mana_fsm::context::FsmContext;

use crate::{
    ChannelKind, DynFsm, FsmId, Guard, GuardId, GuardPolicy, PerceptionKey, PerceptionRequest,
    PerceptionResult, SceneContext, SceneEvent, StateMachine,
};

// ── States ─────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
enum OccupancyState {
    Unknown,
    Empty,
    PersonPresent,
    Multiple,
}

impl OccupancyState {
    fn display(&self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Empty => "empty",
            Self::PersonPresent => "person_present",
            Self::Multiple => "multiple",
        }
    }
}

#[derive(Debug)]
pub struct RoomOccupancy {
    id: FsmId,
    state: OccupancyState,
    active: bool,
    ticks_empty: u32,
    empty_timeout_ticks: u32,
    stream_id: String,
    children: Vec<Box<DynFsm>>,
    guard_cache: Option<Guard>,
}

impl RoomOccupancy {
    /// Create a room occupancy FSM with the given guard policy.
    ///
    /// `GuardPolicy` is injected, not hardcoded — this is the canonical
    /// form.  The caller is responsible for providing the correct policy.
    /// Hot-reload works by rebuilding the FSM tree with a new `RoomOccupancy`
    /// carrying the updated policy.
    #[must_use]
    pub fn new(
        id: FsmId,
        empty_timeout_ticks: u32,
        model_id: &str,
        stream_id: &str,
        guard_policy: GuardPolicy,
    ) -> Self {
        let guard_cache = Some(Guard {
            id: GuardId("person_detect".into()),
            policy: guard_policy,
            request: PerceptionRequest {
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
        });
        Self {
            id,
            state: OccupancyState::Unknown,
            active: true,
            ticks_empty: 0,
            empty_timeout_ticks,
            stream_id: stream_id.into(),
            children: vec![],
            guard_cache,
        }
    }

    pub fn add_child(&mut self, child: Box<DynFsm>) {
        self.children.push(child);
    }
}

impl StateMachine<SceneContext> for RoomOccupancy {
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

    fn children(&self) -> &[Box<DynFsm>] {
        &self.children
    }

    fn children_mut(&mut self) -> &mut [Box<DynFsm>] {
        &mut self.children
    }

    fn reconfigure(&mut self, fsm: &dyn core::any::Any) -> bool {
        let Some(fsm) = fsm.downcast_ref::<crate::config::FsmConfig>() else {
            return false;
        };
        let changed = self.empty_timeout_ticks != fsm.empty_timeout_ticks;
        self.empty_timeout_ticks = fsm.empty_timeout_ticks;
        changed
    }

    fn guards(&self, ctx: &dyn FsmContext) -> &[Guard] {
        if !ctx.has_stream(&self.stream_id) {
            return &[];
        }
        std::slice::from_ref(self.guard_cache.as_ref().unwrap())
    }

    fn feed(
        &mut self,
        _guard_id: &GuardId,
        _result: Option<&PerceptionResult>,
        ctx: &mut SceneContext,
    ) -> Vec<SceneEvent> {
        let prev = self.state.clone();
        let count = ctx.person_count();

        match count {
            0 => {
                self.ticks_empty += 1;
                if self.ticks_empty >= self.empty_timeout_ticks {
                    self.state = OccupancyState::Empty;
                }
            }
            1 => {
                self.ticks_empty = 0;
                self.state = OccupancyState::PersonPresent;
            }
            _ => {
                self.ticks_empty = 0;
                self.state = OccupancyState::Multiple;
            }
        }

        // Activate ResidentActivity when exactly 1 person is present.
        let resident_active = count == 1;
        for child in &mut self.children {
            child.set_active(resident_active);
        }

        if self.state != prev {
            let event = SceneEvent::StateChange {
                fsm: self.name().into(),
                from: prev.display().into(),
                to: self.state.display().into(),
            };
            return vec![event];
        }
        vec![]
    }
}

// ── Tests ──────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capabilities_types::Capabilities;
    use crate::test_helpers::{ctx_empty, empty_result};

    #[test]
    fn starts_unknown() {
        let room = RoomOccupancy::new(
            FsmId(0),
            10,
            "test",
            "sub",
            GuardPolicy::Periodic(std::time::Duration::from_millis(2000)),
        );
        assert_eq!(room.state_display(), "unknown");
    }

    #[test]
    fn id_is_room_occupancy() {
        let room = RoomOccupancy::new(
            FsmId(0),
            10,
            "test",
            "sub",
            GuardPolicy::Periodic(std::time::Duration::from_millis(2000)),
        );
        assert_eq!(room.name(), "room_occupancy");
    }

    #[test]
    fn active_by_default() {
        let room = RoomOccupancy::new(
            FsmId(0),
            10,
            "test",
            "sub",
            GuardPolicy::Periodic(std::time::Duration::from_millis(2000)),
        );
        assert!(room.active());
    }

    #[test]
    fn has_guards_when_sub_stream_available() {
        let room = RoomOccupancy::new(
            FsmId(0),
            10,
            "test",
            "sub",
            GuardPolicy::Periodic(std::time::Duration::from_millis(2000)),
        );
        let caps = Capabilities::default();
        let ctx = SceneContext::new(caps);
        let guards = room.guards(&ctx);
        assert_eq!(guards.len(), 1);
        assert_eq!(guards[0].id.0, "person_detect");
        assert_eq!(guards[0].request.key.stream_id, "sub");
    }

    #[test]
    fn feed_empty_count_transitions_to_empty_after_debounce() {
        let mut room = RoomOccupancy::new(
            FsmId(0),
            3,
            "test",
            "sub",
            GuardPolicy::Periodic(std::time::Duration::from_millis(2000)),
        );
        let mut ctx = ctx_empty();
        ctx.set_person_count(0);

        for _ in 0..3 {
            room.feed(&GuardId("test".into()), Some(&empty_result()), &mut ctx);
        }
        assert_eq!(room.state_display(), "empty");
    }

    #[test]
    fn feed_single_person_transitions_to_person_present() {
        let mut room = RoomOccupancy::new(
            FsmId(0),
            10,
            "test",
            "sub",
            GuardPolicy::Periodic(std::time::Duration::from_millis(2000)),
        );
        let mut ctx = ctx_empty();
        ctx.set_person_count(1);

        let events = room.feed(&GuardId("test".into()), Some(&empty_result()), &mut ctx);
        assert_eq!(room.state_display(), "person_present");
        assert_eq!(events.len(), 1);
    }

    #[test]
    fn feed_multiple_persons_transitions_to_multiple() {
        let mut room = RoomOccupancy::new(
            FsmId(0),
            10,
            "test",
            "sub",
            GuardPolicy::Periodic(std::time::Duration::from_millis(2000)),
        );
        let mut ctx = ctx_empty();
        ctx.set_person_count(3);

        let events = room.feed(&GuardId("test".into()), Some(&empty_result()), &mut ctx);
        assert_eq!(room.state_display(), "multiple");
        assert_eq!(events.len(), 1);
    }

    /// Hot-reload: verify `RoomOccupancy` accepts different `GuardPolicy`
    /// variants without changing the FSM logic.  This is the mechanism
    /// the service layer uses to hot-reload the guard policy at runtime
    /// (rebuild tree with new policy, feed continues as normal).
    #[test]
    fn guard_policy_hot_reload_all_accepted() {
        for policy in &[
            GuardPolicy::OnResult,
            GuardPolicy::Periodic(std::time::Duration::from_millis(500)),
            GuardPolicy::Periodic(std::time::Duration::from_millis(2000)),
            GuardPolicy::Cron(std::time::Duration::from_millis(1000)),
            GuardPolicy::Once,
        ] {
            let mut room = RoomOccupancy::new(FsmId(0), 10, "test", "sub", policy.clone());
            let mut ctx = ctx_empty();
            ctx.set_person_count(1);
            let events = room.feed(&GuardId("test".into()), Some(&empty_result()), &mut ctx);
            assert_eq!(
                room.state_display(),
                "person_present",
                "policy {policy:?} should not affect state transitions"
            );
            assert!(
                !events.is_empty(),
                "policy {policy:?} should emit state change event"
            );
        }
    }
}
