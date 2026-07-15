//! # mana-fsm — Domain-free FSM/HSM scheduler kernel
//!
//! `mana-fsm` is the **mechanism** crate of `mana-os`. It provides the generic
//! scheduler, primitive types, and composability seam — and knows **nothing**
//! about any domain (eldercare, manufacturing, automotive).
//!
//! Policy lives in domain packs like `mana-brain-eldercare`. This crate
//! enforces the mechanism/policy split at compile time: no domain type ever
//! appears in `mana-fsm`.
//!
//! ## Design invariants
//!
//! - **OS, not framework** — specialised at build/boot, monomorphised at
//!   runtime. Single vtable per FSM in the DFS traversal; the true hot path
//!   (`guard_is_eligible`) is monomorphised.
//! - **No domain types** — compiler-enforced by the crate boundary.
//! - **Generic over a domain context** — `FsmTree<Ctx>` dispatches via a
//!   single dynamic call per node, not per guard.
//! - **`#![no_std]`** — zero OS dependency. Embeddable on bare-metal.

#![no_std]
#![forbid(unsafe_code)]

// This crate uses alloc (Vec, String, Box, etc.). When linked with
// a std binary the global allocator is provided by std. For bare-metal
// targets, the linker must provide a #[global_allocator].
extern crate alloc;

pub mod capability;
pub mod context;
pub mod events;
pub mod fsm;
pub mod guard;
pub mod perception;
pub mod spatial;
pub mod sustained;
pub mod system;
pub mod temporal;
pub mod types;

pub use capability::Capability;
pub use context::{FsmContext, FsmContextMut};

pub use events::SceneEvent;
pub use fsm::{FsmId, NoContext, StateMachine};
pub use guard::{ChannelKind, Guard, GuardId, GuardPolicy, PerceptionKey, PerceptionRequest};
pub use perception::{
    ClassPrediction, Contour, Detection, Object, ObjectPerception, PerceptionResult, Person,
    PersonPerception, SegmentMask,
};
pub use spatial::{aabb_overlap, intersection_area};
pub use sustained::SustainedAlert;
pub use system::SystemMode;
pub use temporal::{PhaseOfDay, TemporalContext, TimeOfDay};
pub use types::{BBox, Keypoint};
