//! # MockFsmContext — test-only double of the FSM blackboard.
//!
//! Implements both [`FsmContext`] and [`FsmContextMut`] without any
//! dependency on [`SceneContext`] or Zenoh.  This enables
//! **characterisation tests** where a domain pack FSM is driven by
//! synthetic inputs and its outputs are compared against a golden
//! recording (see [`crate::replay`]).
//!
//! # Design principle
//!
//! The trait is a **compile-time contract**, not a runtime abstraction.
//! In production, `StateMachine::feed()` receives the concrete
//! `SceneContext` — monomorphised (no vtable on the context itself).
//! In tests, the same FSM
//! receives a `MockFsmContext` — same trait, different implementor,
//! monomorphised separately by the compiler.
//!
//! # Usage
//!
//! ```rust,ignore
//! let mut ctx = MockFsmContext::with_capabilities(Capabilities::default());
//! ctx.set_person_count(1);
//! let events = room.feed(test_guard(), Some(&result), &mut ctx);
//! assert!(room.state_display() == "person_present");
//! ```

#![cfg(test)]

use crate::capabilities_types::Capabilities;
use crate::context::{TemporalContext, Zone, ZoneRegistry};
use crate::timers::TimerRegistry;
use crate::{BBox, GuardId, PerceptionKey, SceneEvent};
use crate::{DomainContext, DomainContextMut};
use mana_fsm::system::SystemMode;

/// In-memory test double implementing the full FsmContextMut contract.
///
/// Stores every field as owned data.  No I/O, no Zenoh, no bus.
pub(crate) struct MockFsmContext {
    capabilities: Capabilities,
    mode: SystemMode,
    person_count: u32,
    temporal: TemporalContext,
    zones: ZoneRegistry,
    timer_registry: TimerRegistry,
    events: Vec<SceneEvent>,
    disabled_guards: std::collections::HashSet<GuardId>,
}

impl MockFsmContext {
    pub fn with_capabilities(caps: Capabilities) -> Self {
        Self {
            capabilities: caps,
            mode: SystemMode::Monitoring,
            person_count: 0,
            temporal: TemporalContext::default(),
            zones: ZoneRegistry::new(),
            timer_registry: TimerRegistry::new(),
            events: Vec::new(),
            disabled_guards: std::collections::HashSet::new(),
        }
    }
}

impl DomainContext for MockFsmContext {
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }
    fn mode(&self) -> SystemMode {
        self.mode
    }
    fn person_count(&self) -> u32 {
        self.person_count
    }
    fn temporal(&self) -> &TemporalContext {
        &self.temporal
    }
    fn zones(&self) -> &ZoneRegistry {
        &self.zones
    }
    fn zone(&self, id: &str) -> Option<&Zone> {
        self.zones.get(id)
    }
    fn timer_registry(&self) -> &TimerRegistry {
        &self.timer_registry
    }
    fn guard_disabled(&self, id: &GuardId) -> bool {
        self.disabled_guards.contains(id)
    }
    fn is_result_fresh(&self, _stream_id: &str) -> bool {
        false
    }
    fn cooldown_elapsed(&self, _key: &PerceptionKey) -> Option<std::time::Duration> {
        None
    }
}

impl DomainContextMut for MockFsmContext {
    fn set_mode(&mut self, mode: SystemMode) {
        self.mode = mode;
    }
    fn set_person_count(&mut self, count: u32) {
        self.person_count = count;
    }
    fn timer_registry_mut(&mut self) -> &mut TimerRegistry {
        &mut self.timer_registry
    }
    fn mark_result_fresh(&mut self, _stream: &str) {}
    fn update_detections(&mut self, bboxes: &[BBox]) {
        self.person_count = bboxes.len() as u32;
    }
    fn emit(&mut self, events: Vec<SceneEvent>) {
        self.events.extend(events);
    }
    fn drain_events(&mut self) -> Vec<SceneEvent> {
        std::mem::take(&mut self.events)
    }
    fn record_execution(&mut self, _key: &PerceptionKey) {}
    fn clear_stale_results(&mut self) {}
    fn evaluate_timers(&mut self) {}
    fn add_zone(&mut self, zone: Zone) {
        self.zones.add(zone);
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

// ── Kernel trait impl ─────────────────────────────────────────────

impl mana_fsm::context::FsmContext for MockFsmContext {
    fn mode(&self) -> mana_fsm::system::SystemMode {
        self.mode
    }
    fn guard_disabled(&self, id: &GuardId) -> bool {
        self.disabled_guards.contains(id)
    }
    fn is_result_fresh(&self, _stream_id: &str) -> bool {
        false
    }
    fn has_stream(&self, _stream_id: &str) -> bool {
        true
    }
    fn cooldown_elapsed(&self, _key: &PerceptionKey) -> Option<std::time::Duration> {
        None
    }
}

impl mana_fsm::context::FsmContextMut for MockFsmContext {
    fn set_mode(&mut self, mode: mana_fsm::system::SystemMode) {
        self.mode = mode;
    }
    fn record_execution(&mut self, _key: &PerceptionKey) {}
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

// ── Characterisation test ─────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// Verify that MockFsmContext implements the FsmContextMut contract
    /// correctly: set operations produce the same values as read operations.
    #[test]
    fn mock_context_set_get_roundtrip() {
        let caps = Capabilities::default();
        let mut ctx = MockFsmContext::with_capabilities(caps);

        ctx.set_person_count(2);
        assert_eq!(ctx.person_count(), 2);

        let events = vec![SceneEvent::StateChange {
            fsm: "test".into(),
            from: "a".into(),
            to: "b".into(),
        }];
        ctx.emit(events.clone());
        let drained = ctx.drain_events();
        assert_eq!(drained.len(), 1);
        assert_eq!(drained, events);
    }

    /// Verify the `update_detections` logic is correct — sets person_count.
    #[test]
    fn mock_context_update_detections() {
        let mut ctx = MockFsmContext::with_capabilities(Capabilities::default());
        assert_eq!(ctx.person_count(), 0);

        ctx.update_detections(&vec![BBox {
            x: 0,
            y: 0,
            w: 100,
            h: 200,
            conf: 0.9,
        }]);
        assert_eq!(ctx.person_count(), 1);

        ctx.update_detections(&vec![]);
        assert_eq!(ctx.person_count(), 0);
    }

    /// Verify mock context handles disabled guards correctly.
    #[test]
    fn mock_context_disabled_guards() {
        let mut ctx = MockFsmContext::with_capabilities(Capabilities::default());
        let id = GuardId("test_guard".into());

        assert!(!ctx.guard_disabled(&id));
        ctx.disable_guard(&id);
        assert!(ctx.guard_disabled(&id));
        ctx.enable_guard(&id);
        assert!(!ctx.guard_disabled(&id));
    }
}
