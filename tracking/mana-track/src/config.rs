//! mana-track/src/config.rs — TOML deserialization for [tracker] section.
use serde::{Deserialize, Serialize};

/// Operational health thresholds — tunable per deployment.
/// Defaults are reasonable for 1–2 Hz clinical pipelines.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HealthConfig {
    /// Time (ms) without ANY input data before declaring BLIND (default 10s).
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

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrackConfig {
    /// Stream identity injected by mana-launch (`[stream]`). Accepted and
    /// ignored — track has no per-stream params but every launched component
    /// receives this section, so the config must not reject it (matches
    /// scene-spatial / scene-clinical). Absent when run standalone.
    #[serde(default)]
    pub stream: StreamInfo,
    pub bus: BusConfig,
    /// Declarative per-topic QoS (ADR-016). Absent → iceoryx2 defaults.
    #[serde(default)]
    pub qos: mana_bus::QosConfig,
    #[serde(default)]
    pub tracker: TrackerParams,
    #[serde(default)]
    pub scene_gauge: SceneGaugeConfig,
    /// Operational health thresholds — tunable per deployment.
    #[serde(default)]
    pub health: HealthConfig,
    /// Body state estimator (C1: head). Absent → body estimation disabled.
    #[serde(default)]
    pub body: Option<BodyConfig>,
}

/// Stream identity from the `[stream]` section (id + description).
#[derive(Debug, Default, Deserialize)]
pub struct StreamInfo {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BusConfig {
    /// Transport backend. Currently only `"iceoryx2"` is supported;
    /// any other value causes the service to exit with an error at startup.
    /// Multi-backend support is deferred to a future release.
    pub backend: String,
    pub service_prefix: String,
}

/// Per-class tracking thresholds — tuned for 1–2 fps, single-room,
/// 1–2 person clinical monitoring.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrackerParams {
    /// Minimum detector confidence to consider a detection for tracking.
    #[serde(default = "default_confidence")]
    pub confidence_floor: f32,
    /// IoU above this threshold → detection belongs to the same entity.
    #[serde(default = "default_iou")]
    pub iou_threshold: f32,
    /// Normalised centroid-distance fallback threshold
    /// (distance / bbox_diagonal).
    #[serde(default = "default_dist")]
    pub dist_threshold: f32,
    /// Kalman process-noise for position (normalised coords²).
    #[serde(default = "default_process_noise_pos")]
    pub process_noise_pos: f32,
    /// Kalman process-noise for velocity.
    #[serde(default = "default_process_noise_vel")]
    pub process_noise_vel: f32,
    /// Kalman measurement-noise (normalised coords²).
    #[serde(default = "default_measurement_noise")]
    pub measurement_noise: f32,
    /// Initial state uncertainty.
    #[serde(default = "default_initial_uncertainty")]
    pub initial_uncertainty: f32,
    /// Velocity decay per second.
    #[serde(default = "default_velocity_decay")]
    pub velocity_decay: f32,
    /// M‑de‑N window size.
    #[serde(default = "default_confirm_window")]
    pub confirm_window: u32,
    /// Minimum positive observations within the window.
    #[serde(default = "default_confirm_min_present")]
    pub confirm_min_present: u32,
    /// Consecutive misses before an unconfirmed track is garbage-collected.
    #[serde(default = "default_max_age")]
    pub max_age_frames: u32,
    /// Consecutive misses before a confirmed track is garbage-collected.
    #[serde(default = "default_max_misses")]
    pub max_misses: u32,
    /// Confidence EMA time constant in milliseconds. 0 = passthrough.
    #[serde(default = "default_confidence_ema_tau")]
    pub confidence_ema_tau_ms: f32,

    // ── Multi-modal thresholds (P1.1+) ──────────────────────
    /// Pose bbox-to-track IoU threshold for keypoint assignment.
    /// Pose keypoints are only assigned to tracks whose predicted
    /// bbox overlaps with the pose bbox by at least this IoU.
    /// Range 0.0–1.0. Default 0.3 matches common COCO pose tracking
    /// thresholds.
    #[serde(default = "default_pose_iou")]
    pub pose_iou_threshold: f32,
    // NOTE: pose staleness is intentionally NOT handled here. The tracker is
    // mechanism-pure — it ships keypoints + `pose_timestamp_ns` and a consumer
    // applies its own staleness policy (a fall detector wants 200ms, a logger
    // 5s). That threshold belongs in the consuming crate's config, not here
    // (mechanism vs policy — same reasoning as ADR-005's role-free Entity).

    // ── Multi-modal (P1-post) ──────────────────────────────
    /// Segment bbox-to-track IoU threshold for mask assignment.
    /// Range 0.0–1.0. Default 0.2 — masks are less precise than
    /// keypoints for IoU matching (the crop offset defines the bbox
    /// in pixel space, which can shift after normalisation).
    #[serde(default = "default_mask_iou")]
    pub mask_iou_threshold: f32,
    /// Wall-clock seconds without a fresh frame before the tracker
    /// enters starvation mode. While starved, tracks are coasted
    /// forward and `missed_frames` increments each tick, so tracks
    /// eventually get garbage-collected. readiness=false is published
    /// in the heartbeat for the supervisor's graduated watchdog.
    /// Default 5.0 s — 2× the expected max inter-frame gap at 2 fps.
    #[serde(default = "default_starvation_timeout")]
    pub starvation_timeout_secs: f64,

    /// Upper clamp on the Kalman prediction `dt` (seconds). Message timestamps
    /// drive `dt`, so after an RTSP reconnect (or any stream gap) the first
    /// frame's `dt` can be many seconds — predicting `x += v·dt` over that
    /// flings the bbox and blows up the covariance (`q ∝ dt²`), wrecking
    /// association on recovery. Clamping caps how far one predict step can
    /// extrapolate; it does NOT affect miss-count GC (which counts frames, not
    /// seconds). Set it above your normal inter-frame gap (e.g. the i-frame
    /// cadence) so steady-state prediction is untouched. Default 2.0 s.
    #[serde(default = "default_max_dt")]
    pub max_dt_secs: f32,
}

