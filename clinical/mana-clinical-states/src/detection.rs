//! DetectionState — perception-result freshness, guard cooldowns, and person
//! tracking.  Extracted from [`super::SceneContext`] to reduce its field count
//! and give each concern a focused struct.

use super::context::PersonState;
use super::guard::PerceptionKey;
use super::types::BBox;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

/// Tracks which streams have fresh perception results, guard execution
/// cooldowns, and the current person detections from the perception pipeline.
pub(crate) struct DetectionState {
    /// Streams that have un-consumed fresh perception results this cycle.
    fresh_results: HashSet<String>,
    /// Last execution time per guard key (cooldown tracking).
    cooldowns: HashMap<PerceptionKey, Duration>,
    /// Current cycle's person detections.
    persons: Vec<PersonState>,
}

impl DetectionState {
    pub(crate) fn new() -> Self {
        Self {
            fresh_results: HashSet::new(),
            cooldowns: HashMap::new(),
            persons: vec![],
        }
    }

    // ── Result freshness ──────────────────────────────────────

    pub(crate) fn mark_result_fresh(&mut self, stream: &str) {
        self.fresh_results.insert(stream.to_string());
    }

    pub(crate) fn result_fresh(&self, stream_id: &str) -> bool {
        self.fresh_results.contains(stream_id)
    }

    pub(crate) fn clear_stale_results(&mut self) {
        self.fresh_results.clear();
    }

    // ── Cooldowns ────────────────────────────────────────────

    pub(crate) fn record_execution(&mut self, key: &PerceptionKey, now: Duration) {
        self.cooldowns.insert(key.clone(), now);
    }

    pub(crate) fn cooldown_of(&self, key: &PerceptionKey) -> Option<Duration> {
        self.cooldowns.get(key).copied()
    }

    pub(crate) fn cooldown_elapsed(
        &self,
        key: &PerceptionKey,
        now: Duration,
    ) -> Option<std::time::Duration> {
        self.cooldowns
            .get(key)
            .map(|stored| now.saturating_sub(*stored))
    }

    // ── Person tracking ─────────────────────────────────────

    pub(crate) fn update_detections(&mut self, bboxes: &[BBox]) {
        self.persons.clear();
        for (i, bbox) in bboxes.iter().enumerate() {
            let role = if i == 0 {
                super::context::PersonRole::Resident
            } else {
                super::context::PersonRole::Unknown
            };
            self.persons
                .push(PersonState::with_bbox(i as u32, *bbox, role));
        }
    }

    pub(crate) fn person_count(&self) -> u32 {
        self.persons.len() as u32
    }

    pub(crate) fn detections(&self) -> Vec<&BBox> {
        self.persons
            .iter()
            .filter_map(|p| p.bbox.as_ref())
            .collect()
    }

    pub(crate) fn resident_bbox(&self) -> Option<&BBox> {
        self.persons.first().and_then(|p| p.bbox.as_ref())
    }

    // ── Resident state (posture/location) ───────────────────

    pub(crate) fn set_resident_state(
        &mut self,
        posture: super::types::Posture,
        location: super::types::Location,
    ) {
        if let Some(person) = self.persons.first_mut() {
            person.posture = posture;
            person.location = location;
        }
    }

    pub(crate) fn resident_posture(&self) -> super::types::Posture {
        self.persons
            .first()
            .map_or(super::types::Posture::OutOfView, |p| p.posture)
    }

    pub(crate) fn resident_location(&self) -> super::types::Location {
        self.persons
            .first()
            .map_or(super::types::Location::Unknown, |p| p.location)
    }

    // ── Test helpers ────────────────────────────────────────

    #[cfg(test)]
    pub(crate) fn set_person_count(&mut self, count: u32) {
        self.persons.clear();
        for i in 0..count {
            self.persons.push(PersonState {
                id: i,
                role: if i == 0 {
                    super::context::PersonRole::Resident
                } else {
                    super::context::PersonRole::Unknown
                },
                bbox: Some(BBox {
                    x: (i as u32 * 120) % 500,
                    y: (i as u32 * 80) % 400,
                    w: 100,
                    h: 200,
                    conf: 0.9,
                }),
                ..Default::default()
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::types::{Location, Posture};
    use super::*;

    #[test]
    fn fresh_after_mark() {
        let mut ds = DetectionState::new();
        assert!(!ds.result_fresh("main"));
        ds.mark_result_fresh("main");
        assert!(ds.result_fresh("main"));
    }

    #[test]
    fn clear_stale_resets_all() {
        let mut ds = DetectionState::new();
        ds.mark_result_fresh("main");
        ds.mark_result_fresh("sub");
        ds.clear_stale_results();
        assert!(!ds.result_fresh("main"));
        assert!(!ds.result_fresh("sub"));
    }

    #[test]
    fn cooldown_tracks_last_execution() {
        let mut ds = DetectionState::new();
        let key = PerceptionKey {
            model_id: "pose".into(),
            roi_id: "".into(),
            stream_id: "main".into(),
        };
        assert!(ds.cooldown_of(&key).is_none());
        ds.record_execution(&key, Duration::ZERO);
        assert!(ds.cooldown_of(&key).is_some());
    }

    #[test]
    fn update_detections_sets_persons() {
        let mut ds = DetectionState::new();
        let bbox = BBox {
            x: 0,
            y: 0,
            w: 100,
            h: 200,
            conf: 0.9,
        };
        ds.update_detections(&vec![bbox.clone()]);
        assert_eq!(ds.person_count(), 1);
        assert!(ds.resident_bbox().is_some());
    }

    #[test]
    fn resident_state_tracks_posture_location() {
        let mut ds = DetectionState::new();
        let bbox = BBox {
            x: 0,
            y: 0,
            w: 100,
            h: 200,
            conf: 0.9,
        };
        ds.update_detections(&vec![bbox]);
        ds.set_resident_state(Posture::Lying, Location::InBed);
        assert_eq!(ds.resident_posture(), Posture::Lying);
        assert_eq!(ds.resident_location(), Location::InBed);
    }
}
