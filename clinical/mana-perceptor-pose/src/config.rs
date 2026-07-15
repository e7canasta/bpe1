use serde::Deserialize;

use mana_clinical_states::PostureThresholds;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PoseSource {
    Keypoints,
    Bbox,
}

/// Posture classification thresholds — POLICY (per-deployment, ADR-R2-003).
/// Every field has a serde default matching `PostureThresholds::default()`, so a
/// config that omits `[pose.posture]` gets the prior hardcoded behaviour.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PostureCfg {
    #[serde(default = "default_standing_ratio")]
    pub standing_ratio: f32,
    #[serde(default = "default_lying_ratio")]
    pub lying_ratio: f32,
    #[serde(default = "default_kp_min_confidence")]
    pub kp_min_confidence: f32,
    #[serde(default = "default_lying_torso_px")]
    pub lying_torso_px: f32,
    #[serde(default = "default_standing_nose_above_hips_px")]
    pub standing_nose_above_hips_px: f32,
    #[serde(default = "default_sitting_torso_max_px")]
    pub sitting_torso_max_px: f32,
    #[serde(default = "default_sitting_nose_hip_threshold_px")]
    pub sitting_nose_hip_threshold_px: f32,
    #[serde(default = "default_crouching_hip_knee_proximity_px")]
    pub crouching_hip_knee_proximity_px: f32,
}

fn default_standing_ratio() -> f32 {
    1.5
}
fn default_lying_ratio() -> f32 {
    1.2
}
fn default_kp_min_confidence() -> f32 {
    0.3
}
fn default_lying_torso_px() -> f32 {
    50.0
}
fn default_standing_nose_above_hips_px() -> f32 {
    -40.0
}
fn default_sitting_torso_max_px() -> f32 {
    120.0
}
fn default_sitting_nose_hip_threshold_px() -> f32 {
    -30.0
}
fn default_crouching_hip_knee_proximity_px() -> f32 {
    50.0
}

impl Default for PostureCfg {
    fn default() -> Self {
        // Explicit — same `default_*` fns as the serde defaults, so there is one
        // source of truth without a runtime TOML parse or a panicking `expect`.
        // Adding a field forces updating this (compile error), not a runtime break.
        Self {
            standing_ratio: default_standing_ratio(),
            lying_ratio: default_lying_ratio(),
            kp_min_confidence: default_kp_min_confidence(),
            lying_torso_px: default_lying_torso_px(),
            standing_nose_above_hips_px: default_standing_nose_above_hips_px(),
            sitting_torso_max_px: default_sitting_torso_max_px(),
            sitting_nose_hip_threshold_px: default_sitting_nose_hip_threshold_px(),
            crouching_hip_knee_proximity_px: default_crouching_hip_knee_proximity_px(),
        }
    }
}

impl PostureCfg {
    /// Convert TOML policy into the domain thresholds consumed by `classify_posture_with`.
    pub fn to_thresholds(&self) -> PostureThresholds {
        PostureThresholds {
            standing_ratio: self.standing_ratio,
            lying_ratio: self.lying_ratio,
            kp_min_confidence: self.kp_min_confidence,
            lying_torso_px: self.lying_torso_px,
            standing_nose_above_hips_px: self.standing_nose_above_hips_px,
            sitting_torso_max_px: self.sitting_torso_max_px,
            sitting_nose_hip_threshold_px: self.sitting_nose_hip_threshold_px,
            crouching_hip_knee_proximity_px: self.crouching_hip_knee_proximity_px,
        }
    }
}

