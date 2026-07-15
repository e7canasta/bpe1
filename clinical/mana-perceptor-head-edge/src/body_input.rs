//! Drain `/Body` and extract the first valid Head part.

use crate::geometry::{detect_head_edge, EdgePosition};
use mana_bus::SliceSubscriber;
use mana_pulse::CounterHandle;
use mana_types::staging::body::{BodyBatchV1, PartId};

pub const MAX_DRAIN_BODY: usize = 8;

#[derive(Debug, Default)]
pub struct BodyDrainResult {
    pub got_data: bool,
    pub edge: EdgePosition,
}

pub fn drain_body_head_edge(
    sub: &SliceSubscriber,
    min_confidence: f32,
    roi_norm: [f32; 4],
    margin_norm: f32,
    body_frames: &CounterHandle,
) -> BodyDrainResult {
    let mut got_data = false;
    let mut edge = EdgePosition::None;

    for _ in 0..MAX_DRAIN_BODY {
        let sample = match sub.receive() {
            Ok(Some(s)) => s,
            Ok(None) => break,
            Err(e) => {
                tracing::warn!(error = %e, "/Body receive error");
                break;
            }
        };
        let payload = sample.payload();
        let batch: &BodyBatchV1 = match bytemuck::try_from_bytes(payload) {
            Ok(b) => b,
            Err(e) => {
                tracing::warn!(error = %e, "/Body cast failed");
                continue;
            }
        };
        body_frames.inc();
        got_data = true;

        for entry in batch.valid_entries() {
            let head = &entry.parts[PartId::Head as usize];
            if head.age_ms == u32::MAX || head.confidence < min_confidence {
                continue;
            }
            if let Some((hx, hy)) = head.point_xy() {
                edge = detect_head_edge(hx, hy, roi_norm, margin_norm);
                if edge != EdgePosition::None {
                    return BodyDrainResult { got_data, edge };
                }
            }
        }
    }

    BodyDrainResult { got_data, edge }
}
