//! Zone resolution and containment — pure geometry on Mana types
//! =================================================================
//! Mechanism, not policy. These functions know nothing about beds,
//! patients, or clinical rules. They answer one question: "is this
//! entity inside this named zone in this scene frame?"
//!
//! Shared by every crate that needs to resolve zone names to indices
//! or test containment: scene-spatial, clinical, perceptor, viz.
//!
//! ADR-002: zone containment is pre-computed by scene₀ in `zone_indices`.
//! This module only reads those pre-computed indices.

use mana_types::scene_msg::{SceneEntityV1, ZoneV1};

/// Find the zone index for a named zone in the scene frame's zone list.
///
/// Zone names in `ZoneV1` are C-style fixed-width byte arrays. This
/// compares up to the first null byte.
pub fn find_zone_index(zones: &[ZoneV1], name: &str) -> Option<usize> {
    let needle = name.as_bytes();
    zones.iter().position(|z| {
        let end = z.name.iter().position(|&b| b == 0).unwrap_or(z.name.len());
        &z.name[..end] == needle
    })
}

/// Check if an entity is inside a specific zone (by zone index).
///
/// Zone indices are pre-computed by scene₀ and stored in
/// `SceneEntityV1::zone_indices`. An index >= 256 is always
/// out of range (zone_indices is u8-indexed).
pub fn entity_in_zone(entity: &SceneEntityV1, zone_idx: usize) -> bool {
    if zone_idx >= 256 {
        return false;
    }
    let target = zone_idx as u8;
    entity.zone_indices[..entity.zone_count as usize].contains(&target)
}

/// Is an entity inside the given (optional) zone this frame?
///
/// `None` zone or `None` entity both mean "not inside".
/// This is the ergonomic wrapper — callers pass `find_zone_index` result
/// directly without unwrapping.
#[inline]
pub fn zone_inside(zone_idx: Option<usize>, entity: Option<&SceneEntityV1>) -> bool {
    matches!((zone_idx, entity), (Some(i), Some(e)) if entity_in_zone(e, i))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mana_types::scene_msg::{SceneEntityV1, ZoneV1};

    fn make_zone(name: &str) -> ZoneV1 {
        let mut name_bytes = [0u8; 32];
        let b = name.as_bytes();
        name_bytes[..b.len()].copy_from_slice(b);
        ZoneV1 {
            name: name_bytes,
            ..Default::default()
        }
    }

    fn make_person(_cx: f32, _cy: f32, conf: f32, zones: &[u8]) -> SceneEntityV1 {
        let mut zone_indices = [0u8; 4];
        for (i, &z) in zones.iter().enumerate() {
            zone_indices[i] = z;
        }
        SceneEntityV1 {
            class_id: 0,
            confidence: conf,
            zone_indices,
            zone_count: zones.len() as u8,
            ..Default::default()
        }
    }

    #[test]
    fn finds_zone_by_name() {
        let zones = [make_zone("bed")];
        assert_eq!(find_zone_index(&zones, "bed"), Some(0));
    }

    #[test]
    fn find_zone_missing_returns_none() {
        let zones = [make_zone("bed")];
        assert_eq!(find_zone_index(&zones, "chair"), None);
    }

    #[test]
    fn entity_in_zone_true() {
        let person = make_person(0.0, 0.0, 0.9, &[0u8, 1]);
        assert!(entity_in_zone(&person, 0));
        assert!(entity_in_zone(&person, 1));
        assert!(!entity_in_zone(&person, 2));
    }

    #[test]
    fn zone_inside_none_returns_false() {
        let person = make_person(0.0, 0.0, 0.9, &[0]);
        assert!(!zone_inside(None, Some(&person)));
        assert!(!zone_inside(Some(0), None));
        assert!(!zone_inside(None, None));
    }

    #[test]
    fn zone_inside_person_in_zone_returns_true() {
        let person = make_person(0.0, 0.0, 0.9, &[0]);
        assert!(zone_inside(Some(0), Some(&person)));
    }
}
