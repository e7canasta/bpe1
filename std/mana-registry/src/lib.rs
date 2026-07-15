//! # mana-registry — Canonical topic registry + static validation
//!
//! Single source of truth for the mana topic model.  Every tool that needs to
//! know what topics exist, who publishes them, and in what order to launch
//! components should import this crate instead of pulling the entire
//! supervisor engine.
//!
//! ## Modules
//!
//! | Module | Role |
//! |--------|------|
//! | [`topology`] | Parse `topics.toml`, compute topological launch order (Kahn) |
//! | [`config`] | Parse launch TOMLs — `LaunchConfig`, `NormalizedStream`, `ComponentSpec` |
//! | [`check`] | Static pre-flight validation (wiring, zones, cadence, …) |
//!
//! ## Zero runtime dependencies
//!
//! This crate depends only on `toml`, `serde`, `anyhow`, `tracing`, and
//! `mana-utils`.  No iceoryx2, no tokio, no bus — it validates static
//! configuration, not live pipelines.

pub mod check;
pub mod config;
pub mod topology;

// Commonly-used types — re-exported at crate root so consumers can write
// `use mana_registry::{LaunchConfig, TopicEntry}` instead of reaching into
// submodules.
pub use config::{BusConfig, ComponentSpec, LaunchConfig, LifecycleConfig, NormalizedStream};
pub use topology::{parse_registry, registry_path, topological_order, TopicEntry};
