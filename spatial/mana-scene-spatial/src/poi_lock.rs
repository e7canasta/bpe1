//! mana-scene-spatial/src/poi_lock.rs — PoiLock hysteresis state machine
//! =====================================================================
//! Port of mana-vision's PoiLock: locks tracking onto the Patient of
//! Interest (POI) using a 3-gate posture consensus with hysteresis.
//!
//! ADR-005: EntityRole is role-free. PoiLock controls PersonPoi vs
//! PersonSuppressed assignment in scene₀ (spatial), never in scene₁ (clinical).
//!
//! Architecture:
//!  1. Warm-up — first N frames with a person in bed suppress locking, to
//!     reject startup transients (skipped entirely when calibration_frames == 0).
//!  2. Posture consensus — a set of *selectable* gates (policy in
//!     `[poi_lock.gates]`, mechanism in `evaluate_gates` below):
//!       - containment: N keypoints of a COCO set (head/torso) inside the zone;
//!       - torso_angle: shoulders→hips near-horizontal (lying);
//!       - aspect_ratio: bbox wider than tall.
//!
//!     Each gate is `required` (hard veto on failure) or a `vote`; an entity
//!     qualifies as POI when no required gate fails and votes >= threshold.
//!  3. Hysteresis — lock_in_frames confirm, unlock_frames debounce.
//!  4. Role assignment — locked person → PersonPoi, others → PersonSuppressed.
//!
//! The containment gate is the geometric "is the person actually *in* the bed"
//! test the old Gate-1 TODO called for: it replaces the free zone-membership
//! vote (which let an oversized bbox merely grazing the zone qualify) with a
//! keypoint-in-zone check that no longer trusts a corner touching the ROI.

use crate::config::{GateRole, PoiLockConfig, PostureGatesConfig};
use crate::roi::Zone;
use mana_signal::posture::{aspect_ratio, torso_angle_from_points};
use mana_types::entity::EntityV1;
use mana_types::scene_msg::EntityRole;
use mana_types::staging::body::{BodyBatchV1, BodyPartV1, PartId};
use std::cmp::Ordering;

// ── State Machine ────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LockState {
    /// Not locked — accumulating consensus frames.
    Unlocked { good_count: u32 },
    /// Locked onto a track — counting frames without consensus.
    Locked { track_id: u64, bad_count: u32 },
}

/// PoiLock state machine — one per clinical zone with a POI.
pub struct PoiLock {
    config: PoiLockConfig,
    state: LockState,
    /// Candidate track_id during Unlocked state (who we're accumulating consensus for).
    candidate_id: Option<u64>,
    bed_zone_idx: u8,
    /// Whether the warm-up period has elapsed (locking is enabled).
    warmed_up: bool,
    /// Frames seen with a person in bed during warm-up.
    warmup_frames_seen: u32,
}

impl PoiLock {
    pub fn new(config: PoiLockConfig, bed_zone_idx: u8) -> Self {
        Self {
            config,
            state: LockState::Unlocked { good_count: 0 },
            candidate_id: None,
            bed_zone_idx,
            warmed_up: false,
            warmup_frames_seen: 0,
        }
    }

    /// The track_id currently locked on, if any.
    pub fn locked_track_id(&self) -> Option<u64> {
        match self.state {
            LockState::Locked { track_id, .. } => Some(track_id),
            LockState::Unlocked { .. } => None,
        }
    }

