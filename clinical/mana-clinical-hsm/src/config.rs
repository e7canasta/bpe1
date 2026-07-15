//! HSM engine policy configuration — parsed from `[rules]` TOML section.
//!
//! # Architecture (ADR-008 compliant)
//!
//! **Mechanism** (this crate): `FsmTree`, `adapter`, `event_map`
//! **Policy** (TOML): tree topology, FSM parameters, guard config, event mapping
//!
//! The operator expresses clinical intent, not FSM types:
//!
//! ```toml
//! [rules.monitoring.room]       # → RoomOccupancy (always root)
//! empty_timeout_ticks = 10
//! detect_interval_ms = 2000
//! model_id = "test"
//!
//! [rules.monitoring.bed]        # → BedState (child of room, if present)
//! roi = { x = 192, y = 324, w = 1536, h = 810 }
//! edge_alert_ticks = 5
//!
//! [rules.events]                # optional overrides
//! patient_in_bed = "PatientInBed"
//! ```
//!
//! The tree topology is deterministic from which `monitoring.*` sections exist:
//! `room` is always the root. `bed` adds a BedState child. `bed.rails` (future)
//! would add BedRails as a grandchild.

use serde::Deserialize;

use mana_clinical_states::roi::{RoiDef, RoiKind};

// ── Top-level config ─────────────────────────────────────────────

#[derive(Debug, Clone)]
pub(crate) struct HsmConfig {
    pub stream_id: String,
    pub monitoring: MonitoringConfig,
    pub events: EventMappingConfig,
}

impl HsmConfig {
    /// Deserialize from raw `[rules]` TOML. Missing keys → `Default`.
    pub fn from_toml_value(raw: &toml::Value) -> anyhow::Result<Self> {
        let cfg: HsmConfigToml = raw
            .clone()
            .try_into()
            .map_err(|e| anyhow::anyhow!("invalid HSM config TOML: {e}"))?;
        let cfg: HsmConfig = cfg.into();
        cfg.validate()?;
        Ok(cfg)
    }

    fn validate(&self) -> anyhow::Result<()> {
        if self.monitoring.room.detect_interval_ms < 1 {
            anyhow::bail!(
                "monitoring.room.detect_interval_ms must be >= 1, got {}",
                self.monitoring.room.detect_interval_ms
            );
        }
        if let Some(ref bed) = self.monitoring.bed {
            if bed.edge_alert_ticks < 1 {
                anyhow::bail!(
                    "monitoring.bed.edge_alert_ticks must be >= 1, got {}",
                    bed.edge_alert_ticks
                );
            }
            if let Some(ref rails) = bed.rails {
                if rails.model_id.is_empty() {
                    anyhow::bail!("monitoring.bed.rails.model_id must not be empty");
                }
                if rails.rois.is_empty() {
                    anyhow::bail!("monitoring.bed.rails.rois must have at least one ROI");
                }
            }
        }
        Ok(())
    }
}

impl Default for HsmConfig {
    fn default() -> Self {
        Self {
            stream_id: "default".into(),
            monitoring: MonitoringConfig::default(),
            events: EventMappingConfig::default(),
        }
    }
}

// ── Serde target ─────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
#[serde(default)]
struct HsmConfigToml {
    stream_id: String,
    monitoring: MonitoringConfigToml,
    #[serde(default)]
    events: EventMappingConfigToml,
}

impl Default for HsmConfigToml {
    fn default() -> Self {
        Self {
            stream_id: "default".into(),
            monitoring: MonitoringConfigToml::default(),
            events: EventMappingConfigToml::default(),
        }
    }
}

impl From<HsmConfigToml> for HsmConfig {
    fn from(t: HsmConfigToml) -> Self {
        Self {
            stream_id: t.stream_id,
            monitoring: t.monitoring.into(),
            events: t.events.into(),
        }
    }
}

// ── Policy types shared by monitoring config ───────────────────

