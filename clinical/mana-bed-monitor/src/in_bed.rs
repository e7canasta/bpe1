//! In-bed posture substate (nested HSM).
//! =======================================================================
//! A second level of monitoring that only lives while the room FSM is in
//! ResidentInBed (a lone POI in bed). It listens to /Pose (COCO-17 keypoints,
//! normalized [0,1] — same space as the bed zone in /Scene) and checks that the
//! monitored body parts (head / hands / feet) stay inside the bed, away from the
//! edge band. Occluded keypoints (below min_confidence) are simply not seen and
//! never count as "out". Head is escalated: head at the edge or outside is a
//! strong alert (fall risk), while a hand/foot at the edge is only a warning.
//!
//! Pure geometry + a debounced substate machine — no transport. Gated entirely
//! by config; when disabled the node never subscribes to /Pose.

use mana_types::bed_event::{BedEventKind, BedSubstate, PART_FEET, PART_HANDS, PART_HEAD};
use mana_types::pose::PoseV1;

/// COCO-17 index groups.
const HEAD: [usize; 5] = [0, 1, 2, 3, 4]; // nose, eyes, ears
const HANDS: [usize; 2] = [9, 10]; // wrists
const FEET: [usize; 2] = [15, 16]; // ankles

/// Tunables (from `[bed_monitor.in_bed]` TOML).
#[derive(Debug, Clone, Copy)]
pub struct InBedCfg {
    pub enabled: bool,
    /// Border band as a fraction of the bed's width/height (each side).
    pub edge_margin: f32,
    /// Keypoints below this confidence are "not visible" and are ignored.
    pub min_confidence: f32,
    /// Consecutive fresh-pose evaluations a new substate must hold to commit.
    pub confirm_frames: u32,
    pub monitor_head: bool,
    pub monitor_hands: bool,
    pub monitor_feet: bool,
}

impl Default for InBedCfg {
    fn default() -> Self {
        Self {
            enabled: false,
            edge_margin: 0.05,
            min_confidence: 0.3,
            confirm_frames: 3,
            monitor_head: true,
            monitor_hands: true,
            monitor_feet: true,
        }
    }
}

/// Bed rectangle in normalized image coordinates (center + size).
#[derive(Debug, Clone, Copy)]
pub struct BedRect {
    pub cx: f32,
    pub cy: f32,
    pub w: f32,
    pub h: f32,
}

/// Per-keypoint severity relative to the bed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Sev {
    In = 0,
    Edge = 1,
    Out = 2,
}

impl BedRect {
    /// Severity of a single point against the outer/inner bed rectangles.
    fn severity(&self, x: f32, y: f32, margin: f32) -> Sev {
        let hw = self.w * 0.5;
        let hh = self.h * 0.5;
        // Outer bounds.
        if x < self.cx - hw || x > self.cx + hw || y < self.cy - hh || y > self.cy + hh {
            return Sev::Out;
        }
        // Inner (safe) bounds: inset by margin of the bed dimension on each side.
        let m = margin.clamp(0.0, 0.49);
        let hwi = self.w * (0.5 - m);
        let hhi = self.h * (0.5 - m);
        if x < self.cx - hwi || x > self.cx + hwi || y < self.cy - hhi || y > self.cy + hhi {
            Sev::Edge
        } else {
            Sev::In
        }
    }

    /// Worst severity over the visible keypoints of a group. `None` if the whole
    /// group is occluded (nothing visible → no contribution).
    fn group_severity(&self, pose: &PoseV1, idxs: &[usize], cfg: &InBedCfg) -> Option<Sev> {
        let n = (pose.count as usize).min(pose.keypoints.len());
        let mut worst: Option<Sev> = None;
        for &i in idxs {
            if i >= n {
                continue;
            }
            let kp = &pose.keypoints[i];
            if kp.confidence < cfg.min_confidence {
                continue; // not visible → ignore
            }
            let s = self.severity(kp.x, kp.y, cfg.edge_margin);
            worst = Some(worst.map_or(s, |w| w.max(s)));
        }
        worst
    }
}