    /// Evaluate PoiLock for the current frame.
    ///
    /// `entities` — all entities in the batch (need keypoints for posture).
    /// `entity_zones` — for each entity, which zone indices they're in (from zone_membership).
    ///
    /// Returns `Some(EntityRole)` for entities whose role should be overridden,
    /// or `None` to use the standard role assignment.
    pub fn evaluate(
        &mut self,
        entities: &[EntityV1],
        entity_zones: &[(u8, [u8; 4])],
        zones: &[Zone],
        body_batch: Option<&BodyBatchV1>,
    ) -> PoiLockResult {
        // Invariant: entity_zones is indexed by entity position (zone membership
        // for entities[i] lives at entity_zones[i]). Several paths below index
        // entity_zones[i] directly, so a length mismatch is a caller bug.
        assert_eq!(
            entities.len(),
            entity_zones.len(),
            "entity_zones must be parallel to entities"
        );

        // Containment gates need the POI zone geometry. If no bed zone is
        // configured there is nothing to lock onto — stay unlocked.
        let bed_zone = match zones.get(self.bed_zone_idx as usize) {
            Some(z) => z,
            None => return PoiLockResult::default(),
        };

        // Build body parts lookup: track_id → body parts.
        // When /Body is available, the containment gate uses Head + Torso
        // primitives (which survive keypoint dropout) instead of raw COCO
        // keypoints that vanish under blankets.
        let body_lookup = body_batch.map(|bb| BodyLookup { batch: bb });

        // ── Warm-up ──────────────────────────────────────
        if !self.warmed_up && self.config.calibration_frames > 0 {
            self.accumulate_warmup(entities, entity_zones);
            // Signal warm-up so role assignment uses the baseline rule
            // (the lock is not yet trustworthy).
            return PoiLockResult {
                locked_id: None,
                suppressed: false,
                calib: true,
            };
        }

        // ── Hysteresis state machine ─────────────────────
        match self.state {
            LockState::Unlocked { good_count } => {
                // Best POI candidate = qualifying person in the bed zone,
                // ranked by (votes, confidence). Qualification bakes in the
                // required-gate veto + vote threshold, so reaching here means
                // "this person is genuinely in the bed".
                match self.find_poi_candidate(entities, entity_zones, bed_zone, &body_lookup) {
                    Some((candidate, _votes)) => {
                        let candidate_id = candidate.track_id;

                        // Track consistent candidate — reset count if it changed.
                        let new_count = if self.candidate_id == Some(candidate_id) {
                            good_count + 1
                        } else {
                            self.candidate_id = Some(candidate_id);
                            1
                        };

                        if new_count >= self.config.lock_in_frames {
                            tracing::info!(
                                track_id = candidate_id,
                                frames = new_count,
                                "PoiLock locked"
                            );
                            self.state = LockState::Locked {
                                track_id: candidate_id,
                                bad_count: 0,
                            };
                        } else {
                            self.state = LockState::Unlocked {
                                good_count: new_count,
                            };
                        }
                    }
                    None => {
                        self.candidate_id = None;
                        self.state = LockState::Unlocked { good_count: 0 };
                    }
                }
            }
            LockState::Locked {
                track_id,
                bad_count,
            } => {
                // Re-check the locked track against the same gates.
                let still_poi = entities
                    .iter()
                    .enumerate()
                    .find(|(_, e)| e.track_id == track_id)
                    .map(|(i, e)| {
                        membership_in_zone(&entity_zones[i], self.bed_zone_idx)
                            && self.qualifies(e, bed_zone, &body_lookup).is_some()
                    })
                    .unwrap_or(false);

                if still_poi {
                    self.state = LockState::Locked {
                        track_id,
                        bad_count: 0,
                    };
                } else {
                    let new_bad = bad_count + 1;
                    if new_bad >= self.config.unlock_frames {
                        tracing::info!(track_id, frames = new_bad, "PoiLock unlocked");
                        self.state = LockState::Unlocked { good_count: 0 };
                        self.candidate_id = None;
                    } else {
                        self.state = LockState::Locked {
                            track_id,
                            bad_count: new_bad,
                        };
                    }
                }
            }
        }

        // ── Resolve current state to role assignments ────
        match self.state {
            LockState::Locked { track_id, .. } => PoiLockResult {
                locked_id: Some(track_id),
                suppressed: true,
                calib: false,
            },
            LockState::Unlocked { .. } => PoiLockResult {
                locked_id: None,
                suppressed: false,
                calib: false,
            },
        }
    }

    /// Count a warm-up frame when at least one person is in the bed zone.
    /// Once `calibration_frames` such frames have elapsed, locking is enabled.
    fn accumulate_warmup(&mut self, entities: &[EntityV1], entity_zones: &[(u8, [u8; 4])]) {
        let person_in_bed = entities.iter().enumerate().any(|(i, e)| {
            if e.class_id != 0 {
                return false;
            }
            let (n, indices) = &entity_zones[i];
            *n > 0
                && indices
                    .iter()
                    .take(*n as usize)
                    .any(|&zi| zi == self.bed_zone_idx)
        });

        if person_in_bed {
            self.warmup_frames_seen += 1;
        }

        if self.warmup_frames_seen >= self.config.calibration_frames {
            self.warmed_up = true;
            tracing::info!(
                frames = self.warmup_frames_seen,
                "PoiLock warm-up complete — locking enabled"
            );
        }
    }

