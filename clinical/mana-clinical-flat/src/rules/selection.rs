//! Best person selection for clinical evaluation
//!
//! Priority: PersonPoi > non-POI, then by confidence (descending).
//! NaN confidence is filtered out — a NaN entity is not a valid person (FMEA-005).

use mana_types::scene_msg::{EntityRole, SceneEntityV1};

/// Find the best person entity: prefer PersonPoi role, then highest confidence.
///
/// Priority: PersonPoi > non-POI, then by confidence (descending).
/// NaN confidence is filtered out — a NaN entity is not a valid person.
/// (FMEA-005)
pub(crate) fn best_scene_person(entities: &[SceneEntityV1]) -> Option<&SceneEntityV1> {
    entities
        .iter()
        .filter(|e| e.class_id == 0 && e.confidence.is_finite())
        .max_by(|a, b| {
            let a_poi = EntityRole::from_u8(a.role) == EntityRole::PersonPoi;
            let b_poi = EntityRole::from_u8(b.role) == EntityRole::PersonPoi;
            match (a_poi, b_poi) {
                (true, false) => std::cmp::Ordering::Greater,
                (false, true) => std::cmp::Ordering::Less,
                _ => a
                    .confidence
                    .partial_cmp(&b.confidence)
                    .unwrap_or(std::cmp::Ordering::Equal),
            }
        })
}

/// Check if the given person entity has the PersonPoi role (PoiLock confirmed).
#[inline]
pub(crate) fn is_poi(entity: &SceneEntityV1) -> bool {
    EntityRole::from_u8(entity.role) == EntityRole::PersonPoi
}

/// Count persons in the scene and check for suppressed (non-POI) visitors.
/// Returns (total_persons, visitor_present).
pub(crate) fn count_visitors(entities: &[SceneEntityV1]) -> (usize, bool) {
    let mut person_count = 0;
    let mut has_suppressed = false;
    for e in entities {
        if e.class_id == 0 {
            person_count += 1;
            let role = EntityRole::from_u8(e.role);
            if role == EntityRole::PersonSuppressed {
                has_suppressed = true;
            }
        }
    }
    (person_count, has_suppressed)
}