const DEFAULT_CONFIDENCE_FLOOR: f32 = mana_types::TRACKER_DEFAULT_CONFIDENCE_FLOOR;
const DEFAULT_IOU_THRESHOLD: f32 = 0.15;
const DEFAULT_DIST_THRESHOLD: f32 = 1.5;
const DEFAULT_PROCESS_NOISE_POS: f32 = 5e-5;
const DEFAULT_PROCESS_NOISE_VEL: f32 = 1e-3;
const DEFAULT_MEASUREMENT_NOISE: f32 = 5e-4;
const DEFAULT_INITIAL_UNCERTAINTY: f32 = 1.0;
const DEFAULT_VELOCITY_DECAY: f32 = 1.0;
const DEFAULT_CONFIRM_WINDOW: u32 = 4;
const DEFAULT_CONFIRM_MIN_PRESENT: u32 = 2;
const DEFAULT_MAX_AGE_FRAMES: u32 = 15;
const DEFAULT_MAX_MISSES: u32 = 8;
const DEFAULT_CONFIDENCE_EMA_TAU_MS: f32 = 500.0;
const DEFAULT_POSE_IOU_THRESHOLD: f32 = 0.3;
const DEFAULT_MASK_IOU_THRESHOLD: f32 = 0.2;
const DEFAULT_STARVATION_TIMEOUT: f64 = 5.0;
const DEFAULT_MAX_DT_SECS: f32 = 2.0;

// Serde #[serde(default = "...")] requires fn pointers, not consts.
// These wrappers exist only to bridge that gap.
macro_rules! default_fn {
    ($name:ident: $ty:ty = $val:ident) => {
        #[doc(hidden)]
        #[allow(non_upper_case_globals)]
        fn $name() -> $ty {
            $val
        }
    };
}

default_fn!(default_confidence: f32 = DEFAULT_CONFIDENCE_FLOOR);
default_fn!(default_iou: f32 = DEFAULT_IOU_THRESHOLD);
default_fn!(default_dist: f32 = DEFAULT_DIST_THRESHOLD);
default_fn!(default_process_noise_pos: f32 = DEFAULT_PROCESS_NOISE_POS);
default_fn!(default_process_noise_vel: f32 = DEFAULT_PROCESS_NOISE_VEL);
default_fn!(default_measurement_noise: f32 = DEFAULT_MEASUREMENT_NOISE);
default_fn!(default_initial_uncertainty: f32 = DEFAULT_INITIAL_UNCERTAINTY);
default_fn!(default_velocity_decay: f32 = DEFAULT_VELOCITY_DECAY);
default_fn!(default_confirm_window: u32 = DEFAULT_CONFIRM_WINDOW);
default_fn!(default_confirm_min_present: u32 = DEFAULT_CONFIRM_MIN_PRESENT);
default_fn!(default_max_age: u32 = DEFAULT_MAX_AGE_FRAMES);
default_fn!(default_max_misses: u32 = DEFAULT_MAX_MISSES);
default_fn!(default_confidence_ema_tau: f32 = DEFAULT_CONFIDENCE_EMA_TAU_MS);
default_fn!(default_pose_iou: f32 = DEFAULT_POSE_IOU_THRESHOLD);
default_fn!(default_mask_iou: f32 = DEFAULT_MASK_IOU_THRESHOLD);
default_fn!(default_starvation_timeout: f64 = DEFAULT_STARVATION_TIMEOUT);
default_fn!(default_max_dt: f32 = DEFAULT_MAX_DT_SECS);

impl TrackerParams {
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut errs = Vec::new();
        check_f32_finite("tracker.confidence_floor", self.confidence_floor, &mut errs);
        check_f32_finite("tracker.iou_threshold", self.iou_threshold, &mut errs);
        check_f32_finite("tracker.dist_threshold", self.dist_threshold, &mut errs);
        check_f32_finite(
            "tracker.process_noise_pos",
            self.process_noise_pos,
            &mut errs,
        );
        check_f32_finite(
            "tracker.process_noise_vel",
            self.process_noise_vel,
            &mut errs,
        );
        check_f32_finite(
            "tracker.measurement_noise",
            self.measurement_noise,
            &mut errs,
        );
        check_f32_finite(
            "tracker.initial_uncertainty",
            self.initial_uncertainty,
            &mut errs,
        );
        check_f32_finite("tracker.velocity_decay", self.velocity_decay, &mut errs);
        check_f32_finite(
            "tracker.confidence_ema_tau_ms",
            self.confidence_ema_tau_ms,
            &mut errs,
        );
        check_f32_finite(
            "tracker.pose_iou_threshold",
            self.pose_iou_threshold,
            &mut errs,
        );
        check_f32_finite(
            "tracker.mask_iou_threshold",
            self.mask_iou_threshold,
            &mut errs,
        );
        check_f32_finite("tracker.max_dt_secs", self.max_dt_secs, &mut errs);
        if !self.starvation_timeout_secs.is_finite() {
            errs.push(format!(
                "tracker.starvation_timeout_secs must be finite (got {})",
                self.starvation_timeout_secs
            ));
        }
        if self.confidence_floor < 0.0 || self.confidence_floor > 1.0 {
            errs.push("tracker.confidence_floor must be in [0.0, 1.0]".into());
        }
        if self.iou_threshold < 0.0 || self.iou_threshold > 1.0 {
            errs.push("tracker.iou_threshold must be in [0.0, 1.0]".into());
        }
        if self.dist_threshold < 0.0 {
            errs.push("tracker.dist_threshold must be >= 0".into());
        }
        if self.confirm_window == 0 {
            errs.push("tracker.confirm_window must be > 0".into());
        }
        if self.confirm_min_present == 0 || self.confirm_min_present > self.confirm_window {
            errs.push("tracker.confirm_min_present must be in [1, confirm_window]".into());
        }
        if self.starvation_timeout_secs < 0.0 {
            errs.push("tracker.starvation_timeout_secs must be >= 0".into());
        }
        if self.pose_iou_threshold < 0.0 || self.pose_iou_threshold > 1.0 {
            errs.push("tracker.pose_iou_threshold must be in [0.0, 1.0]".into());
        }
        if self.mask_iou_threshold < 0.0 || self.mask_iou_threshold > 1.0 {
            errs.push("tracker.mask_iou_threshold must be in [0.0, 1.0]".into());
        }
        if self.max_misses == 0 {
            errs.push("tracker.max_misses must be > 0".into());
        }
        if self.max_age_frames == 0 {
            errs.push("tracker.max_age_frames must be > 0".into());
        }
        if self.max_dt_secs <= 0.0 || self.max_dt_secs > 60.0 {
            errs.push("tracker.max_dt_secs must be in (0.0, 60.0]".into());
        }
        if self.process_noise_pos < 0.0 {
            errs.push(format!(
                "tracker.process_noise_pos must be >= 0 (got {:.2e})",
                self.process_noise_pos
            ));
        }
        if self.process_noise_vel < 0.0 {
            errs.push(format!(
                "tracker.process_noise_vel must be >= 0 (got {:.2e})",
                self.process_noise_vel
            ));
        }
        if self.measurement_noise < 0.0 {
            errs.push(format!(
                "tracker.measurement_noise must be >= 0 (got {:.2e})",
                self.measurement_noise
            ));
        }
        if self.initial_uncertainty < 0.0 {
            errs.push(format!(
                "tracker.initial_uncertainty must be >= 0 (got {:.2e})",
                self.initial_uncertainty
            ));
        }
        if self.velocity_decay < 0.0 || self.velocity_decay > 1.0 {
            errs.push(format!(
                "tracker.velocity_decay must be in [0.0, 1.0] (got {:.2})",
                self.velocity_decay
            ));
        }
        if errs.is_empty() {
            Ok(())
        } else {
            Err(errs)
        }
    }
}

