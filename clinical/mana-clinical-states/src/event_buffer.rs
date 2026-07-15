//! EventBuffer — collects FSM transition events for batch publishing.
//! Extracted from [`super::SceneContext`] to reduce its field count.

use super::SceneEvent;

/// Accumulates [`SceneEvent`]s during the superloop cycle and drains them
/// atomically at the PUBLISH phase.
pub(crate) struct EventBuffer {
    events: Vec<SceneEvent>,
}

impl EventBuffer {
    pub(crate) fn new() -> Self {
        Self { events: vec![] }
    }

    pub(crate) fn emit(&mut self, events: Vec<SceneEvent>) {
        self.events.extend(events);
    }

    pub(crate) fn drain(&mut self) -> Vec<SceneEvent> {
        std::mem::take(&mut self.events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drain_clears_buffer() {
        let mut eb = EventBuffer::new();
        eb.emit(vec![SceneEvent::SystemStatus {
            mode: mana_fsm::system::SystemMode::Standby.to_string(),
            health_summary: Some("test".into()),
        }]);
        let drained = eb.drain();
        assert_eq!(drained.len(), 1);
        assert!(eb.drain().is_empty());
    }
}
