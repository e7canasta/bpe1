use alloc::vec::Vec;
use core::time::Duration;

use mana_fsm::context::FsmContextMut;
use mana_fsm::events::SceneEvent;
use mana_fsm::fsm::FsmId;
use mana_fsm::guard::{ChannelKind, GuardId, PerceptionKey};
use mana_fsm::perception::{ObjectPerception, PerceptionResult, PersonPerception};

use crate::command::Command;
use crate::DagEntry;
use crate::FsmTree;
use crate::SceneState;

/// Frozen snapshot of all inputs for one scan cycle.
///
/// | Field | Kind | Agency | Mechanism |
/// |-------|------|--------|-----------|
/// | `commands` | Estímulo | El emisor NOS ordena | Cola, drain |
/// | `external_events` | Estímulo | El emisor publica; nosotros suscritos | Cola, drain |
/// | `person_perception` | Portadora | Fábrica publica (canal Person) | Slot, último valor |
/// | `object_perception` | Portadora | Fábrica publica (canal Object) | Slot, último valor |
/// | `now` | Portadora temporal | — | Monotonic duration since brain startup |
#[non_exhaustive]
pub struct TickInput {
    pub commands: Vec<Command>,
    pub external_events: Vec<SceneEvent>,
    pub person_perception: Option<(PerceptionKey, PersonPerception)>,
    pub object_perception: Option<(PerceptionKey, ObjectPerception)>,
    pub now: Duration,
}

impl TickInput {
    #[must_use]
    pub fn new(
        commands: Vec<Command>,
        external_events: Vec<SceneEvent>,
        person_perception: Option<(PerceptionKey, PersonPerception)>,
        object_perception: Option<(PerceptionKey, ObjectPerception)>,
        now: Duration,
    ) -> Self {
        Self {
            commands,
            external_events,
            person_perception,
            object_perception,
            now,
        }
    }

    #[must_use]
    pub fn builder(now: Duration) -> TickInputBuilder {
        TickInputBuilder {
            commands: Vec::new(),
            external_events: Vec::new(),
            person_perception: None,
            object_perception: None,
            now,
        }
    }
}

/// Builder for [`TickInput`] — optional channels, mandatory `now`.
///
/// ```ignore
/// let input = TickInput::builder(Duration::from_millis(200))
///     .with_person(key, person_perception)
///     .with_commands(cmds)
///     .build();
/// ```
pub struct TickInputBuilder {
    commands: Vec<Command>,
    external_events: Vec<SceneEvent>,
    person_perception: Option<(PerceptionKey, PersonPerception)>,
    object_perception: Option<(PerceptionKey, ObjectPerception)>,
    now: Duration,
}

impl TickInputBuilder {
    pub fn with_commands(mut self, cmds: Vec<Command>) -> Self {
        self.commands = cmds;
        self
    }

    pub fn with_external_events(mut self, evts: Vec<SceneEvent>) -> Self {
        self.external_events = evts;
        self
    }

    pub fn with_person(mut self, key: PerceptionKey, pp: PersonPerception) -> Self {
        self.person_perception = Some((key, pp));
        self
    }

    pub fn with_object(mut self, key: PerceptionKey, op: ObjectPerception) -> Self {
        self.object_perception = Some((key, op));
        self
    }

    #[must_use]
    pub fn build(self) -> TickInput {
        TickInput {
            commands: self.commands,
            external_events: self.external_events,
            person_perception: self.person_perception,
            object_perception: self.object_perception,
            now: self.now,
        }
    }
}

/// All outputs produced by one scan cycle.
///
/// The transport layer publishes `dag` to the factory and `events` to
/// the aggregator / Zenoh bus.
#[non_exhaustive]
pub struct ScanOutput {
    pub events: Vec<SceneEvent>,
    pub dag: Vec<DagEntry>,
}

