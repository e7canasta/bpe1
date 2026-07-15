//! Stub config type — replaces mana-brain-core's heavy ServiceConfig.
//!
//! In mana-412 the clinical engine builds FSMs from its own TOML rules,
//! not from a brain-core service config. This stub satisfies the
//! `Capability::build()` signature without pulling in zenoh/ureq deps.

/// Placeholder for the brain-core `ServiceConfig`.
///
/// In mana-412 the engine constructs FSMs directly from TOML; this
/// stub keeps the `Capability` trait compilable. Real impls receive
/// their config through `reconfigure()` or constructor params.
#[derive(Debug, Clone, Default)]
pub struct ServiceConfig;
