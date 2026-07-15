//! Drain `/Entity` and detect edge proximity.

use crate::config::BedRoiConfig;
use crate::geometry::{detect_edge_proximity, EdgePosition};
use mana_bus::SliceSubscriber;
use mana_clinical_gating::{first_poi_or_person_bbox, PoiSelection};
use mana_pulse::CounterHandle;
use mana_types::entity::EntityBatchV1;

pub const MAX_DRAIN_ENTITY: usize = 8;

#[derive(Debug, Default)]
pub struct EntityDrainResult {
    pub got_data: bool,
    pub edge: EdgePosition,
    /// FMEA-012: `true` when a POI-role entity was found; `false` when the
    /// selection fell back to the first person (no POI role data or no POI
    /// entity in the batch). Surfaces the blind spot to the counter system.
    pub poi_matched: bool,
}

pub fn drain_entity_edge(
    sub: &SliceSubscriber,
    min_confidence: f32,
    require_poi: bool,
    bed_roi: BedRoiConfig,
    edge_margin_px: u32,
    entity_frames: &CounterHandle,
    poi_fallback: &CounterHandle,
) -> EntityDrainResult {
    let mut got_data = false;
    let mut edge = EdgePosition::None;
    let mut poi_matched = false;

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
        got_data = true;

        let (best, selection) = first_poi_or_person_bbox(batch, min_confidence, require_poi);

        match selection {
            PoiSelection::PoiMatched => {
                poi_matched = true;
            }
            PoiSelection::FallbackPerson => {
                poi_fallback.inc();
            }
            PoiSelection::None => {}
        }

        if let Some((px, py, pw, ph, _conf)) = best {
            edge = detect_edge_proximity(px, py, pw, ph, bed_roi, edge_margin_px);
            if edge != EdgePosition::None {
                poi_matched = match selection {
                    PoiSelection::PoiMatched => true,
                    _ => poi_matched,
                };
                break;
            }
        }
    }

    EntityDrainResult {
        got_data,
        edge,
        poi_matched,
    }
}