    /// Whether `entity` qualifies as POI: no required gate fails and the number
    /// of passing votes meets `consensus_threshold`. Returns the vote count.
    fn qualifies(
        &self,
        entity: &EntityV1,
        bed_zone: &Zone,
        body: &Option<BodyLookup>,
    ) -> Option<u8> {
        let parts = body.as_ref().and_then(|bl| bl.find(entity.track_id));
        let (required_ok, votes) = evaluate_gates(entity, bed_zone, &self.config.gates, parts);
        (required_ok && votes >= self.config.consensus_threshold).then_some(votes)
    }

    /// Best POI candidate among persons in the bed zone that qualify, ranked by
    /// (currently-locked, then votes, then confidence).
    fn find_poi_candidate<'a>(
        &self,
        entities: &'a [EntityV1],
        entity_zones: &[(u8, [u8; 4])],
        bed_zone: &Zone,
        body: &Option<BodyLookup>,
    ) -> Option<(&'a EntityV1, u8)> {
        let locked_id = self.locked_track_id();

        entities
            .iter()
            .enumerate()
            .filter(|(_, e)| e.class_id == 0)
            .filter(|(i, _)| membership_in_zone(&entity_zones[*i], self.bed_zone_idx))
            .filter(|(_, e)| e.confidence.is_finite())
            .filter_map(|(_, e)| self.qualifies(e, bed_zone, body).map(|votes| (e, votes)))
            .max_by(|(a, va), (b, vb)| {
                if let Some(lid) = locked_id {
                    if a.track_id == lid {
                        return Ordering::Greater;
                    }
                    if b.track_id == lid {
                        return Ordering::Less;
                    }
                }
                va.cmp(vb).then_with(|| {
                    a.confidence
                        .partial_cmp(&b.confidence)
                        .unwrap_or(Ordering::Equal)
                })
            })
    }
}

// ── Zone membership helper ───────────────────────────────────

/// True if the pre-computed membership tuple contains `zone_idx`.
fn membership_in_zone(membership: &(u8, [u8; 4]), zone_idx: u8) -> bool {
    let (n, indices) = membership;
    *n > 0 && indices.iter().take(*n as usize).any(|&zi| zi == zone_idx)
}

// ── Posture Consensus (mechanism) ────────────────────────────

/// Evaluate the configured posture gates against one entity.
///
/// Returns `(required_ok, votes)`:
/// - `required_ok` is false as soon as any enabled `Required` gate fails;
/// - `votes` counts every enabled gate that passes (required gates included).
fn evaluate_gates(
    entity: &EntityV1,
    bed_zone: &Zone,
    cfg: &PostureGatesConfig,
    body_parts: Option<&[BodyPartV1; 6]>,
) -> (bool, u8) {
    let mut required_ok = true;
    let mut votes: u8 = 0;

    if cfg.containment.enabled {
        apply_gate(
            eval_containment(entity, bed_zone, &cfg.containment, body_parts),
            cfg.containment.role,
            &mut required_ok,
            &mut votes,
        );
    }
    if cfg.torso_angle.enabled {
        apply_gate(
            eval_torso_angle(entity, &cfg.torso_angle, body_parts),
            cfg.torso_angle.role,
            &mut required_ok,
            &mut votes,
        );
    }
    if cfg.aspect_ratio.enabled {
        apply_gate(
            eval_aspect_ratio(entity, &cfg.aspect_ratio, body_parts),
            cfg.aspect_ratio.role,
            &mut required_ok,
            &mut votes,
        );
    }

    (required_ok, votes)
}

/// Containment gate: Head + Torso inside bed zone.
fn eval_containment(
    entity: &EntityV1,
    bed_zone: &Zone,
    cfg: &crate::config::ContainmentGate,
    body_parts: Option<&[BodyPartV1; 6]>,
) -> bool {
    match body_parts {
        Some(parts) => body_parts_containment(parts, bed_zone),
        None => {
            keypoints_inside(entity, bed_zone, cfg.part.indices(), cfg.min_confidence)
                >= cfg.min_inside
        }
    }
}

/// Torso angle gate: vector Torso→Head near-horizontal.
fn eval_torso_angle(
    entity: &EntityV1,
    cfg: &crate::config::TorsoAngleGate,
    body_parts: Option<&[BodyPartV1; 6]>,
) -> bool {
    let body_angle = body_parts.and_then(body_torso_angle);
    match body_angle {
        Some(angle) => angle >= cfg.min_deg && angle <= cfg.max_deg,
        None => entity_torso_angle(entity).is_some_and(|a| a >= cfg.min_deg && a <= cfg.max_deg),
    }
}

