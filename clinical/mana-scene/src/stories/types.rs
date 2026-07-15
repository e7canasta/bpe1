//! Simulation types for scenario-driven testing.
//!
//! A `Scenario` is a timeline of `TickStep` entries — one per superloop cycle.
//! The `ScenarioRunner` executes them through `SceneEngine::scan()` and
//! records a `SimulationTrace` of every tick's state and events.

use std::time::Duration;

/// One superloop cycle in a simulation scenario.
///
/// `time_ms` is absolute monotonic time. `person_bboxes` is the detection
/// available in this cycle (empty = no persons).
pub struct TickStep {
    pub time_ms: u64,
    pub person_bboxes: Vec<(u32, u32, u32, u32)>,
}

/// A timeline of superloop cycles.
pub struct Scenario {
    pub name: &'static str,
    /// How often the guard is eligible (ms).
    pub guard_interval_ms: u64,
    /// Ton threshold: ms with person before `Clear → Occupied`.
    pub enter_debounce_ms: u64,
    /// Ton threshold: ms empty before `Occupied → Clear`.
    pub leave_debounce_ms: u64,
    /// Person count threshold for `Crowded` state.
    pub crowded_threshold: u32,
    /// Ordered timeline of tick steps.
    pub steps: Vec<TickStep>,
}

impl Scenario {
    #[must_use]
    pub fn new(
        name: &'static str,
        guard_interval_ms: u64,
        enter_debounce_ms: u64,
        leave_debounce_ms: u64,
        crowded_threshold: u32,
    ) -> Self {
        Self {
            name,
            guard_interval_ms,
            enter_debounce_ms,
            leave_debounce_ms,
            crowded_threshold,
            steps: Vec::new(),
        }
    }

    pub fn step(mut self, time_ms: u64, person_bboxes: Vec<(u32, u32, u32, u32)>) -> Self {
        self.steps.push(TickStep {
            time_ms,
            person_bboxes,
        });
        self
    }

    pub fn enter_debounce(&self) -> Duration {
        Duration::from_millis(self.enter_debounce_ms)
    }

    pub fn leave_debounce(&self) -> Duration {
        Duration::from_millis(self.leave_debounce_ms)
    }

    pub fn guard_interval(&self) -> Duration {
        Duration::from_millis(self.guard_interval_ms)
    }
}

/// What the brain observed at a single superloop tick.
pub struct TickObservation {
    /// 1-based tick index.
    pub tick: u64,
    /// Monotonic wall clock at this tick (ms).
    pub time_ms: u64,
    /// Current FSM state after the tick.
    pub state: String,
    /// Events emitted during this tick, as human-readable strings.
    pub events: Vec<String>,
}

/// Complete trace of a scenario run.
pub struct SimulationTrace {
    pub scenario_name: &'static str,
    pub observations: Vec<TickObservation>,
}

impl SimulationTrace {
    /// State at a specific tick (1-based).
    #[must_use]
    pub fn state_at(&self, tick: u64) -> Option<&str> {
        self.observations
            .iter()
            .find(|o| o.tick == tick)
            .map(|o| o.state.as_str())
    }

    /// Events at a specific tick.
    #[must_use]
    pub fn events_at(&self, tick: u64) -> Option<&[String]> {
        self.observations
            .iter()
            .find(|o| o.tick == tick)
            .map(|o| o.events.as_slice())
    }

    /// Sequence of states across all ticks.
    #[must_use]
    pub fn state_sequence(&self) -> Vec<&str> {
        self.observations.iter().map(|o| o.state.as_str()).collect()
    }

    /// Whether any event at the given tick contains a substring.
    #[must_use]
    pub fn has_event_containing(&self, tick: u64, needle: &str) -> bool {
        self.events_at(tick)
            .map(|evts| evts.iter().any(|e| e.contains(needle)))
            .unwrap_or(false)
    }
}