/// Pure two-phase reducer for a single-scene digital twin.
///
/// The engine implements the brain side of the two-loop architecture:
///
/// ```text
/// ┌─ Loop B (brain) ──────────────────────────────────────────┐
/// │  1. apply commands + external events  → update state      │
/// │  2. mark_tick(now)   ← wall clock signal                  │
/// │  3. evaluate → (eligible guard, DAG)                      │
/// │  4. sample detection (matching eligible guard key)        │
/// │  5. feed → events                                         │
/// └───────────────────────────────────────────────────────────┘
/// ```
///
/// [`evaluate`](Self::evaluate) + [`feed`](Self::feed) are the two-phase
/// public API used by the transport layer.
/// [`scan`](Self::scan) bundles them for testing and batch replay.
pub struct SceneEngine {
    tree: FsmTree<SceneState>,
    state: SceneState,
    tick_count: u64,
}

impl SceneEngine {
    #[must_use]
    pub fn new(tree: FsmTree<SceneState>) -> Self {
        Self {
            tree,
            state: SceneState::new(),
            tick_count: 0,
        }
    }

    #[must_use]
    pub fn with_state(tree: FsmTree<SceneState>, state: SceneState) -> Self {
        Self {
            tree,
            state,
            tick_count: 0,
        }
    }

    #[must_use]
    pub fn state(&self) -> &SceneState {
        &self.state
    }

    #[must_use]
    pub fn state_mut(&mut self) -> &mut SceneState {
        &mut self.state
    }

    #[must_use]
    pub fn tick_count(&self) -> u64 {
        self.tick_count
    }

    /// Full scan cycle — the kernel-level entry point.
    ///
    /// Order matters — the formula is:
    ///
    /// ```text
    /// {Det[t], Evt[t], Cmd[t]}, St[t] → Evt'[t] + DAG[t] + St'[t]
    /// ```
    ///
    /// 1. Apply queued commands         → update mode, disable guards
    /// 2. Ingest external events        → accumulate in state buffer
    /// 3. Mark tick                     → advance wall clock, compute elapsed
    /// 4. Ingest perception from both channels ALWAYS (portadoras)
    /// 5. Build DAG                     → from the UPDATED scene state
    /// 6. Find eligible guard           → highest-priority ready guard
    /// 7. Feed FSM                      → route by ChannelKind, ingest right channel, feed
    /// 8. Collect events + DAG
    #[must_use]
    pub fn scan(&mut self, input: TickInput) -> ScanOutput {
        // 1. Apply commands (agency — someone ordered us)
        self.apply_commands(&input.commands);

        // 2. Ingest external events (stimuli our FSM is subscribed to)
        self.state.emit_events(input.external_events);

        // 3. Advance wall clock — the temporal portadora
        self.state.mark_tick(input.now);
        self.tick_count = self.tick_count.wrapping_add(1);

        // 4. Ingest portadoras SIEMPRE (before DAG, before feed)
        if let Some((_, ref pp)) = input.person_perception {
            self.state.ingest_person_perception(pp);
        }
        if let Some((_, ref op)) = input.object_perception {
            self.state.ingest_object_perception(op);
        }

        // 5. Build DAG from the already-updated scene state
        let dag = self.tree.build_perception_spec(&self.state);
        let eligible = self.tree.next_eligible_node(&self.state);

        // 6-7. Feed only when the guard is eligible and the matching channel has data
        let mut events = Vec::new();
        if let Some(entry) = eligible {
            let detection: Option<(&PerceptionKey, PerceptionResult)> =
                match entry.request.channel_kind {
                    ChannelKind::Person => input
                        .person_perception
                        .as_ref()
                        .filter(|(k, _)| &entry.request.key == k)
                        .map(|(k, pp)| (k, PerceptionResult::from(pp))),
                    ChannelKind::Object => input
                        .object_perception
                        .as_ref()
                        .filter(|(k, _)| &entry.request.key == k)
                        .map(|(k, op)| (k, PerceptionResult::from(op))),
                    _ => None,
                };
            if let Some((key, ref det)) = detection {
                events = self
                    .tree
                    .feed(entry.fsm_id, &entry.guard_id, Some(det), &mut self.state);
                self.state.record_execution(key);
            }
        }

        // Collect all events — external + FSM-produced
        events.extend(self.state.drain_events());

        ScanOutput { events, dag }
    }

    // ── Two-phase public API ─────────────────────────────────────
    //
    // The transport layer orchestrates:
    //   1. evaluate(cmd, now) → (eligible, dag)   — publish dag
    //   2. bridge.read_detection(eligible.key)     — sample
    //   3. feed(fsm_id, guard_id, det, key)       — produce events, publish

