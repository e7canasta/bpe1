//! FSM domain types — bounding boxes, keypoints, posture, location.
//!
//! These are the data primitives that flow through the FSM tree:
//! perception results produce [`BBox`] + [`Keypoint`] vectors,
//! [`ResidentActivity`](super::resident::ResidentActivity) classifies
//! them into [`Posture`] and [`Location`], and downstream FSMs
//! ([`BedState`](super::bed::BedState)) consume those classifications.

pub use mana_fsm::types::{BBox, Keypoint};

use serde::Serialize;

/// Resident posture classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum Posture {
    OutOfView,
    Standing,
    Sitting,
    Lying,
    Crouching,
}

impl Posture {
    #[must_use]
    pub fn display(&self) -> &'static str {
        match self {
            Posture::OutOfView => "out_of_view",
            Posture::Standing => "standing",
            Posture::Sitting => "sitting",
            Posture::Lying => "lying",
            Posture::Crouching => "crouching",
        }
    }
}

/// Resident location within the spatial model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum Location {
    InBed,
    SittingOnBed,
    OnFloor,
    InChair,
    Unknown,
}

impl Location {
    #[must_use]
    pub fn display(&self) -> &'static str {
        match self {
            Location::InBed => "in_bed",
            Location::SittingOnBed => "sitting_on_bed",
            Location::OnFloor => "on_floor",
            Location::InChair => "in_chair",
            Location::Unknown => "unknown",
        }
    }
}
