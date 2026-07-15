//! mana-scene-spatial/src/config.rs — Spatial-specific TOML config
//!
//! Scene₀ owns zones and role assignment. Clinical confirm timers
//! (RulesConfig) live in mana-scene-clinical, not here.

use serde::Deserialize;
use std::collections::HashMap;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpatialConfig {
    pub stream: StreamInfo,
    pub bus: BusConfig,
    /// Declarative per-topic QoS (ADR-016). Absent → iceoryx2 defaults.
    #[serde(default)]
    pub qos: mana_bus::QosConfig,
    pub scene: SceneSettings,
    #[allow(dead_code)] // Read by serde deserialization; wired via from_file.
    pub viz: Option<VizSettings>,
    #[serde(default)]
    pub poi_lock: PoiLockConfig,
    #[serde(default)]
    pub membership: ZoneMembershipConfig,
    /// Operational health thresholds — tunable per deployment.
    #[serde(default)]
    pub health: HealthConfig,
}

/// Operational health thresholds. These are parameters (not policies)
/// that vary by deployment — tick rate, source quality, noise tolerance.
/// Defaults are reasonable for 1–2 Hz clinical pipelines.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HealthConfig {
    /// Time (ms) without ANY /Entity data before declaring BLIND (default 10s).
    #[serde(default = "default_data_stale_ms")]
    pub data_stale_ms: u64,
    /// Accumulated receive.drops before DROP ALARM escalates (default 10).
    #[serde(default = "default_drop_alarm_threshold")]
    pub drop_alarm_threshold: u64,
}

fn default_data_stale_ms() -> u64 {
    10_000
}
fn default_drop_alarm_threshold() -> u64 {
    10
}

impl Default for HealthConfig {
    fn default() -> Self {
        Self {
            data_stale_ms: default_data_stale_ms(),
            drop_alarm_threshold: default_drop_alarm_threshold(),
        }
    }
}

/// PoiLock hysteresis config (TOML: `[poi_lock]`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PoiLockConfig {
    /// Name of the zone PoiLock locks onto (default: "bed").
    #[serde(default = "default_poi_zone_name")]
    pub zone: String,
    /// Consecutive frames consensus must hold to lock on (default: 5).
    #[serde(default = "default_lock_in_frames")]
    pub lock_in_frames: u32,
    /// Consecutive frames without consensus to unlock (default: 10).
    #[serde(default = "default_unlock_frames")]
    pub unlock_frames: u32,
    /// Minimum votes for consensus (default: 2, for 3-gate majority).
    #[serde(default = "default_consensus_threshold")]
    pub consensus_threshold: u8,
    /// Frames to calibrate bed geometry. 0 = skip calibration, use zone geometry.
    #[serde(default = "default_calibration_frames")]
    pub calibration_frames: u32,
    /// Posture consensus gates (TOML: `[poi_lock.gates]`). Selectable criteria
    /// that decide whether an in-zone person qualifies as the POI.
    #[serde(default)]
    pub gates: PostureGatesConfig,
}

fn default_poi_zone_name() -> String {
    "bed".into()
}

fn default_lock_in_frames() -> u32 {
    5
}
fn default_unlock_frames() -> u32 {
    10
}
fn default_consensus_threshold() -> u8 {
    // Containment (required) counts as one passing vote, so a threshold of 1
    // means "in the bed zone is sufficient to be POI"; posture gates only add
    // corroboration / candidate ranking. Raise to 2 to also demand a posture
    // vote (e.g. lying) before locking.
    1
}
fn default_calibration_frames() -> u32 {
    0
}

impl Default for PoiLockConfig {
    fn default() -> Self {
        Self {
            zone: "bed".into(),
            lock_in_frames: 5,
            unlock_frames: 10,
            consensus_threshold: default_consensus_threshold(),
            calibration_frames: 0,
            gates: PostureGatesConfig::default(),
        }
    }
}

// ── POI posture gates: policy only ───────────────────────────
// The *mechanism* (evaluating a gate against an entity + zone) lives in
// `poi_lock.rs`. Here we declare WHICH gates are active and their thresholds,
// so the decision criteria are fully markable from TOML.

