//! mana-clinical-gating — perceptor subsystem (shared driver base).
//!
//! Consolidates infrastructure duplicated across perceptor daemons: reactive
//! gating, signal publish, pulse counters, panic firewall, and hot-reconfigure.
//! Each perceptor remains a separate binary (Linux driver model); this crate is
//! the subsystem base they share.
//!
//! The shell + gate are generic over `WireCodec` + signal type — defaults to
//! `ClinicalCodec` + `ClinicalSignalV1` for backward compatibility with all
//! existing clinical perceptors. A future manufacture or surveillance vertical
//! provides its own codec and signal type to reuse the same infrastructure.

#![forbid(unsafe_code)]

pub mod codec;
pub mod config;
pub mod entity;
pub mod publish;
pub mod pulse;
pub mod reactive_gate;
pub mod shell;

pub use codec::{ClinicalCodec, WireCodec};
pub use config::{
    config_path_from_args, resolve_config_path, service_prefix, BusSection, QosConfig, QosProfile,
};
pub use entity::{first_person_bbox, first_poi_or_person_bbox, PixelBbox, PoiSelection};
pub use publish::publish_signal;
pub use pulse::ClinicalStatePulse;
pub use reactive_gate::{
    drain_latest_clinical_state, drain_latest_state, parse_active_states,
    parse_active_states_generic, ReactiveGate,
};
pub use shell::{ClinicalPerceptorShell, PerceptorShellConfig, TickAction};

// Re-export mana-safety severity + reason codes so perceptor drivers can
// emit degradation signals without adding mana-safety as a direct dependency.
pub use mana_safety::severity;
/// Reason codes for degradation signals — re-exported from `mana-safety`
/// so perceptor drivers don't need a direct dependency on that crate.
pub mod reason {
    pub use mana_safety::reason::*;
}