/// Aspect ratio gate: Torso BBox w/h or entity bbox w/h.
fn eval_aspect_ratio(
    entity: &EntityV1,
    cfg: &crate::config::AspectRatioGate,
    body_parts: Option<&[BodyPartV1; 6]>,
) -> bool {
    let body_ratio = body_parts.and_then(body_aspect_ratio);
    match body_ratio {
        Some(ratio) => ratio >= cfg.min,
        None => entity.w > 0.0 && entity.h > 0.0 && (entity.w / entity.h) >= cfg.min,
    }
}

/// Fold one gate result into the running `(required_ok, votes)` accumulator.
fn apply_gate(pass: bool, role: GateRole, required_ok: &mut bool, votes: &mut u8) {
    if pass {
        *votes += 1;
    } else if role == GateRole::Required {
        *required_ok = false;
    }
}

/// Count how many of `indices` keypoints are present (conf ≥ `min_conf`) and
/// fall inside `zone`.
fn keypoints_inside(entity: &EntityV1, zone: &Zone, indices: &[usize], min_conf: f32) -> u8 {
    let mut n: u8 = 0;
    for &i in indices {
        let kp = match entity.keypoints.get(i) {
            Some(kp) => kp,
            None => continue,
        };
        if kp.confidence >= min_conf && zone.contains_point(kp.x, kp.y) {
            n += 1;
        }
    }
    n
}

/// Compute torso angle from entity keypoints using mana-signal.
///
/// Returns None if any required keypoint is missing (confidence <= 0).
fn entity_torso_angle(entity: &EntityV1) -> Option<f32> {
    use mana_signal::oks::Keypoint;
    use mana_signal::posture::torso_angle_deg;

    let kp = |i: usize| -> Keypoint {
        Keypoint {
            x: entity.keypoints[i].x,
            y: entity.keypoints[i].y,
            conf: entity.keypoints[i].confidence,
        }
    };

    // COCO-17 indices: 5=L-shoulder, 6=R-shoulder, 11=L-hip, 12=R-hip
    torso_angle_deg(kp(5), kp(6), kp(11), kp(12))
}

// ── Body-based gate helpers ───────────────────────────────────

/// Lightweight lookup from track_id → body parts in a batch.
struct BodyLookup<'a> {
    batch: &'a BodyBatchV1,
}

impl<'a> BodyLookup<'a> {
    fn find(&self, track_id: u64) -> Option<&'a [BodyPartV1; 6]> {
        self.batch
            .valid_entries()
            .iter()
            .find(|e| e.track_id == track_id)
            .map(|e| &e.parts)
    }
}

/// Containment check using /Body Head point + Torso BBox center.
///
/// Both primitives must be valid (not sentinel, confidence > 0) and
/// inside the bed zone for the gate to pass. This replaces raw COCO
/// keypoint counting when /Body data is available — the body parts
/// survive keypoint dropout because they have Kalman coasting.
fn body_parts_containment(parts: &[BodyPartV1; 6], zone: &Zone) -> bool {
    let head = &parts[PartId::Head as usize];
    let torso = &parts[PartId::Torso as usize];

    head.age_ms < u32::MAX
        && head.confidence > 0.0
        && head
            .point_xy()
            .is_some_and(|(x, y)| zone.contains_point(x, y))
        && torso.age_ms < u32::MAX
        && torso.confidence > 0.0
        && torso
            .bbox_cxcywh()
            .is_some_and(|(cx, cy, _w, _h)| zone.contains_point(cx, cy))
}

/// Extract Head and Torso primitives from body parts, validating sentinels.
///
/// Returns `None` if either part is unpopulated (`age_ms == u32::MAX`) or
/// has zero confidence. This centralizes sentinel checking so gate functions
/// only deal with geometry.
fn torso_primitives(parts: &[BodyPartV1; 6]) -> Option<(&BodyPartV1, &BodyPartV1)> {
    let head = &parts[PartId::Head as usize];
    let torso = &parts[PartId::Torso as usize];

    if head.age_ms == u32::MAX || head.confidence <= 0.0 {
        return None;
    }
    if torso.age_ms == u32::MAX || torso.confidence <= 0.0 {
        return None;
    }
    Some((head, torso))
}