impl Default for TrackerParams {
    fn default() -> Self {
        Self {
            confidence_floor: DEFAULT_CONFIDENCE_FLOOR,
            iou_threshold: DEFAULT_IOU_THRESHOLD,
            dist_threshold: DEFAULT_DIST_THRESHOLD,
            process_noise_pos: DEFAULT_PROCESS_NOISE_POS,
            process_noise_vel: DEFAULT_PROCESS_NOISE_VEL,
            measurement_noise: DEFAULT_MEASUREMENT_NOISE,
            initial_uncertainty: DEFAULT_INITIAL_UNCERTAINTY,
            velocity_decay: DEFAULT_VELOCITY_DECAY,
            confirm_window: DEFAULT_CONFIRM_WINDOW,
            confirm_min_present: DEFAULT_CONFIRM_MIN_PRESENT,
            max_age_frames: DEFAULT_MAX_AGE_FRAMES,
            max_misses: DEFAULT_MAX_MISSES,
            confidence_ema_tau_ms: DEFAULT_CONFIDENCE_EMA_TAU_MS,
            pose_iou_threshold: DEFAULT_POSE_IOU_THRESHOLD,
            mask_iou_threshold: DEFAULT_MASK_IOU_THRESHOLD,
            starvation_timeout_secs: DEFAULT_STARVATION_TIMEOUT,
            max_dt_secs: DEFAULT_MAX_DT_SECS,
        }
    }
}

impl TrackConfig {
    pub fn from_file(path: &str) -> anyhow::Result<Self> {
        Ok(toml::from_str(&std::fs::read_to_string(path)?)?)
    }
}

// ── SceneGauge Config ────────────────────────────────────────

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneGaugeConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_hysteresis")]
    pub profile_hysteresis_frames: u32,
    #[serde(default = "default_static")]
    pub static_threshold: f32,
    #[serde(default = "default_dynamic")]
    pub dynamic_threshold: f32,
    #[serde(default = "default_chaotic")]
    pub chaotic_threshold: f32,
    /// EMA smoothing factor for the scene-velocity energy (0..1). Higher =
    /// faster response, lower = more jitter rejection. Policy, not mechanism:
    /// the smoothing window is per-stream tuning, same as the thresholds.
    #[serde(default = "default_ema_alpha")]
    pub ema_alpha: f32,
}

fn default_hysteresis() -> u32 {
    15
}
fn default_static() -> f32 {
    0.1
}
fn default_dynamic() -> f32 {
    0.5
}
fn default_chaotic() -> f32 {
    1.0
}
fn default_ema_alpha() -> f32 {
    0.3
}

impl Default for SceneGaugeConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            profile_hysteresis_frames: 15,
            static_threshold: 0.1,
            dynamic_threshold: 0.5,
            chaotic_threshold: 1.0,
            ema_alpha: 0.3,
        }
    }
}

// ── Body Config (sprint C1: head, C2: hands + feet) ────────

/// Per-limb tier-3 fallback strategy.
///
/// - `"coast"` — Kalman coast only (conservative, for blanket-covered limbs).
/// - `"mask"` — mask extreme toward bed direction (for uncovered limbs).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HandConfig {
    #[serde(default = "default_hand_tier3")]
    pub tier3_strategy: String,
    #[serde(default = "default_hand_min_distal")]
    pub min_distal_conf: f32,
    #[serde(default = "default_hand_min_proximal")]
    pub min_proximal_conf: f32,
    #[serde(default = "default_hand_distal_ratio")]
    pub distal_ratio: f32,
    #[serde(default = "default_hand_inferred_base")]
    pub inferred_base_confidence: f32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FootConfig {
    #[serde(default = "default_foot_tier3")]
    pub tier3_strategy: String,
    #[serde(default = "default_foot_min_distal")]
    pub min_distal_conf: f32,
    #[serde(default = "default_foot_min_proximal")]
    pub min_proximal_conf: f32,
    #[serde(default = "default_foot_distal_ratio")]
    pub distal_ratio: f32,
    #[serde(default = "default_foot_inferred_base")]
    pub inferred_base_confidence: f32,
}