/// COCO-17 keypoint set a containment gate requires inside the POI zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeypointSet {
    /// Nose + eyes + ears (COCO 0..=4).
    Head,
    /// Shoulders + hips (COCO 5, 6, 11, 12).
    Torso,
    /// Head ∪ Torso (COCO 0..=6, 11, 12).
    HeadAndTorso,
}

impl KeypointSet {
    /// COCO-17 indices belonging to this set.
    pub fn indices(self) -> &'static [usize] {
        match self {
            KeypointSet::Head => &[0, 1, 2, 3, 4],
            KeypointSet::Torso => &[5, 6, 11, 12],
            KeypointSet::HeadAndTorso => &[0, 1, 2, 3, 4, 5, 6, 11, 12],
        }
    }
}

/// The part a gate plays in consensus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum GateRole {
    /// Must pass, or the entity is vetoed as POI (hard requirement).
    Required,
    /// Contributes a vote toward `consensus_threshold`.
    #[default]
    Vote,
}

/// Keypoint-containment gate: N keypoints of `part` must fall inside the zone.
///
/// This is the geometric "is the person actually *in* the bed" test — robust to
/// oversized bounding boxes (a bbox corner grazing the zone no longer counts).
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContainmentGate {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_role_required")]
    pub role: GateRole,
    #[serde(default = "default_keypoint_set")]
    pub part: KeypointSet,
    /// Minimum number of `part` keypoints inside the zone (above `min_confidence`).
    #[serde(default = "default_min_inside")]
    pub min_inside: u8,
    /// Minimum keypoint confidence for it to count as "present".
    #[serde(default = "default_kp_min_confidence")]
    pub min_confidence: f32,
}

impl Default for ContainmentGate {
    fn default() -> Self {
        Self {
            enabled: true,
            role: GateRole::Required,
            // Torso (shoulders + hips) is the robust default — head keypoints are
            // frequently occluded by pillows/bedding. Flip to `head_and_torso`
            // (with min_inside raised) for the stricter "head + torso inside" rule.
            part: KeypointSet::Torso,
            min_inside: 4,
            min_confidence: 0.3,
        }
    }
}

/// Torso-angle gate: the shoulders→hips vector is near-horizontal (lying).
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TorsoAngleGate {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub role: GateRole,
    #[serde(default = "default_torso_min_deg")]
    pub min_deg: f32,
    #[serde(default = "default_torso_max_deg")]
    pub max_deg: f32,
}

impl Default for TorsoAngleGate {
    fn default() -> Self {
        Self {
            enabled: true,
            role: GateRole::Vote,
            min_deg: 45.0,
            max_deg: 135.0,
        }
    }
}

/// Aspect-ratio gate: bbox wider than tall (`w/h >= min`). Camera-dependent and
/// unreliable with a close/high camera, so disabled by default.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AspectRatioGate {
    #[serde(default = "default_false")]
    pub enabled: bool,
    #[serde(default)]
    pub role: GateRole,
    #[serde(default = "default_aspect_min")]
    pub min: f32,
}

impl Default for AspectRatioGate {
    fn default() -> Self {
        Self {
            enabled: false,
            role: GateRole::Vote,
            min: 0.8,
        }
    }
}

/// The full set of selectable posture gates (TOML: `[poi_lock.gates]`).
#[derive(Debug, Clone, Copy, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct PostureGatesConfig {
    #[serde(default)]
    pub containment: ContainmentGate,
    #[serde(default)]
    pub torso_angle: TorsoAngleGate,
    #[serde(default)]
    pub aspect_ratio: AspectRatioGate,
}

fn default_true() -> bool {
    true
}
fn default_false() -> bool {
    false
}
fn default_role_required() -> GateRole {
    GateRole::Required
}
fn default_keypoint_set() -> KeypointSet {
    KeypointSet::Torso
}
fn default_min_inside() -> u8 {
    4
}
fn default_kp_min_confidence() -> f32 {
    0.3
}
fn default_torso_min_deg() -> f32 {
    45.0
}
fn default_torso_max_deg() -> f32 {
    135.0
}
fn default_aspect_min() -> f32 {
    0.8
}

