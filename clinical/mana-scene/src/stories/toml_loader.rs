//! TOML scenario loader — declarative test fixtures.
//!
//! A `.toml` file defines the scenario config, tick timeline, and expected
//! output. The loader parses it into a `Scenario` and returns it with the
//! `expect` assertions embedded for auto-verification.
//!
//! ```toml
//! [config]
//! name = "story_01"
//! guard_interval_ms = 200
//! enter_debounce_ms = 400
//! leave_debounce_ms = 600
//! crowded_threshold = 5
//!
//! [[tick]]
//! time_ms = 0
//! bboxes = []
//!
//! [[tick]]
//! time_ms = 200
//! bboxes = [[100, 100, 50, 80]]
//!
//! [[expect]]
//! tick = 3
//! state = "Occupied"
//! events = ["StateChange:presence:Clear->Occupied", "Alert:info:person_detected"]
//! ```

use std::error::Error;
use std::fmt;

use serde::Deserialize;

use super::types::Scenario;

// ── TOML schema ──────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
struct ScenarioToml {
    config: ConfigToml,
    #[serde(default)]
    tick: Vec<TickToml>,
    #[serde(default)]
    expect: Vec<ExpectToml>,
}

#[derive(Debug, Deserialize)]
struct ConfigToml {
    name: String,
    guard_interval_ms: u64,
    enter_debounce_ms: u64,
    leave_debounce_ms: u64,
    crowded_threshold: u32,
}

#[derive(Debug, Deserialize)]
struct TickToml {
    time_ms: u64,
    #[serde(default)]
    bboxes: Vec<[u32; 4]>,
}

/// Expected outcome at a specific tick.
#[derive(Debug, Clone, Deserialize)]
pub struct ExpectToml {
    pub tick: u64,
    pub state: String,
    #[serde(default)]
    pub events: Vec<String>,
}

#[derive(Debug)]
pub struct LoadError {
    msg: String,
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "TOML load error: {}", self.msg)
    }
}

impl Error for LoadError {}

/// Result of parsing a scenario TOML.
pub struct LoadedScenario {
    pub scenario: Scenario,
    pub expects: Vec<ExpectToml>,
}

/// Parse a scenario from a TOML string.
///
/// # Errors
/// Returns `LoadError` if the TOML is malformed or missing required fields.
pub fn load_scenario(toml_str: &str) -> Result<LoadedScenario, LoadError> {
    let st: ScenarioToml =
        toml::from_str(toml_str).map_err(|e| LoadError { msg: e.to_string() })?;

    let scenario = Scenario::new(
        Box::leak(st.config.name.into_boxed_str()),
        st.config.guard_interval_ms,
        st.config.enter_debounce_ms,
        st.config.leave_debounce_ms,
        st.config.crowded_threshold,
    );

    let scenario = st.tick.into_iter().fold(scenario, |s, t| {
        let bboxes: Vec<(u32, u32, u32, u32)> = t
            .bboxes
            .into_iter()
            .map(|[x, y, w, h]| (x, y, w, h))
            .collect();
        s.step(t.time_ms, bboxes)
    });

    Ok(LoadedScenario {
        scenario,
        expects: st.expect,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_minimal_scenario() {
        let toml = r#"
[config]
name = "minimal"
guard_interval_ms = 200
enter_debounce_ms = 400
leave_debounce_ms = 600
crowded_threshold = 5

[[tick]]
time_ms = 0
bboxes = []

[[tick]]
time_ms = 200
bboxes = [[100, 100, 50, 80]]
"#;
        let loaded = load_scenario(toml).unwrap();
        assert_eq!(loaded.scenario.name, "minimal");
        assert_eq!(loaded.scenario.steps.len(), 2);
        assert_eq!(loaded.scenario.steps[0].time_ms, 0);
        assert!(loaded.scenario.steps[0].person_bboxes.is_empty());
        assert_eq!(
            loaded.scenario.steps[1].person_bboxes,
            vec![(100, 100, 50, 80)]
        );
    }

    #[test]
    fn parse_with_expectations() {
        let toml = r#"
[config]
name = "with_expect"
guard_interval_ms = 200
enter_debounce_ms = 400
leave_debounce_ms = 600
crowded_threshold = 5

[[tick]]
time_ms = 0
bboxes = []

[[tick]]
time_ms = 200
bboxes = [[100, 100, 50, 80]]

[[expect]]
tick = 3
state = "Occupied"
events = ["StateChange:presence:Clear->Occupied"]
"#;
        let loaded = load_scenario(toml).unwrap();
        assert_eq!(loaded.expects.len(), 1);
        assert_eq!(loaded.expects[0].tick, 3);
        assert_eq!(loaded.expects[0].state, "Occupied");
    }

    #[test]
    fn tick_without_bboxes_is_valid() {
        let toml = r#"
[config]
name = "no_bboxes"
guard_interval_ms = 200
enter_debounce_ms = 400
leave_debounce_ms = 600
crowded_threshold = 5

[[tick]]
time_ms = 0

[[tick]]
time_ms = 200
bboxes = []
"#;
        let loaded = load_scenario(toml).unwrap();
        assert!(loaded.scenario.steps[0].person_bboxes.is_empty());
    }
}
