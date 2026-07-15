#![no_std]
#![forbid(unsafe_code)]
// This crate uses alloc. See crate `mana-fsm` for allocator expectations.
extern crate alloc;

mod command;
mod entry;
pub mod scene_engine;
pub mod scene_state;
pub mod tree;

pub use command::Command;
pub use entry::DagEntry;
pub use scene_engine::{SceneEngine, TickInputBuilder};
pub use scene_state::SceneState;
pub use tree::{guard_is_eligible, FsmTree};
