//! mana-perceptor-pose — pose perceptor driver.

#![forbid(unsafe_code)]

pub mod component;
pub mod config;
pub mod detection_input;
pub mod entity_input;
pub mod posture;

pub use component::PosePerceptor;
