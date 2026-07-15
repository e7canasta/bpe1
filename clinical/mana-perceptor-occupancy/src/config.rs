use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OccupancyConfig {
    #[serde(default = "default_cadence_ms")]
    pub cadence_ms: u64,
    #[serde(default = "default_confirm_ticks")]
    pub confirm_ticks: u32,
    #[serde(default = "default_stale_timeout_ms")]
    pub stale_timeout_ms: u64,
    #[serde(default = "default_max_occupancy_tracks")]
    pub max_occupancy_tracks: u32,
    #[serde(default = "default_zone_index")]
    pub zone_index: u8,
    #[serde(default)]
    pub active_states: Vec<String>,
    #[serde(default = "default_state_ttl_ms")]
    pub state_ttl_ms: u64,
}

fn default_cadence_ms() -> u64 {
    500
}
fn default_confirm_ticks() -> u32 {
    3
}
fn default_stale_timeout_ms() -> u64 {
    5_000
}
fn default_max_occupancy_tracks() -> u32 {
    16
}
fn default_zone_index() -> u8 {
    0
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
    pub occupancy: OccupancyConfig,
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
            "[occupancy]\n",
        );
        let cfg: PerceptorConfig = toml::from_str(extracted)
            .expect("mana-launch-extracted config (with [stream]/[bus]/[qos]) must parse");
        let _ = cfg.occupancy;
        assert_eq!(
            cfg.bus.service_prefix, "clinic-A",
            "prefix from [bus], not env"
        );
        // qos resolves the injected profile (matches the boundary node's).
        assert_eq!(cfg.qos.profile_for("ClinicalSignal").history_size, Some(8));
    }

    /// Guard: the shipped signals demo launches this perceptor with a config
    /// section that parses against `PerceptorConfig`. mana-launch extracts
    /// `[components.perceptor-occupancy.params]` into this perceptor's config file, so that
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
        let comp = &doc["components"]["perceptor-occupancy"];
        let section = comp["section"]
            .as_str()
            .expect("perceptor declares a section");
        let params = comp["params"].clone();
        // mana-launch: set_nested(&mut out, [section], params) → { section = params }
        let mut extracted = toml::value::Table::new();
        extracted.insert(section.to_string(), params);
        let cfg: PerceptorConfig = toml::Value::Table(extracted).try_into().expect(
            "mana-launch-extracted perceptor-occupancy config must parse against PerceptorConfig",
        );
        let _ = cfg.occupancy;
    }

    #[test]
    fn config_defaults() {
        let toml = "[occupancy]";
        let cfg: PerceptorConfig = toml::from_str(toml).expect("parse");
        assert_eq!(cfg.occupancy.cadence_ms, 500);
        assert_eq!(cfg.occupancy.confirm_ticks, 3);
        assert_eq!(cfg.occupancy.stale_timeout_ms, 5_000);
        assert_eq!(cfg.occupancy.max_occupancy_tracks, 16);
    }

    #[test]
    fn config_custom_values() {
        let toml = r#"
[occupancy]
cadence_ms = 200
confirm_ticks = 5
"#;
        let cfg: PerceptorConfig = toml::from_str(toml).expect("parse");
        assert_eq!(cfg.occupancy.cadence_ms, 200);
        assert_eq!(cfg.occupancy.confirm_ticks, 5);
    }

    #[test]
    fn config_rejects_unknown_fields() {
        let toml = r#"
[occupancy]
cadence_ms = 200
unknown_field = 42
"#;
        assert!(toml::from_str::<PerceptorConfig>(toml).is_err());
    }

    #[test]
    fn config_active_states_default_empty() {
        let toml = "[occupancy]";
        let cfg: PerceptorConfig = toml::from_str(toml).expect("parse");
        assert!(cfg.occupancy.active_states.is_empty());
    }

    #[test]
    fn config_active_states_custom() {
        let toml = r#"
[occupancy]
active_states = ["monitoring", "exit_attempt"]
"#;
        let cfg: PerceptorConfig = toml::from_str(toml).expect("parse");
        assert_eq!(
            cfg.occupancy.active_states,
            vec!["monitoring", "exit_attempt"]
        );
    }
}
