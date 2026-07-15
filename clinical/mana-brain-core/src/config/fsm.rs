//! FSM timing + model configuration.
//!
//! Corresponds to `fsm.toml`.

use serde::{Deserialize, Serialize};

/// Which model each FSM role uses.
///
/// Each role maps to a model ID from `models.toml`. Change the string
/// to swap the model without touching code.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FsmModelConfig {
    #[serde(default = "default_person_detect_model")]
    pub person_detect: String,
    #[serde(default = "default_pose_model")]
    pub pose: String,
    #[serde(default = "default_bed_rails_model")]
    pub bed_rails: String,
}

impl Default for FsmModelConfig {
    fn default() -> Self {
        Self {
            person_detect: default_person_detect_model(),
            pose: default_pose_model(),
            bed_rails: default_bed_rails_model(),
        }
    }
}

fn default_person_detect_model() -> String {
    "yolo11n_detect_320_int8".into()
}

fn default_pose_model() -> String {
    "yolo11n_pose_640".into()
}

fn default_bed_rails_model() -> String {
    "bed_rail_n_224".into()
}

/// Which RTSP stream each FSM consumes inference from.
///
/// Decouples FSM logic from hardcoded "main"/"sub" — any stream id declared
/// in `streams.toml` is valid. Defaults preserve the historical pairing:
/// `RoomOccupancy` ran on the low-res sub stream for cardinality detection,
/// pose-heavy FSMs (`ResidentActivity`, `BedRails`) ran on the hi-res main.
///
/// For single-camera blueprints, point all roles at the same id.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FsmStreamsConfig {
    #[serde(default = "default_room_occupancy_stream")]
    pub room_occupancy: String,
    #[serde(default = "default_resident_activity_stream")]
    pub resident_activity: String,
    #[serde(default = "default_bed_rails_stream")]
    pub bed_rails: String,
}

impl Default for FsmStreamsConfig {
    fn default() -> Self {
        Self {
            room_occupancy: default_room_occupancy_stream(),
            resident_activity: default_resident_activity_stream(),
            bed_rails: default_bed_rails_stream(),
        }
    }
}

fn default_room_occupancy_stream() -> String {
    "sub".into()
}
fn default_resident_activity_stream() -> String {
    "main".into()
}
fn default_bed_rails_stream() -> String {
    "main".into()
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FsmConfig {
    #[serde(default = "default_person_detect_interval_ms")]
    pub person_detect_interval_ms: u64,
    #[serde(default = "default_empty_timeout_ticks")]
    pub empty_timeout_ticks: u32,
    #[serde(default = "default_fall_confirm_ticks")]
    pub fall_confirm_ticks: u32,
    #[serde(default = "default_edge_alert_ticks")]
    pub edge_alert_ticks: u32,
    #[serde(default)]
    pub models: FsmModelConfig,
    #[serde(default)]
    pub streams: FsmStreamsConfig,
}

fn default_person_detect_interval_ms() -> u64 {
    2000
}

fn default_empty_timeout_ticks() -> u32 {
    10
}

fn default_fall_confirm_ticks() -> u32 {
    3
}

fn default_edge_alert_ticks() -> u32 {
    3
}

impl Default for FsmConfig {
    fn default() -> Self {
        Self {
            person_detect_interval_ms: default_person_detect_interval_ms(),
            empty_timeout_ticks: default_empty_timeout_ticks(),
            fall_confirm_ticks: default_fall_confirm_ticks(),
            edge_alert_ticks: default_edge_alert_ticks(),
            models: FsmModelConfig::default(),
            streams: FsmStreamsConfig::default(),
        }
    }
}
