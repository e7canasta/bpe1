//! Boundary node config
//! ============================================================
//! The node reads the full TOML but only extracts what it needs
//! for transport (stream, bus, qos) and routing (rules.source,
//! rules.world_zones). Engine-specific rule parsing is delegated
//! to the engine via the factory.

use anyhow::Context;
use serde::Deserialize;

pub use mana_clinical_flat::config::{ClinicalRule, HeadGroup, RulesSection, RulesSource};

/// Built (manually, in [`ClinicalConfig::from_toml_str`]) from [`FullConfig`] — not
/// deserialized directly, so it can hold the raw `[rules]` value that has no
/// `Default`/`Deserialize`-skippable representation.
#[derive(Debug)]
pub struct ClinicalConfig {
    pub stream: StreamInfo,
    pub bus: BusConfig,
    pub qos: mana_bus::QosConfig,
    /// The node's own view of `[rules]` — only `source`/`world_zones`/`clinical`
    /// are read here (routing). Engine-specific keys are ignored (RulesSection is
    /// lenient) and reach the engine via [`Self::rules_raw`].
    pub rules: RulesSection,
    /// The **raw** `[rules]` table, passed verbatim to the engine factory. This is
    /// what carries HSM config (`stream_id`, `monitoring.*`): re-serializing the
    /// parsed `RulesSection` would drop every key RulesSection doesn't model, so
    /// the engine must get the raw value.
    pub rules_raw: toml::Value,
    /// Health / safety policy (staleness, panic budget). Mechanism lives in the
    /// node; the thresholds are policy → TOML.
    pub health: HealthConfig,
}

/// Safety/health thresholds. These are **policy** (clinical tolerance for
/// degraded input and engine faults), so they live in TOML, not as constants.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HealthConfig {
    /// Frame age (µs) beyond which `/Scene` input is considered stale: the
    /// upstream (scene-spatial / camera) is likely frozen. The node degrades
    /// (counts `frames.stale`, holds readiness low) rather than acting on a
    /// stale frame as if it were fresh. Default 3 s — generous for the 1–2 fps
    /// regime where a fresh frame normally arrives every 0.5–1 s.
    #[serde(default = "default_stale_frame_us")]
    pub stale_frame_us: u64,
    /// Number of **consecutive** engine panics before the node escalates
    /// (returns `Err` → readiness drops → supervisor restarts/alerts). A single
    /// panic drops the frame and keeps ticking; a persistent panic loop means a
    /// poisoned engine that must not silently stop monitoring. Default 10.
    #[serde(default = "default_max_consecutive_panics")]
    pub max_consecutive_panics: u32,

    /// Time (ms) without ANY input data before the node declares itself BLIND.
    /// This is a liveness gate: if upstream (scene-spatial / world) stops
    /// producing data entirely, the blind alarm fires BEFORE the watchdog
    /// escalates. Default 10 s — long enough for 1 Hz pipelines, short enough
    /// that the operator is alerted within a reasonable window.
    #[serde(default = "default_data_stale_ms")]
    pub data_stale_ms: u64,

    /// Accumulated `receive.drops` threshold for automatic alarm escalation.
    /// When the drop counter reaches this value, a DROP ALARM is emitted via
    /// `tracing::error!(target: "alarm")`. Throttled (power-of-two).
    /// Default 10 — tune higher for noisy sources, lower for tight monitoring.
    #[serde(default = "default_drop_alarm_threshold")]
    pub drop_alarm_threshold: u64,
}

fn default_stale_frame_us() -> u64 {
    3_000_000
}
fn default_max_consecutive_panics() -> u32 {
    10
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
            stale_frame_us: default_stale_frame_us(),
            max_consecutive_panics: default_max_consecutive_panics(),
            data_stale_ms: default_data_stale_ms(),
            drop_alarm_threshold: default_drop_alarm_threshold(),
        }
    }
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

impl ClinicalConfig {
    pub fn from_file(path: &str) -> anyhow::Result<Self> {
        Self::from_toml_str(&std::fs::read_to_string(path)?)
    }

    /// Parse from a TOML string. Keeps the raw `[rules]` table for the engine and
    /// a leniently-parsed `RulesSection` for the node's own routing.
    pub fn from_toml_str(s: &str) -> anyhow::Result<Self> {
        let full: FullConfig = toml::from_str(s)?;
        // The node routing view (source/world_zones/clinical). Lenient: engine
        // keys under [rules] are ignored here.
        let rules: RulesSection = full
            .rules
            .clone()
            .try_into()
            .context("parse [rules] for node routing")?;
        // RulesSection is lenient (must tolerate engine keys), which lost typo
        // detection on top-level [rules] keys — a typo'd `sourc = "signals"` would
        // silently default to Scene (wrong mode, no error). Restore a soft guard:
        // warn on any key that is neither node-routing nor a known engine key.
        // A warn (not reject) still tolerates a future engine's new key.
        for key in unknown_rules_keys(&full.rules) {
            tracing::warn!(
                %key,
                "unknown [rules] key — likely a typo (e.g. `sourc` for `source`), \
                 or a new engine key to add to KNOWN_RULES_KEYS. Ignored by the node."
            );
        }
        Ok(Self {
            stream: full.stream,
            bus: full.bus,
            qos: full.qos,
            rules,
            rules_raw: full.rules,
            health: full.health,
        })
    }
}