/// Body-based torso angle: vector Torso center → Head point.
///
/// Delegates to `mana_signal::posture::torso_angle_from_points` which
/// computes the angle from vertical using the two geometric primitives.
/// Returns `None` if primitives are invalid or vector is degenerate.
fn body_torso_angle(parts: &[BodyPartV1; 6]) -> Option<f32> {
    let (head, torso) = torso_primitives(parts)?;
    let h = head.point_xy()?;
    let (cx, cy, _w, _h) = torso.bbox_cxcywh()?;
    torso_angle_from_points(h, (cx, cy))
}

/// Body-based aspect ratio: Torso BBox w/h.
///
/// Delegates to `mana_signal::posture::aspect_ratio`. Returns `None` if
/// torso is invalid or height is zero (avoids infinity).
fn body_aspect_ratio(parts: &[BodyPartV1; 6]) -> Option<f32> {
    let (_head, torso) = torso_primitives(parts)?;
    let (_cx, _cy, w, h) = torso.bbox_cxcywh()?;
    if h <= 0.0 {
        return None;
    }
    Some(aspect_ratio(w, h))
}

// ── Result Type ──────────────────────────────────────────────

/// Result of a PoiLock evaluation per frame.
#[derive(Debug, Clone, Copy, Default)]
pub struct PoiLockResult {
    /// The track_id locked on as POI (None = no lock active).
    pub locked_id: Option<u64>,
    /// Whether non-POI persons in the same zone should be PersonSuppressed.
    pub suppressed: bool,
    /// Whether we're still calibrating (role assignment should use baseline).
    pub calib: bool,
}

// ── Role Assignment ──────────────────────────────────────────

/// Assign EntityRole considering PoiLock state.
///
/// Replaces the simple "in zone = POI" rule with PoiLock-aware logic.
pub fn assign_role_with_poi_lock(
    entity: &EntityV1,
    zone_indices: &[u8],
    poi_result: &PoiLockResult,
) -> EntityRole {
    if entity.class_id != 0 {
        return EntityRole::Furniture;
    }
    if zone_indices.is_empty() {
        return EntityRole::PersonActive;
    }
    if poi_result.calib {
        // During calibration, use baseline: person in zone → PersonPoi
        return EntityRole::PersonPoi;
    }
    if let Some(locked_id) = poi_result.locked_id {
        if entity.track_id == locked_id {
            return EntityRole::PersonPoi;
        }
        if poi_result.suppressed {
            return EntityRole::PersonSuppressed;
        }
    }
    // No lock active: person in zone → PersonPoi (no hysteresis needed)
    EntityRole::PersonPoi
}

