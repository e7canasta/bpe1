//! TOML config for the bed-monitor sink.

use crate::fsm::BedMonitorCfg;
use crate::in_bed::InBedCfg;
use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BedMonitorConfig {
    pub stream: StreamInfo,
    pub bus: BusConfig,
    /// Declarative per-topic QoS (ADR-016). Absent → iceoryx2 defaults.
    #[serde(default)]
    pub qos: mana_bus::QosConfig,
    #[serde(default)]
    pub bed_monitor: BedMonitorSettings,
    #[serde(default)]
    pub health: HealthConfig,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StreamInfo {
    pub id: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BusConfig {
    #[allow(dead_code)] // Read by serde; iceoryx2 is the only backend today.
    pub backend: String,
    pub service_prefix: String,
}

/// FSM tunables (TOML: `[bed_monitor]`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BedMonitorSettings {
    #[serde(default = "default_resident_confirm_frames")]
    pub resident_confirm_frames: u32,
    #[serde(default = "default_getup_confirm_frames")]
    pub getup_confirm_frames: u32,
    #[serde(default = "default_empty_confirm_frames")]
    pub empty_confirm_frames: u32,
    /// Seconds between heartbeat snapshots of the current state (0 = disabled).
    /// A heartbeat lets a subscriber joining mid-stream (e.g. a recorder) sync
    /// to the current state instead of waiting for the next transition — so a
    /// recording is never empty just because nothing changed. Default 10s.
    #[serde(default = "default_heartbeat_secs")]
    pub heartbeat_secs: u64,
    /// Optional path to an append-only JSON-lines log of every published event
    /// (state changes, alerts, substate, heartbeats). Empty = disabled. A
    /// neutral path (e.g. `/tmp/mana/panel/events.jsonl`) that an intermediate
    /// service (the panel bridge) tails — the node stays decoupled from any UI.
    /// The last line is always the current state (heartbeats keep it fresh).
    #[serde(default)]
    pub event_log_path: String,
    /// In-bed posture substate (TOML: `[bed_monitor.in_bed]`). Opt-in — when
    /// disabled the node never subscribes to /Pose.
    #[serde(default)]
    pub in_bed: InBedSettings,
}

fn default_resident_confirm_frames() -> u32 {
    3
}
fn default_getup_confirm_frames() -> u32 {
    1
}
fn default_empty_confirm_frames() -> u32 {
    3
}
fn default_heartbeat_secs() -> u64 {
    10
}

impl Default for BedMonitorSettings {
    fn default() -> Self {
        Self {
            resident_confirm_frames: default_resident_confirm_frames(),
            getup_confirm_frames: default_getup_confirm_frames(),
            empty_confirm_frames: default_empty_confirm_frames(),
            heartbeat_secs: default_heartbeat_secs(),
            event_log_path: String::new(),
            in_bed: InBedSettings::default(),
        }
    }
}

impl BedMonitorSettings {
    pub fn to_fsm_cfg(&self) -> BedMonitorCfg {
        BedMonitorCfg {
            resident_confirm_frames: self.resident_confirm_frames,
            getup_confirm_frames: self.getup_confirm_frames,
            empty_confirm_frames: self.empty_confirm_frames,
        }
    }
}

/// In-bed posture substate settings (TOML: `[bed_monitor.in_bed]`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InBedSettings {
    /// Opt-in. Off → no /Pose subscription, no substate evaluation.
    #[serde(default)]
    pub enabled: bool,
    /// Bed zone name in /Scene to test keypoints against (default "bed").
    #[serde(default = "default_bed_zone")]
    pub bed_zone: String,
    /// Border band as a fraction of bed width/height, each side (default 0.05).
    #[serde(default = "default_edge_margin")]
    pub edge_margin: f32,
    /// Keypoints below this confidence are "not visible" and ignored.
    #[serde(default = "default_kp_min_confidence")]
    pub min_confidence: f32,
    /// Consecutive fresh-pose evaluations a substate must hold to commit.
    #[serde(default = "default_substate_confirm_frames")]
    pub confirm_frames: u32,
    /// /Pose older than this is ignored (no substate on a stale skeleton).
    #[serde(default = "default_pose_stale_ms")]
    pub pose_stale_ms: u64,
    #[serde(default = "default_true")]
    pub monitor_head: bool,
    #[serde(default = "default_true")]
    pub monitor_hands: bool,
    #[serde(default = "default_true")]
    pub monitor_feet: bool,
}

fn default_bed_zone() -> String {
    "bed".into()
}
fn default_edge_margin() -> f32 {
    0.05
}
fn default_kp_min_confidence() -> f32 {
    0.3
}
fn default_substate_confirm_frames() -> u32 {
    3
}
fn default_pose_stale_ms() -> u64 {
    2000
}
fn default_true() -> bool {
    true
}

impl Default for InBedSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            bed_zone: default_bed_zone(),
            edge_margin: default_edge_margin(),
            min_confidence: default_kp_min_confidence(),
            confirm_frames: default_substate_confirm_frames(),
            pose_stale_ms: default_pose_stale_ms(),
            monitor_head: true,
            monitor_hands: true,
            monitor_feet: true,
        }
    }
}

impl InBedSettings {
    pub fn to_in_bed_cfg(&self) -> InBedCfg {
        InBedCfg {
            enabled: self.enabled,
            edge_margin: self.edge_margin,
            min_confidence: self.min_confidence,
            confirm_frames: self.confirm_frames,
            monitor_head: self.monitor_head,
            monitor_hands: self.monitor_hands,
            monitor_feet: self.monitor_feet,
        }
    }
}

/// Operational health thresholds (TOML: `[health]`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HealthConfig {
    /// Time (ms) without any /Scene data before declaring BLIND (default 10s).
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

impl BedMonitorConfig {
    pub fn from_file(path: &str) -> anyhow::Result<Self> {
        let cfg: Self = toml::from_str(&std::fs::read_to_string(path)?)?;
        Ok(cfg)
    }
}
