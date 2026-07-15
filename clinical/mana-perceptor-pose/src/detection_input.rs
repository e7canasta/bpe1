//! Drain `/Detection` bbox fallback for posture classification.

use mana_bus::SliceSubscriber;
use mana_clinical_states::BBox;
use mana_pulse::CounterHandle;
use mana_types::detection::DetectionBatchV1;

pub const MAX_DRAIN_DETECTION: usize = 8;

pub fn bbox_from_detection(
    det: &mana_types::detection::DetectionV1,
    frame_w: f32,
    frame_h: f32,
) -> BBox {
    let x = ((det.cx - det.w / 2.0) * frame_w).max(0.0) as u32;
    let y = ((det.cy - det.h / 2.0) * frame_h).max(0.0) as u32;
    let w = (det.w * frame_w) as u32;
    let h = (det.h * frame_h) as u32;
    BBox {
        x,
        y,
        w,
        h,
        conf: det.confidence,
    }
}

pub fn extract_from_detection(
    batch: &DetectionBatchV1,
    min_confidence: f32,
    frame_w: u32,
    frame_h: u32,
) -> Option<BBox> {
    for i in 0..batch.count.min(batch.detections.len() as u32) as usize {
        let det = &batch.detections[i];
        if det.class_id != 0 || det.confidence < min_confidence {
            continue;
        }
        return Some(bbox_from_detection(det, frame_w as f32, frame_h as f32));
    }
    None
}

pub fn drain_detection(
    sub: &mut SliceSubscriber,
    min_confidence: f32,
    frame_width: u32,
    frame_height: u32,
    detect_frames: &CounterHandle,
) -> Option<BBox> {
    let mut best: Option<BBox> = None;
    for _ in 0..MAX_DRAIN_DETECTION {
        let sample = match sub.receive() {
            Ok(Some(s)) => s,
            Ok(None) => break,
            Err(e) => {
                tracing::warn!(error = %e, "/Detection receive error");
                break;
            }
        };
        let payload = sample.payload();
        let batch: &DetectionBatchV1 = match bytemuck::try_from_bytes(payload) {
            Ok(b) => b,
            Err(e) => {
                tracing::warn!(error = %e, "/Detection cast failed");
                continue;
            }
        };
        detect_frames.inc();
        if let Some(bbox) = extract_from_detection(batch, min_confidence, frame_width, frame_height)
        {
            best = Some(bbox);
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn max_drain_detection_is_bounded() {
        assert!(MAX_DRAIN_DETECTION > 0);
        assert!(MAX_DRAIN_DETECTION <= 64);
    }
}
