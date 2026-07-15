#![no_std]
#![forbid(unsafe_code)]
// This crate uses alloc. See crate `mana-fsm` for allocator expectations.
extern crate alloc;

pub mod capability;
pub mod context;
pub mod room;

pub use capability::RoomOccupancyCapability;
pub use context::EldercareContext;
pub use room::RoomOccupancy;
