//! mana-perceptor-edge — edge-proximity perceptor driver.

#![forbid(unsafe_code)]

pub mod component;
pub mod config;
pub mod entity_input;
pub mod geometry;

pub use component::EdgePerceptor;
