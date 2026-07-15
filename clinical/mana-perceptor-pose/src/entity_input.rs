//! Drain `/Entity` for posture classification input.

use mana_bus::SliceSubscriber;
use mana_clinical_states::{BBox, Keypoint};
use mana_pulse::CounterHandle;
use mana_types::entity::EntityBatchV1;

pub const MAX_DRAIN_ENTITY: usize = 8;

pub fn extract_from_entity(
    batch: &EntityBatchV1,
    min_confidence: f32,
) -> Option<(BBox, Vec<Keypoint>)> {
    for i in 0..batch.entity_count.min(batch.entities.len() as u32) as usize {
        let ent = &batch.entities[i];
        if ent.confidence < min_confidence {
            continue;
        }
        let bbox = BBox {
            x: ((ent.cx - ent.w / 2.0) * batch.frame_w as f32).max(0.0) as u32,
            y: ((ent.cy - ent.h / 2.0) * batch.frame_h as f32).max(0.0) as u32,
            w: (ent.w * batch.frame_w as f32) as u32,
            h: (ent.h * batch.frame_h as f32) as u32,
            conf: ent.confidence,
        };
        let keypoints: Vec<Keypoint> = ent.keypoints[..ent.keypoint_count.min(17) as usize]
            .iter()
            .map(|kp| Keypoint {
                x: kp.x,
                y: kp.y,
                conf: kp.confidence,
            })
            .collect();
        return Some((bbox, keypoints));
    }
    None
}

pub fn drain_entity(
    sub: &SliceSubscriber,
    min_confidence: f32,
    entity_frames: &CounterHandle,
) -> Option<(BBox, Vec<Keypoint>)> {
    let mut best: Option<(BBox, Vec<Keypoint>)> = None;
    for _ in 0..MAX_DRAIN_ENTITY {
        let sample = match sub.receive() {
            Ok(Some(s)) => s,
            Ok(None) => break,
            Err(e) => {
                tracing::warn!(error = %e, "/Entity receive error");
                break;
            }
        };
        let payload = sample.payload();
        let batch: &EntityBatchV1 = match bytemuck::try_from_bytes(payload) {
            Ok(b) => b,
            Err(e) => {
                tracing::warn!(error = %e, "/Entity cast failed");
                continue;
            }
        };
        entity_frames.inc();
        if let Some(data) = extract_from_entity(batch, min_confidence) {
            best = Some(data);
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn max_drain_entity_is_bounded() {
        assert!(MAX_DRAIN_ENTITY > 0);
        assert!(MAX_DRAIN_ENTITY <= 64);
    }
}