/// How the engine determines resident posture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum PoseSource {
    /// Bounding-box aspect ratio only (current behaviour, zero-cost).
    /// `classify_posture(Some(&bbox), &[])` — no keypoints needed.
    #[default]
    Bbox,
    /// COCO-17 keypoints from `/Entity` stream (higher accuracy).
    /// Requires `needs_entity = true` in `required_inputs()`.
    Keypoints,
}

/// Guard scheduling policy — maps to `mana_fsm::GuardPolicy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum GuardPolicyType {
    /// Fire every `person_detect_interval_ms` (default).
    #[default]
    Periodic,
    /// Fire only when a fresh perception result arrives.
    OnResult,
}

// ── Monitoring config — determines tree topology ──────────────────

/// Which FSMs are in the tree. Room is always the root. Bed/rails
/// are optional children added when their section exists in TOML.
#[derive(Debug, Clone)]
pub(crate) struct MonitoringConfig {
    pub room: RoomMonitoring,
    /// `None` → no BedState in tree (room-only monitoring)
    pub bed: Option<BedMonitoring>,
}

impl Default for MonitoringConfig {
    fn default() -> Self {
        Self {
            room: RoomMonitoring::default(),
            bed: Some(BedMonitoring::default()),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct RoomMonitoring {
    pub empty_timeout_ticks: u32,
    pub detect_interval_ms: u64,
    pub model_id: String,
    pub pose_source: PoseSource,
    pub guard_policy: GuardPolicyType,
    /// Maximum age (ms) of a carrier signal before it's considered stale.
    /// Stale carriers are ignored by the adapter (no zombie posture/occupancy).
    /// Default 5000 ms (5 s). Matches `stale_timeout_ms` in perceptor config.
    pub stale_signal_ms: u64,
    /// Minimum signal confidence for ingestion (0.0–1.0). Signals from
    /// perceptors with confidence below this are rejected at the frame level.
    /// Default 0.5. Tune lower for noisy cameras, higher for safety-critical.
    pub min_signal_confidence: f32,
    /// Initial clinical state at engine start / reconfigure.
    /// Default `Idle`. Set to `Empty` if the room is known-empty at startup
    /// to avoid a spurious Idle→Empty transition on the first tick.
    pub initial_clinical_state: mana_types::clinical_state::ClinicalState,
}

impl Default for RoomMonitoring {
    fn default() -> Self {
        Self {
            empty_timeout_ticks: 10,
            detect_interval_ms: 2000,
            model_id: "test".into(),
            pose_source: PoseSource::default(),
            guard_policy: GuardPolicyType::default(),
            stale_signal_ms: 5000,
            min_signal_confidence: 0.5,
            initial_clinical_state: mana_types::clinical_state::ClinicalState::Idle,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct BedMonitoring {
    pub roi_raw: Option<BedRoiToml>,
    pub edge_alert_ticks: u32,
    /// `None` → no BedRails in tree. `Some` → BedRails as child of BedState.
    pub rails: Option<RailsMonitoring>,
}

impl Default for BedMonitoring {
    fn default() -> Self {
        Self {
            roi_raw: None,
            edge_alert_ticks: 5,
            rails: None,
        }
    }
}

/// Policy for the BedRails FSM — configures the classify model and ROI
/// placements for each rail.
#[derive(Debug, Clone)]
pub(crate) struct RailsMonitoring {
    pub model_id: String,
    pub rois: Vec<RailsRoi>,
    /// Clinical grace period (ticks) a rail may stay lowered with the bed
    /// occupied before alerting. POLICY (default 300 ≈ 30 s at 100 ms/tick).
    pub grace_ticks: u64,
}

/// One rail ROI — used in both TOML deserialization and the canonical
/// config type. Maps to a `RoiDef` with `RoiKind::Rail` in `build_tree`.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct RailsRoi {
    pub id: String,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl BedMonitoring {
    pub(crate) fn to_roi_def(&self, stream_id: &str) -> Option<RoiDef> {
        self.roi_raw.map(|r| RoiDef {
            id: "bed_0".into(),
            camera: stream_id.into(),
            kind: RoiKind::Bed,
            x: r.x,
            y: r.y,
            w: r.w,
            h: r.h,
            polygon: None,
        })
    }
}

// ── Serde targets for monitoring ─────────────────────────────────

/// When `[monitoring]` exists but `[monitoring.room]` doesn't, the room
/// field fills from its default. When `[monitoring.bed]` is absent, bed is `None`.
/// When the whole `[monitoring]` section is absent, the outer `HsmConfigToml`
/// struct-level default provides `MonitoringConfigToml::default()` (bed=Some).
#[derive(Debug, Deserialize)]
struct MonitoringConfigToml {
    #[serde(default)]
    room: RoomMonitoringToml,
    bed: Option<BedMonitoringToml>,
}

impl Default for MonitoringConfigToml {
    fn default() -> Self {
        Self {
            room: RoomMonitoringToml::default(),
            // Full monitoring by default (matches legacy behavior)
            bed: Some(BedMonitoringToml::default()),
        }
    }
}

impl From<MonitoringConfigToml> for MonitoringConfig {
    fn from(t: MonitoringConfigToml) -> Self {
        Self {
            room: t.room.into(),
            bed: t.bed.map(|b| b.into()),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default)]
struct RoomMonitoringToml {
    empty_timeout_ticks: u32,
    detect_interval_ms: u64,
    model_id: String,
    #[serde(default = "default_stale_signal_ms")]
    stale_signal_ms: u64,
    /// "bbox" (default) | "keypoints"
    pose_source: PoseSourceToml,
    /// "periodic" (default) | "on_result"
    guard_policy: GuardPolicyTypeToml,
    #[serde(default = "default_min_signal_confidence_hsm")]
    min_signal_confidence: f32,
    /// Initial clinical state at engine start / reconfigure.
    /// `"idle"` (default) — the engine starts in Idle regardless of room state.
    /// `"empty"` — if the operator knows the room is empty at startup, this
    ///   avoids a spurious Idle→Empty transition on the first tick.
    /// `"monitoring"` / `"exit_attempt"` accepted for completeness but rarely
    ///   useful as initial state.
    #[serde(default = "default_initial_clinical_state")]
    initial_clinical_state: String,
}

fn default_initial_clinical_state() -> String {
    "idle".into()
}
fn default_stale_signal_ms() -> u64 {
    5000
}
fn default_min_signal_confidence_hsm() -> f32 {
    0.5
}

#[derive(Debug, Default, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum PoseSourceToml {
    #[default]
    Bbox,
    Keypoints,
}

impl From<PoseSourceToml> for PoseSource {
    fn from(t: PoseSourceToml) -> Self {
        match t {
            PoseSourceToml::Bbox => PoseSource::Bbox,
            PoseSourceToml::Keypoints => PoseSource::Keypoints,
        }
    }
}

#[derive(Debug, Default, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum GuardPolicyTypeToml {
    #[default]
    Periodic,
    #[serde(alias = "on_result")]
    OnResult,
}

impl From<GuardPolicyTypeToml> for GuardPolicyType {
    fn from(t: GuardPolicyTypeToml) -> Self {
        match t {
            GuardPolicyTypeToml::Periodic => GuardPolicyType::Periodic,
            GuardPolicyTypeToml::OnResult => GuardPolicyType::OnResult,
        }
    }
}

impl Default for RoomMonitoringToml {
    fn default() -> Self {
        Self {
            empty_timeout_ticks: 10,
            detect_interval_ms: 2000,
            model_id: "test".into(),
            pose_source: PoseSourceToml::default(),
            guard_policy: GuardPolicyTypeToml::default(),
            stale_signal_ms: 5000,
            min_signal_confidence: 0.5,
            initial_clinical_state: "idle".into(),
        }
    }
}

impl From<RoomMonitoringToml> for RoomMonitoring {
    fn from(t: RoomMonitoringToml) -> Self {
        let initial_clinical_state =
            match mana_types::clinical_state::ClinicalState::parse(&t.initial_clinical_state) {
                Some(s) => s,
                None => {
                    tracing::warn!(
                        value = %t.initial_clinical_state,
                        "unknown initial_clinical_state — falling back to idle. \
                         Valid values: idle, monitoring, exit_attempt, empty"
                    );
                    mana_types::clinical_state::ClinicalState::Idle
                }
            };
        Self {
            empty_timeout_ticks: t.empty_timeout_ticks,
            detect_interval_ms: t.detect_interval_ms,
            model_id: t.model_id,
            pose_source: t.pose_source.into(),
            guard_policy: t.guard_policy.into(),
            stale_signal_ms: t.stale_signal_ms,
            min_signal_confidence: t.min_signal_confidence,
            initial_clinical_state,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default)]
struct BedMonitoringToml {
    roi: Option<BedRoiToml>,
    edge_alert_ticks: u32,
    /// `[monitoring.bed.rails]` subsection — if present, BedRails is wired.
    rails: Option<RailsMonitoringToml>,
}

#[derive(Debug, Deserialize)]
struct RailsMonitoringToml {
    model_id: String,
    #[serde(default)]
    rois: Vec<RailsRoi>,
    #[serde(default = "default_rails_grace_ticks")]
    grace_ticks: u64,
}

fn default_rails_grace_ticks() -> u64 {
    300 // ≈ 30 s at 100 ms/tick
}

impl Default for BedMonitoringToml {
    fn default() -> Self {
        Self {
            roi: None,
            edge_alert_ticks: 5,
            rails: None,
        }
    }
}

impl From<BedMonitoringToml> for BedMonitoring {
    fn from(t: BedMonitoringToml) -> Self {
        Self {
            roi_raw: t.roi,
            edge_alert_ticks: t.edge_alert_ticks,
            rails: t.rails.map(|r| RailsMonitoring {
                model_id: r.model_id,
                rois: r.rois,
                grace_ticks: r.grace_ticks,
            }),
        }
    }
}

/// Raw ROI coords from TOML.
#[derive(Debug, Clone, Copy, Deserialize)]
pub(crate) struct BedRoiToml {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

// ── Event mapping — overridable wire types ────────────────────────

/// Map HSM transitions to `SceneEventType` variants. Every entry is
/// optional — absent → engine default. The operator overrides only
/// what differs from the clinical standard.
#[derive(Debug, Clone)]
pub(crate) struct EventMappingConfig {
    /// `bed:empty→sleeping/restless` (default: `PatientInBed`)
    pub patient_in_bed: SceneEventTypeMapping,
    /// `bed:*→empty` (default: `PatientLeftBed`)
    pub patient_left_bed: SceneEventTypeMapping,
    /// `room:*→empty` (default: `RoomEmpty`)
    pub room_empty: SceneEventTypeMapping,
    /// `room:*→person_present` (default: `PersonEnteredRoom`)
    pub person_entered_room: SceneEventTypeMapping,
}

impl Default for EventMappingConfig {
    fn default() -> Self {
        Self {
            patient_in_bed: SceneEventTypeMapping::PatientInBed,
            patient_left_bed: SceneEventTypeMapping::PatientLeftBed,
            room_empty: SceneEventTypeMapping::RoomEmpty,
            person_entered_room: SceneEventTypeMapping::PersonEnteredRoom,
        }
    }
}

/// Either a standard `SceneEventType` variant or a `Custom` label.
///
/// The wire type is `SceneEventType::Custom` with `event_label` set to
/// the custom string. Standard variants use their enum discriminant.
#[derive(Debug, Clone)]
pub(crate) enum SceneEventTypeMapping {
    PatientInBed,
    PatientLeftBed,
    PatientEnteredBathroom,
    PatientLeftBathroom,
    PersonEnteredRoom,
    PersonLeftRoom,
    FallDetected,
    BedCalibrated,
    CameraDisplaced,
    RoomEmpty,
    /// `SceneEventType::Custom` with this label
    Custom(String),
}

// ── Serde targets for events ─────────────────────────────────────

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
struct EventMappingConfigToml {
    patient_in_bed: Option<String>,
    patient_left_bed: Option<String>,
    room_empty: Option<String>,
    person_entered_room: Option<String>,
}

fn parse_event_mapping(raw: &str) -> SceneEventTypeMapping {
    match raw {
        "PatientInBed" => SceneEventTypeMapping::PatientInBed,
        "PatientLeftBed" => SceneEventTypeMapping::PatientLeftBed,
        "PatientEnteredBathroom" => SceneEventTypeMapping::PatientEnteredBathroom,
        "PatientLeftBathroom" => SceneEventTypeMapping::PatientLeftBathroom,
        "PersonEnteredRoom" => SceneEventTypeMapping::PersonEnteredRoom,
        "PersonLeftRoom" => SceneEventTypeMapping::PersonLeftRoom,
        "FallDetected" => SceneEventTypeMapping::FallDetected,
        "BedCalibrated" => SceneEventTypeMapping::BedCalibrated,
        "CameraDisplaced" => SceneEventTypeMapping::CameraDisplaced,
        "RoomEmpty" => SceneEventTypeMapping::RoomEmpty,
        other => SceneEventTypeMapping::Custom(other.into()),
    }
}

impl From<EventMappingConfigToml> for EventMappingConfig {
    fn from(t: EventMappingConfigToml) -> Self {
        let def = EventMappingConfig::default();
        Self {
            patient_in_bed: t
                .patient_in_bed
                .as_deref()
                .map(parse_event_mapping)
                .unwrap_or(def.patient_in_bed),
            patient_left_bed: t
                .patient_left_bed
                .as_deref()
                .map(parse_event_mapping)
                .unwrap_or(def.patient_left_bed),
            room_empty: t
                .room_empty
                .as_deref()
                .map(parse_event_mapping)
                .unwrap_or(def.room_empty),
            person_entered_room: t
                .person_entered_room
                .as_deref()
                .map(parse_event_mapping)
                .unwrap_or(def.person_entered_room),
        }
    }
}

// ── Tests ────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// The shipped HSM demo, embedded at compile time. Guards two regressions:
    /// (1) its `[rules]` section must parse against `HsmConfig`, and (2) it must
    /// actually select `engine = "hsm"` — under mana-launch the node defaults to
    /// "flat", so a missing `--engine` arg silently runs the wrong engine (G-1).
    const DEMO_HSM_TOML: &str =
        include_str!("../../../../dist/share/mana/launch/bed_monitor_demo_hsm.toml");

    #[test]
    fn shipped_demo_rules_parse_against_hsm_config() {
        // Reproduce the REAL mana-launch extraction: scene-clinical's `params`
        // is injected at its `section` ("rules"), so `params` IS the engine's
        // [rules]. (Parsing a separate top-level [rules] was a false positive —
        // that section is dropped by extraction.)
        let doc: toml::Value = toml::from_str(DEMO_HSM_TOML).expect("demo TOML is valid TOML");
        let params = &doc["components"]["scene-clinical"]["params"];
        let cfg = HsmConfig::from_toml_value(params)
            .expect("shipped demo scene-clinical params must parse against HsmConfig");
        assert_eq!(cfg.stream_id, "demo-bed-monitor-hsm");
        assert!(
            cfg.monitoring.bed.is_some(),
            "demo declares [monitoring.bed]"
        );
    }

    #[test]
    fn shipped_demo_selects_hsm_engine() {
        let doc: toml::Value = toml::from_str(DEMO_HSM_TOML).unwrap();
        let args = doc["components"]["scene-clinical"]["args"]
            .as_array()
            .expect("scene-clinical must pass args (else node defaults to flat)");
        let args: Vec<&str> = args.iter().filter_map(|v| v.as_str()).collect();
        let i = args
            .iter()
            .position(|&a| a == "--engine")
            .expect("demo must pass --engine (else it silently runs flat)");
        assert_eq!(
            args.get(i + 1),
            Some(&"hsm"),
            "demo must select the hsm engine"
        );
    }

    /// The R2 signal-mode demo — the pipeline that actually runs the perceptor
    /// architecture (source = "signals"), not the legacy scene path.
    const DEMO_SIGNALS_TOML: &str =
        include_str!("../../../../dist/share/mana/launch/bed_monitor_demo_signals.toml");

    #[test]
    fn signals_demo_rules_parse_against_hsm_config() {
        // mana-launch injects scene-clinical's `params` at its `section` ("rules"),
        // so `params` IS the engine's [rules]. Parsing the raw top-level would be a
        // false positive — this reproduces the REAL extraction the engine receives.
        let doc: toml::Value = toml::from_str(DEMO_SIGNALS_TOML).expect("valid TOML");
        let params = &doc["components"]["scene-clinical"]["params"];
        let cfg = HsmConfig::from_toml_value(params)
            .expect("signals demo scene-clinical params must parse against HsmConfig");
        assert_eq!(
            cfg.stream_id, "demo-bed-signals",
            "stream_id must survive extraction"
        );
        assert!(
            cfg.monitoring.bed.is_some(),
            "monitoring.bed MUST survive extraction (the bug: it lived in a separate \
             top-level [rules] that mana-launch dropped)"
        );
    }

    #[test]
    fn signals_demo_selects_hsm_engine_in_signal_mode() {
        let doc: toml::Value = toml::from_str(DEMO_SIGNALS_TOML).unwrap();
        // engine = hsm
        let args = doc["components"]["scene-clinical"]["args"]
            .as_array()
            .unwrap();
        let args: Vec<&str> = args.iter().filter_map(|v| v.as_str()).collect();
        let i = args
            .iter()
            .position(|&a| a == "--engine")
            .expect("--engine");
        assert_eq!(args.get(i + 1), Some(&"hsm"));
        // source = "signals" — the whole point of this demo
        assert_eq!(
            doc["components"]["scene-clinical"]["params"]["source"].as_str(),
            Some("signals"),
            "the signals demo MUST run source = \"signals\" (else it's just the scene demo)"
        );
    }

    #[test]
    fn signals_demo_declares_the_four_perceptors() {
        let doc: toml::Value = toml::from_str(DEMO_SIGNALS_TOML).unwrap();
        let comps = doc["components"].as_table().unwrap();
        for p in [
            "perceptor-occupancy",
            "perceptor-pose",
            "perceptor-edge",
            "perceptor-exit",
        ] {
            assert!(comps.contains_key(p), "signals demo must launch {p}");
        }
        // world0 feeds the occupancy perceptor.
        assert!(
            comps.contains_key("world"),
            "signals demo must launch mana-world (world0)"
        );
    }

    #[test]
    fn empty_toml_uses_all_defaults() {
        let raw: toml::Value = toml::from_str("").unwrap();
        let cfg = HsmConfig::from_toml_value(&raw).unwrap();
        assert_eq!(cfg.stream_id, "default");
        assert_eq!(cfg.monitoring.room.empty_timeout_ticks, 10);
        assert_eq!(cfg.monitoring.room.detect_interval_ms, 2000);
        assert_eq!(cfg.monitoring.room.model_id, "test");
        assert!(cfg.monitoring.bed.is_some());
        assert_eq!(cfg.monitoring.bed.as_ref().unwrap().edge_alert_ticks, 5);
    }

    #[test]
    fn parses_full_monitoring_config() {
        let raw: toml::Value = toml::from_str(
            r#"
            stream_id = "cam_3"

            [monitoring.room]
            empty_timeout_ticks = 7
            detect_interval_ms = 500
            model_id = "yolo11n"

            [monitoring.bed]
            roi = { x = 100, y = 200, w = 300, h = 400 }
            edge_alert_ticks = 8
            "#,
        )
        .unwrap();
        let cfg = HsmConfig::from_toml_value(&raw).unwrap();
        assert_eq!(cfg.stream_id, "cam_3");
        assert_eq!(cfg.monitoring.room.empty_timeout_ticks, 7);
        assert_eq!(cfg.monitoring.room.detect_interval_ms, 500);
        assert_eq!(cfg.monitoring.room.model_id, "yolo11n");

        let bed = cfg.monitoring.bed.unwrap();
        assert_eq!(bed.edge_alert_ticks, 8);
        let roi = bed.to_roi_def("cam_3").unwrap();
        assert_eq!(roi.x, 100);
        assert_eq!(roi.y, 200);
    }

    #[test]
    fn bed_monitoring_optional() {
        let raw: toml::Value = toml::from_str(
            r#"
            [monitoring]
            # No [monitoring.bed] section → bed is None
            "#,
        )
        .unwrap();
        let cfg = HsmConfig::from_toml_value(&raw).unwrap();
        assert!(
            cfg.monitoring.bed.is_none(),
            "bed should be None when not in TOML"
        );
    }

    #[test]
    fn parses_event_mapping_overrides() {
        let raw: toml::Value = toml::from_str(
            r#"
            [events]
            patient_in_bed = "PatientInBed"
            room_empty = "RoomEmpty"
            "#,
        )
        .unwrap();
        let cfg = HsmConfig::from_toml_value(&raw).unwrap();
        // Standard variants passthrough
        assert!(matches!(
            cfg.events.patient_in_bed,
            SceneEventTypeMapping::PatientInBed
        ));
        assert!(matches!(
            cfg.events.room_empty,
            SceneEventTypeMapping::RoomEmpty
        ));
        // Non-overridden keys use defaults
        assert!(matches!(
            cfg.events.patient_left_bed,
            SceneEventTypeMapping::PatientLeftBed
        ));
    }

    #[test]
    fn event_mapping_custom_label() {
        let raw: toml::Value = toml::from_str(
            r#"
            [events]
            patient_in_bed = "MiEventoCustom"
            "#,
        )
        .unwrap();
        let cfg = HsmConfig::from_toml_value(&raw).unwrap();
        assert!(
            matches!(cfg.events.patient_in_bed, SceneEventTypeMapping::Custom(ref s) if s == "MiEventoCustom")
        );
    }

    #[test]
    fn rejects_invalid_detect_interval() {
        let raw: toml::Value = toml::from_str(
            r#"
            [monitoring.room]
            detect_interval_ms = 0
            "#,
        )
        .unwrap();
        let err = HsmConfig::from_toml_value(&raw).unwrap_err();
        assert!(err.to_string().contains("detect_interval_ms"));
    }

    #[test]
    fn rejects_invalid_edge_alert_ticks() {
        let raw: toml::Value = toml::from_str(
            r#"
            [monitoring.bed]
            edge_alert_ticks = 0
            "#,
        )
        .unwrap();
        let err = HsmConfig::from_toml_value(&raw).unwrap_err();
        assert!(err.to_string().contains("edge_alert_ticks"));
    }

    #[test]
    fn partial_toml_fills_defaults() {
        let raw: toml::Value = toml::from_str(
            r#"
            stream_id = "partial"

            [monitoring.room]
            empty_timeout_ticks = 3
            "#,
        )
        .unwrap();
        let cfg = HsmConfig::from_toml_value(&raw).unwrap();
        assert_eq!(cfg.stream_id, "partial");
        assert_eq!(cfg.monitoring.room.empty_timeout_ticks, 3);
        assert_eq!(cfg.monitoring.room.detect_interval_ms, 2000);
        assert_eq!(cfg.monitoring.room.model_id, "test");
        // No [monitoring.bed] → bed is None (room-only monitoring)
        assert!(cfg.monitoring.bed.is_none());
    }

    // ── F-1: pose_source ──────────────────────────────────────

    #[test]
    fn pose_source_defaults_to_bbox() {
        let raw: toml::Value = toml::from_str("").unwrap();
        let cfg = HsmConfig::from_toml_value(&raw).unwrap();
        assert_eq!(cfg.monitoring.room.pose_source, PoseSource::Bbox);
    }

    #[test]
    fn pose_source_keypoints_parsed() {
        let raw: toml::Value = toml::from_str(
            r#"
            [monitoring.room]
            pose_source = "keypoints"
            "#,
        )
        .unwrap();
        let cfg = HsmConfig::from_toml_value(&raw).unwrap();
        assert_eq!(cfg.monitoring.room.pose_source, PoseSource::Keypoints);
    }

    #[test]
    fn pose_source_bbox_explicit() {
        let raw: toml::Value = toml::from_str(
            r#"
            [monitoring.room]
            pose_source = "bbox"
            "#,
        )
        .unwrap();
        let cfg = HsmConfig::from_toml_value(&raw).unwrap();
        assert_eq!(cfg.monitoring.room.pose_source, PoseSource::Bbox);
    }

    // ── F-2: guard_policy ─────────────────────────────────────

    #[test]
    fn guard_policy_defaults_to_periodic() {
        let raw: toml::Value = toml::from_str("").unwrap();
        let cfg = HsmConfig::from_toml_value(&raw).unwrap();
        assert_eq!(cfg.monitoring.room.guard_policy, GuardPolicyType::Periodic);
    }

    #[test]
    fn guard_policy_on_result_parsed() {
        let raw: toml::Value = toml::from_str(
            r#"
            [monitoring.room]
            guard_policy = "on_result"
            "#,
        )
        .unwrap();
        let cfg = HsmConfig::from_toml_value(&raw).unwrap();
        assert_eq!(cfg.monitoring.room.guard_policy, GuardPolicyType::OnResult);
    }

    #[test]
    fn guard_policy_periodic_explicit() {
        let raw: toml::Value = toml::from_str(
            r#"
            [monitoring.room]
            guard_policy = "periodic"
            "#,
        )
        .unwrap();
        let cfg = HsmConfig::from_toml_value(&raw).unwrap();
        assert_eq!(cfg.monitoring.room.guard_policy, GuardPolicyType::Periodic);
    }

    // ── F-3: BedRails config ──────────────────────────────────

    #[test]
    fn rails_monitoring_absent_by_default() {
        let raw: toml::Value = toml::from_str("").unwrap();
        let cfg = HsmConfig::from_toml_value(&raw).unwrap();
        assert!(cfg.monitoring.bed.as_ref().unwrap().rails.is_none());
    }

    #[test]
    fn parses_rails_monitoring_config() {
        let raw: toml::Value = toml::from_str(
            r#"
            [monitoring.bed]

            [monitoring.bed.rails]
            model_id = "bed_rail_n_224"

            [[monitoring.bed.rails.rois]]
            id = "rail_lu"
            x = 50
            y = 50
            w = 100
            h = 100

            [[monitoring.bed.rails.rois]]
            id = "rail_ru"
            x = 350
            y = 50
            w = 100
            h = 100
            "#,
        )
        .unwrap();
        let cfg = HsmConfig::from_toml_value(&raw).unwrap();
        let rails = cfg.monitoring.bed.unwrap().rails.unwrap();
        assert_eq!(rails.model_id, "bed_rail_n_224");
        assert_eq!(rails.rois.len(), 2);
        assert_eq!(rails.rois[0].id, "rail_lu");
        assert_eq!(rails.rois[0].x, 50);
        assert_eq!(rails.rois[1].id, "rail_ru");
        assert_eq!(rails.rois[1].x, 350);
    }

    #[test]
    fn rails_absent_does_not_panic() {
        let raw: toml::Value = toml::from_str(
            r#"
            [monitoring.bed]
            roi = { x = 100, y = 200, w = 300, h = 400 }
            "#,
        )
        .unwrap();
        let cfg = HsmConfig::from_toml_value(&raw).unwrap();
        assert!(cfg.monitoring.bed.unwrap().rails.is_none());
    }

    #[test]
    fn rejects_empty_rails_model_id() {
        let raw: toml::Value = toml::from_str(
            r#"
            [monitoring.bed.rails]
            model_id = ""
            "#,
        )
        .unwrap();
        let err = HsmConfig::from_toml_value(&raw).unwrap_err();
        assert!(err.to_string().contains("model_id"));
    }

    #[test]
    fn rejects_empty_rails_rois() {
        let raw: toml::Value = toml::from_str(
            r#"
            [monitoring.bed.rails]
            model_id = "bed_rail_n_224"
            "#,
        )
        .unwrap();
        let err = HsmConfig::from_toml_value(&raw).unwrap_err();
        assert!(err.to_string().contains("rois"));
    }
}
