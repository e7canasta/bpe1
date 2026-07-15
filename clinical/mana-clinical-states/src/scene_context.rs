//! SceneContext — shared mutable state for the FSM tree.
//!
//! Delegates perception-result tracking to [`DetectionState`](super::detection::DetectionState)
//! and event accumulation to [`EventBuffer`](super::event_buffer::EventBuffer).
//!
//! # Mutation rules
//!
//! | Concern | Struct | Set by | Read by |
//! |---------|--------|--------|---------|
//! | result freshness | `DetectionState` | superloop (brain) | `should_execute()` |
//! | cooldowns | `DetectionState` | `record_execution()` | `should_execute()` |
//! | persons | `DetectionState` | ResultReader feed | FSMs |
//! | events | `EventBuffer` | FSM `feed()` | `publish_events()` |
//! | capabilities | `SceneContext` | `BrainService::new()` | status sync |
//! | beds, zones, timers | `SceneContext` | service init | FSMs |

use super::{
    capabilities_types::Capabilities,
    context::{BedContext, PhaseOfDay, TemporalContext, TimeOfDay, Zone, ZoneRegistry},
    detection::DetectionState,
    event_buffer::EventBuffer,
    events::SceneEvent,
    guard::{GuardId, PerceptionKey},
    roi::RoiDef,
    timers::TimerRegistry,
    types::{BBox, Location, Posture},
};
use core::time::Duration;
use std::collections::HashSet;

/// Shared context passed through the control cycle phases.
pub struct SceneContext {
    /// Room capabilities — set by the service layer, may be updated during
    /// hot-reload (e.g. via Zenoh `PartialConfig`). Safe to expose.
    pub capabilities: Capabilities,

    // ── Delegated sub-structs ──
    detection: DetectionState,
    events: EventBuffer,

    // ── Private state ──
    mode: mana_fsm::system::SystemMode,
    last_tick_time: Duration,
    temporal: TemporalContext,
    beds: Vec<BedContext>,
    zones: ZoneRegistry,
    timer_registry: TimerRegistry,
    disabled_guards: HashSet<GuardId>,
}

impl SceneContext {
    #[must_use]
    pub fn new(capabilities: Capabilities) -> Self {
        Self {
            capabilities,
            detection: DetectionState::new(),
            events: EventBuffer::new(),
            mode: mana_fsm::system::SystemMode::Standby,
            last_tick_time: Duration::ZERO,
            temporal: TemporalContext::default(),
            beds: vec![],
            zones: ZoneRegistry::new(),
            timer_registry: TimerRegistry::new(),
            disabled_guards: HashSet::new(),
        }
    }

    // ── Result freshness (delegated) ─────────────────────────

    pub fn mark_result_fresh(&mut self, stream: &str) {
        self.detection.mark_result_fresh(stream);
    }

    #[must_use]
    pub fn result_fresh(&self, stream_id: &str) -> bool {
        self.detection.result_fresh(stream_id)
    }

    pub fn clear_stale_results(&mut self) {
        self.detection.clear_stale_results();
    }

    // ── Time ─────────────────────────────────────────────────

    /// Advance the scene clock by one scan cycle.
    ///
    /// Time-of-day and phase-of-day are NOT computed here — they must be
    /// set explicitly by the caller via [`set_time_of_day`] and
    /// [`set_phase_of_day`] after this call. This keeps SceneContext free
    /// of `chrono` and `std::time::Instant` deps (caller owns the clock).
    pub fn mark_tick(&mut self, now: Duration) {
        self.last_tick_time = now;
        self.temporal.tick_count = self.temporal.tick_count.wrapping_add(1);
        self.temporal.ticks_in_current_mode = self.temporal.ticks_in_current_mode.wrapping_add(1);
    }

    /// Set time-of-day from the caller's clock (e.g. derived from scene
    /// message timestamps or a monotonic epoch).
    pub fn set_time_of_day(&mut self, tod: TimeOfDay) {
        self.temporal.time_of_day = tod;
    }

    /// Set phase-of-day from the caller's clock.
    pub fn set_phase_of_day(&mut self, phase: PhaseOfDay) {
        self.temporal.phase_of_day = phase;
    }

    // ── Cooldowns (delegated) ────────────────────────────────

    pub fn record_execution(&mut self, key: &PerceptionKey) {
        self.detection.record_execution(key, self.last_tick_time);
    }

    #[must_use]
    pub fn cooldown_of(&self, key: &PerceptionKey) -> Option<Duration> {
        self.detection.cooldown_of(key)
    }

    #[must_use]
    pub fn cooldown_elapsed(&self, key: &PerceptionKey) -> Option<Duration> {
        self.detection.cooldown_elapsed(key, self.last_tick_time)
    }

    // ── Guard disable/enable ─────────────────────────────────

    pub fn disable_guard(&mut self, id: &GuardId) {
        self.disabled_guards.insert(id.clone());
    }

    pub fn enable_guard(&mut self, id: &GuardId) {
        self.disabled_guards.remove(id);
    }

    #[must_use]
    pub fn guard_disabled(&self, id: &GuardId) -> bool {
        self.disabled_guards.contains(id)
    }

    pub fn clear_disabled_guards(&mut self) {
        self.disabled_guards.clear();
    }

    // ── Detections (delegated) ───────────────────────────────

    pub fn update_detections(&mut self, bboxes: &[BBox]) {
        self.detection.update_detections(bboxes);
    }