/// Body state estimator config.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BodyConfig {
    /// Bed zone polygon vertices in normalised [0,1] coords.
    /// First two vertices = cabecera (head end), last two = base (feet end).
    /// Must have ≥ 4 vertices. Empty vec → tier 3 (mask extreme) disabled.
    #[serde(default)]
    pub bed_zone: Vec<[f32; 2]>,
    #[serde(default = "default_body_min_face_conf")]
    pub min_face_confidence: f32,
    #[serde(default = "default_body_min_shoulder_conf")]
    pub min_shoulder_confidence: f32,
    #[serde(default = "default_head_shoulder_ratio")]
    pub head_shoulder_ratio: f32,
    #[serde(default = "default_body_max_interp_ms")]
    pub max_interpolation_ms: u32,
    #[serde(default = "default_body_kalman_pos")]
    pub kalman_process_noise_pos: f32,
    #[serde(default = "default_body_kalman_vel")]
    pub kalman_process_noise_vel: f32,
    #[serde(default = "default_body_kalman_meas")]
    pub kalman_measurement_noise: f32,
    #[serde(default = "default_body_conf_decay")]
    pub confidence_decay_per_sec: f32,
    /// Kalman velocity retention factor per second. Higher = more smoothing,
    /// lower = more responsive. Retained fraction = 1 / (1 + decay × dt).
    /// Default 1.0 → ~50% velocity retained after 1 second at 1 fps.
    #[serde(default = "default_body_kalman_vel_decay")]
    pub kalman_velocity_decay: f32,
    /// Initial position uncertainty in normalised coords. Larger = trust first
    /// measurement less, slower convergence. Default 1.0 = full-frame uncertainty.
    #[serde(default = "default_body_kalman_init_uncert")]
    pub kalman_initial_uncertainty: f32,
    /// Upper clamp on Kalman prediction `dt` in seconds for the head Kalman.
    /// Prevents extrapolation blow-up after stream gaps (same rationale as
    /// `tracker.max_dt_secs`). Default 2.0 s.
    #[serde(default = "default_body_kalman_max_dt")]
    pub kalman_max_dt_secs: f32,
    /// Base confidence assigned when provenance is InferredFromPrior.
    /// Head default 0.35 — mask extreme is a weak prior.
    #[serde(default = "default_head_inferred_base")]
    pub head_inferred_base_confidence: f32,
    /// Fraction of the frame diagonal to offset the mask-extreme position
    /// toward the bed direction (tier 3 fallback for head and limbs).
    /// Default 0.05 (5 % of frame diagonal — ~54 px at 1080p).
    #[serde(default = "default_mask_extreme_offset")]
    pub mask_extreme_offset: f32,
    #[serde(default)]
    pub hand: HandConfig,
    #[serde(default)]
    pub foot: FootConfig,
    /// Torso estimation config (C3). Uses entity bbox — no Kalman needed.
    #[serde(default)]
    pub torso: TorsoConfig,
    /// MHP region fusion (C3). Optional — when absent, MHP is disabled.
    /// When present, cross-references keypoint estimates against anatomical
    /// regions derived from the mask to boost confidence on agreement.
    #[serde(default)]
    pub mhp: Option<MhpConfig>,
    /// Calibration drift detector (C3). Optional — when present, monitors
    /// body part positions relative to the configured bed zone for systematic
    /// drift indicating camera displacement.
    #[serde(default)]
    pub calibration_drift: Option<CalibrationDriftConfig>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TorsoConfig {
    #[serde(default = "default_torso_min_entity_conf")]
    pub min_entity_conf: f32,
    #[serde(default = "default_torso_height_ratio")]
    pub torso_height_ratio: f32,
    #[serde(default = "default_torso_width_ratio")]
    pub torso_width_ratio: f32,
    #[serde(default = "default_body_conf_decay")]
    pub conf_decay_per_sec: f32,
    #[serde(default = "default_body_max_interp_ms")]
    pub max_interpolation_ms: u32,
    #[serde(default = "default_body_kalman_max_dt")]
    pub max_dt_secs: f32,
    #[serde(default = "default_torso_mask_width_scale")]
    pub mask_width_scale: f32,
    #[serde(default = "default_torso_mask_height_scale")]
    pub mask_height_scale: f32,
    #[serde(default = "default_torso_inferred_base")]
    pub inferred_base_confidence: f32,
    /// Fraction of `min_entity_conf` that defines the width of the
    /// `Interpolated` transition zone. Default 0.3 — the zone starts
    /// at 70 % of `min_entity_conf`.
    #[serde(default = "default_torso_interpolation_margin")]
    pub interpolation_margin_ratio: f32,
}

const DEFAULT_TORSO_MIN_ENTITY_CONF: f32 = 0.3;
const DEFAULT_TORSO_HEIGHT_RATIO: f32 = 0.4;
const DEFAULT_TORSO_WIDTH_RATIO: f32 = 0.8;
const DEFAULT_TORSO_MASK_WIDTH_SCALE: f32 = 0.7;
const DEFAULT_TORSO_MASK_HEIGHT_SCALE: f32 = 0.6;
const DEFAULT_TORSO_INTERPOLATION_MARGIN: f32 = 0.3;

default_fn!(default_torso_min_entity_conf: f32 = DEFAULT_TORSO_MIN_ENTITY_CONF);
default_fn!(default_torso_height_ratio: f32 = DEFAULT_TORSO_HEIGHT_RATIO);
default_fn!(default_torso_width_ratio: f32 = DEFAULT_TORSO_WIDTH_RATIO);
default_fn!(default_torso_mask_width_scale: f32 = DEFAULT_TORSO_MASK_WIDTH_SCALE);
default_fn!(default_torso_mask_height_scale: f32 = DEFAULT_TORSO_MASK_HEIGHT_SCALE);
default_fn!(default_torso_interpolation_margin: f32 = DEFAULT_TORSO_INTERPOLATION_MARGIN);

