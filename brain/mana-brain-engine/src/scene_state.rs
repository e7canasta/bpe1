use alloc::collections::BTreeMap;
use alloc::collections::BTreeSet;
use alloc::vec::Vec;
use core::time::Duration;

use mana_fsm::context::{FsmContext, FsmContextMut};
use mana_fsm::events::SceneEvent;
use mana_fsm::guard::{GuardId, PerceptionKey};
use mana_fsm::perception::{Object, ObjectPerception, Person, PersonPerception};
use mana_fsm::system::SystemMode;

/// Concrete blackboard for a single-scene digital twin.
///
/// Implements the kernel `FsmContext`/`FsmContextMut` contracts directly.
/// Timers (`Ton`, `Tof`, `Debounce`) live on the FSM structs — not on the
/// blackboard. The FSM evaluates them in `feed()` using wall-clock elapsed
/// time computed via [`tick_elapsed`](Self::tick_elapsed) or by tracking its
/// own `last_feed_time`.
///
/// ## Semantically typed perception storage
///
/// Person and object detections are stored in their own slots, with
/// `person_count` / `person_bboxes` derived automatically on ingest.
/// FSMs read the derived views; new FSMs can access rich data
/// (`keypoints`, `mask`) via [`person_detections`](Self::person_detections).
#[derive(Debug)]
pub struct SceneState {
    mode: SystemMode,
    person_bboxes: Vec<mana_fsm::types::BBox>,
    person_detections: Vec<Person>,
    object_detections: Vec<Object>,
    last_execution: BTreeMap<PerceptionKey, Duration>,
    events: Vec<SceneEvent>,
    disabled_guards: BTreeSet<GuardId>,
    tick_start: Duration,
    prev_tick_start: Duration,
}

impl Default for SceneState {
    fn default() -> Self {
        Self::new()
    }
}

impl SceneState {
    #[must_use]
    pub fn new() -> Self {
        Self {
            mode: SystemMode::Standby,
            person_bboxes: Vec::new(),
            person_detections: Vec::new(),
            object_detections: Vec::new(),
            last_execution: BTreeMap::new(),
            events: Vec::new(),
            disabled_guards: BTreeSet::new(),
            tick_start: Duration::ZERO,
            prev_tick_start: Duration::ZERO,
        }
    }

    /// Number of persons currently detected.
    #[must_use]
    pub fn person_count(&self) -> u32 {
        self.person_bboxes.len() as u32
    }

    /// Bounding boxes of currently detected persons (conf ≥ 0.5).
    #[must_use]
    pub fn person_bboxes(&self) -> &[mana_fsm::types::BBox] {
        &self.person_bboxes
    }

    /// Rich person detections: bbox + keypoints + mask.
    #[must_use]
    pub fn person_detections(&self) -> &[Person] {
        &self.person_detections
    }

    /// Object detections: bbox + class + keypoints + mask.
    #[must_use]
    pub fn object_detections(&self) -> &[Object] {
        &self.object_detections
    }

    /// Ingest a person perception batch, updating all derived views.
    pub fn ingest_person_perception(&mut self, pp: &PersonPerception) {
        self.person_detections = pp
            .persons
            .iter()
            .filter(|p| p.confidence >= 0.5)
            .cloned()
            .collect();
        self.person_bboxes = self.person_detections.iter().map(|p| p.bbox).collect();
    }

    /// Ingest an object perception batch into `object_detections`.
    pub fn ingest_object_perception(&mut self, op: &ObjectPerception) {
        self.object_detections = op
            .objects
            .iter()
            .filter(|o| o.confidence >= 0.5)
            .cloned()
            .collect();
    }

    /// Legacy ingest — derive person detections from generic `PerceptionResult`.
    /// Used by `mana-brain-core` during migration.
    pub fn ingest_perception(&mut self, result: &mana_fsm::perception::PerceptionResult) {
        self.person_bboxes = result
            .bboxes
            .iter()
            .filter(|b| b.conf >= 0.5)
            .copied()
            .collect();
    }

    pub fn emit_event(&mut self, event: SceneEvent) {
        self.events.push(event);
    }

    pub fn emit_events(&mut self, events: Vec<SceneEvent>) {
        self.events.extend(events);
    }

    pub fn drain_events(&mut self) -> Vec<SceneEvent> {
        core::mem::take(&mut self.events)
    }

    /// Record the start of a scan cycle and advance the previous-tick
    /// pointer so [`tick_elapsed`](Self::tick_elapsed) returns the
    /// delta.
    pub fn mark_tick(&mut self, now: Duration) {
        self.prev_tick_start = self.tick_start;
        self.tick_start = now;
    }

    #[must_use]
    pub fn tick_start(&self) -> Duration {
        self.tick_start
    }