    /// Phase 1: apply commands + events, mark tick, build DAG, find
    /// the highest-priority eligible guard.
    ///
    /// The returned `dag` should be published to the factory
    /// **before** calling [`feed`](Self::feed).
    #[must_use]
    pub fn evaluate(
        &mut self,
        cmd: &[Command],
        now: Duration,
    ) -> (Option<DagEntry>, Vec<DagEntry>) {
        self.apply_commands(cmd);
        self.state.mark_tick(now);
        self.tick_count = self.tick_count.wrapping_add(1);

        let dag = self.tree.build_perception_spec(&self.state);
        let eligible = self.tree.next_eligible_node(&self.state);
        (eligible, dag)
    }

    /// Phase 2: ingest the matching detection, route to the correct
    /// FSM, collect events from transitions (including external events
    /// previously injected via [`state_mut`](Self::state_mut)).
    pub fn feed(
        &mut self,
        fsm_id: FsmId,
        guard_id: &GuardId,
        det: &PerceptionResult,
        key: &PerceptionKey,
    ) -> Vec<SceneEvent> {
        self.state.ingest_perception(det);

        let mut events = self.tree.feed(fsm_id, guard_id, Some(det), &mut self.state);
        self.state.record_execution(key);
        events.extend(self.state.drain_events());

        events
    }

