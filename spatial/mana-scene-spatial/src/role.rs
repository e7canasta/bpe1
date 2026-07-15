//! mana-scene-spatial/src/role.rs — EntityRole assignment (ADR-005)
//! ==================================================================
//! Scene₀ owns role assignment. The EntityV1 (from /Entity) is role-free.
//! Here we enrich entities with spatial meaning: which zones they're in,
//! and what clinical role they play.
//!
//! ADR-005: EntityRole lives ONLY in SceneEntityV1, never in EntityV1.

use crate::bbox::HasBbox;
use crate::config::{MembershipAnchor, ZoneOverlapMode};
use crate::roi::TriggeringAnchor;
#[cfg(test)]
use mana_types::scene_msg::EntityRole;
use mana_types::scene_msg::{SceneEntityV1, MAX_ZONES};
use mana_types::staging::body::BodyBatchV1;

/// Maximum zone indices per entity (matches SceneEntityV1.zone_indices: [u8; 4]).
const MAX_ZONE_INDICES: usize = 4;

/// Map a config anchor (policy) to the geometric anchor (mechanism).
fn to_trigger_anchor(a: MembershipAnchor) -> TriggeringAnchor {
    match a {
        MembershipAnchor::Center => TriggeringAnchor::Center,
        MembershipAnchor::TopLeft => TriggeringAnchor::TopLeft,
        MembershipAnchor::TopRight => TriggeringAnchor::TopRight,
        MembershipAnchor::BottomLeft => TriggeringAnchor::BottomLeft,
        MembershipAnchor::BottomRight => TriggeringAnchor::BottomRight,
    }
}

/// Which zones each entity is in (by zone index, into the ordered zones list).
///
/// Membership = (any configured anchor inside the zone) OR (overlap ≥ threshold
/// under `mode`). Returns a fixed-size stack array + count.
fn zone_membership<T: HasBbox>(
    entity: &T,
    zones: &[crate::roi::Zone],
    anchors: &[TriggeringAnchor],
    mode: ZoneOverlapMode,
    overlap_threshold: f32,
    out: &mut [u8; MAX_ZONE_INDICES],
) -> usize {
    let mut count = 0;
    for (idx, zone) in zones.iter().enumerate() {
        if idx >= MAX_ZONES {
            break;
        }
        let in_zone = (!anchors.is_empty() && zone.anchor_contains(entity, anchors))
            || (overlap_threshold > 0.0 && zone.overlaps_mode(entity, mode, overlap_threshold));
        if in_zone && count < MAX_ZONE_INDICES {
            out[count] = idx as u8;
            count += 1;
        }
    }
    count
}

/// Assign an EntityRole to an entity based on zone membership (P2 baseline).
///
/// Kept for tests. Production code uses
/// [`crate::poi_lock::assign_role_with_poi_lock`] for P3+ PoiLock integration.
#[cfg(test)]
fn assign_role<T: HasBbox>(entity: &T, zone_indices: &[u8]) -> EntityRole {
    if entity.class_id() != 0 {
        return EntityRole::Furniture;
    }
    if zone_indices.is_empty() {
        EntityRole::PersonActive
    } else {
        EntityRole::PersonPoi
    }
}