/// Assess the in-bed posture for one pose against the bed. Returns the substate
/// and the bitmask of offending parts (those at Edge or worse).
pub fn assess(rect: &BedRect, pose: &PoseV1, cfg: &InBedCfg) -> (BedSubstate, u32) {
    let head = cfg
        .monitor_head
        .then(|| rect.group_severity(pose, &HEAD, cfg))
        .flatten();
    let hands = cfg
        .monitor_hands
        .then(|| rect.group_severity(pose, &HANDS, cfg))
        .flatten();
    let feet = cfg
        .monitor_feet
        .then(|| rect.group_severity(pose, &FEET, cfg))
        .flatten();

    let mut parts = 0u32;
    if head.is_some_and(|s| s >= Sev::Edge) {
        parts |= PART_HEAD;
    }
    if hands.is_some_and(|s| s >= Sev::Edge) {
        parts |= PART_HANDS;
    }
    if feet.is_some_and(|s| s >= Sev::Edge) {
        parts |= PART_FEET;
    }

    // Severity ranking (head escalated): head at edge/out ≥ any limb out ≥ limb edge.
    let substate = if head.is_some_and(|s| s >= Sev::Edge) {
        BedSubstate::HeadOffBed
    } else if hands == Some(Sev::Out) || feet == Some(Sev::Out) {
        BedSubstate::LimbOutOfBed
    } else if hands == Some(Sev::Edge) || feet == Some(Sev::Edge) {
        BedSubstate::LimbNearEdge
    } else {
        BedSubstate::Settled
    };
    (substate, parts)
}

/// The kind of BedEvent that announces entering `substate`.
fn kind_for(s: BedSubstate) -> BedEventKind {
    match s {
        BedSubstate::Settled => BedEventKind::InBedSettled,
        BedSubstate::LimbNearEdge => BedEventKind::LimbNearEdge,
        BedSubstate::LimbOutOfBed => BedEventKind::LimbOutOfBed,
        BedSubstate::HeadOffBed => BedEventKind::HeadOffBed,
        BedSubstate::NotMonitored => BedEventKind::InBedSettled,
    }
}

/// A committed substate transition worth publishing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InBedEvent {
    pub kind: BedEventKind,
    pub substate: BedSubstate,
    pub parts: u32,
}

/// Debounced in-bed substate machine. One instance; reset when the room leaves
/// ResidentInBed or when no fresh pose is available.
#[derive(Debug)]
pub struct InBedMonitor {
    cfg: InBedCfg,
    substate: BedSubstate,
    candidate: BedSubstate,
    candidate_parts: u32,
    streak: u32,
}

impl InBedMonitor {
    pub fn new(cfg: InBedCfg) -> Self {
        Self {
            cfg,
            substate: BedSubstate::NotMonitored,
            candidate: BedSubstate::NotMonitored,
            candidate_parts: 0,
            streak: 0,
        }
    }

    pub fn substate(&self) -> BedSubstate {
        self.substate
    }

    /// Leave in-bed monitoring (room left ResidentInBed, or no fresh pose).
    /// Silent — the room FSM already reports the room-level transition.
    pub fn reset(&mut self) {
        self.substate = BedSubstate::NotMonitored;
        self.candidate = BedSubstate::NotMonitored;
        self.candidate_parts = 0;
        self.streak = 0;
    }

    /// Feed one fresh assessment. Returns a committed transition to publish, if
    /// any. Entry into `Settled` from `NotMonitored` is silent (no "all fine"
    /// event when the resident first settles in).
    pub fn observe(&mut self, assessed: BedSubstate, parts: u32) -> Option<InBedEvent> {
        // First observation after entering in-bed monitoring: commit immediately
        // (no debounce on entry). Entry into Settled is silent.
        if self.substate == BedSubstate::NotMonitored {
            self.substate = assessed;
            self.candidate = assessed;
            self.candidate_parts = parts;
            self.streak = 0;
            if assessed == BedSubstate::Settled {
                return None;
            }
            return Some(InBedEvent {
                kind: kind_for(assessed),
                substate: assessed,
                parts,
            });
        }
        if assessed == self.substate {
            self.candidate = assessed;
            self.candidate_parts = parts;
            self.streak = 0;
            return None;
        }
        if assessed == self.candidate {
            self.streak += 1;
            self.candidate_parts = parts;
        } else {
            self.candidate = assessed;
            self.candidate_parts = parts;
            self.streak = 1;
        }
        if self.streak >= self.cfg.confirm_frames.max(1) {
            let old = self.substate;
            self.substate = assessed;
            let parts = self.candidate_parts;
            self.streak = 0;
            if old == BedSubstate::NotMonitored && assessed == BedSubstate::Settled {
                return None; // silent entry
            }
            return Some(InBedEvent {
                kind: kind_for(assessed),
                substate: assessed,
                parts,
            });
        }
        None
    }
}

