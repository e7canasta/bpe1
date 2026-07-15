//! mana-perceptor-exit — bed-exit perceptor driver.

#![forbid(unsafe_code)]

pub mod component;
pub mod config;
pub mod signal_input;
pub mod timeout;

pub use component::ExitPerceptor;