/// Build the full SceneMsgV1 from a batch of EntityV1 and configured zones.
///
/// `entities` — valid EntityV1 slice from the /Entity batch.
/// `fid` / `ts` — frame_id and timestamp_ns from the EntityBatchV1 header.
/// `zones` — the ordered zone slice.
/// `source_id` — stream/camera identifier (from config).
/// `person_count` — how many person entities are present.
// P3.2: PoiLock — scene₀ now controls PersonPoi vs PersonSuppressed.
#[allow(clippy::too_many_arguments)]
pub fn build_scene_msg(
    entities: &[mana_types::entity::EntityV1],
    fid: u64,
    ts: i64,
    zones: &[crate::roi::Zone],
    membership: &crate::config::ZoneMembershipConfig,
    source_id: &[u8; 48],
    person_count: u8,
    poi_lock: &mut crate::poi_lock::PoiLock,
    body_batch: Option<&BodyBatchV1>,
) -> mana_types::scene_msg::SceneMsgV1 {
    use mana_types::scene_msg::{SceneMsgV1, ZoneV1, MAX_SCENE_ENTITIES, MAX_ZONES};

    let entity_count = (entities.len() as u32).min(MAX_SCENE_ENTITIES as u32);
    let zone_count = (zones.len() as u32).min(MAX_ZONES as u32);

    let mut msg = SceneMsgV1 {
        frame_id: fid,
        timestamp_ns: ts,
        source_id: *source_id,
        schema_version: SceneMsgV1::CURRENT_SCHEMA_VERSION,
        zone_count,
        entity_count,
        diag_flags: 0,
        dropped: 0,
        vision_state: 0,
        scene_mode: 0,
        person_count,
        _pad1: [0; 1],
        zones: [ZoneV1::default(); MAX_ZONES],
        _pad2: [0; 4],
        entities: [SceneEntityV1::default(); MAX_SCENE_ENTITIES],
    };

    fill_zones(&mut msg, zones);
    fill_entities(&mut msg, entities, zones, membership, poi_lock, body_batch);
    msg
}

/// Serialize RoiZones into SceneMsgV1 wire format.
fn fill_zones(msg: &mut mana_types::scene_msg::SceneMsgV1, zones: &[crate::roi::Zone]) {
    use mana_types::scene_msg::{ZoneV1, MAX_ZONES, ZONE_NAME_LEN};

    for (i, zone) in zones.iter().enumerate().take(MAX_ZONES) {
        let mut name_bytes = [0u8; ZONE_NAME_LEN];
        let name_slice = zone.name.as_bytes();
        let copy_len = name_slice.len().min(ZONE_NAME_LEN);
        name_bytes[..copy_len].copy_from_slice(&name_slice[..copy_len]);

        msg.zones[i] = ZoneV1 {
            cx: zone.cx(),
            cy: zone.cy(),
            w: zone.w(),
            h: zone.h(),
            name: name_bytes,
            zone_type: 0,
            _pad: [0; 3],
        };
    }
}

/// Compute zone membership + evaluate PoiLock + assign roles, then serialize.
fn fill_entities(
    msg: &mut mana_types::scene_msg::SceneMsgV1,
    entities: &[mana_types::entity::EntityV1],
    zones: &[crate::roi::Zone],
    membership: &crate::config::ZoneMembershipConfig,
    poi_lock: &mut crate::poi_lock::PoiLock,
    body_batch: Option<&BodyBatchV1>,
) {
    use mana_types::scene_msg::MAX_SCENE_ENTITIES;

    // Resolve the configured anchors once (policy → mechanism), no per-entity alloc.
    let mut anchor_buf = [TriggeringAnchor::Center; 5];
    let na = membership.anchors.len().min(5);
    for (i, a) in membership.anchors.iter().take(5).enumerate() {
        anchor_buf[i] = to_trigger_anchor(*a);
    }
    let anchors = &anchor_buf[..na];

    // First pass: compute zone memberships for all entities
    let mut zone_buf: [u8; MAX_ZONE_INDICES] = [0; MAX_ZONE_INDICES];
    let mut memberships: [(u8, [u8; 4]); MAX_SCENE_ENTITIES] = [(0, [0; 4]); MAX_SCENE_ENTITIES];

    for (i, entity) in entities.iter().enumerate().take(MAX_SCENE_ENTITIES) {
        let n = zone_membership(
            entity,
            zones,
            anchors,
            membership.overlap_mode,
            membership.overlap_threshold,
            &mut zone_buf,
        );
        let mut indices = [0u8; 4];
        let m = n.min(4);
        indices[..m].copy_from_slice(&zone_buf[..m]);
        memberships[i] = (m as u8, indices);
    }

    // Evaluate PoiLock using entities + pre-computed zone memberships.
    // Pass parallel slices of equal length (memberships is the fixed MAX-sized
    // buffer; trim it to the entity count so entity_zones[i] is in-bounds by
    // construction).
    let n = entities.len().min(MAX_SCENE_ENTITIES);
    let poi_result = poi_lock.evaluate(&entities[..n], &memberships[..n], zones, body_batch);

    // Second pass: assign roles using PoiLock-aware logic
    for (i, entity) in entities.iter().enumerate().take(MAX_SCENE_ENTITIES) {
        let (n, indices) = &memberships[i];
        let zone_slice = &indices[..(*n as usize).min(4)];
        msg.entities[i] = build_scene_entity_with_poi(entity, zone_slice, &poi_result);
    }
}

