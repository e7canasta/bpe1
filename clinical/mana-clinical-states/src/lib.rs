//! mana-clinical-states — pure clinical FSM state machines.
//!
//! Extracted from `mana-brain-core/src/states/` to eliminate the zenoh/ureq
//! transitive dependency chain. The state machines (BedOccupancy HSM,
//! RoomOccupancy, ResidentActivity, PLC timers) are domain logic — they do
//! not need the brain-core service layer.
//!
//! # Architecture
#![forbid(unsafe_code)]
//! ```text
//! mana-clinical-states (this crate)   BedOccupancy HSM + RoomOccupancy +
//!                                     ResidentActivity + timers + tree
//!    ├── mana-fsm                      FSM/HSM kernel types
//!    ├── mana-brain-engine             SceneState, FsmTree orchestrator
//!    └── mana-signal                   PLC timers (Ton, Tof, Debounce)
//! ```

pub mod bed;
pub mod capabilities_types;
pub mod capability;
pub mod config;
pub mod context;
pub mod fsm_context;
pub mod hsm;
pub mod rails;
pub mod resident;
pub mod roi;
pub mod room;
pub mod service_config;
pub mod spatial;
pub mod sustained_alert;
pub mod timers;
pub mod tree;

// ── Internal modules ──
pub(crate) mod detection;
pub(crate) mod event_buffer;
pub(crate) mod events;
pub(crate) mod fsm;
pub(crate) mod guard;
pub(crate) mod scene_context;
pub(crate) mod types;

#[cfg(test)]
pub(crate) mod test_helpers;

#[cfg(test)]
pub(crate) mod mock_context;

#[cfg(test)]
mod proptest_tests;

pub use sustained_alert::SustainedAlert;

pub use events::SceneEvent;
pub use fsm::{DynFsm, FsmId, StateMachine};
pub use fsm_context::{DomainContext, DomainContextMut};
pub use guard::{ChannelKind, Guard, GuardId, GuardPolicy, PerceptionKey, PerceptionRequest};
pub use scene_context::SceneContext;
pub use types::{BBox, Keypoint, Location, Posture};

// Re-export internal modules for external consumers (HSM engine adapter).
pub use capabilities_types::Capabilities;

// Re-export posture/location classification for HSM engine adapter DRY
pub use bed::occupancy::{bed_phase, BedPhase};
pub use resident::{classify_posture, classify_posture_with, spatial_location, PostureThresholds};

// ── Perception result types (re-exported from mana-fsm) ──
pub use mana_fsm::perception::{
    ClassPrediction, Contour, Detection, PerceptionResult, SegmentMask,
};

// ── Shared spatial math ──
pub(crate) use spatial::{aabb_overlap, intersection_area};
