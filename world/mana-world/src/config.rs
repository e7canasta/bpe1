//! mana-world/src/config.rs — World model TOML config
//! ===================================================
//!
//! The world model needs stream identity (for source_id), bus config
//! (service_prefix), zone names (for occupancy tracking), and engine
//! tuning parameters (entity caps, decay rates).

use serde::Deserialize;

/// Operational health thresholds — tunable per deployment.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HealthConfig {
    #[serde(default = "default_data_stale_ms")]
    pub data_stale_ms: u64,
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
pub struct WorldConfig {
    pub stream: StreamInfo,
    pub bus: BusConfig,
    /// Declarative per-topic QoS (ADR-016). Absent → iceoryx2 defaults.
    #[serde(default)]
    pub qos: mana_bus::QosConfig,
    #[serde(default)]
    pub world: WorldSettings,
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
    #[allow(dead_code)]
    pub backend: String,
    pub service_prefix: String,
}

/// World model tuning parameters. All fields optional with sensible defaults.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorldSettings {
    /// Maximum active entity tracks. Beyond this, oldest Tentative is evicted.
    #[serde(default = "default_max_entities")]
    pub max_entities: usize,
    /// Max history frames stored per entity track.
    #[serde(default = "default_history_frames")]
    pub history_frames: usize,
    /// Confidence half-life in seconds (wall-clock decay, supplementary to per-frame decay).
    #[serde(default = "default_confidence_halflife_secs")]
    pub confidence_halflife_secs: f32,
    /// Seconds after Lost status before an entity is garbage-collected.
    #[serde(default = "default_lost_grace_secs")]
    pub lost_grace_secs: f32,
    /// Per-frame confidence multiplier for missed entities (0..1).
    /// Each frame an entity is not seen, confidence *= missed_frame_decay.
    #[serde(default = "default_missed_frame_decay")]
    pub missed_frame_decay: f32,
    /// Zone names the world model tracks occupancy for.
    /// Must match ROIs in scene-spatial config.
    #[serde(default)]
    pub zones: Vec<String>,
    /// Multi-stream entity correlation configuration (optional).
    /// When absent, single-stream mode is used (current behavior).
    #[serde(default)]
    pub correlation: CorrelationSettings,

    /// Events published between forced world snapshots. A snapshot is
    /// emitted after this many events OR `snapshot_interval_secs` wall-
    /// clock seconds, whichever comes first. Default 100.
    #[serde(default = "default_snapshot_interval_events")]
    pub snapshot_interval_events: u64,

    /// Wall-clock seconds between forced world snapshots, regardless of
    /// event volume. Default 10.
    #[serde(default = "default_snapshot_interval_secs")]
    pub snapshot_interval_secs: u64,

    /// Class IDs to track in the world model. Empty = track all classes.
    /// Default [0] = person-only (COCO class index).
    #[serde(default = "default_tracked_class_ids")]
    pub tracked_class_ids: Vec<u32>,
}

/// Multi-stream correlation settings.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CorrelationSettings {
    /// Enable multi-stream entity correlation. When false, single-stream mode.
    #[serde(default)]
    pub enabled: bool,
    /// Maximum center-point distance (pixels or normalized units) to consider
    /// two entities from different streams as the same physical entity.
    #[serde(default = "default_match_distance")]
    pub match_distance: f32,
    /// Per-stream configuration (affine transform, stream identity).
    #[serde(default)]
    pub streams: Vec<StreamCorrelationConfig>,
}

/// Per-stream configuration for multi-stream correlation.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StreamCorrelationConfig {
    /// Stream identity string (hashed to source_id in main.rs).
    pub name: String,
    /// Iceoryx2 service name for /Entity frames from this stream.
    pub entity_service: String,
    /// Iceoryx2 service name for /Scene frames from this stream.
    pub scene_service: String,
    /// Affine transform to common coordinate space [a, b, c, d, tx, ty].
    /// x' = a*x + b*y + tx,  y' = c*x + d*y + ty.
    /// When absent, identity transform is used.
    #[serde(default)]
    pub affine: Option<[f32; 6]>,
}

