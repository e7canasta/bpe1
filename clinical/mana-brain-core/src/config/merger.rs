//! File-level TOML structures and the merge machinery.

use super::ServiceConfig;
use std::path::Path;

// ── Trait ───────────────────────────────────────────────────────

pub(crate) trait FileMerge {
    fn try_from_path(path: &Path) -> crate::error::Result<Self>
    where
        Self: Sized;
    /// Parse from an in-memory string (used by fuzz testing).
    fn try_from_string(s: &str) -> crate::error::Result<Self>
    where
        Self: Sized + serde::de::DeserializeOwned,
    {
        Ok(toml::from_str(s)?)
    }
    fn merge_into(self, cfg: &mut ServiceConfig);
}

// ── File structs ────────────────────────────────────────────────

// brain.toml
#[derive(serde::Deserialize)]
pub(crate) struct BrainFile {
    #[serde(default)]
    pub site_id: Option<String>,
    #[serde(default)]
    pub room_id: Option<String>,
    #[serde(default)]
    pub tick_idle_ms: Option<u64>,
}
impl FileMerge for BrainFile {
    fn try_from_path(path: &Path) -> crate::error::Result<Self> {
        Ok(toml::from_str(&std::fs::read_to_string(path)?)?)
    }
    fn merge_into(self, cfg: &mut ServiceConfig) {
        if let Some(v) = self.site_id {
            cfg.site_id = v;
        }
        if let Some(v) = self.room_id {
            cfg.room_id = v;
        }
        if let Some(v) = self.tick_idle_ms {
            cfg.tick_idle_ms = v;
        }
    }
}

// rois.toml
#[derive(serde::Deserialize)]
pub(crate) struct RoisFile {
    #[serde(default)]
    pub rois: Option<Vec<super::RoiDef>>,
}
impl FileMerge for RoisFile {
    fn try_from_path(path: &Path) -> crate::error::Result<Self> {
        Ok(toml::from_str(&std::fs::read_to_string(path)?)?)
    }
    fn merge_into(self, cfg: &mut ServiceConfig) {
        if let Some(v) = self.rois {
            cfg.rois = v;
        }
    }
}

// fsm.toml
#[derive(serde::Deserialize)]
pub(crate) struct FsmFile {
    #[serde(default)]
    pub person_detect_interval_ms: Option<u64>,
    #[serde(default)]
    pub empty_timeout_ticks: Option<u32>,
    #[serde(default)]
    pub fall_confirm_ticks: Option<u32>,
    #[serde(default)]
    pub edge_alert_ticks: Option<u32>,
    #[serde(default)]
    pub models: Option<super::FsmModelConfig>,
    #[serde(default)]
    pub streams: Option<super::FsmStreamsConfig>,
}
impl FileMerge for FsmFile {
    fn try_from_path(path: &Path) -> crate::error::Result<Self> {
        Ok(toml::from_str(&std::fs::read_to_string(path)?)?)
    }
    fn merge_into(self, cfg: &mut ServiceConfig) {
        if let Some(v) = self.person_detect_interval_ms {
            cfg.fsm.person_detect_interval_ms = v;
        }
        if let Some(v) = self.empty_timeout_ticks {
            cfg.fsm.empty_timeout_ticks = v;
        }
        if let Some(v) = self.fall_confirm_ticks {
            cfg.fsm.fall_confirm_ticks = v;
        }
        if let Some(v) = self.edge_alert_ticks {
            cfg.fsm.edge_alert_ticks = v;
        }
        if let Some(v) = self.models {
            cfg.fsm.models = v;
        }
        if let Some(v) = self.streams {
            cfg.fsm.streams = v;
        }
    }
}

// health.toml — operational thresholds
#[derive(serde::Deserialize)]
pub(crate) struct BrainHealthFile {
    #[serde(default)]
    pub watchdog_timeout_secs: Option<u64>,
    #[serde(default)]
    pub data_plane_degradation_threshold: Option<u32>,
    #[serde(default)]
    pub spec_publish_degradation_threshold: Option<u32>,
}
impl FileMerge for BrainHealthFile {
    fn try_from_path(path: &Path) -> crate::error::Result<Self> {
        Ok(toml::from_str(&std::fs::read_to_string(path)?)?)
    }
    fn merge_into(self, cfg: &mut ServiceConfig) {
        if let Some(v) = self.watchdog_timeout_secs {
            cfg.health.watchdog_timeout_secs = v;
        }
        if let Some(v) = self.data_plane_degradation_threshold {
            cfg.health.data_plane_degradation_threshold = v;
        }
        if let Some(v) = self.spec_publish_degradation_threshold {
            cfg.health.spec_publish_degradation_threshold = v;
        }
    }
}
