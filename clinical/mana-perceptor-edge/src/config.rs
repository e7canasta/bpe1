//! mana-perceptor-edge/src/config.rs — Edge perceptor configuration types.
//!
//! TOML-deserialized config: edge margins, ROI, confidence floors, and
//! the `require_poi` safety gate (FMEA-012).

use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EdgeConfig {
    #[serde(default = "default_cadence_ms")]
    pub cadence_ms: u64,
    #[serde(default = "default_stale_timeout_ms")]
    pub stale_timeout_ms: u64,
    #[serde(default)]
    pub bed_roi: BedRoiConfig,
    #[serde(default = "default_edge_margin")]
    pub edge_margin_px: u32,
    #[serde(default = "default_min_confidence")]
    pub min_confidence: f32,
    #[serde(default = "default_active_states_edge")]
    pub active_states: Vec<String>,
    #[serde(default = "default_state_ttl_ms")]
    pub state_ttl_ms: u64,
    /// FMEA-012: when true (default), the perceptor filters entities to
    /// `EntityRole::PersonPoi` and falls back to the first person if no POI
    /// entity is found (with a pulse counter). When false, the first person
    /// above `min_confidence` is used regardless of role.
    #[serde(default = "default_require_poi")]
    pub require_poi: bool,
}

fn default_require_poi() -> bool {
    true
}

fn default_active_states_edge() -> Vec<String> {
    vec!["monitoring".into(), "exit_attempt".into()]
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BedRoiConfig {
    #[serde(default)]
    pub x: u32,
    #[serde(default)]
    pub y: u32,
    #[serde(default = "default_roi_w")]
    pub w: u32,
    #[serde(default = "default_roi_h")]
    pub h: u32,
}

impl Default for BedRoiConfig {
    fn default() -> Self {
        Self {
            x: 0,
            y: 0,
            w: default_roi_w(),
            h: default_roi_h(),
        }
    }
}

fn default_cadence_ms() -> u64 {
    500
}
fn default_stale_timeout_ms() -> u64 {
    5_000
}
fn default_edge_margin() -> u32 {
    80
}
fn default_min_confidence() -> f32 {
    0.3
}
fn default_state_ttl_ms() -> u64 {
    2000
}
fn default_roi_w() -> u32 {
    1536
}
fn default_roi_h() -> u32 {
    810
}

/// Top-level config the perceptor parses. NOT `deny_unknown_fields`:
/// mana-launch injects `[stream]`/`[bus]`/`[qos]` into the extracted
/// per-component config, which the perceptor tolerates (ignores). The
/// nested config below stays strict, so field typos are still caught.
#[derive(Debug, Deserialize)]
pub struct PerceptorConfig {
    pub edge: EdgeConfig,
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
            "[edge]\n",
        );
        let cfg: PerceptorConfig = toml::from_str(extracted)
            .expect("mana-launch-extracted config (with [stream]/[bus]/[qos]) must parse");
        let _ = cfg.edge;
        assert_eq!(
            cfg.bus.service_prefix, "clinic-A",
            "prefix from [bus], not env"
        );
        // qos resolves the injected profile (matches the boundary node's).
        assert_eq!(cfg.qos.profile_for("ClinicalSignal").history_size, Some(8));
    }

    /// Guard: the shipped signals demo launches this perceptor with a config
    /// section that parses against `PerceptorConfig`. mana-launch extracts
    /// `[components.perceptor-edge.params]` into this perceptor's config file, so that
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
        let comp = &doc["components"]["perceptor-edge"];
        let section = comp["section"]
            .as_str()
            .expect("perceptor declares a section");
        let params = comp["params"].clone();
        // mana-launch: set_nested(&mut out, [section], params) → { section = params }
        let mut extracted = toml::value::Table::new();
        extracted.insert(section.to_string(), params);
        let cfg: PerceptorConfig = toml::Value::Table(extracted).try_into().expect(
            "mana-launch-extracted perceptor-edge config must parse against PerceptorConfig",
        );
        let _ = cfg.edge;
    }

    #[test]
    fn parse_minimal_config() {
        let toml = "[edge]";
        let cfg: PerceptorConfig = toml::from_str(toml).unwrap();
        assert_eq!(cfg.edge.cadence_ms, 500);
        assert_eq!(cfg.edge.edge_margin_px, 80);
    }

    #[test]
    fn parse_full_config() {
        let toml = r#"
[edge]
cadence_ms = 1000
edge_margin_px = 100
min_confidence = 0.5

[edge.bed_roi]
x = 192
y = 324
w = 1536
h = 810
"#;
        let cfg: PerceptorConfig = toml::from_str(toml).unwrap();
        assert_eq!(cfg.edge.bed_roi.x, 192);
        assert_eq!(cfg.edge.edge_margin_px, 100);
    }

    #[test]
    fn config_active_states_default_edge() {
        let toml = "[edge]";
        let cfg: PerceptorConfig = toml::from_str(toml).unwrap();
        assert_eq!(cfg.edge.active_states, vec!["monitoring", "exit_attempt"]);
    }

    #[test]
    fn config_active_states_custom() {
        let toml = r#"
[edge]
active_states = ["monitoring"]
"#;
        let cfg: PerceptorConfig = toml::from_str(toml).unwrap();
        assert_eq!(cfg.edge.active_states, vec!["monitoring"]);
    }
}