/// How bbox-vs-zone overlap is normalized (TOML: `overlap_mode`).
///
/// For an oversized detector box next to a zone, the metric decides what
/// "overlap" means:
/// - `ioa_bbox`  — intersection / bbox area  ("how much of the *person* is in
///   the zone") — robust for large boxes; the default.
/// - `ioa_zone`  — intersection / zone area  ("how much of the *zone* is
///   covered") — under-counts small boxes inside a big zone.
/// - `ioa_smaller` — intersection / min(area) — the legacy IoS behaviour.
/// - `iou`       — intersection / union — collapses for large boxes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ZoneOverlapMode {
    Iou,
    IoaSmaller,
    IoaBbox,
    IoaZone,
}

/// A bbox anchor point tested for zone containment (TOML: `anchors`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MembershipAnchor {
    Center,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// Zone membership geometry settings (TOML: `[scene.membership]`).
///
/// Membership = (any configured anchor inside the zone) OR (overlap ≥ threshold
/// under `overlap_mode`). Both sides are policy: pick the anchors that make
/// sense for the zone (a bed wants `center`, not bottom corners — a corner of
/// an oversized box grazing the ROI should not count) and the overlap metric
/// robust to your camera's box sizes.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ZoneMembershipConfig {
    /// Minimum overlap ratio (under `overlap_mode`) for bbox-vs-zone membership.
    /// 0 disables the overlap criterion (anchors only).
    #[serde(default = "default_overlap_threshold")]
    pub overlap_threshold: f32,
    /// Overlap normalization metric.
    #[serde(default = "default_overlap_mode")]
    pub overlap_mode: ZoneOverlapMode,
    /// Bbox anchors tested for containment. Empty disables the anchor criterion
    /// (overlap only). Default: center only.
    #[serde(default = "default_membership_anchors")]
    pub anchors: Vec<MembershipAnchor>,
}

fn default_overlap_threshold() -> f32 {
    0.15
}
fn default_overlap_mode() -> ZoneOverlapMode {
    ZoneOverlapMode::IoaBbox
}
fn default_membership_anchors() -> Vec<MembershipAnchor> {
    vec![MembershipAnchor::Center]
}