impl BodyConfig {
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut errs = Vec::new();
        check_f32_finite(
            "body.torso.min_entity_conf",
            self.torso.min_entity_conf,
            &mut errs,
        );
        check_f32_finite(
            "body.torso.torso_height_ratio",
            self.torso.torso_height_ratio,
            &mut errs,
        );
        check_f32_finite(
            "body.torso.torso_width_ratio",
            self.torso.torso_width_ratio,
            &mut errs,
        );
        check_f32_finite(
            "body.torso.conf_decay_per_sec",
            self.torso.conf_decay_per_sec,
            &mut errs,
        );
        check_f32_finite("body.torso.max_dt_secs", self.torso.max_dt_secs, &mut errs);
        check_f32_finite(
            "body.torso.inferred_base_confidence",
            self.torso.inferred_base_confidence,
            &mut errs,
        );
        check_f32_finite(
            "body.torso.mask_width_scale",
            self.torso.mask_width_scale,
            &mut errs,
        );
        check_f32_finite(
            "body.torso.mask_height_scale",
            self.torso.mask_height_scale,
            &mut errs,
        );
        check_f32_finite(
            "body.mask_extreme_offset",
            self.mask_extreme_offset,
            &mut errs,
        );
        if self.mask_extreme_offset <= 0.0 || self.mask_extreme_offset > 0.5 {
            errs.push(format!(
                "body.mask_extreme_offset must be in (0.0, 0.5] (got {})",
                self.mask_extreme_offset
            ));
        }
        check_f32_finite(
            "body.head_inferred_base_confidence",
            self.head_inferred_base_confidence,
            &mut errs,
        );
        check_f32_finite(
            "body.hand.inferred_base_confidence",
            self.hand.inferred_base_confidence,
            &mut errs,
        );
        check_f32_finite(
            "body.foot.inferred_base_confidence",
            self.foot.inferred_base_confidence,
            &mut errs,
        );
        check_f32_finite(
            "body.min_face_confidence",
            self.min_face_confidence,
            &mut errs,
        );
        check_f32_finite(
            "body.min_shoulder_confidence",
            self.min_shoulder_confidence,
            &mut errs,
        );
        check_f32_finite(
            "body.head_shoulder_ratio",
            self.head_shoulder_ratio,
            &mut errs,
        );
        check_f32_finite(
            "body.confidence_decay_per_sec",
            self.confidence_decay_per_sec,
            &mut errs,
        );
        check_f32_finite(
            "body.kalman_process_noise_pos",
            self.kalman_process_noise_pos,
            &mut errs,
        );
        check_f32_finite(
            "body.kalman_process_noise_vel",
            self.kalman_process_noise_vel,
            &mut errs,
        );
        check_f32_finite(
            "body.kalman_measurement_noise",
            self.kalman_measurement_noise,
            &mut errs,
        );
        check_f32_finite(
            "body.kalman_velocity_decay",
            self.kalman_velocity_decay,
            &mut errs,
        );
        check_f32_finite(
            "body.kalman_initial_uncertainty",
            self.kalman_initial_uncertainty,
            &mut errs,
        );
        check_f32_finite(
            "body.kalman_max_dt_secs",
            self.kalman_max_dt_secs,
            &mut errs,
        );
        check_f32_finite(
            "body.hand.min_distal_conf",
            self.hand.min_distal_conf,
            &mut errs,
        );
        check_f32_finite(
            "body.hand.min_proximal_conf",
            self.hand.min_proximal_conf,
            &mut errs,
        );
        check_f32_finite("body.hand.distal_ratio", self.hand.distal_ratio, &mut errs);
        check_f32_finite(
            "body.foot.min_distal_conf",
            self.foot.min_distal_conf,
            &mut errs,
        );
        check_f32_finite(
            "body.foot.min_proximal_conf",
            self.foot.min_proximal_conf,
            &mut errs,
        );
        check_f32_finite("body.foot.distal_ratio", self.foot.distal_ratio, &mut errs);
        if self.bed_zone.len() < 4 {
            errs.push(format!(
                "body.bed_zone requires ≥ 4 vertices (got {}). Example default: \
                 bed_zone = [[0.1, 0.1], [0.9, 0.1], [0.85, 0.9], [0.15, 0.9]] \
                 (first two = cabecera/head end, last two = pies/feet end)",
                self.bed_zone.len()
            ));
        }
        if self.min_face_confidence <= 0.0 || self.min_face_confidence > 1.0 {
            errs.push(format!(
                "body.min_face_confidence must be in (0.0, 1.0] (got {}). \
                 Conf = 0.0 would pass keypoints the detector rejected — degenerate head at (0,0).",
                self.min_face_confidence
            ));
        }
        if self.min_shoulder_confidence <= 0.0 || self.min_shoulder_confidence > 1.0 {
            errs.push(format!(
                "body.min_shoulder_confidence must be in (0.0, 1.0] (got {})",
                self.min_shoulder_confidence
            ));
        }
        if !(0.01..=0.5).contains(&self.head_shoulder_ratio) {
            errs.push(format!(
                "body.head_shoulder_ratio must be in [0.01, 0.5] (got {})",
                self.head_shoulder_ratio
            ));
        }
        if self.confidence_decay_per_sec < 0.0 {
            errs.push(format!(
                "body.confidence_decay_per_sec must be >= 0 (got {})",
                self.confidence_decay_per_sec
            ));
        }
        if self.kalman_process_noise_pos < 0.0
            || self.kalman_process_noise_vel < 0.0
            || self.kalman_measurement_noise < 0.0
        {
            errs.push(format!(
                "body kalman noise params must be >= 0 (pos={:.2e} vel={:.2e} meas={:.2e})",
                self.kalman_process_noise_pos,
                self.kalman_process_noise_vel,
                self.kalman_measurement_noise
            ));
        }
        if self.kalman_velocity_decay < 0.0 {
            errs.push(format!(
                "body.kalman_velocity_decay must be >= 0 (got {})",
                self.kalman_velocity_decay
            ));
        }
        if self.kalman_initial_uncertainty <= 0.0 {
            errs.push(format!(
                "body.kalman_initial_uncertainty must be > 0 (got {})",
                self.kalman_initial_uncertainty
            ));
        }
        if self.kalman_max_dt_secs <= 0.0 || self.kalman_max_dt_secs > 60.0 {
            errs.push(format!(
                "body.kalman_max_dt_secs must be in (0.0, 60.0] (got {:.2})",
                self.kalman_max_dt_secs,
            ));
        }
        if !matches!(self.hand.tier3_strategy.as_str(), "coast" | "mask") {
            errs.push(format!(
                "body.hand.tier3_strategy must be \"coast\" or \"mask\" (got \"{}\")",
                self.hand.tier3_strategy
            ));
        }
        if self.hand.min_distal_conf <= 0.0 || self.hand.min_distal_conf > 1.0 {
            errs.push(format!(
                "body.hand.min_distal_conf must be in (0.0, 1.0] (got {})",
                self.hand.min_distal_conf
            ));
        }
        if self.hand.min_proximal_conf <= 0.0 || self.hand.min_proximal_conf > 1.0 {
            errs.push(format!(
                "body.hand.min_proximal_conf must be in (0.0, 1.0] (got {})",
                self.hand.min_proximal_conf
            ));
        }
        if self.hand.distal_ratio <= 0.0 || self.hand.distal_ratio > 0.5 {
            errs.push(format!(
                "body.hand.distal_ratio must be in (0.0, 0.5] (got {})",
                self.hand.distal_ratio
            ));
        }
        if !matches!(self.foot.tier3_strategy.as_str(), "coast" | "mask") {
            errs.push(format!(
                "body.foot.tier3_strategy must be \"coast\" or \"mask\" (got \"{}\")",
                self.foot.tier3_strategy
            ));
        }
        if self.foot.min_distal_conf <= 0.0 || self.foot.min_distal_conf > 1.0 {
            errs.push(format!(
                "body.foot.min_distal_conf must be in (0.0, 1.0] (got {})",
                self.foot.min_distal_conf
            ));
        }
        if self.foot.min_proximal_conf <= 0.0 || self.foot.min_proximal_conf > 1.0 {
            errs.push(format!(
                "body.foot.min_proximal_conf must be in (0.0, 1.0] (got {})",
                self.foot.min_proximal_conf
            ));
        }
        if self.foot.distal_ratio <= 0.0 || self.foot.distal_ratio > 0.5 {
            errs.push(format!(
                "body.foot.distal_ratio must be in (0.0, 0.5] (got {})",
                self.foot.distal_ratio
            ));
        }
        if self.torso.min_entity_conf <= 0.0 || self.torso.min_entity_conf > 1.0 {
            errs.push(format!(
                "body.torso.min_entity_conf must be in (0.0, 1.0] (got {})",
                self.torso.min_entity_conf
            ));
        }
        if self.torso.torso_height_ratio <= 0.0 || self.torso.torso_height_ratio > 1.0 {
            errs.push(format!(
                "body.torso.torso_height_ratio must be in (0.0, 1.0] (got {})",
                self.torso.torso_height_ratio
            ));
        }
        if self.torso.torso_width_ratio <= 0.0 || self.torso.torso_width_ratio > 1.0 {
            errs.push(format!(
                "body.torso.torso_width_ratio must be in (0.0, 1.0] (got {})",
                self.torso.torso_width_ratio
            ));
        }
        if self.torso.conf_decay_per_sec < 0.0 {
            errs.push(format!(
                "body.torso.conf_decay_per_sec must be >= 0 (got {})",
                self.torso.conf_decay_per_sec
            ));
        }
        if self.torso.max_dt_secs <= 0.0 || self.torso.max_dt_secs > 60.0 {
            errs.push(format!(
                "body.torso.max_dt_secs must be in (0.0, 60.0] (got {:.2})",
                self.torso.max_dt_secs
            ));
        }
        if self.torso.inferred_base_confidence <= 0.0 || self.torso.inferred_base_confidence > 1.0 {
            errs.push(format!(
                "body.torso.inferred_base_confidence must be in (0.0, 1.0] (got {})",
                self.torso.inferred_base_confidence
            ));
        }
        if self.torso.mask_width_scale <= 0.0 || self.torso.mask_width_scale > 1.0 {
            errs.push(format!(
                "body.torso.mask_width_scale must be in (0.0, 1.0] (got {})",
                self.torso.mask_width_scale
            ));
        }
        if self.torso.mask_height_scale <= 0.0 || self.torso.mask_height_scale > 1.0 {
            errs.push(format!(
                "body.torso.mask_height_scale must be in (0.0, 1.0] (got {})",
                self.torso.mask_height_scale
            ));
        }
        if self.torso.interpolation_margin_ratio <= 0.0
            || self.torso.interpolation_margin_ratio >= 1.0
        {
            errs.push(format!(
                "body.torso.interpolation_margin_ratio must be in (0.0, 1.0) (got {})",
                self.torso.interpolation_margin_ratio
            ));
        }
        if let Some(ref mhp) = self.mhp {
            check_f32_finite("body.mhp.fusion_boost", mhp.fusion_boost, &mut errs);
            check_f32_finite(
                "body.mhp.head_height_ratio",
                mhp.head_height_ratio,
                &mut errs,
            );
            check_f32_finite(
                "body.mhp.torso_height_ratio",
                mhp.torso_height_ratio,
                &mut errs,
            );
            if mhp.fusion_boost < 1.0 || mhp.fusion_boost > 2.0 {
                errs.push(format!(
                    "body.mhp.fusion_boost must be in [1.0, 2.0] (got {})",
                    mhp.fusion_boost
                ));
            }
            if mhp.head_height_ratio <= 0.0 || mhp.head_height_ratio > 0.5 {
                errs.push(format!(
                    "body.mhp.head_height_ratio must be in (0.0, 0.5] (got {})",
                    mhp.head_height_ratio
                ));
            }
            if mhp.torso_height_ratio <= 0.0 || mhp.torso_height_ratio > 0.8 {
                errs.push(format!(
                    "body.mhp.torso_height_ratio must be in (0.0, 0.8] (got {})",
                    mhp.torso_height_ratio
                ));
            }
        }
        if self.head_inferred_base_confidence <= 0.0 || self.head_inferred_base_confidence > 1.0 {
            errs.push(format!(
                "body.head_inferred_base_confidence must be in (0.0, 1.0] (got {})",
                self.head_inferred_base_confidence
            ));
        }
        if self.hand.inferred_base_confidence <= 0.0 || self.hand.inferred_base_confidence > 1.0 {
            errs.push(format!(
                "body.hand.inferred_base_confidence must be in (0.0, 1.0] (got {})",
                self.hand.inferred_base_confidence
            ));
        }
        if self.foot.inferred_base_confidence <= 0.0 || self.foot.inferred_base_confidence > 1.0 {
            errs.push(format!(
                "body.foot.inferred_base_confidence must be in (0.0, 1.0] (got {})",
                self.foot.inferred_base_confidence
            ));
        }
        if let Some(ref calib) = self.calibration_drift {
            check_f32_finite(
                "body.calibration_drift.ema_alpha",
                calib.ema_alpha,
                &mut errs,
            );
            check_f32_finite(
                "body.calibration_drift.drift_threshold",
                calib.drift_threshold,
                &mut errs,
            );
            if calib.ema_alpha <= 0.0 || calib.ema_alpha > 1.0 {
                errs.push(format!(
                    "body.calibration_drift.ema_alpha must be in (0.0, 1.0] (got {})",
                    calib.ema_alpha
                ));
            }
            if calib.drift_threshold <= 0.0 || calib.drift_threshold >= 1.0 {
                errs.push(format!(
                    "body.calibration_drift.drift_threshold must be in (0.0, 1.0) (got {})",
                    calib.drift_threshold
                ));
            }
            if calib.confirm_count == 0 {
                errs.push("body.calibration_drift.confirm_count must be > 0".into());
            }
            if calib.warmup_frames == 0 {
                errs.push("body.calibration_drift.warmup_frames must be > 0".into());
            }
        }
        if errs.is_empty() {
            Ok(())
        } else {
            Err(errs)
        }
    }
}

