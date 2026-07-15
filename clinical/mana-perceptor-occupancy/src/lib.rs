//! mana-perceptor-occupancy — occupancy perceptor driver.

#![forbid(unsafe_code)]

pub mod component;
pub mod config;
pub mod debounce;
pub mod world_input;

pub use component::OccupancyPerceptor;