// ── Tests ───────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use mana_types::entity::{EntityV1, KeypointWireV1};
    use mana_types::staging::body::Provenance;

    fn make_person(track_id: u64, cx: f32, cy: f32, w: f32, h: f32, conf: f32) -> EntityV1 {
        let mut kps = [KeypointWireV1 {
            x: 0.0,
            y: 0.0,
            confidence: 0.0,
        }; 17];
        // Set torso keypoints for horizontal posture
        kps[5] = KeypointWireV1 {
            x: 0.45,
            y: 0.50,
            confidence: 1.0,
        }; // L-shoulder
        kps[6] = KeypointWireV1 {
            x: 0.55,
            y: 0.50,
            confidence: 1.0,
        }; // R-shoulder
        kps[11] = KeypointWireV1 {
            x: 0.45,
            y: 0.52,
            confidence: 1.0,
        }; // L-hip
        kps[12] = KeypointWireV1 {
            x: 0.55,
            y: 0.52,
            confidence: 1.0,
        }; // R-hip

        EntityV1 {
            track_id,
            cx,
            cy,
            w,
            h,
            confidence: conf,
            class_id: 0,
            keypoints: kps,
            ..Default::default()
        }
    }

    #[test]
    fn containment_gate_passes_when_torso_inside_zone() {
        // make_person sets torso keypoints around (0.45–0.55, 0.50–0.52).
        let e = make_person(1, 0.5, 0.5, 0.3, 0.2, 0.95);
        let zone = Zone::rect("bed".into(), 0.4, 0.4, 0.2, 0.2); // [0.4,0.6]²
        let (required_ok, votes) = evaluate_gates(&e, &zone, &PostureGatesConfig::default(), None);
        assert!(
            required_ok,
            "torso inside bed → required containment passes"
        );
        assert!(votes >= 1, "containment contributes a vote, got {votes}");
    }

    #[test]
    fn containment_gate_vetoes_when_torso_outside_zone() {
        let e = make_person(1, 0.5, 0.5, 0.3, 0.2, 0.95);
        let zone = Zone::rect("bed".into(), 0.0, 0.0, 0.1, 0.1); // far corner
        let (required_ok, _votes) = evaluate_gates(&e, &zone, &PostureGatesConfig::default(), None);
        assert!(
            !required_ok,
            "torso outside bed → required containment vetoes POI"
        );
    }

    #[test]
    fn torso_angle_gate_adds_vote_for_horizontal_torso() {
        // Horizontal torso: shoulders/hips separated in x at the same y → ~90°.
        let mut e = make_person(1, 0.5, 0.5, 0.3, 0.2, 0.95);
        e.keypoints[5] = KeypointWireV1 {
            x: 0.40,
            y: 0.50,
            confidence: 1.0,
        };
        e.keypoints[6] = KeypointWireV1 {
            x: 0.40,
            y: 0.54,
            confidence: 1.0,
        };
        e.keypoints[11] = KeypointWireV1 {
            x: 0.60,
            y: 0.50,
            confidence: 1.0,
        };
        e.keypoints[12] = KeypointWireV1 {
            x: 0.60,
            y: 0.54,
            confidence: 1.0,
        };
        let zone = Zone::rect("bed".into(), 0.3, 0.3, 0.4, 0.4); // [0.3,0.7]²
        let (required_ok, votes) = evaluate_gates(&e, &zone, &PostureGatesConfig::default(), None);
        assert!(required_ok);
        assert_eq!(votes, 2, "containment + lying torso → 2 votes, got {votes}");
    }

    #[test]
    fn assign_role_locked_poi_gets_poi() {
        let e = make_person(1, 0.5, 0.5, 0.3, 0.2, 0.9);
        let result = PoiLockResult {
            locked_id: Some(1),
            suppressed: true,
            calib: false,
        };
        let role = assign_role_with_poi_lock(&e, &[0], &result);
        assert_eq!(role, EntityRole::PersonPoi);
    }

    #[test]
    fn assign_role_suppressed_when_other_is_locked() {
        let e = make_person(2, 0.5, 0.5, 0.3, 0.2, 0.9);
        let result = PoiLockResult {
            locked_id: Some(1),
            suppressed: true,
            calib: false,
        };
        let role = assign_role_with_poi_lock(&e, &[0], &result);
        assert_eq!(role, EntityRole::PersonSuppressed);
    }

    #[test]
    fn assign_role_furniture_ignored() {
        let mut e = make_person(1, 0.5, 0.5, 0.3, 0.2, 0.9);
        e.class_id = 5; // furniture
        let result = PoiLockResult {
            locked_id: Some(1),
            suppressed: true,
            calib: false,
        };
        let role = assign_role_with_poi_lock(&e, &[0], &result);
        assert_eq!(role, EntityRole::Furniture);
    }

    #[test]
    fn assign_role_person_active_when_no_zones() {
        let e = make_person(1, 0.5, 0.5, 0.3, 0.2, 0.9);
        let result = PoiLockResult {
            locked_id: None,
            suppressed: false,
            calib: false,
        };
        let role = assign_role_with_poi_lock(&e, &[], &result);
        assert_eq!(role, EntityRole::PersonActive);
    }

    #[test]
    fn poi_lock_initial_state_unlocked() {
        let lock = PoiLock::new(PoiLockConfig::default(), 0);
        assert_eq!(lock.locked_track_id(), None);
    }

    // ── Body-based containment gate tests ──────────────────

    fn make_body_parts(
        head_x: f32,
        head_y: f32,
        head_conf: f32,
        head_age: u32,
        torso_cx: f32,
        torso_cy: f32,
        torso_w: f32,
        torso_h: f32,
        torso_conf: f32,
        torso_age: u32,
    ) -> [BodyPartV1; 6] {
        let mut parts = [BodyPartV1::default(); 6];
        parts[PartId::Head as usize] = BodyPartV1::with_point(
            PartId::Head,
            head_x,
            head_y,
            Provenance::Measured,
            head_conf,
            head_age,
        );
        parts[PartId::Torso as usize] = BodyPartV1::with_bbox(
            PartId::Torso,
            torso_cx,
            torso_cy,
            torso_w,
            torso_h,
            Provenance::Measured,
            torso_conf,
            torso_age,
        );
        parts
    }

    #[test]
    fn body_containment_passes_when_both_primitives_in_zone() {
        let parts = make_body_parts(0.5, 0.45, 0.8, 0, 0.5, 0.55, 0.3, 0.2, 0.8, 0);
        let zone = Zone::rect("bed".into(), 0.3, 0.3, 0.4, 0.4); // [0.3,0.7]²
        assert!(body_parts_containment(&parts, &zone));
    }

    #[test]
    fn body_containment_fails_when_head_outside() {
        let parts = make_body_parts(0.1, 0.1, 0.8, 0, 0.5, 0.55, 0.3, 0.2, 0.8, 0);
        let zone = Zone::rect("bed".into(), 0.3, 0.3, 0.4, 0.4);
        assert!(!body_parts_containment(&parts, &zone));
    }

    #[test]
    fn body_containment_fails_when_torso_outside() {
        let parts = make_body_parts(0.5, 0.45, 0.8, 0, 0.9, 0.9, 0.3, 0.2, 0.8, 0);
        let zone = Zone::rect("bed".into(), 0.3, 0.3, 0.4, 0.4);
        assert!(!body_parts_containment(&parts, &zone));
    }

    #[test]
    fn body_containment_fails_when_head_sentinel() {
        let parts = make_body_parts(0.5, 0.45, 0.0, u32::MAX, 0.5, 0.55, 0.3, 0.2, 0.8, 0);
        let zone = Zone::rect("bed".into(), 0.3, 0.3, 0.4, 0.4);
        assert!(!body_parts_containment(&parts, &zone));
    }

    #[test]
    fn body_containment_fails_when_torso_sentinel() {
        let parts = make_body_parts(0.5, 0.45, 0.8, 0, 0.5, 0.55, 0.3, 0.2, 0.0, u32::MAX);
        let zone = Zone::rect("bed".into(), 0.3, 0.3, 0.4, 0.4);
        assert!(!body_parts_containment(&parts, &zone));
    }

    #[test]
    fn evaluate_gates_uses_body_containment_when_available() {
        let parts = make_body_parts(0.5, 0.45, 0.8, 0, 0.5, 0.55, 0.3, 0.2, 0.8, 0);
        let zone = Zone::rect("bed".into(), 0.3, 0.3, 0.4, 0.4);
        // Entity with keypoints outside the zone — the raw-keypoint path would veto.
        let e = make_person(1, 0.9, 0.9, 0.3, 0.2, 0.95);
        let (required_ok, votes) =
            evaluate_gates(&e, &zone, &PostureGatesConfig::default(), Some(&parts));
        assert!(required_ok, "body parts in zone → containment passes");
        assert!(votes >= 1, "body containment contributes vote, got {votes}");
    }

    // ── Body-based torso angle gate tests ───────────────────

    #[test]
    fn body_torso_angle_delegates_to_mana_signal() {
        // Head above torso → ~0° (vertical) → within [45, 135]? No → gate fails
        // Head to the right of torso → ~90° (lying) → within [45, 135] → gate passes
        let parts = make_body_parts(0.8, 0.5, 0.8, 0, 0.5, 0.5, 0.3, 0.2, 0.8, 0);
        let angle = body_torso_angle(&parts);
        let a = angle.unwrap();
        assert!((a - 90.0).abs() < 10.0, "expected ~90°, got {a}");
    }

    #[test]
    fn body_torso_angle_none_for_sentinel() {
        let parts = make_body_parts(0.5, 0.3, 0.0, u32::MAX, 0.5, 0.5, 0.3, 0.2, 0.8, 0);
        assert!(body_torso_angle(&parts).is_none());
    }

    #[test]
    fn body_torso_angle_falls_back_to_keypoints() {
        // body_parts with sentinel torso → fallback to entity_torso_angle
        let parts = make_body_parts(0.5, 0.3, 0.8, 0, 0.5, 0.5, 0.3, 0.2, 0.0, u32::MAX);
        let zone = Zone::rect("bed".into(), 0.0, 0.0, 1.0, 1.0);
        // Entity with horizontal torso keypoints: shoulders and hips at same y,
        // but offset in x (hips to the right of shoulders = lying down)
        let mut e = make_person(1, 0.5, 0.5, 0.3, 0.2, 0.95);
        e.keypoints[5] = KeypointWireV1 {
            x: 0.40,
            y: 0.50,
            confidence: 0.8,
        };
        e.keypoints[6] = KeypointWireV1 {
            x: 0.50,
            y: 0.50,
            confidence: 0.8,
        };
        e.keypoints[11] = KeypointWireV1 {
            x: 0.60,
            y: 0.50,
            confidence: 0.8,
        };
        e.keypoints[12] = KeypointWireV1 {
            x: 0.70,
            y: 0.50,
            confidence: 0.8,
        };
        let cfg = PostureGatesConfig {
            containment: crate::config::ContainmentGate {
                enabled: false,
                ..Default::default()
            },
            torso_angle: crate::config::TorsoAngleGate {
                enabled: true,
                ..Default::default()
            },
            aspect_ratio: crate::config::AspectRatioGate {
                enabled: false,
                ..Default::default()
            },
        };
        let (_required_ok, votes) = evaluate_gates(&e, &zone, &cfg, Some(&parts));
        assert!(
            votes >= 1,
            "fallback to keypoints should pass for horizontal torso"
        );
    }

    // ── Body-based aspect ratio gate tests ──────────────────

    #[test]
    fn body_aspect_ratio_returns_w_div_h() {
        // Torso w=0.3, h=0.1 → ratio=3.0
        let parts = make_body_parts(0.5, 0.3, 0.8, 0, 0.5, 0.5, 0.3, 0.1, 0.8, 0);
        let ratio = body_aspect_ratio(&parts);
        assert!((ratio.unwrap() - 3.0).abs() < 0.01);
    }

    #[test]
    fn body_aspect_ratio_none_for_sentinel() {
        let parts = make_body_parts(0.5, 0.3, 0.8, 0, 0.5, 0.5, 0.3, 0.1, 0.0, u32::MAX);
        assert!(body_aspect_ratio(&parts).is_none());
    }

    #[test]
    fn body_aspect_ratio_falls_back_to_entity_bbox() {
        // Torso sentinel → fallback to entity.w / entity.h
        let parts = make_body_parts(0.5, 0.3, 0.8, 0, 0.5, 0.5, 0.3, 0.1, 0.0, u32::MAX);
        let zone = Zone::rect("bed".into(), 0.0, 0.0, 1.0, 1.0);
        let mut e = make_person(1, 0.5, 0.5, 0.5, 0.3, 0.95); // w=0.5, h=0.3 → ratio=1.67
        e.keypoints = [KeypointWireV1::default(); 17];
        let cfg = PostureGatesConfig {
            containment: crate::config::ContainmentGate {
                enabled: false,
                ..Default::default()
            },
            torso_angle: crate::config::TorsoAngleGate {
                enabled: false,
                ..Default::default()
            },
            aspect_ratio: crate::config::AspectRatioGate {
                enabled: true,
                min: 0.8,
                ..Default::default()
            },
        };
        let (_required_ok, votes) = evaluate_gates(&e, &zone, &cfg, Some(&parts));
        assert!(
            votes >= 1,
            "fallback to entity bbox should pass for ratio=1.67 >= 0.8"
        );
    }

    // ── Independence of votes test ──────────────────────────

    #[test]
    fn evaluate_gates_votes_independent() {
        // Head above torso (vertical) + torso w/h = 1.5 (landscape)
        // torso_angle should fail (~0° < 45°), aspect_ratio should pass (1.5 >= 0.8)
        let parts = make_body_parts(0.5, 0.3, 0.8, 0, 0.5, 0.6, 0.3, 0.2, 0.8, 0);
        let zone = Zone::rect("bed".into(), 0.0, 0.0, 1.0, 1.0);
        let e = make_person(1, 0.5, 0.5, 0.3, 0.2, 0.95);
        let cfg = PostureGatesConfig {
            containment: crate::config::ContainmentGate {
                enabled: false,
                ..Default::default()
            },
            torso_angle: crate::config::TorsoAngleGate {
                enabled: true,
                ..Default::default()
            },
            aspect_ratio: crate::config::AspectRatioGate {
                enabled: true,
                min: 0.8,
                ..Default::default()
            },
        };
        let (_required_ok, votes) = evaluate_gates(&e, &zone, &cfg, Some(&parts));
        // torso_angle: ~0° < 45° → fails. aspect_ratio: 1.5 >= 0.8 → passes.
        assert_eq!(
            votes, 1,
            "only aspect_ratio should vote, torso_angle should fail for vertical"
        );
    }
}