fn default_match_distance() -> f32 {
    50.0
}

impl Default for CorrelationSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            match_distance: 50.0,
            streams: Vec::new(),
        }
    }
}

fn default_max_entities() -> usize {
    256
}
fn default_history_frames() -> usize {
    64
}
fn default_confidence_halflife_secs() -> f32 {
    1.0
}
fn default_lost_grace_secs() -> f32 {
    30.0
}
fn default_missed_frame_decay() -> f32 {
    0.85
}
fn default_snapshot_interval_events() -> u64 {
    100
}
fn default_snapshot_interval_secs() -> u64 {
    10
}
fn default_tracked_class_ids() -> Vec<u32> {
    vec![0]
}

impl WorldSettings {
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut errs = Vec::new();
        if self.max_entities == 0 {
            errs.push("world.max_entities must be > 0".into());
        }
        if self.snapshot_interval_events == 0 {
            errs.push("world.snapshot_interval_events must be > 0".into());
        }
        if self.snapshot_interval_secs == 0 {
            errs.push("world.snapshot_interval_secs must be > 0".into());
        }
        if self.confidence_halflife_secs <= 0.0 {
            errs.push("world.confidence_halflife_secs must be > 0".into());
        }
        if self.lost_grace_secs < 0.0 {
            errs.push("world.lost_grace_secs must be >= 0".into());
        }
        if self.missed_frame_decay < 0.0 || self.missed_frame_decay > 1.0 {
            errs.push("world.missed_frame_decay must be in [0.0, 1.0]".into());
        }
        if errs.is_empty() {
            Ok(())
        } else {
            Err(errs)
        }
    }
}

impl Default for WorldSettings {
    fn default() -> Self {
        Self {
            max_entities: 256,
            history_frames: 64,
            confidence_halflife_secs: 1.0,
            lost_grace_secs: 30.0,
            missed_frame_decay: 0.85,
            zones: Vec::new(),
            correlation: CorrelationSettings::default(),
            snapshot_interval_events: 100,
            snapshot_interval_secs: 10,
            tracked_class_ids: vec![0],
        }
    }
}

impl WorldConfig {
    pub fn from_file(path: &str) -> anyhow::Result<Self> {
        let cfg: Self = toml::from_str(&std::fs::read_to_string(path)?)?;
        Ok(cfg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimal_config_parses_with_defaults() {
        let toml = r#"
[stream]
id = "cam1"
[bus]
backend = "iceoryx2"
service_prefix = "mana"
"#;
        let cfg: WorldConfig = toml::from_str(toml).unwrap();
        assert_eq!(cfg.world.max_entities, 256);
        assert_eq!(cfg.world.tracked_class_ids, vec![0]);
        assert_eq!(cfg.health.data_stale_ms, 10_000);
        assert_eq!(cfg.health.drop_alarm_threshold, 10);
    }

    #[test]
    fn tracked_class_ids_configurable() {
        let toml = r#"
[stream]
id = "cam1"
[bus]
backend = "iceoryx2"
service_prefix = "mana"
[world]
tracked_class_ids = [0, 1, 3]
[health]
data_stale_ms = 5000
"#;
        let cfg: WorldConfig = toml::from_str(toml).unwrap();
        assert_eq!(cfg.world.tracked_class_ids, vec![0, 1, 3]);
        assert_eq!(cfg.health.data_stale_ms, 5000);
        assert_eq!(cfg.health.drop_alarm_threshold, 10); // default
    }

    #[test]
    fn empty_tracked_class_ids_means_track_all() {
        let toml = r#"
[stream]
id = "cam1"
[bus]
backend = "iceoryx2"
service_prefix = "mana"
[world]
tracked_class_ids = []
"#;
        let cfg: WorldConfig = toml::from_str(toml).unwrap();
        assert!(cfg.world.tracked_class_ids.is_empty());
    }
}
