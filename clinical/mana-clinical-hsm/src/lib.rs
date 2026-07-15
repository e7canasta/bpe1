//! mana-clinical-hsm — HSM brain as a `ClinicalEngine` implementation.
//!
//! Selectable via `engine = "hsm"` in the clinical node TOML. Wraps
//! `mana-clinical-states` (BedOccupancy HSM, RoomOccupancy, timers) behind
//! the stable `ClinicalEngine` trait.
//!
//! # Architecture
#![forbid(unsafe_code)]
//! ```text
//! SceneFrame (SceneMsgV1 + optional EntityBatchV1)
//!     │
//!     ▼
//! adapter::populate_context()   →  SceneContext
//!     │
//!     ▼
//! scan::run_scan_cycle()        →  Vec<SceneEvent>  (mana_fsm)
//!     │
//!     ▼
//! event_map::convert()          →  Vec<SceneEventV1> (mana_types)
//! ```
//!
//! # FSM tree
//! ```text
//! RoomOccupancy [priority 0, guard]
//!   └── BedState  [derived — fed via cascade, no guards]
//!         └── BedRails  [optional, when [monitoring.bed.rails] is present]
//! ```

mod adapter;
mod clinical_state;
mod clock;
pub(crate) mod config;
mod engine;
mod event_map;
mod scan;
mod tree;

pub use engine::{HsmEngine, ENGINE_NAME};
