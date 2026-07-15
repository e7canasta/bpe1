//! mana-track/src/tracker/body/mhp.rs — MhpEstimator (C3)
//!
//! Multi-Human Parsing estimator — fuses anatomical regions from an MHP model
//! (or derived from the mask + prior when no model is present) with the
//! keypoint-based estimates to boost confidence when independent sources agree.
//!
//! Acto 2 (design doc §03-mhp-composite-to-unified):
//!   BodyEstimators gains an optional MhpEstimator that, for each track:
//!   1. Produces per-part anatomical regions (BBox/region) from mask + priors
//!   2. Checks keypoint-based point estimates against those regions
//!   3. When keypoint falls inside the anatomical region → confidence boost
//!      (two independent sources agree on the part's location)
//!
//! The MhpEstimator is a confidence-refinement layer, not a position estimator.
//! It does NOT change the Kalman or the point position — it only adjusts
//! confidence based on multi-source agreement. This keeps the Kalman tracks
//! deterministic while adding the fusion signal that future perceptors consume.

use mana_types::staging::body::{BodyPartV1, PartId};

use super::super::Track;
use super::bed_zone::BedZone;
use super::PART_COUNT;
use crate::kalman::KalmanFilter;

#[derive(Debug, Clone)]
pub struct MhpConfig {
    /// When a keypoint estimate falls inside its MHP-derived region, multiply
    /// confidence by this factor (clamped to 1.0). Default 1.15 — modest
    /// boost reflecting two-source agreement.
    pub fusion_boost: f32,
    /// Head occupies this fraction of the entity bbox height (top portion).
    pub head_height_ratio: f32,
    /// Torso occupies this fraction of the entity bbox height (below head).
    pub torso_height_ratio: f32,
}

#[derive(Debug, Clone)]
pub struct MhpEstimator {
    bed_zone: BedZone,
    config: MhpConfig,
}

impl MhpEstimator {
    pub fn new(bed_zone: &BedZone, config: MhpConfig) -> Self {
        Self {
            bed_zone: bed_zone.clone(),
            config,
        }
    }

    /// Refine confidence of keypoint-based estimates using anatomical regions
    /// derived from the person mask + bed geometry.
    ///
    /// For each populated part, a region is derived from the available data
    /// (mask bounds split by anatomical ratios). If the keypoint position falls
    /// inside, confidence is boosted — two independent sources agree.
    #[allow(private_interfaces)]
    pub(crate) fn refine<K: KalmanFilter>(
        &self,
        parts: &mut [BodyPartV1; PART_COUNT],
        track: &Track<K>,
        frame_w: u32,
        frame_h: u32,
    ) {
        let entity_bbox = (
            track.kalman.cx(),
            track.kalman.cy(),
            track.last_w,
            track.last_h,
        );
        let mask_info = track.mask_info();

        for part in parts.iter_mut() {
            if part.age_ms == u32::MAX {
                continue;
            }

            let part_id = PartId::from_u8(part.part_id);
            let Some(part_id) = part_id else { continue };

            let region = self.derive_part_region(part_id, entity_bbox, mask_info, frame_w, frame_h);

            if let Some((rx, ry, rw, rh)) = region {
                if let Some((px, py)) = part.point_xy() {
                    if Self::point_in_bbox_cxcy(px, py, rx, ry, rw, rh) {
                        let boost = part.confidence * self.config.fusion_boost;
                        part.confidence = boost.clamp(0.0, 1.0);
                    }
                }
            }
        }
    }

    /// Derive an anatomical region (BBox) for the given body part from available
    /// data: entity bbox + person mask + bed geometry.
    ///
    /// When a segmentation mask is present, it's the primary source —
    /// anatomically split into head/torso/limb quadrants. Without a mask,
    /// the entity bbox provides fallback regions.
    fn derive_part_region(
        &self,
        part_id: PartId,
        entity_bbox: (f32, f32, f32, f32),
        mask_info: Option<super::super::MaskInfo>,
        frame_w: u32,
        frame_h: u32,
    ) -> Option<(f32, f32, f32, f32)> {
        let (ecx, ecy, ew, eh) = entity_bbox;

        if let Some(mask) = mask_info {
            if frame_w > 0 && frame_h > 0 && mask.width > 0 && mask.height > 0 {
                let mcx = (mask.offset_x as f32 + mask.width as f32 * 0.5) / frame_w as f32;
                let mcy = (mask.offset_y as f32 + mask.height as f32 * 0.5) / frame_h as f32;
                let mw = mask.width as f32 / frame_w as f32;
                let mh = mask.height as f32 / frame_h as f32;

                return self.region_from_mask(part_id, mcx, mcy, mw, mh);
            }
        }

        self.region_from_entity_bbox(part_id, ecx, ecy, ew, eh)
    }