    fn apply_commands(&mut self, commands: &[Command]) {
        for cmd in commands {
            #[allow(unreachable_patterns)]
            match cmd {
                Command::SetMode(mode) => self.state.set_mode(*mode),
                Command::DisableGuard(id) => self.state.disable_guard(id),
                Command::EnableGuard(id) => self.state.enable_guard(id),
                Command::ClearDisabledGuards => self.state.clear_disabled_guards(),
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use mana_fsm::context::FsmContext;
    use mana_fsm::system::SystemMode;

    #[test]
    fn new_engine_starts_in_standby() {
        let tree = FsmTree::new();
        let engine = SceneEngine::new(tree);
        assert_eq!(engine.state().mode(), SystemMode::Standby);
        assert_eq!(engine.tick_count(), 0);
    }

    #[test]
    fn evaluate_empty_tree_produces_no_dag() {
        let tree = FsmTree::new();
        let mut engine = SceneEngine::new(tree);
        let (eligible, dag) = engine.evaluate(&[], Duration::from_millis(100));
        assert!(eligible.is_none());
        assert!(dag.is_empty());
        assert_eq!(engine.tick_count(), 1);
    }

    #[test]
    fn evaluate_applies_commands() {
        let tree = FsmTree::new();
        let mut engine = SceneEngine::new(tree);
        let _ = engine.evaluate(
            &[Command::SetMode(SystemMode::Monitoring)],
            Duration::from_millis(100),
        );
        assert_eq!(engine.state().mode(), SystemMode::Monitoring);
    }

    #[test]
    fn evaluate_disables_guard() {
        let tree = FsmTree::new();
        let mut engine = SceneEngine::new(tree);
        let gid = mana_fsm::guard::GuardId("test".into());
        let _ = engine.evaluate(
            &[Command::DisableGuard(gid.clone())],
            Duration::from_millis(100),
        );
        assert!(engine.state().guard_disabled(&gid));
    }

    #[test]
    fn evaluate_enables_guard() {
        let tree = FsmTree::new();
        let mut engine = SceneEngine::new(tree);
        let gid = mana_fsm::guard::GuardId("test".into());
        let _ = engine.evaluate(
            &[Command::DisableGuard(gid.clone())],
            Duration::from_millis(100),
        );
        let _ = engine.evaluate(
            &[Command::EnableGuard(gid.clone())],
            Duration::from_millis(200),
        );
        assert!(!engine.state().guard_disabled(&gid));
    }

    #[test]
    fn feed_ingests_and_produces_no_events_on_empty_tree() {
        let tree = FsmTree::new();
        let mut engine = SceneEngine::new(tree);
        let det = PerceptionResult::default();
        let key = PerceptionKey {
            model_id: "m".into(),
            roi_id: "r".into(),
            stream_id: "s".into(),
        };
        let events = engine.feed(FsmId(0), &GuardId("g".into()), &det, &key);
        assert!(events.is_empty());
    }

    #[test]
    fn tick_count_increments_per_evaluate() {
        let tree = FsmTree::new();
        let mut engine = SceneEngine::new(tree);
        let _ = engine.evaluate(&[], Duration::from_millis(100));
        let _ = engine.evaluate(&[], Duration::from_millis(200));
        let _ = engine.evaluate(&[], Duration::from_millis(300));
        assert_eq!(engine.tick_count(), 3);
    }

    #[test]
    fn with_state_preserves_injected_state() {
        let tree = FsmTree::new();
        let mut state = SceneState::new();
        state.set_mode(SystemMode::Alert);
        let engine = SceneEngine::with_state(tree, state);
        assert_eq!(engine.state().mode(), SystemMode::Alert);
    }

    // ── scan() tests ─────────────────────────────────────────────

    #[test]
    fn scan_empty_tree() {
        let tree = FsmTree::new();
        let mut engine = SceneEngine::new(tree);
        let output = engine.scan(TickInput {
            commands: vec![],
            external_events: vec![],
            person_perception: None,
            object_perception: None,
            now: Duration::from_millis(100),
        });
        assert!(output.events.is_empty());
        assert!(output.dag.is_empty());
        assert_eq!(engine.tick_count(), 1);
    }

    #[test]
    fn scan_applies_commands() {
        let tree = FsmTree::new();
        let mut engine = SceneEngine::new(tree);
        let _ = engine.scan(TickInput {
            commands: alloc::vec![Command::SetMode(SystemMode::Monitoring)],
            external_events: vec![],
            person_perception: None,
            object_perception: None,
            now: Duration::from_millis(100),
        });
        assert_eq!(engine.state().mode(), SystemMode::Monitoring);
    }

    #[test]
    fn scan_ingests_before_dag() {
        // The DAG is built AFTER ingestion, so it reflects the updated state.
        let tree = FsmTree::new();
        let mut engine = SceneEngine::new(tree);
        let det = PersonPerception::default();

        let output = engine.scan(TickInput {
            commands: vec![],
            external_events: vec![],
            person_perception: Some((
                PerceptionKey {
                    model_id: "m".into(),
                    roi_id: "r".into(),
                    stream_id: "s".into(),
                },
                det,
            )),
            object_perception: None,
            now: Duration::from_millis(100),
        });
        // Even on an empty tree, ingestion happens (person_count updated).
        assert_eq!(engine.state().person_count(), 0);
        assert!(output.dag.is_empty());
    }

    #[test]
    fn scan_ingests_without_eligible_guard() {
        // Ingestion happens even when no guard is eligible.
        let tree = FsmTree::new();
        let mut engine = SceneEngine::new(tree);
        let mut det = PersonPerception::default();
        det.persons.push(mana_fsm::perception::Person {
            bbox: mana_fsm::types::BBox {
                x: 0,
                y: 0,
                w: 10,
                h: 10,
                conf: 0.9,
            },
            confidence: 0.9,
            keypoints: vec![],
            mask: None,
        });

        let _ = engine.scan(TickInput {
            commands: vec![],
            external_events: vec![],
            person_perception: Some((
                PerceptionKey {
                    model_id: "m".into(),
                    roi_id: "r".into(),
                    stream_id: "s".into(),
                },
                det,
            )),
            object_perception: None,
            now: Duration::from_millis(100),
        });
        // Portadora ingested even on empty tree (no FSMs, no guards).
        assert_eq!(engine.state().person_count(), 1);
    }

    #[test]
    fn scan_increments_tick_count() {
        let tree = FsmTree::new();
        let mut engine = SceneEngine::new(tree);
        let _ = engine.scan(TickInput {
            commands: vec![],
            external_events: vec![],
            person_perception: None,
            object_perception: None,
            now: Duration::from_millis(0),
        });
        let _ = engine.scan(TickInput {
            commands: vec![],
            external_events: vec![],
            person_perception: None,
            object_perception: None,
            now: Duration::from_millis(100),
        });
        assert_eq!(engine.tick_count(), 2);
    }
}