const DEFAULT_BODY_MIN_FACE_CONF: f32 = 0.3;
const DEFAULT_BODY_MIN_SHOULDER_CONF: f32 = 0.3;
const DEFAULT_HEAD_SHOULDER_RATIO: f32 = 0.12;
const DEFAULT_BODY_MAX_INTERP_MS: u32 = 2000;
const DEFAULT_BODY_KALMAN_POS: f32 = 5e-4;
const DEFAULT_BODY_KALMAN_VEL: f32 = 1e-3;
const DEFAULT_BODY_KALMAN_MEAS: f32 = 5e-3;
const DEFAULT_BODY_CONF_DECAY: f32 = 0.3;
const DEFAULT_BODY_KALMAN_VEL_DECAY: f32 = 1.0;
const DEFAULT_BODY_KALMAN_INIT_UNCERT: f32 = 1.0;
const DEFAULT_BODY_KALMAN_MAX_DT: f32 = 2.0;

default_fn!(default_body_min_face_conf: f32 = DEFAULT_BODY_MIN_FACE_CONF);
default_fn!(default_body_min_shoulder_conf: f32 = DEFAULT_BODY_MIN_SHOULDER_CONF);
default_fn!(default_head_shoulder_ratio: f32 = DEFAULT_HEAD_SHOULDER_RATIO);
default_fn!(default_body_max_interp_ms: u32 = DEFAULT_BODY_MAX_INTERP_MS);
default_fn!(default_body_kalman_pos: f32 = DEFAULT_BODY_KALMAN_POS);
default_fn!(default_body_kalman_vel: f32 = DEFAULT_BODY_KALMAN_VEL);
default_fn!(default_body_kalman_meas: f32 = DEFAULT_BODY_KALMAN_MEAS);
default_fn!(default_body_conf_decay: f32 = DEFAULT_BODY_CONF_DECAY);
default_fn!(default_body_kalman_vel_decay: f32 = DEFAULT_BODY_KALMAN_VEL_DECAY);
default_fn!(default_body_kalman_init_uncert: f32 = DEFAULT_BODY_KALMAN_INIT_UNCERT);
default_fn!(default_body_kalman_max_dt: f32 = DEFAULT_BODY_KALMAN_MAX_DT);