/// Node-routing keys the node reads + known engine passthrough keys. A top-level
/// `[rules]` key outside this set is almost certainly a typo (e.g. `sourc`).
const KNOWN_RULES_KEYS: &[&str] = &[
    // node routing
    "source",
    "world_zones",
    "clinical",
    "heads",
    // engine passthrough (HSM)
    "stream_id",
    "monitoring",
    "events",
];

/// Pure: top-level `[rules]` keys not in [`KNOWN_RULES_KEYS`] (likely typos).
fn unknown_rules_keys(rules: &toml::Value) -> Vec<String> {
    rules
        .as_table()
        .map(|t| {
            t.keys()
                .filter(|k| !KNOWN_RULES_KEYS.contains(&k.as_str()))
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

// Full TOML config — we only extract the subset we need.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FullConfig {
    stream: StreamInfo,
    bus: BusConfig,
    #[serde(default)]
    qos: mana_bus::QosConfig,
    /// Raw `[rules]` — kept as a value so the engine gets every key verbatim
    /// (the node parses its routing subset separately, leniently).
    #[serde(default = "empty_table")]
    rules: toml::Value,
    #[serde(default)]
    health: HealthConfig,
}

fn empty_table() -> toml::Value {
    toml::Value::Table(toml::value::Table::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINIMAL: &str = r#"
        [stream]
        id = "t"
        [bus]
        backend = "iceoryx2"
        service_prefix = "mana"
    "#;

    #[test]
    fn health_defaults_when_section_absent() {
        // EPIC-H: backward-compat — a config without [health] gets safe defaults.
        let cfg: FullConfig = toml::from_str(MINIMAL).unwrap();
        assert_eq!(cfg.health.stale_frame_us, 3_000_000);
        assert_eq!(cfg.health.max_consecutive_panics, 10);
    }

    #[test]
    fn unknown_rules_key_is_flagged_as_typo() {
        // A typo'd routing key must be caught (it would silently default to Scene).
        let rules: toml::Value = toml::from_str(
            "sourc = \"signals\"\nstream_id = \"x\"\n[monitoring.bed]\nroi = { x=1,y=2,w=3,h=4 }",
        )
        .unwrap();
        let unknown = unknown_rules_keys(&rules);
        assert_eq!(
            unknown,
            vec!["sourc"],
            "typo'd `sourc` flagged; engine keys are not"
        );
    }

    #[test]
    fn known_rules_keys_are_not_flagged() {
        let rules: toml::Value = toml::from_str(
            "source = \"signals\"\nstream_id = \"x\"\n[monitoring.bed]\nroi = { x=1,y=2,w=3,h=4 }",
        )
        .unwrap();
        assert!(
            unknown_rules_keys(&rules).is_empty(),
            "no false positives on known keys"
        );
    }

    #[test]
    fn rules_raw_preserves_engine_keys_for_the_engine() {
        // The bug this guards: the node used to parse [rules] as RulesSection and
        // re-serialize it for the engine, DROPPING every key RulesSection doesn't
        // model (the HSM's stream_id, monitoring.*) → the engine ran with no bed.
        // Now the node keeps the RAW [rules] and passes it verbatim.
        let toml = format!(
            "{MINIMAL}\n\
             [rules]\n\
             source = \"signals\"\n\
             stream_id = \"demo\"\n\
             [rules.monitoring.bed]\n\
             roi = {{ x = 1, y = 2, w = 3, h = 4 }}\n"
        );
        let cfg = ClinicalConfig::from_toml_str(&toml).expect("parses");
        // Node routing view still reads source (lenient RulesSection ignores the rest).
        assert_eq!(cfg.rules.source, RulesSource::Signals);
        // The raw value the engine receives MUST still carry the engine keys.
        let raw = cfg.rules_raw.as_table().expect("[rules] is a table");
        assert_eq!(raw.get("stream_id").and_then(|v| v.as_str()), Some("demo"));
        assert!(
            raw.get("monitoring").is_some(),
            "monitoring.* MUST survive to reach the engine (the whole point of rules_raw)"
        );
    }

    #[test]
    fn health_parses_explicit_policy() {
        let toml =
            format!("{MINIMAL}\n[health]\nstale_frame_us = 500000\nmax_consecutive_panics = 3\n");
        let cfg: FullConfig = toml::from_str(&toml).unwrap();
        assert_eq!(cfg.health.stale_frame_us, 500_000);
        assert_eq!(cfg.health.max_consecutive_panics, 3);
    }

    #[test]
    fn health_partial_override_keeps_other_default() {
        // Only one knob set → the other stays at its default (serde field default).
        let toml = format!("{MINIMAL}\n[health]\nmax_consecutive_panics = 1\n");
        let cfg: FullConfig = toml::from_str(&toml).unwrap();
        assert_eq!(cfg.health.stale_frame_us, 3_000_000);
        assert_eq!(cfg.health.max_consecutive_panics, 1);
    }

    #[test]
    fn health_rejects_unknown_field() {
        let toml = format!("{MINIMAL}\n[health]\nbogus = 1\n");
        assert!(
            toml::from_str::<FullConfig>(&toml).is_err(),
            "deny_unknown_fields guards typos"
        );
    }
}
