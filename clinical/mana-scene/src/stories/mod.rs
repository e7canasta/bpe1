//! User story simulation tests — BDD executable specification.
//!
//! Each `story_*.rs` file mirrors a `docs/user-stories/story-*.md` spec.
//! The `Scenario` + `ScenarioRunner` + `SimulationTrace` harness runs the
//! story through the kernel engine and asserts the exact output.
//!
//! ```text
//!   Scenario (timeline)  →  ScenarioRunner  →  SimulationTrace  →  assert!
//! ```

#[cfg(test)]
pub(crate) mod presence_fsm;
#[cfg(test)]
pub(crate) mod runner;
#[cfg(test)]
pub(crate) mod toml_loader;
#[cfg(test)]
pub mod types;

#[cfg(test)]
mod story_01_enters;
#[cfg(test)]
mod story_02_leaves;
#[cfg(test)]
mod story_03_flicker;
#[cfg(test)]
mod story_04_crowded;
#[cfg(test)]
mod toml_tests;