// ── Hand/Foot config defaults ────────────────────────────

const DEFAULT_HEAD_INFERRED_BASE: f32 = 0.35;
const DEFAULT_MASK_EXTREME_OFFSET: f32 = 0.05;
const DEFAULT_HAND_INFERRED_BASE: f32 = 0.15;
const DEFAULT_FOOT_INFERRED_BASE: f32 = 0.15;
const DEFAULT_TORSO_INFERRED_BASE: f32 = 0.5;

default_fn!(default_head_inferred_base: f32 = DEFAULT_HEAD_INFERRED_BASE);
default_fn!(default_mask_extreme_offset: f32 = DEFAULT_MASK_EXTREME_OFFSET);
default_fn!(default_hand_inferred_base: f32 = DEFAULT_HAND_INFERRED_BASE);
default_fn!(default_foot_inferred_base: f32 = DEFAULT_FOOT_INFERRED_BASE);
default_fn!(default_torso_inferred_base: f32 = DEFAULT_TORSO_INFERRED_BASE);

const DEFAULT_HAND_TIER3: &str = "coast";
const DEFAULT_HAND_MIN_DISTAL: f32 = 0.3;
const DEFAULT_HAND_MIN_PROXIMAL: f32 = 0.3;
const DEFAULT_HAND_DISTAL_RATIO: f32 = 0.15;

const DEFAULT_FOOT_TIER3: &str = "mask";
const DEFAULT_FOOT_MIN_DISTAL: f32 = 0.3;
const DEFAULT_FOOT_MIN_PROXIMAL: f32 = 0.3;
const DEFAULT_FOOT_DISTAL_RATIO: f32 = 0.18;

fn default_hand_tier3() -> String {
    DEFAULT_HAND_TIER3.into()
}
fn default_hand_min_distal() -> f32 {
    DEFAULT_HAND_MIN_DISTAL
}
fn default_hand_min_proximal() -> f32 {
    DEFAULT_HAND_MIN_PROXIMAL
}
fn default_hand_distal_ratio() -> f32 {
    DEFAULT_HAND_DISTAL_RATIO
}
fn default_foot_tier3() -> String {
    DEFAULT_FOOT_TIER3.into()
}
fn default_foot_min_distal() -> f32 {
    DEFAULT_FOOT_MIN_DISTAL
}
fn default_foot_min_proximal() -> f32 {
    DEFAULT_FOOT_MIN_PROXIMAL
}
fn default_foot_distal_ratio() -> f32 {
    DEFAULT_FOOT_DISTAL_RATIO
}

impl Default for HandConfig {
    fn default() -> Self {
        Self {
            tier3_strategy: DEFAULT_HAND_TIER3.into(),
            min_distal_conf: DEFAULT_HAND_MIN_DISTAL,
            min_proximal_conf: DEFAULT_HAND_MIN_PROXIMAL,
            distal_ratio: DEFAULT_HAND_DISTAL_RATIO,
            inferred_base_confidence: DEFAULT_HAND_INFERRED_BASE,
        }
    }
}

impl Default for FootConfig {
    fn default() -> Self {
        Self {
            tier3_strategy: DEFAULT_FOOT_TIER3.into(),
            min_distal_conf: DEFAULT_FOOT_MIN_DISTAL,
            min_proximal_conf: DEFAULT_FOOT_MIN_PROXIMAL,
            distal_ratio: DEFAULT_FOOT_DISTAL_RATIO,
            inferred_base_confidence: DEFAULT_FOOT_INFERRED_BASE,
        }
    }
}

