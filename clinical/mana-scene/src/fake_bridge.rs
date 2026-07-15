use std::collections::HashMap;

use mana_brain_engine::{Command, DagEntry};
use mana_fsm::events::SceneEvent;
use mana_fsm::guard::PerceptionKey;
use mana_fsm::perception::PerceptionResult;

use crate::bridge::{
    Bridge, CommandSource, DagPublisher, DetectionSource, EventPublisher, EventSource,
};

/// A bridge that reads from pre-loaded buffers (for testing and demo).
///
/// Detection lookups are keyed by `{stream_id}/{model_id}`.
/// Publishes events and DAGs to internal buffers for test assertions.
pub struct FakeBridge {
    commands: Vec<Command>,
    external_events: Vec<SceneEvent>,
    detections: HashMap<String, PerceptionResult>,
    events_published: Vec<SceneEvent>,
    dags_published: Vec<Vec<DagEntry>>,
}

impl FakeBridge {
    pub fn new() -> Self {
        Self {
            commands: Vec::new(),
            external_events: Vec::new(),
            detections: HashMap::new(),
            events_published: Vec::new(),
            dags_published: Vec::new(),
        }
    }

    #[allow(dead_code)]
    pub fn with_commands(mut self, commands: Vec<Command>) -> Self {
        self.commands = commands;
        self
    }

    #[allow(dead_code)]
    pub fn with_detection(
        mut self,
        stream_id: &str,
        model_id: &str,
        det: PerceptionResult,
    ) -> Self {
        self.detections
            .insert(Self::slot_key(stream_id, model_id), det);
        self
    }

    #[allow(dead_code)]
    pub fn inject_command(&mut self, cmd: Command) {
        self.commands.push(cmd);
    }

    #[allow(dead_code)]
    pub fn inject_external_event(&mut self, event: SceneEvent) {
        self.external_events.push(event);
    }

    pub fn inject_detection(&mut self, stream_id: &str, model_id: &str, det: PerceptionResult) {
        self.detections
            .insert(Self::slot_key(stream_id, model_id), det);
    }

    // ── Test assertions ────────────────────────────────────────

    pub fn drained_events(&mut self) -> Vec<SceneEvent> {
        std::mem::take(&mut self.events_published)
    }

    pub fn published_dags(&mut self) -> Vec<Vec<DagEntry>> {
        std::mem::take(&mut self.dags_published)
    }

    fn slot_key(stream_id: &str, model_id: &str) -> String {
        let mut s = String::with_capacity(stream_id.len() + 1 + model_id.len());
        s.push_str(stream_id);
        s.push('/');
        s.push_str(model_id);
        s
    }
}

impl Default for FakeBridge {
    fn default() -> Self {
        Self::new()
    }
}

// ── Bridge trait implementations ───────────────────────────────

impl CommandSource for FakeBridge {
    fn drain_commands(&mut self) -> Vec<Command> {
        std::mem::take(&mut self.commands)
    }
}

impl EventSource for FakeBridge {
    fn drain_external_events(&mut self) -> Vec<SceneEvent> {
        std::mem::take(&mut self.external_events)
    }
}

impl DetectionSource for FakeBridge {
    fn read_detection(&self, key: &PerceptionKey) -> Option<PerceptionResult> {
        self.detections
            .get(&Self::slot_key(&key.stream_id, &key.model_id))
            .cloned()
    }
}

impl EventPublisher for FakeBridge {
    fn publish_events(&mut self, events: &[SceneEvent]) {
        self.events_published.extend(events.iter().cloned());
    }
}

impl DagPublisher for FakeBridge {
    fn publish_dag(&mut self, dag: &[DagEntry]) {
        self.dags_published.push(dag.to_vec());
    }
}

impl Bridge for FakeBridge {}

#[cfg(test)]
mod tests {
    use super::*;
    use mana_fsm::system::SystemMode;
    use mana_fsm::types::BBox;

    fn perception_with_person() -> PerceptionResult {
        let mut det = PerceptionResult::default();
        det.bboxes = vec![BBox {
            x: 100,
            y: 100,
            w: 50,
            h: 100,
            conf: 0.9,
        }];
        det
    }

    #[test]
    fn inject_and_drain_commands() {
        let mut bridge = FakeBridge::new();
        bridge.inject_command(Command::SetMode(SystemMode::Monitoring));
        let cmds = bridge.drain_commands();
        assert_eq!(cmds.len(), 1);
        assert!(bridge.drain_commands().is_empty());
    }

    #[test]
    fn inject_and_drain_external_events() {
        let mut bridge = FakeBridge::new();
        bridge.inject_external_event(SceneEvent::StateChange {
            fsm: "f".into(),
            from: "a".into(),
            to: "b".into(),
        });
        let evts = bridge.drain_external_events();
        assert_eq!(evts.len(), 1);
        assert!(bridge.drain_external_events().is_empty());
    }

    #[test]
    fn read_detection_by_key() {
        let key = PerceptionKey {
            stream_id: "cam_1".into(),
            model_id: "person_model".into(),
            roi_id: String::new(),
        };
        let bridge =
            FakeBridge::new().with_detection("cam_1", "person_model", perception_with_person());
        assert!(bridge.read_detection(&key).is_some());
    }

    #[test]
    fn read_detection_unknown_returns_none() {
        let key = PerceptionKey {
            stream_id: "x".into(),
            model_id: "y".into(),
            roi_id: String::new(),
        };
        assert!(FakeBridge::new().read_detection(&key).is_none());
    }

    #[test]
    fn publish_and_drain_events() {
        let mut bridge = FakeBridge::new();
        bridge.publish_events(&[SceneEvent::StateChange {
            fsm: "f".into(),
            from: "a".into(),
            to: "b".into(),
        }]);
        assert_eq!(bridge.drained_events().len(), 1);
        assert!(bridge.drained_events().is_empty());
    }

    #[test]
    fn publish_and_drain_dags() {
        let mut bridge = FakeBridge::new();
        bridge.publish_dag(&[]);
        assert_eq!(bridge.published_dags().len(), 1);
        assert!(bridge.published_dags().is_empty());
    }

    #[test]
    fn implements_bridge_trait() {
        fn _accepts(_: &mut impl Bridge) {}
        let mut bridge = FakeBridge::new();
        _accepts(&mut bridge);
    }
}
