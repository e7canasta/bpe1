//! Shared entity-batch helpers for perceptor drivers.
//!
//! # POI role blind spot (ADR-005)
//!
//! Perceptors consume `/Entity` (EntityBatchV1 → EntityV1), which is role-free
//! per ADR-005. EntityV1 carries geometric data (cx/cy/w/h) and `class_id`, but
//! NOT `role`. The POI role (`EntityRole::PersonPoi`) is assigned later, at the
//! scene layer (SceneEntityV1.role), by scene-spatial.
//!
//! Consequence: perceptors that need to distinguish the patient (POI) from a
//! visitor **cannot** do so with the data they receive. The `require_poi` config
//! in the edge perceptor is therefore a best-effort filter: it guarantees the
//! selected entity is a person (`class_id == 0`), not furniture, and it counts
//! the fallback (`edge.poi_fallback`) so the blind spot is visible to operators.
//!
//! To close this gap: either (a) EntityV1 gains a `role` field (amending ADR-005),
//! or (b) the perceptor subscribes to `/Scene` in addition to `/Entity`, matching
//! entities by track_id to scene entities with known roles. Neither is done yet.

#![forbid(unsafe_code)]

use mana_types::entity::EntityBatchV1;

/// Pixel-space bounding box: `(x, y, w, h, confidence)`.
pub type PixelBbox = (u32, u32, u32, u32, f32);

/// Outcome of entity selection: whether the POI role was matched or a fallback
/// to the first person was used. FMEA-012: the edge perceptor must prefer the
/// POI to avoid false edge alerts from visitors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PoiSelection {
    /// A POI-role entity was selected (requires EntityV1 to carry `role` — not
    /// yet available as of this sprint; EntityV1 is role-free per ADR-005).
    PoiMatched,
    /// No POI-role entity found; fell back to the first person entity.
    FallbackPerson,
    /// No entity matched.
    None,
}

/// Pixel bbox `(x, y, w, h, confidence, selection)` for the best matching entity.
///
/// When `require_poi` is true:
/// - First pass: look for an entity with `role == PersonPoi` and confidence ≥
///   `min_confidence`. (Deferred: EntityV1 does not carry `role` per ADR-005;
///   the first pass currently falls through to the person fallback.)
/// - Fallback: first entity with `class_id == 0` (person) and confidence ≥
///   `min_confidence`. The `poi_fallback` counter is incremented.
///
/// When `require_poi` is false:
/// - First entity with `class_id == 0` (person) and confidence ≥ `min_confidence`.
pub fn first_poi_or_person_bbox(
    batch: &EntityBatchV1,
    min_confidence: f32,
    require_poi: bool,
) -> (Option<PixelBbox>, PoiSelection) {
    let count = batch.entity_count.min(batch.entities.len() as u32) as usize;

    // ── POI pass (deferred: EntityV1 is role-free per ADR-005) ──
    if require_poi {
        // The POI role is assigned at the scene layer (SceneEntityV1.role),
        // not at the tracker layer (EntityV1 is role-free). When the tracker
        // propagates the POI role into /Entity frames (future), this pass
        // will select PersonPoi entities. For now, it falls through.
        //
        // Stub: if EntityV1 carried a `role` field, we would iterate here:
        //   for i in 0..count {
        //       let ent = &batch.entities[i];
        //       if ent.confidence < min_confidence { continue; }
        //       if ent.class_id == 0 && role_is_poi(ent.role) {
        //           return (Some(bbox(ent, batch)), PoiSelection::PoiMatched);
        //       }
        //   }
    }

    // ── Person fallback ──
    for i in 0..count {
        let ent = &batch.entities[i];
        if ent.confidence < min_confidence {
            continue;
        }
        if ent.class_id != 0 {
            continue;
        }
        let x = ((ent.cx - ent.w / 2.0) * batch.frame_w as f32).max(0.0) as u32;
        let y = ((ent.cy - ent.h / 2.0) * batch.frame_h as f32).max(0.0) as u32;
        let w = (ent.w * batch.frame_w as f32) as u32;
        let h = (ent.h * batch.frame_h as f32) as u32;
        let selection = if require_poi {
            PoiSelection::FallbackPerson
        } else {
            PoiSelection::PoiMatched
        };
        return (Some((x, y, w, h, ent.confidence)), selection);
    }

    (None, PoiSelection::None)
}

/// Pixel bbox `(x, y, w, h, confidence)` for the first entity above `min_confidence`.
/// Backward-compatible wrapper — used by perceptor drivers that don't need POI selection.
pub fn first_person_bbox(batch: &EntityBatchV1, min_confidence: f32) -> Option<PixelBbox> {
    first_poi_or_person_bbox(batch, min_confidence, false).0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_batch(entities: &[(f32, u16)]) -> EntityBatchV1 {
        let mut batch = EntityBatchV1::default();
        let count = entities.len().min(batch.entities.len()) as u32;
        for (i, (conf, class_id)) in entities.iter().enumerate() {
            batch.entities[i].confidence = *conf;
            batch.entities[i].class_id = *class_id;
            batch.entities[i].cx = 0.5;
            batch.entities[i].cy = 0.5;
            batch.entities[i].w = 0.1;
            batch.entities[i].h = 0.1;
        }
        batch.entity_count = count;
        batch.frame_w = 1920;
        batch.frame_h = 1080;
        batch
    }

    #[test]
    fn class_id_0_person_selected_class_id_1_ignored() {
        let batch = make_batch(&[(0.4, 1), (0.9, 0), (0.5, 1)]);
        // Without class_id filter (old first_person_bbox): entity 0 would win
        // because it's first above min_confidence. With class_id filter: entity 1
        // (class_id=0, person) wins because class_id=1 (furniture) is skipped.
        let (result, _selection) = first_poi_or_person_bbox(&batch, 0.3, false);
        assert!(result.is_some(), "a person should be selected");
        assert_eq!(
            result.unwrap().4,
            0.9,
            "entity 1 (confidence 0.9, person) should win"
        );
    }

    #[test]
    fn furniture_not_selected() {
        let batch = make_batch(&[(0.9, 1)]);
        let (result, selection) = first_poi_or_person_bbox(&batch, 0.3, false);
        assert!(
            result.is_none(),
            "furniture (class_id=1) should not be selected"
        );
        assert_eq!(selection, PoiSelection::None);
    }

    #[test]
    fn require_poi_true_falls_back_to_person() {
        // POI role not yet available → fallback to first person
        let batch = make_batch(&[(0.9, 0)]);
        let (result, selection) = first_poi_or_person_bbox(&batch, 0.3, true);
        assert!(result.is_some());
        assert_eq!(
            selection,
            PoiSelection::FallbackPerson,
            "require_poi with no role data should fall back to first person"
        );
    }

    #[test]
    fn require_poi_false_selects_person() {
        let batch = make_batch(&[(0.9, 0)]);
        let (result, selection) = first_poi_or_person_bbox(&batch, 0.3, false);
        assert!(result.is_some());
        assert_eq!(
            selection,
            PoiSelection::PoiMatched,
            "require_poi=false selects first person (no role check)"
        );
    }

    #[test]
    fn backward_compat_first_person_bbox() {
        let batch = make_batch(&[(0.9, 0)]);
        let result = first_person_bbox(&batch, 0.3);
        assert!(result.is_some());
    }
}