fn default_pose_source() -> PoseSource {
    PoseSource::Keypoints
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PoseConfig {
    #[serde(default = "default_pose_source")]
    pub pose_source: PoseSource,
    #[serde(default = "default_cadence_ms")]
    pub cadence_ms: u64,
    #[serde(default = "default_min_confidence")]
    pub min_confidence: f32,
    #[serde(default = "default_stale_timeout_ms")]
    pub stale_timeout_ms: u64,
    #[serde(default = "default_frame_width")]
    pub frame_width: u32,
    #[serde(default = "default_frame_height")]
    pub frame_height: u32,
    #[serde(default)]
    pub active_states: Vec<String>,
    #[serde(default = "default_state_ttl_ms")]
    pub state_ttl_ms: u64,
    /// Posture classification thresholds (policy). Omit → hardcoded defaults.
    #[serde(default)]
    pub posture: PostureCfg,
}

fn default_cadence_ms() -> u64 {
    500
}
fn default_min_confidence() -> f32 {
    0.3
}
fn default_stale_timeout_ms() -> u64 {
    5_000
}
fn default_frame_width() -> u32 {
    1920
}
fn default_frame_height() -> u32 {
    1080
}
fn default_state_ttl_ms() -> u64 {
    2000
}

/// Top-level config the perceptor parses. NOT `deny_unknown_fields`:
/// mana-launch injects `[stream]`/`[bus]`/`[qos]` into the extracted
/// per-component config, which the perceptor tolerates (ignores). The
/// nested config below stays strict, so field typos are still caught.
#[derive(Debug, Deserialize)]
pub struct PerceptorConfig {
    pub pose: PoseConfig,
    /// `[bus]` injected by mana-launch — the prefix must match the rest
    /// of the pipeline. Absent → env/`"mana"` fallback (standalone).
    #[serde(default)]
    pub bus: mana_clinical_gating::BusSection,
    /// `[qos]` injected by mana-launch (ADR-016). All participants of a
    /// topic must resolve the SAME profile or iceoryx2 rejects the service.
    #[serde(default)]
    pub qos: mana_clinical_gating::QosConfig,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Guard: the FULL mana-launch-extracted config parses — it injects
    /// `[stream]`/`[bus]` (and optionally `[qos]`) alongside this perceptor's
    /// section. `deny_unknown_fields` on the top-level struct would reject those
    /// and the perceptor would fail to start (the blocker this guards).
    #[test]
    fn mana_launch_extracted_config_parses() {
        // The FULL mana-launch extraction: [stream]/[bus]/[qos] injected alongside
        // this perceptor's section. Must parse AND yield the pipeline prefix + qos
        // (the perceptor is now a first-class [bus]/[qos] participant).
        let extracted = concat!(
            "[stream]\nid = \"x\"\n",
            "[bus]\nbackend = \"iceoryx2\"\nservice_prefix = \"clinic-A\"\n",
            "[qos]\nhistory_size = 8\n",
            "[pose]\n",
        );
        let cfg: PerceptorConfig = toml::from_str(extracted)
            .expect("mana-launch-extracted config (with [stream]/[bus]/[qos]) must parse");
        let _ = cfg.pose;
        assert_eq!(
            cfg.bus.service_prefix, "clinic-A",
            "prefix from [bus], not env"
        );
        // qos resolves the injected profile (matches the boundary node's).
        assert_eq!(cfg.qos.profile_for("ClinicalSignal").history_size, Some(8));
    }

    /// Guard: the shipped signals demo launches this perceptor with a config
    /// section that parses against `PerceptorConfig`. mana-launch extracts
    /// `[components.perceptor-pose.params]` into this perceptor's config file, so that
    /// sub-table must be a valid `PerceptorConfig`.
    /// Guard: the shipped signals demo launches this perceptor with a config
    /// that parses against `PerceptorConfig`. Reproduces mana-launch's REAL
    /// extraction — it injects `params` UNDER the `section` name (so `section`
    /// must equal the top-level section `PerceptorConfig` expects). Testing the
    /// raw `params` alone would give false confidence.
    #[test]
    fn signals_demo_params_parse() {
        const DEMO: &str =
            include_str!("../../../../dist/share/mana/launch/bed_monitor_demo_signals.toml");
        let doc: toml::Value = toml::from_str(DEMO).expect("valid TOML");
        let comp = &doc["components"]["perceptor-pose"];
        let section = comp["section"]
            .as_str()
            .expect("perceptor declares a section");
        let params = comp["params"].clone();
        // mana-launch: set_nested(&mut out, [section], params) → { section = params }
        let mut extracted = toml::value::Table::new();
        extracted.insert(section.to_string(), params);
        let cfg: PerceptorConfig = toml::Value::Table(extracted).try_into().expect(
            "mana-launch-extracted perceptor-pose config must parse against PerceptorConfig",
        );
        let _ = cfg.pose;
    }

    #[test]
    fn parse_minimal_config() {
        let toml = "[pose]";
        let cfg: PerceptorConfig = toml::from_str(toml).unwrap();
        assert_eq!(cfg.pose.pose_source, PoseSource::Keypoints);
        assert_eq!(cfg.pose.cadence_ms, 500);
        assert_eq!(cfg.pose.min_confidence, 0.3);
    }

    #[test]
    fn posture_thresholds_default_when_omitted() {
        // No [pose.posture] → hardcoded defaults preserved (behaviour-preserving).
        let cfg: PerceptorConfig = toml::from_str("[pose]").unwrap();
        let t = cfg.pose.posture.to_thresholds();
        assert_eq!(t.standing_ratio, 1.5);
        assert_eq!(t.lying_ratio, 1.2);
        assert_eq!(t.lying_torso_px, 50.0);
    }

    #[test]
    fn posture_thresholds_are_tunable_from_toml() {
        // The fix: posture policy is now per-deployment TOML (ADR-R2-003).
        let toml = r#"
[pose]
[pose.posture]
standing_ratio = 2.0
lying_ratio = 1.4
lying_torso_px = 70.0
"#;
        let cfg: PerceptorConfig = toml::from_str(toml).unwrap();
        let t = cfg.pose.posture.to_thresholds();
        assert_eq!(t.standing_ratio, 2.0);
        assert_eq!(t.lying_ratio, 1.4);
        assert_eq!(t.lying_torso_px, 70.0);
        // Omitted fields keep their default.
        assert_eq!(t.sitting_torso_max_px, 120.0);
    }

    #[test]
    fn parse_bbox_source() {
        let toml = r#"
[pose]
pose_source = "bbox"
cadence_ms = 1000
min_confidence = 0.5
"#;
        let cfg: PerceptorConfig = toml::from_str(toml).unwrap();
        assert_eq!(cfg.pose.pose_source, PoseSource::Bbox);
        assert_eq!(cfg.pose.cadence_ms, 1000);
    }

    #[test]
    fn reject_unknown_fields() {
        let toml = r#"
[pose]
cadence_ms = 500
made_up = true
"#;
        assert!(toml::from_str::<PerceptorConfig>(toml).is_err());
    }

    #[test]
    fn config_active_states_default_empty() {
        let toml = "[pose]";
        let cfg: PerceptorConfig = toml::from_str(toml).unwrap();
        assert!(cfg.pose.active_states.is_empty());
    }

    #[test]
    fn config_active_states_custom() {
        let toml = r#"
[pose]
active_states = ["idle", "monitoring"]
"#;
        let cfg: PerceptorConfig = toml::from_str(toml).unwrap();
        assert_eq!(cfg.pose.active_states, vec!["idle", "monitoring"]);
    }
}
