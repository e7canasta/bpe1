use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeadEdgeConfig {
    #[serde(default = "default_cadence_ms")]
    pub cadence_ms: u64,
    #[serde(default = "default_stale_timeout_ms")]
    pub stale_timeout_ms: u64,
    /// Bed ROI in normalised [0,1] coords: [x, y, w, h].
    /// Head position is compared against these bounds.
    #[serde(default = "default_bed_roi_norm")]
    pub bed_roi_norm: [f32; 4],
    /// Edge margin in normalised [0,1] units.
    /// e.g. 0.08 at 1920px ≈ 154px.
    #[serde(default = "default_head_margin_norm")]
    pub head_margin_norm: f32,
    #[serde(default = "default_min_confidence")]
    pub min_confidence: f32,
    #[serde(default = "default_active_states")]
    pub active_states: Vec<String>,
    #[serde(default = "default_state_ttl_ms")]
    pub state_ttl_ms: u64,
}

fn default_cadence_ms() -> u64 {
    500
}
fn default_stale_timeout_ms() -> u64 {
    5_000
}
fn default_bed_roi_norm() -> [f32; 4] {
    [0.1, 0.1, 0.8, 0.7]
}
fn default_head_margin_norm() -> f32 {
    0.08
}
fn default_min_confidence() -> f32 {
    0.3
}
fn default_active_states() -> Vec<String> {
    vec!["monitoring".into(), "exit_attempt".into()]
}
fn default_state_ttl_ms() -> u64 {
    2000
}

/// Top-level config — tolerates [stream]/[bus]/[qos] injected by mana-launch.
#[derive(Debug, Deserialize)]
pub struct PerceptorConfig {
    pub head_edge: HeadEdgeConfig,
    #[serde(default)]
    pub bus: mana_clinical_gating::BusSection,
    #[serde(default)]
    pub qos: mana_clinical_gating::QosConfig,
}

impl HeadEdgeConfig {
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut errs = Vec::new();
        if self.cadence_ms == 0 {
            errs.push("head_edge.cadence_ms must be > 0".into());
        }
        if self.stale_timeout_ms == 0 {
            errs.push("head_edge.stale_timeout_ms must be > 0".into());
        }
        if self.bed_roi_norm[2] <= 0.0 || self.bed_roi_norm[3] <= 0.0 {
            errs.push(format!(
                "head_edge.bed_roi_norm width/height must be > 0 (got {:?})",
                self.bed_roi_norm
            ));
        }
        if self.head_margin_norm < 0.0 || self.head_margin_norm > 0.5 {
            errs.push(format!(
                "head_edge.head_margin_norm must be in [0.0, 0.5] (got {})",
                self.head_margin_norm
            ));
        }
        if !(0.0..=1.0).contains(&self.min_confidence) {
            errs.push(format!(
                "head_edge.min_confidence must be in [0.0, 1.0] (got {})",
                self.min_confidence
            ));
        }
        if self.active_states.is_empty() {
            errs.push(
                "head_edge.active_states must have ≥ 1 state (perceptor never activates)".into(),
            );
        }
        if errs.is_empty() {
            Ok(())
        } else {
            Err(errs)
        }
    }
}

impl PerceptorConfig {
    pub fn validate(&self) -> Result<(), Vec<String>> {
        self.head_edge.validate()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mana_launch_extracted_config_parses() {
        let extracted = concat!(
            "[stream]\nid = \"x\"\n",
            "[bus]\nbackend = \"iceoryx2\"\nservice_prefix = \"clinic-A\"\n",
            "[head_edge]\n",
        );
        let cfg: PerceptorConfig =
            toml::from_str(extracted).expect("mana-launch-extracted config must parse");
        assert_eq!(cfg.bus.service_prefix, "clinic-A");
    }

    #[test]
    fn parse_minimal_config() {
        let toml = "[head_edge]";
        let cfg: PerceptorConfig = toml::from_str(toml).unwrap();
        assert_eq!(cfg.head_edge.cadence_ms, 500);
        assert_eq!(cfg.head_edge.head_margin_norm, 0.08);
    }

    #[test]
    fn validate_defaults_pass() {
        let cfg = HeadEdgeConfig {
            cadence_ms: 500,
            stale_timeout_ms: 5_000,
            bed_roi_norm: [0.1, 0.1, 0.8, 0.7],
            head_margin_norm: 0.08,
            min_confidence: 0.3,
            active_states: vec!["monitoring".into()],
            state_ttl_ms: 2_000,
        };
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn validate_rejects_empty_states() {
        let cfg = HeadEdgeConfig {
            active_states: vec![],
            ..default_config()
        };
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn validate_rejects_zero_cadence() {
        let cfg = HeadEdgeConfig {
            cadence_ms: 0,
            ..default_config()
        };
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn validate_rejects_negative_roi() {
        let cfg = HeadEdgeConfig {
            bed_roi_norm: [0.0, 0.0, -0.1, 0.5],
            ..default_config()
        };
        assert!(cfg.validate().is_err());
    }

    fn default_config() -> HeadEdgeConfig {
        HeadEdgeConfig {
            cadence_ms: 500,
            stale_timeout_ms: 5_000,
            bed_roi_norm: [0.1, 0.1, 0.8, 0.7],
            head_margin_norm: 0.08,
            min_confidence: 0.3,
            active_states: vec!["monitoring".into()],
            state_ttl_ms: 2000,
        }
    }
}