    /// Wall clock elapsed since the previous scan cycle boundary.
    #[must_use]
    pub fn tick_elapsed(&self) -> Duration {
        self.tick_start.saturating_sub(self.prev_tick_start)
    }

    fn elapsed_since(&self, key: &PerceptionKey) -> Option<Duration> {
        let last = self.last_execution.get(key)?;
        self.tick_start.checked_sub(*last)
    }
}

impl FsmContext for SceneState {
    fn mode(&self) -> SystemMode {
        self.mode
    }

    fn guard_disabled(&self, id: &GuardId) -> bool {
        self.disabled_guards.contains(id)
    }

    fn is_result_fresh(&self, _stream_id: &str) -> bool {
        true
    }

    fn has_stream(&self, _stream_id: &str) -> bool {
        true
    }

    fn cooldown_elapsed(&self, key: &PerceptionKey) -> Option<Duration> {
        self.elapsed_since(key)
    }
}

impl FsmContextMut for SceneState {
    fn set_mode(&mut self, mode: SystemMode) {
        self.mode = mode;
    }

    fn record_execution(&mut self, key: &PerceptionKey) {
        self.last_execution.insert(key.clone(), self.tick_start);
    }

    fn disable_guard(&mut self, id: &GuardId) {
        self.disabled_guards.insert(id.clone());
    }

    fn enable_guard(&mut self, id: &GuardId) {
        self.disabled_guards.remove(id);
    }

    fn clear_disabled_guards(&mut self) {
        self.disabled_guards.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn new_scene_is_standby() {
        let ctx = SceneState::new();
        assert_eq!(ctx.mode(), SystemMode::Standby);
    }

    #[test]
    fn person_count_defaults_to_zero() {
        let ctx = SceneState::new();
        assert_eq!(ctx.person_count(), 0);
    }

    #[test]
    fn ingest_perception_sets_person_count() {
        let mut ctx = SceneState::new();
        let mut result = mana_fsm::perception::PerceptionResult::default();
        result.bboxes = vec![
            mana_fsm::types::BBox {
                x: 10,
                y: 20,
                w: 30,
                h: 40,
                conf: 0.9,
            },
            mana_fsm::types::BBox {
                x: 5,
                y: 5,
                w: 10,
                h: 10,
                conf: 0.3,
            },
        ];
        ctx.ingest_perception(&result);
        assert_eq!(ctx.person_count(), 1);
        assert_eq!(ctx.person_bboxes().len(), 1);
        assert!((ctx.person_bboxes()[0].conf - 0.9).abs() < f32::EPSILON);
    }

    #[test]
    fn events_accumulate_and_drain() {
        let mut ctx = SceneState::new();
        ctx.emit_event(SceneEvent::StateChange {
            fsm: "test".into(),
            from: "a".into(),
            to: "b".into(),
        });
        let events = ctx.drain_events();
        assert_eq!(events.len(), 1);
        assert!(ctx.drain_events().is_empty());
    }

    #[test]
    fn emit_events_batch() {
        let mut ctx = SceneState::new();
        ctx.emit_events(vec![
            SceneEvent::StateChange {
                fsm: "a".into(),
                from: "x".into(),
                to: "y".into(),
            },
            SceneEvent::StateChange {
                fsm: "b".into(),
                from: "y".into(),
                to: "z".into(),
            },
        ]);
        assert_eq!(ctx.drain_events().len(), 2);
    }

    #[test]
    fn guard_disable_and_cooldown() {
        let mut ctx = SceneState::new();
        let key = PerceptionKey {
            model_id: "m".into(),
            roi_id: "r".into(),
            stream_id: "s".into(),
        };
        ctx.mark_tick(Duration::from_secs(0));
        ctx.record_execution(&key);
        ctx.mark_tick(Duration::from_secs(5));
        let elapsed = ctx.cooldown_elapsed(&key);
        assert!(elapsed.is_some_and(|e| e >= Duration::from_secs(5)));

        let gid = GuardId("test".into());
        assert!(!ctx.guard_disabled(&gid));
        ctx.disable_guard(&gid);
        assert!(ctx.guard_disabled(&gid));
        ctx.enable_guard(&gid);
        assert!(!ctx.guard_disabled(&gid));
    }

    #[test]
    fn tick_start_tracks_time() {
        let mut ctx = SceneState::new();
        ctx.mark_tick(Duration::from_millis(420));
        assert_eq!(ctx.tick_start(), Duration::from_millis(420));
    }

    #[test]
    fn tick_elapsed() {
        let mut ctx = SceneState::new();
        ctx.mark_tick(Duration::from_millis(0));
        ctx.mark_tick(Duration::from_millis(500));
        assert_eq!(ctx.tick_elapsed(), Duration::from_millis(500));
    }
}