impl Default for ZoneMembershipConfig {
    fn default() -> Self {
        Self {
            overlap_threshold: default_overlap_threshold(),
            overlap_mode: default_overlap_mode(),
            anchors: default_membership_anchors(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StreamInfo {
    pub id: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BusConfig {
    #[allow(dead_code)] // Read by serde deserialization; validated at runtime by iceoryx2 init.
    pub backend: String,
    pub service_prefix: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneSettings {
    pub rois: HashMap<String, RoiDef>,
    /// Optional when using mana-launch: section = "scene" can inject
    /// `[scene.poi_lock]`; direct component configs may still use top-level
    /// `[poi_lock]` for backward compatibility.
    #[serde(default)]
    pub poi_lock: Option<PoiLockConfig>,
    #[serde(default)]
    pub membership: ZoneMembershipConfig,
}

/// Zone geometry — internally tagged by `type`.
///
/// TOML examples:
/// ```toml
/// [scene.rois.bed]
/// type = "rect"
/// x = 0.1; y = 0.2; w = 0.8; h = 0.6
///
/// [scene.rois.doorway]
/// type = "line"
/// line = { start = [0.5, 0.0], end = [0.5, 1.0] }
/// line_threshold = 2
///
/// [scene.rois.play_area]
/// type = "polygon"
/// vertices = [[0.1, 0.1], [0.9, 0.1], [0.9, 0.9], [0.1, 0.9]]
/// ```
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RoiDef {
    /// Axis-aligned rectangle (default).
    Rect { x: f32, y: f32, w: f32, h: f32 },
    /// Convex/concave polygon via ray-casting.
    #[serde(alias = "poly")]
    Polygon { vertices: Vec<[f32; 2]> },
    /// Directed line segment for crossing detection.
    Line {
        line: LineDef,
        /// Minimum crossing frames to trigger (default: 1).
        #[serde(default = "default_line_threshold")]
        line_threshold: usize,
    },
}

fn default_line_threshold() -> usize {
    1
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)] // Deserialized by serde; validated at runtime via line crossing logic.
pub struct LineDef {
    pub start: [f32; 2],
    pub end: [f32; 2],
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VizSettings {
    #[allow(dead_code)] // Read by serde deserialization; passed to viz subsystem via from_file.
    pub rerun_addr: String,
}

impl SpatialConfig {
    pub fn from_file(path: &str) -> anyhow::Result<Self> {
        let full: FullConfig = toml::from_str(&std::fs::read_to_string(path)?)?;
        let membership = full.scene.membership.clone();
        if !membership.overlap_threshold.is_finite()
            || !(0.0..=1.0).contains(&membership.overlap_threshold)
        {
            anyhow::bail!("scene.membership.overlap_threshold must be finite and in [0.0, 1.0]");
        }
        let poi_lock = full.scene.poi_lock.clone().unwrap_or(full.poi_lock);
        let ta = &poi_lock.gates.torso_angle;
        if ta.enabled && ta.min_deg > ta.max_deg {
            anyhow::bail!(
                "poi_lock.gates.torso_angle: min_deg ({}) must be <= max_deg ({})",
                ta.min_deg,
                ta.max_deg
            );
        }
        Ok(Self {
            stream: full.stream,
            bus: full.bus,
            qos: full.qos,
            scene: full.scene,
            viz: full.viz,
            poi_lock,
            membership,
            health: full.health,
        })
    }
    pub fn rois(&self) -> &HashMap<String, RoiDef> {
        &self.scene.rois
    }
}

// Full TOML config (we only use subset of fields)
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FullConfig {
    stream: StreamInfo,
    bus: BusConfig,
    #[serde(default)]
    qos: mana_bus::QosConfig,
    scene: SceneSettings,
    viz: Option<VizSettings>,
    #[serde(default)]
    poi_lock: PoiLockConfig,
    #[serde(default)]
    health: HealthConfig,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_membership_defaults_to_partial_overlap_threshold() {
        let toml = r#"
[stream]
id = "cam"
[bus]
backend = "iceoryx2"
service_prefix = "mana"
[scene]
[scene.rois.bed]
type = "rect"
x = 0.37
y = 0.15
w = 0.22
h = 0.65
"#;
        let cfg: FullConfig = toml::from_str(toml).expect("valid spatial config");
        assert_eq!(cfg.scene.membership.overlap_threshold, 0.15);
    }

    #[test]
    fn scene_nested_poi_lock_parses_for_mana_launch_params() {
        let toml = r#"
[stream]
id = "cam"
[bus]
backend = "iceoryx2"
service_prefix = "mana"
[scene.membership]
overlap_threshold = 0.2
[scene.poi_lock]
zone = "bed"
lock_in_frames = 7
unlock_frames = 12
[scene.rois.bed]
type = "rect"
x = 0.37
y = 0.15
w = 0.22
h = 0.65
"#;
        let full: FullConfig = toml::from_str(toml).expect("valid spatial config");
        let poi_lock = full.scene.poi_lock.expect("scene.poi_lock present");

        assert_eq!(full.scene.membership.overlap_threshold, 0.2);
        assert_eq!(poi_lock.zone, "bed");
        assert_eq!(poi_lock.lock_in_frames, 7);
        assert_eq!(poi_lock.unlock_frames, 12);
    }

    #[test]
    fn poi_lock_gates_policy_parses_and_defaults() {
        let toml = r#"
[stream]
id = "cam"
[bus]
backend = "iceoryx2"
service_prefix = "mana"
[scene.poi_lock]
zone = "bed"
consensus_threshold = 1
[scene.poi_lock.gates.containment]
role = "required"
part = "head_and_torso"
min_inside = 5
[scene.poi_lock.gates.aspect_ratio]
enabled = true
[scene.rois.bed]
type = "rect"
x = 0.37
y = 0.15
w = 0.22
h = 0.65
"#;
        let full: FullConfig = toml::from_str(toml).expect("valid spatial config");
        let gates = full.scene.poi_lock.expect("scene.poi_lock present").gates;

        // Explicit containment policy.
        assert!(gates.containment.enabled);
        assert_eq!(gates.containment.role, GateRole::Required);
        assert_eq!(gates.containment.part, KeypointSet::HeadAndTorso);
        assert_eq!(gates.containment.min_inside, 5);
        // Unspecified sub-field falls back to its default.
        assert_eq!(gates.containment.min_confidence, 0.3);
        // torso_angle omitted entirely → whole gate is its default (enabled vote).
        assert!(gates.torso_angle.enabled);
        assert_eq!(gates.torso_angle.role, GateRole::Vote);
        // aspect_ratio explicitly enabled.
        assert!(gates.aspect_ratio.enabled);
    }
}