impl Default for TorsoConfig {
    fn default() -> Self {
        Self {
            min_entity_conf: DEFAULT_TORSO_MIN_ENTITY_CONF,
            torso_height_ratio: DEFAULT_TORSO_HEIGHT_RATIO,
            torso_width_ratio: DEFAULT_TORSO_WIDTH_RATIO,
            mask_width_scale: DEFAULT_TORSO_MASK_WIDTH_SCALE,
            mask_height_scale: DEFAULT_TORSO_MASK_HEIGHT_SCALE,
            conf_decay_per_sec: DEFAULT_BODY_CONF_DECAY,
            max_interpolation_ms: DEFAULT_BODY_MAX_INTERP_MS,
            max_dt_secs: DEFAULT_BODY_KALMAN_MAX_DT,
            inferred_base_confidence: DEFAULT_TORSO_INFERRED_BASE,
            interpolation_margin_ratio: DEFAULT_TORSO_INTERPOLATION_MARGIN,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CalibrationDriftConfig {
    #[serde(default = "default_calib_ema_alpha")]
    pub ema_alpha: f32,
    #[serde(default = "default_calib_drift_threshold")]
    pub drift_threshold: f32,
    #[serde(default = "default_calib_confirm_count")]
    pub confirm_count: u8,
    #[serde(default = "default_calib_warmup_frames")]
    pub warmup_frames: u16,
}

const DEFAULT_CALIB_EMA_ALPHA: f32 = 0.1;
const DEFAULT_CALIB_DRIFT_THRESHOLD: f32 = 0.03;
const DEFAULT_CALIB_CONFIRM_COUNT: u8 = 30;
const DEFAULT_CALIB_WARMUP_FRAMES: u16 = 60;

default_fn!(default_calib_ema_alpha: f32 = DEFAULT_CALIB_EMA_ALPHA);
default_fn!(default_calib_drift_threshold: f32 = DEFAULT_CALIB_DRIFT_THRESHOLD);
default_fn!(default_calib_confirm_count: u8 = DEFAULT_CALIB_CONFIRM_COUNT);
default_fn!(default_calib_warmup_frames: u16 = DEFAULT_CALIB_WARMUP_FRAMES);

impl Default for CalibrationDriftConfig {
    fn default() -> Self {
        Self {
            ema_alpha: DEFAULT_CALIB_EMA_ALPHA,
            drift_threshold: DEFAULT_CALIB_DRIFT_THRESHOLD,
            confirm_count: DEFAULT_CALIB_CONFIRM_COUNT,
            warmup_frames: DEFAULT_CALIB_WARMUP_FRAMES,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MhpConfig {
    #[serde(default = "default_mhp_fusion_boost")]
    pub fusion_boost: f32,
    #[serde(default = "default_mhp_head_height_ratio")]
    pub head_height_ratio: f32,
    #[serde(default = "default_mhp_torso_height_ratio")]
    pub torso_height_ratio: f32,
}

const DEFAULT_MHP_FUSION_BOOST: f32 = 1.15;
const DEFAULT_MHP_HEAD_HEIGHT_RATIO: f32 = 0.25;
const DEFAULT_MHP_TORSO_HEIGHT_RATIO: f32 = 0.40;

default_fn!(default_mhp_fusion_boost: f32 = DEFAULT_MHP_FUSION_BOOST);
default_fn!(default_mhp_head_height_ratio: f32 = DEFAULT_MHP_HEAD_HEIGHT_RATIO);
default_fn!(default_mhp_torso_height_ratio: f32 = DEFAULT_MHP_TORSO_HEIGHT_RATIO);

impl Default for MhpConfig {
    fn default() -> Self {
        Self {
            fusion_boost: DEFAULT_MHP_FUSION_BOOST,
            head_height_ratio: DEFAULT_MHP_HEAD_HEIGHT_RATIO,
            torso_height_ratio: DEFAULT_MHP_TORSO_HEIGHT_RATIO,
        }
    }
}

impl Default for BodyConfig {
    fn default() -> Self {
        Self {
            bed_zone: Vec::new(),
            min_face_confidence: DEFAULT_BODY_MIN_FACE_CONF,
            min_shoulder_confidence: DEFAULT_BODY_MIN_SHOULDER_CONF,
            head_shoulder_ratio: DEFAULT_HEAD_SHOULDER_RATIO,
            max_interpolation_ms: DEFAULT_BODY_MAX_INTERP_MS,
            kalman_process_noise_pos: DEFAULT_BODY_KALMAN_POS,
            kalman_process_noise_vel: DEFAULT_BODY_KALMAN_VEL,
            kalman_measurement_noise: DEFAULT_BODY_KALMAN_MEAS,
            confidence_decay_per_sec: DEFAULT_BODY_CONF_DECAY,
            kalman_velocity_decay: DEFAULT_BODY_KALMAN_VEL_DECAY,
            kalman_initial_uncertainty: DEFAULT_BODY_KALMAN_INIT_UNCERT,
            kalman_max_dt_secs: DEFAULT_BODY_KALMAN_MAX_DT,
            head_inferred_base_confidence: DEFAULT_HEAD_INFERRED_BASE,
            mask_extreme_offset: DEFAULT_MASK_EXTREME_OFFSET,
            hand: HandConfig::default(),
            foot: FootConfig::default(),
            torso: TorsoConfig::default(),
            mhp: None,
            calibration_drift: None,
        }
    }
}

#[inline]
fn check_f32_finite(name: &str, val: f32, errs: &mut Vec<String>) {
    if !val.is_finite() {
        errs.push(format!("{name} must be finite (got {val})"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimal_config_parses_with_defaults() {
        let toml = r#"
[bus]
backend = "iceoryx2"
service_prefix = "mana"
"#;
        let cfg: TrackConfig = toml::from_str(toml).unwrap();
        assert_eq!(cfg.tracker.confidence_floor, 0.3);
        assert_eq!(cfg.health.data_stale_ms, 10_000);
        assert_eq!(cfg.health.drop_alarm_threshold, 10);
        assert!(!cfg.scene_gauge.enabled);
    }

    #[test]
    fn health_configurable() {
        let toml = r#"
[bus]
backend = "iceoryx2"
service_prefix = "mana"
[health]
data_stale_ms = 3000
drop_alarm_threshold = 5
"#;
        let cfg: TrackConfig = toml::from_str(toml).unwrap();
        assert_eq!(cfg.health.data_stale_ms, 3000);
        assert_eq!(cfg.health.drop_alarm_threshold, 5);
    }
}
