use std::time::Duration;

use mana_brain_engine::SceneEngine;

use crate::bridge::Bridge;

/// Glue that runs the superloop: freeze → evaluate → publish DAG → sample → feed → publish events.
///
/// Implements the brain side of the two-loop architecture.
/// The engine produces the pure computation `{Det,Evt,Cmd},St → Evt' + DAG + St'`.
pub struct SceneApp {
    engine: SceneEngine,
}

impl SceneApp {
    pub fn new(engine: SceneEngine) -> Self {
        Self { engine }
    }

    #[allow(dead_code)]
    pub fn engine(&self) -> &SceneEngine {
        &self.engine
    }

    /// Run one PLC scan cycle.
    ///
    /// ```text
    /// 1. drain commands + external events      (freeze)
    /// 2. evaluate → (eligible guard, DAG)      (engine phase A)
    /// 3. publish DAG                           (output)
    /// 4. read detection for eligible guard key (sample)
    /// 5. feed engine → produce events           (engine phase B)
    /// 6. publish events                        (output)
    /// ```
    pub fn tick(&mut self, bridge: &mut impl Bridge, now: Duration) {
        // 1. Freeze inputs
        let commands = bridge.drain_commands();
        let external_events = bridge.drain_external_events();

        // 2. Evaluate: apply commands + events, mark tick, build DAG
        self.engine.state_mut().emit_events(external_events);
        let (eligible, dag) = self.engine.evaluate(&commands, now);

        // 3. Publish DAG immediately — factory can start reconciling
        bridge.publish_dag(&dag);

        // 4. Sample: read detection matching the eligible guard
        let detection = eligible.as_ref().and_then(|entry| {
            bridge
                .read_detection(&entry.request.key)
                .map(|det| (entry.request.key.clone(), det))
        });

        // 5. Feed: only when a matching detection was found
        if let (Some(entry), Some((ref key, ref det))) = (eligible, detection) {
            let events = self.engine.feed(entry.fsm_id, &entry.guard_id, det, key);

            // 6. Publish events produced by FSM transitions
            if !events.is_empty() {
                bridge.publish_events(&events);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_bridge::FakeBridge;
    use mana_brain_eldercare::RoomOccupancy;
    use mana_brain_engine::{FsmTree, SceneState};
    use mana_fsm::context::FsmContext;
    use mana_fsm::events::SceneEvent;
    use mana_fsm::fsm::FsmId;
    use mana_fsm::perception::PerceptionResult;
    use mana_fsm::system::SystemMode;
    use mana_fsm::types::BBox;

    fn person_bbox() -> BBox {
        BBox {
            x: 100,
            y: 100,
            w: 50,
            h: 100,
            conf: 0.9,
        }
    }

    fn perception_with_person() -> PerceptionResult {
        let mut det = PerceptionResult::default();
        det.bboxes = vec![person_bbox()];
        det
    }

    fn state_changes(events: &[SceneEvent]) -> Vec<&SceneEvent> {
        events
            .iter()
            .filter(|e| matches!(e, SceneEvent::StateChange { .. }))
            .collect()
    }

    fn setup_room_app() -> (SceneApp, FakeBridge) {
        let mut tree = FsmTree::<SceneState>::new();
        let room = RoomOccupancy::new(
            FsmId(0),
            100,
            "person_model",
            "camera_1",
            Duration::from_millis(600),
            Duration::from_millis(400),
            None,
        );
        tree.set_root(Box::new(room));
        let bridge =
            FakeBridge::new().with_detection("camera_1", "person_model", perception_with_person());
        (SceneApp::new(SceneEngine::new(tree)), bridge)
    }

    #[test]
    fn runs_cycle_empty() {
        let tree = FsmTree::<SceneState>::new();
        let engine = SceneEngine::new(tree);
        let mut app = SceneApp::new(engine);
        let mut bridge = FakeBridge::new();

        app.tick(&mut bridge, Duration::from_millis(100));

        assert!(bridge.drained_events().is_empty());
        let dags = bridge.published_dags();
        assert_eq!(dags.len(), 1);
        assert!(dags[0].is_empty());
    }

    #[test]
    fn ingests_commands() {
        let tree = FsmTree::<SceneState>::new();
        let engine = SceneEngine::new(tree);
        let mut app = SceneApp::new(engine);
        let mut bridge = FakeBridge::new();
        bridge.inject_command(mana_brain_engine::Command::SetMode(SystemMode::Monitoring));

        app.tick(&mut bridge, Duration::from_millis(100));

        assert_eq!(app.engine().state().mode(), SystemMode::Monitoring);
    }

    #[test]
    fn person_detected_publishes_state_change() {
        let (mut app, mut bridge) = setup_room_app();

        app.tick(&mut bridge, Duration::from_millis(200));

        let events = bridge.drained_events();
        let changes = state_changes(&events);
        assert_eq!(changes.len(), 1);
        match changes[0] {
            SceneEvent::StateChange { fsm, from, to } => {
                assert_eq!(fsm, "room_occupancy");
                assert_eq!(from, "Empty");
                assert_eq!(to, "Occupied");
            }
            _ => unreachable!(),
        }
    }

    #[test]
    fn dag_published_on_first_tick() {
        let (mut app, mut bridge) = setup_room_app();

        app.tick(&mut bridge, Duration::from_millis(200));

        let dags = bridge.published_dags();
        assert_eq!(dags.len(), 1);
        assert!(!dags[0].is_empty(), "DAG has guard before feed");
        assert_eq!(dags[0][0].guard_id.0, "person_detect");
    }

    #[test]
    fn dag_empty_while_cooldown_active() {
        let (mut app, mut bridge) = setup_room_app();

        app.tick(&mut bridge, Duration::from_millis(200));
        app.tick(&mut bridge, Duration::from_millis(250));

        let dags = bridge.published_dags();
        assert!(!dags[0].is_empty(), "first tick DAG non-empty");
        assert!(dags[1].is_empty(), "second tick DAG empty (cooldown)");
    }

    #[test]
    fn full_occupancy_cycle() {
        let mut tree = FsmTree::<SceneState>::new();
        let room = RoomOccupancy::new(
            FsmId(0),
            100,
            "person_model",
            "camera_1",
            Duration::from_millis(600),
            Duration::from_millis(400),
            None,
        );
        tree.set_root(Box::new(room));
        let mut app = SceneApp::new(SceneEngine::new(tree));
        let mut bridge = FakeBridge::new();
        let mut time = Duration::from_millis(0);

        time += Duration::from_millis(200);
        bridge.inject_detection("camera_1", "person_model", perception_with_person());
        app.tick(&mut bridge, time);
        let events = bridge.drained_events();
        let changes = state_changes(&events);
        assert_eq!(changes.len(), 1);
        assert_eq!(last_to(&changes), "Occupied");

        for _ in 0..2 {
            time += Duration::from_millis(200);
            bridge.inject_detection("camera_1", "person_model", perception_with_person());
            app.tick(&mut bridge, time);
            let events = bridge.drained_events();
            assert!(state_changes(&events).is_empty());
        }

        for tick_n in 0..3 {
            time += Duration::from_millis(200);
            bridge.inject_detection("camera_1", "person_model", PerceptionResult::default());
            app.tick(&mut bridge, time);
            if tick_n == 2 {
                let events = bridge.drained_events();
                let changes = state_changes(&events);
                assert_eq!(changes.len(), 1);
                assert_eq!(last_to(&changes), "Empty");
            }
        }
    }

    fn last_to(changes: &[&SceneEvent]) -> String {
        match changes.last().unwrap() {
            SceneEvent::StateChange { to, .. } => to.to_string(),
            _ => unreachable!(),
        }
    }
}