/// Find the bed rectangle in a /Scene message by zone name.
pub fn bed_rect_from_scene(
    msg: &mana_types::scene_msg::SceneMsgV1,
    zone_name: &str,
) -> Option<BedRect> {
    let n = (msg.zone_count as usize).min(msg.zones.len());
    for z in &msg.zones[..n] {
        let name = core::str::from_utf8(&z.name)
            .unwrap_or("")
            .trim_end_matches('\0');
        if name == zone_name {
            return Some(BedRect {
                cx: z.cx,
                cy: z.cy,
                w: z.w,
                h: z.h,
            });
        }
    }
    None
}

/// Pick the highest-confidence pose in a batch (the lone resident in bed).
pub fn best_pose(batch: &mana_types::pose::PoseBatchV1) -> Option<&PoseV1> {
    batch
        .valid()
        .iter()
        .max_by(|a, b| a.confidence.total_cmp(&b.confidence))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mana_types::pose::{KeypointV1, PoseV1, MAX_KEYPOINTS};

    fn cfg() -> InBedCfg {
        InBedCfg {
            confirm_frames: 2,
            ..InBedCfg::default()
        }
    }

    // Bed centered at (0.5,0.5), size 0.4×0.6. Outer x∈[0.3,0.7], y∈[0.2,0.8].
    fn bed() -> BedRect {
        BedRect {
            cx: 0.5,
            cy: 0.5,
            w: 0.4,
            h: 0.6,
        }
    }

    fn pose_with(points: &[(usize, f32, f32, f32)]) -> PoseV1 {
        let mut kps = [KeypointV1 {
            x: 0.5,
            y: 0.5,
            confidence: 0.0,
        }; MAX_KEYPOINTS];
        for &(i, x, y, c) in points {
            kps[i] = KeypointV1 {
                x,
                y,
                confidence: c,
            };
        }
        PoseV1 {
            keypoints: kps,
            confidence: 0.9,
            count: MAX_KEYPOINTS as u32,
        }
    }

    #[test]
    fn all_inside_is_settled() {
        // head/hands/feet all near bed center → In.
        let p = pose_with(&[
            (0, 0.5, 0.5, 0.9),
            (9, 0.45, 0.5, 0.9),
            (10, 0.55, 0.5, 0.9),
            (15, 0.48, 0.6, 0.9),
            (16, 0.52, 0.6, 0.9),
        ]);
        let (s, parts) = assess(&bed(), &p, &cfg());
        assert_eq!(s, BedSubstate::Settled);
        assert_eq!(parts, 0);
    }

    #[test]
    fn hand_over_the_side_is_limb_out() {
        // Right wrist past the right edge (x=0.75 > 0.7).
        let p = pose_with(&[(9, 0.5, 0.5, 0.9), (10, 0.75, 0.5, 0.9)]);
        let (s, parts) = assess(&bed(), &p, &cfg());
        assert_eq!(s, BedSubstate::LimbOutOfBed);
        assert_eq!(parts, PART_HANDS);
    }

    #[test]
    fn head_at_edge_escalates_over_limb() {
        // Head in the edge band (x≈0.31, inner starts at 0.3+0.05*0.4=0.32) AND a
        // foot out — head wins the substate, both parts flagged.
        let p = pose_with(&[(0, 0.31, 0.5, 0.9), (15, 0.1, 0.5, 0.9)]);
        let (s, parts) = assess(&bed(), &p, &cfg());
        assert_eq!(s, BedSubstate::HeadOffBed);
        assert_eq!(parts & PART_HEAD, PART_HEAD);
        assert_eq!(parts & PART_FEET, PART_FEET);
    }

    #[test]
    fn occluded_keypoints_are_ignored() {
        // Wrist far outside but low confidence → not seen → Settled.
        let p = pose_with(&[(9, 0.99, 0.99, 0.1)]);
        let (s, _) = assess(&bed(), &p, &cfg());
        assert_eq!(s, BedSubstate::Settled);
    }

    #[test]
    fn debounce_holds_before_committing_and_entry_is_silent() {
        let mut m = InBedMonitor::new(cfg()); // confirm_frames = 2
                                              // First settled assessment from NotMonitored → silent entry.
        assert_eq!(m.observe(BedSubstate::Settled, 0), None);
        assert_eq!(m.substate(), BedSubstate::Settled);
        // One out frame: not yet committed (needs 2).
        assert_eq!(m.observe(BedSubstate::LimbOutOfBed, PART_HANDS), None);
        assert_eq!(m.substate(), BedSubstate::Settled);
        // Second consecutive → commits + emits.
        let ev = m
            .observe(BedSubstate::LimbOutOfBed, PART_HANDS)
            .expect("event");
        assert_eq!(ev.kind, BedEventKind::LimbOutOfBed);
        assert_eq!(ev.substate, BedSubstate::LimbOutOfBed);
        assert_eq!(ev.parts, PART_HANDS);
    }
}
