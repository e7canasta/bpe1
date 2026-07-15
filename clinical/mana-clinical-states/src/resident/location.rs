//! LocationResolver — spatial reasoning for resident position.
//!
//! Determines whether a resident is in bed, on floor, in a chair, etc.
//! based on bounding-box overlap with the bed ROI.

use crate::roi::RoiDef;
use crate::{BBox, Location, Posture};

/// Determine the resident's location based on bbox and bed_roi overlap.
///
/// When the bbox overlaps the bed ROI:
/// - Lying → InBed
/// - Sitting → SittingOnBed
/// - Other → Unknown
///
/// When the bbox does NOT overlap the bed ROI:
/// - Lying → OnFloor (potential fall)
/// - Sitting → InChair
/// - Other → Unknown
///
/// Public: the HSM engine adapter uses this for DRY spatial reasoning.
pub fn spatial_location(bbox: &BBox, posture: Posture, bed_roi: &RoiDef) -> Location {
    if bboxes_overlap(bbox, bed_roi) {
        match posture {
            Posture::Lying => Location::InBed,
            Posture::Sitting => Location::SittingOnBed,
            _ => Location::Unknown,
        }
    } else {
        match posture {
            Posture::Lying => Location::OnFloor,
            Posture::Sitting => Location::InChair,
            _ => Location::Unknown,
        }
    }
}

/// Check whether two axis-aligned rectangles overlap.
///
/// Delegates to the shared [`super::super::aabb_overlap`].
pub(crate) fn bboxes_overlap(bbox: &BBox, roi: &RoiDef) -> bool {
    if roi.w == 0 || roi.h == 0 {
        tracing::warn!(
            "roi {} has zero area ({}x{}) — skipping overlap check",
            roi.id,
            roi.w,
            roi.h
        );
        return false;
    }
    let ri = BBox {
        x: roi.x,
        y: roi.y,
        w: roi.w,
        h: roi.h,
        conf: 0.0,
    };
    super::super::aabb_overlap(bbox, &ri)
}

// ── Tests ────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::roi::{RoiDef, RoiKind};

    fn bed_roi() -> RoiDef {
        RoiDef {
            id: "bed_0".into(),
            camera: "main".into(),
            kind: RoiKind::Bed,
            x: 50,
            y: 50,
            w: 200,
            h: 300,
            polygon: None,
        }
    }

    #[test]
    fn lying_in_bed_roi_is_in_bed() {
        let bbox = BBox {
            x: 100,
            y: 200,
            w: 180,
            h: 60,
            conf: 0.9,
        };
        let roi = bed_roi();
        assert_eq!(
            spatial_location(&bbox, Posture::Lying, &roi),
            Location::InBed
        );
    }

    #[test]
    fn sitting_in_bed_roi_is_sitting_on_bed() {
        let bbox = BBox {
            x: 100,
            y: 100,
            w: 100,
            h: 120,
            conf: 0.9,
        };
        let roi = bed_roi();
        assert_eq!(
            spatial_location(&bbox, Posture::Sitting, &roi),
            Location::SittingOnBed
        );
    }

    #[test]
    fn lying_outside_bed_is_on_floor() {
        let bbox = BBox {
            x: 500,
            y: 500,
            w: 180,
            h: 60,
            conf: 0.9,
        };
        let roi = bed_roi();
        assert_eq!(
            spatial_location(&bbox, Posture::Lying, &roi),
            Location::OnFloor
        );
    }

    #[test]
    fn sitting_outside_bed_is_in_chair() {
        let bbox = BBox {
            x: 500,
            y: 500,
            w: 100,
            h: 120,
            conf: 0.9,
        };
        let roi = bed_roi();
        assert_eq!(
            spatial_location(&bbox, Posture::Sitting, &roi),
            Location::InChair
        );
    }
}
