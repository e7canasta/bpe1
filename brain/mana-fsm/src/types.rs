//! Primitives — bounding boxes and keypoints.
//!
//! These geometric types flow through the FSM tree: perception results produce
//! [`BBox`] + [`Keypoint`] vectors, which domain FSMs consume.

use serde::{Deserialize, Serialize};

/// Bounding box in stream pixel coordinates.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct BBox {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub conf: f32,
}

/// A single skeleton keypoint (pose landmark).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Keypoint {
    pub x: f32,
    pub y: f32,
    pub conf: f32,
}
