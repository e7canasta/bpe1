//! mana-scene-clinical — boundary node + backward-compat re-exports.
//!
//! The binary (`main.rs`) is the thin boundary node: transport lifecycle,
//! `/Scene` subscription, engine factory, `/SceneEvent` publication.
//!
//! This library re-exports the flat engine's public API for downstream
//! consumers (e.g. `mana-scene-spatial` seam test) that used to import
//! directly from this crate. As engines evolve, the trait (`ClinicalEngine`)
//! should become the primary API.

#![forbid(unsafe_code)]

pub mod config;

pub use mana_clinical_flat::rules;
pub use mana_clinical_flat::state;
pub use mana_clinical_flat::world_eval;
