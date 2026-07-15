//! System modes, health vector, status types, and capabilities.
//!
//! `Capabilities` is re-exported from the canonical clinical-states library.

use serde::{Deserialize, Serialize};

pub use mana_clinical_states::Capabilities;
pub use mana_fsm::system::SystemMode;

// ── Health vector ─────────────────────────────────────────────

/// Operational metrics exposed via `mana/status` queryable.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct HealthVector {
    pub uptime_secs: u64,
    pub cycle_count: u64,
    /// Last cycle wall-clock duration in milliseconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cycle_latency_ms: Option<f64>,
    /// Peak cycle latency observed since startup.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_cycle_latency_ms: Option<f64>,
    /// Total events published to Zenoh.
    pub events_published: u64,
    /// Consecutive spec-publish failures (resets on success).
    pub spec_publish_failures: u32,
    /// Count of watchdog-triggered Degraded transitions.
    pub watchdog_timeouts: u32,
    /// Consecutive cycles without perception data from mana-vision.
    pub cycles_without_data: u64,
}

// ── Service status (exposed via Zenoh queryable) ──────────────

#[derive(Debug, Clone, Serialize)]
pub struct StatusSnapshot {
    pub mode: SystemMode,
    pub tick: u64,
    pub health: HealthVector,
    pub capabilities: Capabilities,
    pub fsm_states: Vec<FsmStateEntry>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FsmStateEntry {
    pub id: String,
    pub state: String,
    pub active: bool,
}

/// Construct `Capabilities` by scanning configured ROIs.
#[must_use]
pub fn capabilities_from_config(cfg: &crate::config::ServiceConfig) -> Capabilities {
    let mut caps = Capabilities::default();
    for roi in &cfg.rois {
        match roi.kind {
            crate::config::RoiKind::Bed => caps.has_bed_roi = true,
            crate::config::RoiKind::Entry => caps.has_entry_roi = true,
            crate::config::RoiKind::Bathroom => caps.has_bathroom_roi = true,
            crate::config::RoiKind::Rail => caps.has_rail_rois = true,
            _ => {}
        }
    }
    caps
}

// ── Tests ──────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{RoiDef, RoiKind, ServiceConfig};

    #[test]
    fn default_config_has_no_capabilities() {
        let cfg = ServiceConfig::default();
        let caps = capabilities_from_config(&cfg);
        assert!(!caps.has_bed_roi);
        assert!(!caps.has_entry_roi);
        assert!(!caps.has_bathroom_roi);
        assert!(!caps.has_rail_rois);
    }

    #[test]
    fn bed_and_rail_rois_enable_capabilities() {
        let cfg = ServiceConfig {
            rois: vec![
                RoiDef {
                    id: "bed_main".into(),
                    camera: "main".into(),
                    kind: RoiKind::Bed,
                    x: 0,
                    y: 0,
                    w: 100,
                    h: 100,
                    polygon: None,
                },
                RoiDef {
                    id: "rail_lu".into(),
                    camera: "main".into(),
                    kind: RoiKind::Rail,
                    x: 10,
                    y: 10,
                    w: 20,
                    h: 30,
                    polygon: None,
                },
            ],
            ..Default::default()
        };
        let caps = capabilities_from_config(&cfg);
        assert!(caps.has_bed_roi, "bed ROI should enable has_bed_roi");
        assert!(caps.has_rail_rois, "rail ROI should enable has_rail_rois");
        assert!(!caps.has_entry_roi);
        assert!(!caps.has_bathroom_roi);
    }
}
