//! Perception primitives — domain-free sensor data.
//!
//! The pipeline produces semantically typed channels:
//!
//! | Channel | Type | What it carries |
//! |---------|------|-----------------|
//! | Person  | [`PersonPerception`] | Person detections: bbox + keypoints + mask |
//! | Object  | [`ObjectPerception`] | Object detections: bbox + class + keypoints + mask |
//!
//! The legacy [`PerceptionResult`] bucket is kept for backward compat with
//! `mana-brain-core` and will be removed once migration is complete.
//!
//! Each FSM guard declares which channel it subscribes to via
//! [`PerceptionRequest::channel_kind`](crate::guard::PerceptionRequest).

use crate::types::{BBox, Keypoint};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

/// A single object detection from the perception pipeline.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Detection {
    pub bbox: [f32; 4],
    pub conf: f32,
    pub class_id: u32,
    pub class_name: String,
}

/// Classification prediction: class index + confidence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClassPrediction {
    pub class_id: u32,
    pub confidence: f32,
}

/// Polygon contour traced from a segmentation mask.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Contour {
    pub points: Vec<(f32, f32)>,
}

/// Per-detection segmentation result — one or more contours.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SegmentMask {
    pub contours: Vec<Contour>,
}

/// Generic perception result consumed by the FSM tree.
///
/// Produced by mana-vision, received via mana-bus data plane.
/// Contains only primitives — no domain-specific fields.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PerceptionResult {
    pub bboxes: Vec<BBox>,
    pub keypoints: Vec<Vec<Keypoint>>,
    pub detections: Vec<Detection>,
    pub class_predictions: Vec<ClassPrediction>,
    pub masks: Vec<SegmentMask>,
    pub duration_ms: f64,
}

impl Default for PerceptionResult {
    fn default() -> Self {
        Self {
            bboxes: vec![],
            keypoints: vec![],
            detections: vec![],
            class_predictions: vec![],
            masks: vec![],
            duration_ms: 0.0,
        }
    }
}

// ── Semantically typed perception channels ─────────────────────

/// A single person detection with all available sensor modalities.
///
/// One [`Person`] = one human in the frame, described by bbox,
/// skeleton keypoints (pose), and optional segmentation mask.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Person {
    pub bbox: BBox,
    pub confidence: f32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keypoints: Vec<Keypoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask: Option<SegmentMask>,
}

/// Batch of person detections from one model run on one stream.
///
/// Carried by the `Person` channel in [`TickInput`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersonPerception {
    pub persons: Vec<Person>,
    pub duration_ms: f64,
}

impl Default for PersonPerception {
    fn default() -> Self {
        Self {
            persons: vec![],
            duration_ms: 0.0,
        }
    }
}

/// A single object detection with all available sensor modalities.
///
/// One [`Object`] = one non-person entity in the frame (vehicle, bag,
/// animal, etc.), described by bbox, class name, optional keypoints,
/// and optional segmentation mask.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Object {
    pub bbox: BBox,
    pub confidence: f32,
    pub class_name: String,
    pub class_id: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keypoints: Vec<Keypoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask: Option<SegmentMask>,
}

/// Batch of object detections from one model run on one stream.
///
/// Carried by the `Object` channel in [`TickInput`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ObjectPerception {
    pub objects: Vec<Object>,
    pub duration_ms: f64,
}

impl Default for ObjectPerception {
    fn default() -> Self {
        Self {
            objects: vec![],
            duration_ms: 0.0,
        }
    }
}

// ── Constructors ───────────────────────────────────────────────

impl Person {
    #[must_use]
    pub fn new(bbox: BBox, confidence: f32) -> Self {
        Self {
            bbox,
            confidence,
            keypoints: vec![],
            mask: None,
        }
    }

    #[must_use]
    pub fn with_keypoints(mut self, kp: Vec<Keypoint>) -> Self {
        self.keypoints = kp;
        self
    }

    #[must_use]
    pub fn with_mask(mut self, m: SegmentMask) -> Self {
        self.mask = Some(m);
        self
    }
}

impl Object {
    #[must_use]
    pub fn new(bbox: BBox, confidence: f32, class_name: String, class_id: u32) -> Self {
        Self {
            bbox,
            confidence,
            class_name,
            class_id,
            keypoints: vec![],
            mask: None,
        }
    }
}

// ── Channel → legacy conversion ────────────────────────────────

impl From<&PersonPerception> for PerceptionResult {
    fn from(pp: &PersonPerception) -> Self {
        let mut det = PerceptionResult::default();
        for p in &pp.persons {
            det.bboxes.push(p.bbox);
            if !p.keypoints.is_empty() {
                det.keypoints.push(p.keypoints.clone());
            }
        }
        det.duration_ms = pp.duration_ms;
        det
    }
}

impl From<&ObjectPerception> for PerceptionResult {
    fn from(op: &ObjectPerception) -> Self {
        let mut det = PerceptionResult::default();
        for o in &op.objects {
            det.bboxes.push(o.bbox);
            det.detections.push(Detection {
                bbox: [
                    o.bbox.x as f32,
                    o.bbox.y as f32,
                    o.bbox.w as f32,
                    o.bbox.h as f32,
                ],
                conf: o.confidence,
                class_id: o.class_id,
                class_name: o.class_name.clone(),
            });
            if !o.keypoints.is_empty() {
                det.keypoints.push(o.keypoints.clone());
            }
        }
        det.duration_ms = op.duration_ms;
        det
    }
}
