//! Service configuration for the brain (mana-brain).
//!
//! Config is loaded from a directory tree:
//!
//! ```text
//! config/
//! ├── base/              # versioned, shipped with the binary
//! │   ├── brain.toml      # site_id, room_id, tick_idle_ms
//! │   ├── rois.toml       # [[rois]] — spatial zones
//! │   └── fsm.toml        # thresholds, intervals, model/stream IDs
//! └── overlay/           # operator-local, gitignored
//!     ├── brain.toml      # overrides base/brain.toml (shallow merge)
//!     ├── rois.toml
//!     └── fsm.toml
//! ```

use serde::{Deserialize, Serialize};
use std::path::Path;
use tracing::{info, warn};

pub mod fsm;
mod merger;
pub mod rois;
pub(crate) mod url_serde;

// ── Re-exports ──────────────────────────────────────────────────

pub use fsm::{FsmConfig, FsmModelConfig, FsmStreamsConfig};
pub use rois::{RoiDef, RoiKind};

use merger::FileMerge;

// ── Top-level config ────────────────────────────────────────────

/// Fully resolved brain service configuration.
#[derive(Debug, Clone)]
pub struct ServiceConfig {
    pub site_id: String,
    pub room_id: String,
    pub tick_idle_ms: u64,
    pub rois: Vec<RoiDef>,
    pub fsm: FsmConfig,
    pub health: BrainHealthConfig,
}

/// Operational thresholds for degradation, watchdog, and event buffering.
///
/// Corresponds to `[health]` in `brain.toml`. Tuned per deployment;
/// defaults are safe for a 200 Hz superloop on a 4-core Linux host.
#[derive(Debug, Clone)]
pub struct BrainHealthConfig {
    /// Seconds without completing a cycle before watchdog trips.
    pub watchdog_timeout_secs: u64,

    /// How many consecutive data-plane failures before Degraded mode.
    pub data_plane_degradation_threshold: u32,

    /// How many consecutive spec-publish failures before Degraded mode.
    pub spec_publish_degradation_threshold: u32,
}

fn default_watchdog_timeout_secs() -> u64 {
    60
}
fn default_data_plane_degradation_threshold() -> u32 {
    300
}
fn default_spec_publish_degradation_threshold() -> u32 {
    5
}

impl Default for BrainHealthConfig {
    fn default() -> Self {
        Self {
            watchdog_timeout_secs: default_watchdog_timeout_secs(),
            data_plane_degradation_threshold: default_data_plane_degradation_threshold(),
            spec_publish_degradation_threshold: default_spec_publish_degradation_threshold(),
        }
    }
}

/// Configuration that can be hot-reloaded via `mana/config`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PartialConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tick_idle_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fsm: Option<FsmConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rois: Option<Vec<RoiDef>>,
}

// ── Defaults for ServiceConfig ──────────────────────────────────

fn default_site_id() -> String {
    "unknown".into()
}
fn default_room_id() -> String {
    "unknown".into()
}
fn default_tick_idle_ms() -> u64 {
    10
}

impl Default for ServiceConfig {
    fn default() -> Self {
        Self {
            site_id: default_site_id(),
            room_id: default_room_id(),
            tick_idle_ms: default_tick_idle_ms(),
            rois: vec![],
            fsm: FsmConfig::default(),
            health: BrainHealthConfig::default(),
        }
    }
}

// ── Loading ─────────────────────────────────────────────────────

impl ServiceConfig {
    pub fn load(config_dir: Option<&str>) -> crate::error::Result<Self> {
        let dir = config_dir.unwrap_or("./config");
        let base = Path::new(dir).join("base");
        let overlay = Path::new(dir).join("overlay");

        let mut cfg = Self::default();

        // Layer 1: base/
        cfg.merge_file::<merger::BrainFile>(&base.join("brain.toml"), "base/brain.toml");
        cfg.merge_file::<merger::RoisFile>(&base.join("rois.toml"), "base/rois.toml");
        cfg.merge_file::<merger::FsmFile>(&base.join("fsm.toml"), "base/fsm.toml");
        cfg.merge_file::<merger::BrainHealthFile>(&base.join("health.toml"), "base/health.toml");

        // Layer 2: overlay/
        cfg.merge_file::<merger::BrainFile>(&overlay.join("brain.toml"), "overlay/brain.toml");
        cfg.merge_file::<merger::RoisFile>(&overlay.join("rois.toml"), "overlay/rois.toml");
        cfg.merge_file::<merger::FsmFile>(&overlay.join("fsm.toml"), "overlay/fsm.toml");
        cfg.merge_file::<merger::BrainHealthFile>(
            &overlay.join("health.toml"),
            "overlay/health.toml",
        );

        info!(
            "Config loaded: {} rois, tick_idle_ms={}",
            cfg.rois.len(),
            cfg.tick_idle_ms,
        );

        Ok(cfg)
    }

    fn merge_file<T: FileMerge>(&mut self, path: &Path, label: &str) {
        match T::try_from_path(path) {
            Ok(file) => file.merge_into(self),
            Err(e) => warn!("Skipping {label} — {e}"),
        }
    }
}

/// Fuzz-testing entry point: parse arbitrary TOML through the same
/// `toml::from_str` path used by `FileMerge`. Panics on any input
/// are a bug; the fuzzer will find them.
#[doc(hidden)]
pub fn fuzz_parse_toml(data: &str) {
    let _ = merger::BrainFile::try_from_string(data);
    let _ = merger::RoisFile::try_from_string(data);
    let _ = merger::FsmFile::try_from_string(data);
    let _ = merger::BrainHealthFile::try_from_string(data);
}

#[cfg(test)]
mod tests;
