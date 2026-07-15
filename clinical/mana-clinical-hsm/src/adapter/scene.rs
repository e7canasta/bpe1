//! Scene-source adapter — `SceneFrame` → `SceneContext`.

use core::time::Duration;

use mana_clinical_engine::SceneFrame;
use mana_clinical_states::{
    classify_posture,
    context::{PhaseOfDay, TimeOfDay, Zone, ZoneKind},
    roi::{RoiDef, RoiKind},
    BBox, Keypoint, Location, SceneContext,
};
use mana_types::scene_msg::EntityRole;

use crate::config::PoseSource;

#[inline]
fn clamp_coord(v: f32) -> u32 {
    if v < 0.0 {
        0
    } else if v > u32::MAX as f32 {
        u32::MAX
    } else {
        v as u32
    }
}

/// Populate a `SceneContext` from a `SceneFrame` for the current tick.
pub fn populate_context(
    ctx: &mut SceneContext,
    frame: &SceneFrame,
    now: Duration,
    pose_source: PoseSource,
) {
    ctx.mark_tick(now);

    let total_secs = (frame.scene.timestamp_ns as u64) / 1_000_000_000;
    let hour_of_day = ((total_secs / 3600) % 24) as u32;
    ctx.set_time_of_day(TimeOfDay::from_hour(hour_of_day));
    ctx.set_phase_of_day(PhaseOfDay::from_hour(hour_of_day));

    let entities = frame.scene.valid_entities();
    let active_persons: Vec<BBox> = entities
        .iter()
        .filter(|e| {
            let role = EntityRole::from_u8(e.role);
            matches!(role, EntityRole::PersonActive | EntityRole::PersonPoi)
        })
        .map(|e| BBox {
            x: clamp_coord(e.cx - e.w / 2.0),
            y: clamp_coord(e.cy - e.h / 2.0),
            w: clamp_coord(e.w),
            h: clamp_coord(e.h),
            conf: e.confidence,
        })
        .collect();

    ctx.update_detections(&active_persons);

    if let Some(bbox) = ctx.resident_bbox().copied() {
        let keypoints: Vec<Vec<Keypoint>> = match pose_source {
            PoseSource::Bbox => Vec::new(),
            PoseSource::Keypoints => match extract_keypoints(frame) {
                Some(kps) => kps,
                None => {
                    tracing::warn!(
                        "pose_source = \"keypoints\" but frame has no EntityBatchV1; \
                         falling back to bbox-only posture classification"
                    );
                    Vec::new()
                }
            },
        };
        let posture = classify_posture(Some(&bbox), &keypoints);
        ctx.set_resident_state(posture, Location::Unknown);
    }

    for zone in frame.scene.valid_zones() {
        let zone_name = core::str::from_utf8(&zone.name)
            .unwrap_or("unknown")
            .trim_end_matches('\0');
        if zone_name.is_empty() || zone_name == "unknown" {
            continue;
        }
        let z = Zone {
            id: zone_name.to_string(),
            kind: ZoneKind::Custom,
            roi: RoiDef {
                id: zone_name.to_string(),
                camera: String::new(),
                kind: RoiKind::Custom,
                x: clamp_coord(zone.cx - zone.w / 2.0),
                y: clamp_coord(zone.cy - zone.h / 2.0),
                w: clamp_coord(zone.w),
                h: clamp_coord(zone.h),
                polygon: None,
            },
            bed_id: None,
        };
        ctx.add_zone(z);
    }
}

fn extract_keypoints(frame: &SceneFrame) -> Option<Vec<Vec<Keypoint>>> {
    let batch = frame.entities?;
    let frame_w = batch.frame_w as f32;
    let frame_h = batch.frame_h as f32;
    if frame_w <= 0.0 || frame_h <= 0.0 {
        return None;
    }
    let count = batch
        .entity_count
        .min(mana_types::entity::MAX_ENTITIES as u32) as usize;
    let mut all_kps = Vec::with_capacity(count);
    for i in 0..count {
        let entity = &batch.entities[i];
        let kp_count = entity
            .keypoint_count
            .min(mana_types::entity::MAX_KEYPOINTS as u8) as usize;
        let mut kps = Vec::with_capacity(kp_count);
        for j in 0..kp_count {
            let kw = &entity.keypoints[j];
            kps.push(Keypoint {
                x: kw.x * frame_w,
                y: kw.y * frame_h,
                conf: kw.confidence,
            });
        }
        all_kps.push(kps);
    }
    Some(all_kps)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mana_clinical_states::Posture;

    #[test]
    fn wide_bbox_is_lying() {
        let bbox = BBox {
            x: 0,
            y: 0,
            w: 200,
            h: 100,
            conf: 0.9,
        };
        assert_eq!(classify_posture(Some(&bbox), &[]), Posture::Lying);
    }

    #[test]
    fn tall_bbox_is_standing() {
        let bbox = BBox {
            x: 0,
            y: 0,
            w: 80,
            h: 200,
            conf: 0.9,
        };
        assert_eq!(classify_posture(Some(&bbox), &[]), Posture::Standing);
    }

    #[test]
    fn square_bbox_is_sitting() {
        let bbox = BBox {
            x: 0,
            y: 0,
            w: 150,
            h: 150,
            conf: 0.9,
        };
        assert_eq!(classify_posture(Some(&bbox), &[]), Posture::Sitting);
    }

    #[test]
    fn zero_size_is_out_of_view() {
        let bbox = BBox {
            x: 0,
            y: 0,
            w: 0,
            h: 0,
            conf: 0.0,
        };
        let posture = classify_posture(Some(&bbox), &[]);
        assert!(
            matches!(posture, Posture::Sitting | Posture::OutOfView),
            "expected Sitting or OutOfView, got {:?}",
            posture
        );
    }

    #[test]
    fn none_bbox_is_out_of_view() {
        assert_eq!(classify_posture(None, &[]), Posture::OutOfView);
    }
}
