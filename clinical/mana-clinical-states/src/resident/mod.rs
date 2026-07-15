//! ResidentActivity FSM.
//!
//! Tracks the posture and location of a single tracked resident.
//! Active only when RoomOccupancy cardinality == 1.
//!
//! # States
//!
//! ```text
//! OUT_OF_VIEW → STANDING
//!             → SITTING       ──(overlap bed_roi)──► SITTING_ON_BED
//!                             └─(no overlap)────────► SITTING_ON_CHAIR
//!             → LYING         ──(overlap bed_roi)──► LYING_IN_BED
//!                             └─(no overlap)────────► ON_FLOOR
//!             → CROUCHING
//! ```
//!
//! # Posture heuristic
//!
//! See [`posture::classify_posture`] for the classification logic
//! (COCO keypoints → geometry, or bbox aspect ratio fallback).
//!
//! # Fall detection
//!
//! See [`fall`] for two-phase detection: FALL_SUSPECTED (abrupt transition)
//! and FALL_DETECTED (confirmed after N consecutive OnFloor ticks).

mod fall;
mod location;
mod posture;

use mana_fsm::context::FsmContext;

use crate::roi::RoiDef;
use crate::sustained_alert::SustainedAlert;
use crate::PerceptionResult;
use crate::{
    ChannelKind, DynFsm, FsmId, Guard, GuardId, GuardPolicy, Location, PerceptionKey,
    PerceptionRequest, Posture, SceneContext, SceneEvent, StateMachine,
};

pub(crate) use fall::{activity_state_from_posture_location, emit_fall_events};
pub use location::spatial_location;
pub use posture::{classify_posture, classify_posture_with, PostureThresholds};

// ── ActivityState ──────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActivityState {
    OutOfView,
    Standing,
    Sitting,
    SittingOnBed,
    Lying,
    LyingInBed,
    Crouching,
    OnFloor,
}

impl ActivityState {
    fn posture(&self) -> Posture {
        match self {
            ActivityState::OutOfView => Posture::OutOfView,
            ActivityState::Standing => Posture::Standing,
            ActivityState::Sitting | ActivityState::SittingOnBed => Posture::Sitting,
            ActivityState::Lying | ActivityState::LyingInBed | ActivityState::OnFloor => {
                Posture::Lying
            }
            ActivityState::Crouching => Posture::Crouching,
        }
    }

    fn location(&self) -> Location {
        match self {
            ActivityState::SittingOnBed => Location::SittingOnBed,
            ActivityState::LyingInBed => Location::InBed,
            ActivityState::OnFloor => Location::OnFloor,
            _ => Location::Unknown,
        }
    }

    fn display(self) -> &'static str {
        match self {
            Self::OutOfView => "out_of_view",
            Self::Standing => "standing",
            Self::Sitting => "sitting",
            Self::SittingOnBed => "sitting_on_bed",
            Self::Lying => "lying",
            Self::LyingInBed => "lying_in_bed",
            Self::Crouching => "crouching",
            Self::OnFloor => "on_floor",
        }
    }
}

// ── ResidentActivity ───────────────────────────────────────────

#[derive(Debug)]
pub struct ResidentActivity {
    id: FsmId,
    state: ActivityState,
    active: bool,
    bed_roi: Option<RoiDef>,
    fall_alert: SustainedAlert,
    fall_confirm_ticks: u32,
    stream_id: String,
    children: Vec<Box<DynFsm>>,
    guard_cache: Option<Guard>,
}

impl ResidentActivity {
    #[must_use]
    pub fn new(
        id: FsmId,
        bed_roi: Option<RoiDef>,
        fall_confirm_ticks: u32,
        model_id: &str,
        stream_id: &str,
    ) -> Self {
        let guard_cache = Some(Guard {
            id: GuardId("pose".into()),
            policy: GuardPolicy::OnResult,
            request: PerceptionRequest {
                key: PerceptionKey {
                    model_id: model_id.into(),
                    roi_id: String::new(),
                    stream_id: stream_id.into(),
                },
                channel_kind: ChannelKind::Person,
                roi: None,
                target_size: (640, 640),
                priority: 1,
            },
        });
        Self {
            id,
            state: ActivityState::OutOfView,
            active: false,
            bed_roi,
            fall_alert: SustainedAlert::new(fall_confirm_ticks),
            fall_confirm_ticks,
            stream_id: stream_id.into(),
            children: vec![],
            guard_cache,
        }
    }

    pub fn add_child(&mut self, child: Box<DynFsm>) {
        self.children.push(child);
    }

    #[must_use]
    pub fn posture(&self) -> Posture {
        self.state.posture()
    }

    #[must_use]
    pub fn location(&self) -> Location {
        self.state.location()
    }
}

impl StateMachine<SceneContext> for ResidentActivity {
    fn id(&self) -> FsmId {
        self.id
    }

    fn name(&self) -> &'static str {
        "resident_activity"
    }

    fn active(&self) -> bool {
        self.active
    }

    fn set_active(&mut self, active: bool) {
        self.active = active;
        if !active {
            self.state = ActivityState::OutOfView;
        }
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
        let changed = self.fall_confirm_ticks != fsm.fall_confirm_ticks;
        self.fall_confirm_ticks = fsm.fall_confirm_ticks;
        self.fall_alert = SustainedAlert::new(fsm.fall_confirm_ticks);
        changed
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
        result: Option<&PerceptionResult>,
        ctx: &mut SceneContext,
    ) -> Vec<SceneEvent> {
        let prev = self.state;
        let bbox = result.and_then(|r| r.bboxes.first());

        let posture = classify_posture(bbox, result.map_or(&[][..], |r| &r.keypoints[..]));
        let location = if let (Some(b), Some(roi)) = (bbox, &self.bed_roi) {
            spatial_location(b, posture, roi)
        } else {
            Location::Unknown
        };

        let new_state = activity_state_from_posture_location(posture, location);

        let is_on_floor = new_state == ActivityState::OnFloor;
        let fall_fired = self.fall_alert.tick(is_on_floor);

        self.state = new_state;

        ctx.set_resident_state(posture, location);

        let mut events = Vec::new();

        if self.state != prev {
            events.push(SceneEvent::StateChange {
                fsm: self.name().into(),
                from: prev.display().into(),
                to: self.state.display().into(),
            });
        }

        events.extend(emit_fall_events(prev, new_state, fall_fired));

        events
    }
}

// ── Tests ──────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_out_of_view() {
        let r = ResidentActivity::new(FsmId(0), None, 3, "test", "main");
        assert_eq!(r.state_display(), "out_of_view");
        assert_eq!(r.posture(), Posture::OutOfView);
    }

    #[test]
    fn inactive_by_default() {
        let r = ResidentActivity::new(FsmId(0), None, 3, "test", "main");
        assert!(!r.active());
    }

    #[test]
    fn no_guards_when_inactive() {
        let r = ResidentActivity::new(FsmId(0), None, 3, "test", "main");
        let ctx = SceneContext::new(Default::default());
        assert!(r.guards(&ctx).is_empty());
    }

    #[test]
    fn guards_with_main_stream() {
        let caps = crate::capabilities_types::Capabilities::default();
        let ctx = SceneContext::new(caps);
        let mut r = ResidentActivity::new(FsmId(0), None, 3, "test", "main");
        r.set_active(true);
        assert_eq!(r.guards(&ctx).len(), 1);
        assert_eq!(r.guards(&ctx)[0].id.0, "pose");
    }
}