    #[must_use]
    pub fn person_count(&self) -> u32 {
        self.detection.person_count()
    }

    #[must_use]
    pub fn detections(&self) -> Vec<&BBox> {
        self.detection.detections()
    }

    #[must_use]
    pub fn resident_bbox(&self) -> Option<&BBox> {
        self.detection.resident_bbox()
    }

    // ── Events (delegated) ───────────────────────────────────

    pub fn emit(&mut self, events: Vec<SceneEvent>) {
        self.events.emit(events);
    }

    pub fn drain_events(&mut self) -> Vec<SceneEvent> {
        self.events.drain()
    }

    // ── Resident state (delegated) ───────────────────────────

    pub fn set_resident_state(&mut self, posture: Posture, location: Location) {
        self.detection.set_resident_state(posture, location);
    }

    #[must_use]
    pub fn resident_posture(&self) -> Posture {
        self.detection.resident_posture()
    }

    #[must_use]
    pub fn resident_location(&self) -> Location {
        self.detection.resident_location()
    }

    #[must_use]
    pub fn bed_occupied(&self) -> bool {
        self.beds.first().is_some_and(|b| b.occupied)
    }

    pub fn set_bed_occupied(&mut self, occupied: bool) {
        if let Some(bed) = self.beds.first_mut() {
            bed.occupied = occupied;
            if occupied {
                bed.occupied_by = Some(0);
            } else {
                bed.occupied_by = None;
            }
        }
    }

    #[must_use]
    pub fn resident_at_edge(&self) -> bool {
        self.beds.first().is_some_and(|b| b.edge)
    }

    pub fn set_edge(&mut self, edge: bool) {
        if let Some(bed) = self.beds.first_mut() {
            bed.edge = edge;
        }
    }

    #[must_use]
    pub fn bed_leaf(&self) -> &str {
        self.beds.first().map_or("empty", |b| b.leaf)
    }

    pub fn set_bed_leaf(&mut self, leaf: &'static str) {
        if let Some(bed) = self.beds.first_mut() {
            bed.leaf = leaf;
        }
    }

    // ── System mode ──────────────────────────────────────────

    #[must_use]
    pub fn mode(&self) -> mana_fsm::system::SystemMode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: mana_fsm::system::SystemMode) {
        if self.mode != mode {
            self.temporal.ticks_in_current_mode = 0;
        }
        self.mode = mode;
    }

    // ── cafe-4 structured accessors ──────────────────────────

    #[must_use]
    pub fn temporal(&self) -> &TemporalContext {
        &self.temporal
    }

    #[must_use]
    pub fn zones(&self) -> &ZoneRegistry {
        &self.zones
    }

    #[must_use]
    pub fn zone(&self, id: &str) -> Option<&Zone> {
        self.zones.get(id)
    }

    pub fn add_zone(&mut self, zone: Zone) {
        self.zones.add(zone);
    }

    #[must_use]
    pub fn timer_registry(&self) -> &TimerRegistry {
        &self.timer_registry
    }

    pub fn timer_registry_mut(&mut self) -> &mut TimerRegistry {
        &mut self.timer_registry
    }

    pub fn evaluate_timers(&mut self) {
        let conditions = self.timer_registry.collect_conditions(self);
        self.timer_registry.evaluate_with_conditions(&conditions);
    }

    // ── Bed lifecycle ────────────────────────────────────────

    pub fn ensure_bed(&mut self, id: &str, roi: Option<RoiDef>) -> bool {
        if self.beds.iter().any(|b| b.id == id) {
            return false;
        }
        self.beds.push(BedContext::new(id.to_string(), roi));
        true
    }
}

// ── Kernel trait impl ────────────────────────────────────────────
//
// SceneContext satisfies the kernel FsmContext/FsmContextMut contracts
// directly.  The kernel trait is the contract guard_is_eligible and
// FsmTree depend on — no domain types, context access is monomorphised.

impl mana_fsm::context::FsmContext for SceneContext {
    fn mode(&self) -> mana_fsm::system::SystemMode {
        SceneContext::mode(self)
    }
    fn guard_disabled(&self, id: &GuardId) -> bool {
        SceneContext::guard_disabled(self, id)
    }
    fn is_result_fresh(&self, stream_id: &str) -> bool {
        SceneContext::result_fresh(self, stream_id)
    }
    fn has_stream(&self, stream_id: &str) -> bool {
        self.capabilities.has_stream(stream_id)
    }
    fn cooldown_elapsed(&self, key: &PerceptionKey) -> Option<std::time::Duration> {
        SceneContext::cooldown_elapsed(self, key)
    }
}

impl mana_fsm::context::FsmContextMut for SceneContext {
    fn set_mode(&mut self, mode: mana_fsm::system::SystemMode) {
        SceneContext::set_mode(self, mode);
    }
    fn record_execution(&mut self, key: &PerceptionKey) {
        SceneContext::record_execution(self, key);
    }
    fn disable_guard(&mut self, id: &GuardId) {
        SceneContext::disable_guard(self, id);
    }
    fn enable_guard(&mut self, id: &GuardId) {
        SceneContext::enable_guard(self, id);
    }
    fn clear_disabled_guards(&mut self) {
        SceneContext::clear_disabled_guards(self);
    }
}

// ── Test helpers ─────────────────────────────────────────────────

#[cfg(test)]
impl SceneContext {
    pub fn set_person_count(&mut self, count: u32) {
        self.detection.set_person_count(count);
    }
}