/// Build a SceneEntityV1 with PoiLock-aware role assignment.
fn build_scene_entity_with_poi(
    entity: &mana_types::entity::EntityV1,
    zone_indices: &[u8],
    poi_result: &crate::poi_lock::PoiLockResult,
) -> SceneEntityV1 {
    let max_indices = zone_indices.len().min(MAX_ZONE_INDICES);
    let mut indices: [u8; MAX_ZONE_INDICES] = [0; MAX_ZONE_INDICES];
    indices[..max_indices].copy_from_slice(&zone_indices[..max_indices]);

    let role = crate::poi_lock::assign_role_with_poi_lock(entity, zone_indices, poi_result);

    SceneEntityV1 {
        track_id: entity.track_id,
        time_in_zone_secs: 0.0,
        cx: entity.cx,
        cy: entity.cy,
        w: entity.w,
        h: entity.h,
        confidence: entity.confidence,
        vx: entity.vx,
        vy: entity.vy,
        age_frames: entity.age_frames,
        missed_frames: entity.missed_frames,
        class_id: entity.class_id,
        role: role as u8,
        status: entity.status,
        zone_count: max_indices as u8,
        zone_indices: indices,
        line_side: 0,
        _pad: [0; 6],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PoiLockConfig;
    use crate::poi_lock::PoiLock;
    use mana_types::entity::EntityV1;
    use mana_types::scene_msg::{EntityRole, MAX_SCENE_ENTITIES};

    fn make_poi_lock() -> PoiLock {
        PoiLock::new(PoiLockConfig::default(), 0)
    }

    fn membership() -> crate::config::ZoneMembershipConfig {
        crate::config::ZoneMembershipConfig::default()
    }

    fn make_person(track_id: u64, cx: f32, cy: f32, conf: f32) -> EntityV1 {
        EntityV1 {
            track_id,
            cx,
            cy,
            w: 0.1,
            h: 0.2,
            confidence: conf,
            class_id: 0,
            ..Default::default()
        }
    }

    fn make_furniture(track_id: u64, cx: f32, cy: f32) -> EntityV1 {
        EntityV1 {
            track_id,
            cx,
            cy,
            w: 0.3,
            h: 0.3,
            confidence: 0.9,
            class_id: 5,
            ..Default::default()
        }
    }

    fn empty_source() -> [u8; 48] {
        [0; 48]
    }

    #[test]
    fn assign_role_person_in_zone_is_poi() {
        let role = assign_role(&make_person(1, 0.5, 0.5, 0.9), &[0]);
        assert_eq!(role, EntityRole::PersonPoi);
    }

    #[test]
    fn assign_role_person_no_zones_is_active() {
        let role = assign_role(&make_person(1, 0.5, 0.5, 0.9), &[]);
        assert_eq!(role, EntityRole::PersonActive);
    }

    #[test]
    fn assign_role_furniture_is_furniture() {
        let role = assign_role(&make_furniture(2, 0.5, 0.5), &[0]);
        assert_eq!(role, EntityRole::Furniture);
    }

    #[test]
    fn build_scene_msg_populates_zones() {
        use crate::roi::Zone;
        let entity = make_person(7, 0.3, 0.4, 0.95);
        let zones = [Zone::rect("bed".into(), 0.2, 0.3, 0.6, 0.55)];
        let mut lock = make_poi_lock();
        let msg = build_scene_msg(
            &[entity],
            42,
            1_700_000_000_000_000_000,
            &zones,
            &membership(),
            &empty_source(),
            1,
            &mut lock,
            None,
        );

        assert_eq!(msg.frame_id, 42);
        assert_eq!(msg.zone_count, 1);
        assert_eq!(msg.entity_count, 1);
        assert_eq!(msg.person_count, 1);
        assert_eq!(
            EntityRole::from_u8(msg.entities[0].role),
            EntityRole::PersonPoi
        );
        assert_eq!(msg.entities[0].track_id, 7);
        assert_eq!(msg.entities[0].cx, 0.3);
        assert_eq!(msg.entities[0].zone_count, 1);
        assert_eq!(msg.entities[0].zone_indices[0], 0);
    }

    #[test]
    fn build_scene_msg_furniture_not_counted_as_person() {
        use crate::roi::Zone;
        let e = make_furniture(2, 0.5, 0.5);
        let zones = [Zone::rect("bed".into(), 0.0, 0.0, 1.0, 1.0)];
        let mut lock = make_poi_lock();
        let msg = build_scene_msg(
            &[e],
            1,
            0,
            &zones,
            &membership(),
            &empty_source(),
            1,
            &mut lock,
            None,
        );

        assert_eq!(
            EntityRole::from_u8(msg.entities[0].role),
            EntityRole::Furniture
        );
    }

    #[test]
    fn build_scene_msg_clamps_to_max() {
        let entities: Vec<EntityV1> = (0..32).map(|i| make_person(i, 0.1, 0.1, 0.5)).collect();
        let mut lock = make_poi_lock();
        let msg = build_scene_msg(
            &entities,
            1,
            0,
            &[],
            &membership(),
            &empty_source(),
            32,
            &mut lock,
            None,
        );
        assert_eq!(msg.entity_count, MAX_SCENE_ENTITIES as u32);
        assert!(msg.entities.len() == MAX_SCENE_ENTITIES);
    }

    #[test]
    fn build_scene_msg_counts_partial_bbox_overlap_as_zone_membership() {
        use crate::roi::Zone;
        let entity = EntityV1 {
            track_id: 11,
            cx: 0.61374307,
            cy: 0.5637446,
            w: 0.18477936,
            h: 0.5030219,
            confidence: 0.9,
            class_id: 0,
            ..Default::default()
        };
        let zones = [Zone::rect("bed".into(), 0.37, 0.15, 0.22, 0.65)];
        let mut lock = make_poi_lock();

        let msg = build_scene_msg(
            &[entity],
            1330,
            1_782_982_461_009_929_028,
            &zones,
            &membership(),
            &empty_source(),
            1,
            &mut lock,
            None,
        );

        assert_eq!(msg.entities[0].zone_count, 1);
        assert_eq!(msg.entities[0].zone_indices[0], 0);
        assert_eq!(
            EntityRole::from_u8(msg.entities[0].role),
            EntityRole::PersonPoi
        );
    }

    #[test]
    fn build_scene_msg_edge_bbox_center_out_low_overlap_is_active() {
        // tid=11 drifted right of the bed: center outside the ROI and only a
        // sliver of the box overlapping (IoA-bbox ≈ 0.11). With center-only
        // anchors + ioa_bbox this must NOT count as in-bed → PersonActive,
        // instead of the old bottom-corner anchor sneaking it in as PersonPoi.
        use crate::roi::Zone;
        let entity = EntityV1 {
            track_id: 11,
            cx: 0.66,
            cy: 0.45,
            w: 0.18,
            h: 0.55,
            confidence: 0.9,
            class_id: 0,
            ..Default::default()
        };
        let zones = [Zone::rect("bed".into(), 0.37, 0.15, 0.22, 0.65)];
        let mut lock = make_poi_lock();

        let msg = build_scene_msg(
            &[entity],
            1360,
            0,
            &zones,
            &membership(),
            &empty_source(),
            1,
            &mut lock,
            None,
        );

        assert_eq!(
            msg.entities[0].zone_count, 0,
            "edge bbox is not in the bed zone"
        );
        assert_eq!(
            EntityRole::from_u8(msg.entities[0].role),
            EntityRole::PersonActive
        );
    }
}