    /// Split the person mask into anatomical quadrants oriented by bed geometry.
    ///
    /// The headboard direction defines the body axis (head→feet), and the
    /// perpendicular direction splits left/right. This works regardless of
    /// camera rotation — the bed zone anchors the anatomical coordinate frame.
    fn region_from_mask(
        &self,
        part_id: PartId,
        mcx: f32,
        mcy: f32,
        mw: f32,
        mh: f32,
    ) -> Option<(f32, f32, f32, f32)> {
        let (head_dx, head_dy) = self.bed_zone.toward_headboard();
        // Perpendicular in screen coords — screen-y is down, so 90° CCW
        // rotation of (dx, dy) for "anatomical left" is (dy, -dx).
        let left_dx = head_dy;
        let left_dy = -head_dx;

        let qh = mh * self.config.head_height_ratio;
        let qw = mw * 0.4;

        let head_off = mh * 0.38;
        let limb_up = mh * 0.12;
        let limb_down = mh * 0.25;

        // Offsets in bed-anatomical frame:
        //   ox = along left axis (+ → anatomical left)
        //   oy = along headboard axis (+ → toward headboard, − → toward footboard)
        let (ox, oy) = match part_id {
            PartId::Head => (0.0, head_off),
            PartId::Torso => (0.0, 0.0),
            PartId::HandL => (mw * 0.25, limb_up),
            PartId::HandR => (-mw * 0.25, limb_up),
            PartId::FootL => (mw * 0.20, -limb_down),
            PartId::FootR => (-mw * 0.20, -limb_down),
        };

        // Rotate offset by bed orientation: ox along left axis, oy along head axis
        let cx = mcx + left_dx * ox + head_dx * oy;
        let cy = mcy + left_dy * ox + head_dy * oy;

        let (w, h) = match part_id {
            PartId::Head => (mw * 0.4, qh),
            PartId::Torso => (mw * 0.7, mh * self.config.torso_height_ratio),
            PartId::HandL | PartId::HandR => (qw, mh * 0.35),
            PartId::FootL | PartId::FootR => (qw, mh * 0.40),
        };

        Some((cx, cy, w, h))
    }

    /// Fallback: split the entity bbox into anatomical quadrants oriented
    /// by bed geometry (same coordinate frame as the mask-based split).
    fn region_from_entity_bbox(
        &self,
        part_id: PartId,
        ecx: f32,
        ecy: f32,
        ew: f32,
        eh: f32,
    ) -> Option<(f32, f32, f32, f32)> {
        let (head_dx, head_dy) = self.bed_zone.toward_headboard();
        // Perpendicular in screen coords — screen-y is down, so 90° CCW
        // rotation of (dx, dy) for "anatomical left" is (dy, -dx).
        let left_dx = head_dy;
        let left_dy = -head_dx;

        let head_off = eh * 0.38;

        // Offsets in bed-anatomical frame:
        //   ox = along left axis (+ → anatomical left)
        //   oy = along headboard axis (+ → toward headboard, − → toward footboard)
        let (ox, oy) = match part_id {
            PartId::Head => (0.0, head_off),
            PartId::Torso => (0.0, 0.0),
            PartId::HandL => (ew * 0.22, eh * 0.08),
            PartId::HandR => (-ew * 0.22, eh * 0.08),
            PartId::FootL => (ew * 0.18, -eh * 0.20),
            PartId::FootR => (-ew * 0.18, -eh * 0.20),
        };

        let cx = ecx + left_dx * ox + head_dx * oy;
        let cy = ecy + left_dy * ox + head_dy * oy;

        let (w, h) = match part_id {
            PartId::Head => (ew * 0.35, eh * self.config.head_height_ratio),
            PartId::Torso => (ew * 0.60, eh * self.config.torso_height_ratio),
            PartId::HandL | PartId::HandR => (ew * 0.30, eh * 0.35),
            PartId::FootL | PartId::FootR => (ew * 0.25, eh * 0.40),
        };

        Some((cx, cy, w, h))
    }

    /// Check if point (px, py) falls inside a BBox centered at (cx, cy)
    /// with dimensions (w, h), inclusive on all edges.
    #[inline]
    fn point_in_bbox_cxcy(px: f32, py: f32, cx: f32, cy: f32, w: f32, h: f32) -> bool {
        let hw = w * 0.5;
        let hh = h * 0.5;
        px >= cx - hw && px <= cx + hw && py >= cy - hh && py <= cy + hh
    }
}
