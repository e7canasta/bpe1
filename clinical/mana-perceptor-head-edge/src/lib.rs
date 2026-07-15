//! mana-perceptor-head-edge — head-edge proximity perceptor (spike C1-T7).
//!
//! Unlike the existing edge perceptor (which uses entity bboxes from /Entity),
//! this perceptor reads Head primitives from /Body and detects head-to-edge
//! proximity in normalised [0,1] coordinates. The signal kind is the same
//! (EdgeProximity), but the evidence code distinguishes the data source.
//!
//! Spike goal: compare head-point edge detection against bbox edge detection
//! on the same bag — validate the ergonomics of the /Body contract.

#![forbid(unsafe_code)]

pub mod body_input;
pub mod component;
pub mod config;
pub mod geometry;

pub use component::HeadEdgePerceptor;
