//! Static config validation for `--check`
//!
//! Validates launch TOML wiring before a single process is spawned.
//! Design from dora `check_wiring` (coffee3), concepts from
//! `milestone-b-consolidar.md` Sprint B2.

use crate::config::{LaunchConfig, NormalizedStream};
use crate::topology::TopicEntry;

mod attention;
mod cadence;
mod environment;
mod order;
mod streams;
mod watcher;
mod wiring;
mod zones;

#[derive(Debug, Default)]
pub struct CheckResult {
    /// Validation failures. Each entry is a human-readable string
    /// identifying the stream, component, and the specific violation.
    /// An empty vec means the config passes validation.
    pub errors: Vec<String>,
    /// Informational notes emitted unconditionally even when validation
    /// passes (ADR-017 D4). Examples: "channel consumed via
    /// `subscribers_runtime` only — ADR-016 D1".
    pub diagnostics: Vec<String>,
}

impl CheckResult {
    /// Returns true when at least one validation error was collected.
    /// Callers should abort the launch when this returns true.
    pub fn has_errors(&self) -> bool {
        !self.errors.is_empty()
    }
}

/// Run every static validation check against a parsed launch config.
///
/// Checks executed in order:
/// 1. Streams non-empty
/// 2. Wiring (every `consumes` has a publisher)
/// 3. Zones (every zone ref has a matching definition)
/// 4. Environment (hardcoded IPs, `/tmp` paths, missing model files)
/// 5. Cadence (`_frames` params have `cadence_hz`, dwell in [500ms, 30s])
/// 6. Expects external (external channels have local consumers)
/// 7. Expects external topics (external channels exist in `topics.toml`)
/// 8. External watcher config (`external_timeout_secs` in [5, 300])
///
/// Zero side effects — this is a pure function. Call it as many times
/// as you want; it never spawns processes or touches the bus.
pub fn run_all_checks(cfg: &LaunchConfig) -> CheckResult {
    let streams = cfg.normalized_streams();
    let mut result = CheckResult::default();
    // Loaded once, shared by the expects_external checks. Best-effort: an
    // empty registry disables registry-backed validation but is made visible
    // below when external declarations exist (fail-visible, not silent skip).
    let topics = load_topic_registry(&streams);
    result.check_streams_non_empty(&streams);
    result.check_wiring(&streams);
    result.check_topology_orders(&streams, &topics);
    result.check_zones(&streams);
    result.check_environment(&streams);
    result.check_cadence(&streams);
    result.check_expects_external(&streams, &topics);
    // E2: validate expects_external channel names against topics.toml
    result.check_expects_external_topics(&streams, &topics);
    // ADR12.2: validate external_timeout_secs range when watchers are active
    result.check_external_watcher_config(&streams);
    // C2.5: attention policy invariant D6 — no ClinicalState deaf
    result.check_attention_policy_no_deaf_states(cfg.attention.as_ref());
    result
}

/// Load topics.toml for the expects_external checks. The registry is the
/// single source of per-binary consume/publish knowledge (ADR-007 D9) —
/// launch TOMLs do not duplicate `consumes`. If a stream declares
/// `expects_external` and the registry cannot be loaded, that is warned
/// loudly: skipping the check silently would hide typos until deploy.
fn load_topic_registry(streams: &[NormalizedStream]) -> Vec<TopicEntry> {
    // Same resolver as pipeline validation (ADR-012 / D-012): $MANA_HOME or CWD.
    let registry_path = crate::topology::registry_path();
    let has_external = streams.iter().any(|s| !s.expects_external.is_empty());
    match crate::topology::parse_registry(&registry_path) {
        Ok(t) if !t.is_empty() => t,
        Ok(_) => {
            if has_external {
                tracing::warn!(
                    path = %registry_path.display(),
                    "topics.toml empty or not found — expects_external checks are degraded \
                     (set MANA_HOME or run --check from the repo/install root)"
                );
            }
            Vec::new()
        }
        Err(e) => {
            if has_external {
                tracing::warn!(
                    error = %e,
                    "cannot load topics.toml — expects_external checks are degraded"
                );
            }
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{BusConfig, ComponentSpec, LaunchConfig, StreamInfo};
    use std::collections::HashMap;

    fn test_cfg() -> LaunchConfig {
        LaunchConfig {
            stream: Some(StreamInfo {
                id: "test".into(),
                description: String::new(),
                expects_external: Vec::new(),
                external_timeout_secs: 30,
            }),
            bus: Some(BusConfig {
                backend: "iceoryx2".into(),
                service_prefix: "mana".into(),
            }),
            lifecycle: Default::default(),
            components: HashMap::new(),
            groups: Vec::new(),
            includes: Vec::new(),
            streams: Vec::new(),
            qos: None,
            attention: None,
        }
    }

    fn component_spec(binary: &str, consumes: Vec<&str>, publishes: Vec<&str>) -> ComponentSpec {
        ComponentSpec {
            binary: binary.into(),
            enabled: true,
            use_config: true,
            order: 0,
            args: Vec::new(),
            params: None,
            section: None,
            source_id: None,
            env: HashMap::new(),
            oom_score_adj: 0,
            consumes: consumes.into_iter().map(String::from).collect(),
            publishes: publishes.into_iter().map(String::from).collect(),
            cadence_hz: None,
            rlimit_memory_mb: None,
        }
    }

    fn component_spec_with_params(binary: &str, params: toml::Value) -> ComponentSpec {
        ComponentSpec {
            binary: binary.into(),
            enabled: true,
            use_config: true,
            order: 0,
            args: Vec::new(),
            params: Some(params),
            section: None,
            source_id: None,
            env: HashMap::new(),
            oom_score_adj: 0,
            consumes: Vec::new(),
            publishes: Vec::new(),
            cadence_hz: None,
            rlimit_memory_mb: None,
        }
    }

    fn zone_params(rois: &[&str], zones: &[(&str, &str)]) -> toml::Value {
        let mut root = toml::Table::new();
        if !rois.is_empty() {
            let mut rois_table = toml::Table::new();
            for roi_name in rois {
                let mut roi_def = toml::Table::new();
                roi_def.insert("type".into(), toml::Value::String("rect".into()));
                roi_def.insert("x".into(), toml::Value::Float(0.4));
                rois_table.insert(roi_name.to_string(), toml::Value::Table(roi_def));
            }
            root.insert("rois".into(), toml::Value::Table(rois_table));
        }
        for (key, zone_name) in zones {
            insert_dotted(&mut root, key, toml::Value::String(zone_name.to_string()));
        }
        toml::Value::Table(root)
    }

    fn env_params(kv: &[(&str, &str)]) -> toml::Value {
        let mut root = toml::Table::new();
        for (key, value) in kv {
            insert_dotted(&mut root, key, toml::Value::String(value.to_string()));
        }
        toml::Value::Table(root)
    }

    fn frame_params(kv: &[(&str, i64)]) -> toml::Value {
        let mut root = toml::Table::new();
        for (key, value) in kv {
            insert_dotted(&mut root, key, toml::Value::Integer(*value));
        }
        toml::Value::Table(root)
    }

    fn insert_dotted(root: &mut toml::Table, key: &str, value: toml::Value) {
        let parts: Vec<&str> = key.split('.').collect();
        if parts.len() == 1 {
            root.insert(key.to_string(), value);
            return;
        }
        let last = parts.len() - 1;
        let mut table = root;
        for &part in &parts[..last] {
            table = table
                .entry(part.to_string())
                .or_insert_with(|| toml::Value::Table(toml::Table::new()))
                .as_table_mut()
                .unwrap_or_else(|| panic!("insert_dotted: collision at '{}'", part));
        }
        table.insert(parts[last].to_string(), value);
    }

    #[test]
    fn wiring_ok_linear_pipeline() {
        let mut cfg = test_cfg();
        cfg.components.insert(
            "ingest".into(),
            component_spec("mana-ingest", vec![], vec!["/Frame"]),
        );
        cfg.components.insert(
            "detect".into(),
            component_spec("mana-inference", vec!["/Frame"], vec!["/Entity"]),
        );
        cfg.components.insert(
            "track".into(),
            component_spec("mana-track", vec!["/Entity"], vec!["/Scene"]),
        );

        let result = run_all_checks(&cfg);
        assert!(
            !result.has_errors(),
            "linear pipeline should pass: {:?}",
            result.errors
        );
    }

    #[test]
    fn wiring_missing_publisher() {
        let mut cfg = test_cfg();
        cfg.components.insert(
            "ingest".into(),
            component_spec("mana-ingest", vec![], vec!["/Frame"]),
        );
        cfg.components.insert(
            "track".into(),
            component_spec("mana-track", vec!["/Entity"], vec!["/Scene"]),
        );
        // detect is missing — no one publishes /Entity

        let result = run_all_checks(&cfg);
        assert!(result.has_errors(), "missing /Entity publisher should fail");
        let msg = result
            .errors
            .iter()
            .find(|e| e.contains("/Entity"))
            .expect("error mentions /Entity");
        assert!(msg.contains("track"), "error mentions consuming component");
        assert!(
            msg.contains("no component in stream publishes"),
            "error explains gap"
        );
    }

    #[test]
    fn wiring_empty_consumes_silent_pass() {
        let mut cfg = test_cfg();
        cfg.components.insert(
            "ingest".into(),
            component_spec("mana-ingest", vec![], vec!["/Frame"]),
        );
        cfg.components.insert(
            "detect".into(),
            component_spec("mana-inference", vec![], vec!["/Entity"]),
        );

        let result = run_all_checks(&cfg);
        assert!(
            !result.has_errors(),
            "components without consumes pass silently: {:?}",
            result.errors
        );
    }

    #[test]
    fn wiring_typo_in_topic_fails_with_hint() {
        let mut cfg = test_cfg();
        cfg.components.insert(
            "ingest".into(),
            component_spec("mana-ingest", vec![], vec!["/Frame"]),
        );
        cfg.components.insert(
            "detect".into(),
            component_spec("mana-inference", vec!["/Farme"], vec!["/Entity"]),
        );

        let result = run_all_checks(&cfg);
        assert!(result.has_errors(), "typo /Farme should fail");
        let msg = result
            .errors
            .iter()
            .find(|e| e.contains("/Farme"))
            .expect("error mentions typo");
        assert!(msg.contains("typos"), "hint suggests typo check");
    }

    #[test]
    fn expects_external_satisfied_by_registry_subscribers() {
        // Shipped TOMLs do not duplicate `consumes` — the registry already
        // knows mana-inference subscribes Frame (ADR-007 D9). A declared
        // external channel must be accepted on registry knowledge alone.
        let mut cfg = test_cfg();
        cfg.stream.as_mut().unwrap().expects_external = vec!["Frame".into()];
        cfg.components.insert(
            "detect".into(),
            component_spec("mana-inference", vec![], vec!["/Detection"]),
        );
        let topics = vec![TopicEntry {
            name: "Frame".into(),
            publishers: vec!["mana-ingest".into()],
            subscribers: vec!["mana-inference".into()],
            subscribers_runtime: vec![],
            required: false,
        }];

        let streams = cfg.normalized_streams();
        let mut result = CheckResult::default();
        result.check_expects_external(&streams, &topics);
        assert!(
            !result.has_errors(),
            "registry subscriber satisfies expects_external: {:?}",
            result.errors
        );

        // A channel nobody consumes (neither TOML nor registry) stays fatal.
        cfg.stream.as_mut().unwrap().expects_external = vec!["Scene".into()];
        let streams = cfg.normalized_streams();
        let mut result = CheckResult::default();
        result.check_expects_external(&streams, &topics);
        assert!(
            result.has_errors(),
            "external channel with no consumer anywhere must fail"
        );
    }

    #[test]
    fn expects_external_satisfied_by_runtime_subscriber() {
        // ADR-016 D1: a perceptor that subscribes ClinicalState via
        // `subscribers_runtime` (context edge) is a valid consumer.
        // `expects_external = ["ClinicalState"]` must pass even when no
        // component declares a hard `subscribers` relationship.
        let mut cfg = test_cfg();
        cfg.stream.as_mut().unwrap().expects_external = vec!["ClinicalState".into()];
        cfg.components.insert(
            "perceptor-occ".into(),
            component_spec("mana-perceptor-occupancy", vec![], vec![]),
        );
        let topics = vec![TopicEntry {
            name: "ClinicalState".into(),
            publishers: vec!["mana-scene-clinical".into()],
            subscribers: vec![],
            subscribers_runtime: vec!["mana-perceptor-occupancy".into()],
            required: false,
        }];

        let streams = cfg.normalized_streams();
        let mut result = CheckResult::default();
        result.check_expects_external(&streams, &topics);
        assert!(
            !result.has_errors(),
            "runtime subscriber satisfies expects_external: {:?}",
            result.errors
        );

        // Negative: a channel that nobody consumes (neither hard nor
        // runtime) must still fail.
        cfg.stream.as_mut().unwrap().expects_external = vec!["NobodyChannel".into()];
        let streams = cfg.normalized_streams();
        let mut result = CheckResult::default();
        result.check_expects_external(&streams, &topics);
        assert!(
            result.has_errors(),
            "external channel with no hard nor runtime consumer must fail"
        );
    }

    #[test]
    fn expects_external_runtime_only_emits_diagnostic() {
        // ADR-016 D1: when an expects_external channel is consumed ONLY via
        // `subscribers_runtime`, --check emits a diagnostic note explaining
        // that this is a context edge, not a data dependency.
        let mut cfg = test_cfg();
        cfg.stream.as_mut().unwrap().expects_external = vec!["ClinicalState".into()];
        cfg.components.insert(
            "perceptor-occ".into(),
            component_spec("mana-perceptor-occupancy", vec![], vec![]),
        );
        let topics = vec![TopicEntry {
            name: "ClinicalState".into(),
            publishers: vec!["mana-scene-clinical".into()],
            subscribers: vec![],
            subscribers_runtime: vec!["mana-perceptor-occupancy".into()],
            required: false,
        }];

        let streams = cfg.normalized_streams();
        let mut result = CheckResult::default();
        result.check_expects_external(&streams, &topics);
        assert!(!result.has_errors());
        assert!(
            !result.diagnostics.is_empty(),
            "runtime-only external channel should emit a diagnostic note"
        );
        let diag = &result.diagnostics[0];
        assert!(
            diag.contains("subscribers_runtime"),
            "diagnostic should mention subscribers_runtime: {diag}"
        );
        assert!(
            diag.contains("ADR-016"),
            "diagnostic should cite ADR-016 D1: {diag}"
        );

        // When a channel has BOTH hard and runtime consumers, no diagnostic.
        cfg.components
            .insert("bag".into(), component_spec("mana-bag", vec![], vec![]));
        let topics = vec![TopicEntry {
            name: "ClinicalState".into(),
            publishers: vec!["mana-scene-clinical".into()],
            subscribers: vec!["mana-bag".into()],
            subscribers_runtime: vec!["mana-perceptor-occupancy".into()],
            required: false,
        }];
        let streams = cfg.normalized_streams();
        let mut result = CheckResult::default();
        result.check_expects_external(&streams, &topics);
        assert!(!result.has_errors());
        assert!(
            result.diagnostics.is_empty(),
            "mixed hard+runtime consumers should NOT emit diagnostic: {:?}",
            result.diagnostics
        );
    }

    #[test]
    fn expects_external_no_publishers_is_error() {
        // Channel declared in expects_external but with zero publishers in
        // the registry — this channel will never deliver data at runtime.
        let mut cfg = test_cfg();
        cfg.stream.as_mut().unwrap().expects_external = vec!["OrphanChannel".into()];
        let topics = vec![TopicEntry {
            name: "OrphanChannel".into(),
            publishers: vec![],
            subscribers: vec!["some-consumer".into()],
            subscribers_runtime: vec![],
            required: false,
        }];

        let streams = cfg.normalized_streams();
        let mut result = CheckResult::default();
        result.check_expects_external_topics(&streams, &topics);
        assert!(result.has_errors(), "channel with no publishers must fail");
        let msg = result
            .errors
            .iter()
            .find(|e| e.contains("no publishers"))
            .unwrap();
        assert!(
            msg.contains("OrphanChannel"),
            "error should name the channel: {msg}"
        );
    }

    #[test]
    fn expects_external_with_publishers_passes() {
        // Channel with at least one publisher in the registry should pass
        // the publisher existence check (the original check_expects_external_topics
        // already verifies the name exists; this test confirms publishers exist too).
        let mut cfg = test_cfg();
        cfg.stream.as_mut().unwrap().expects_external = vec!["Frame".into()];
        cfg.components.insert(
            "detect".into(),
            component_spec("mana-inference", vec![], vec!["/Detection"]),
        );
        let topics = vec![TopicEntry {
            name: "Frame".into(),
            publishers: vec!["mana-ingest".into()],
            subscribers: vec!["mana-inference".into()],
            subscribers_runtime: vec![],
            required: false,
        }];

        let streams = cfg.normalized_streams();
        let mut result = CheckResult::default();
        result.check_expects_external(&streams, &topics);
        result.check_expects_external_topics(&streams, &topics);
        assert!(
            !result.has_errors(),
            "channel with publisher should pass both checks: {:?}",
            result.errors
        );
    }

    #[test]
    fn wiring_no_components_no_errors() {
        let cfg = test_cfg();
        let result = run_all_checks(&cfg);
        assert!(!result.has_errors());
    }

    #[test]
    fn zones_ok_defined_and_referenced() {
        let mut cfg = test_cfg();
        cfg.components.insert(
            "scene-spatial".into(),
            component_spec_with_params(
                "mana-scene-spatial",
                zone_params(&["bed"], &[("poi_lock.zone", "bed")]),
            ),
        );
        let result = run_all_checks(&cfg);
        assert!(
            !result.has_errors(),
            "zone defined and referenced should pass: {:?}",
            result.errors
        );
    }

    #[test]
    fn zones_missing_definition() {
        let mut cfg = test_cfg();
        cfg.components.insert(
            "scene-spatial".into(),
            component_spec_with_params(
                "mana-scene-spatial",
                zone_params(&[], &[("poi_lock.zone", "bed")]),
            ),
        );
        let result = run_all_checks(&cfg);
        assert!(
            result.has_errors(),
            "zone referenced but not defined should fail"
        );
        let msg = result
            .errors
            .iter()
            .find(|e| e.contains("bed"))
            .expect("error mentions bed");
        assert!(msg.contains("zone 'bed'"), "error names the missing zone");
        assert!(msg.contains("rois.bed"), "hint mentions rois.bed");
    }

    #[test]
    fn zones_external_scene_downgrades_to_warning() {
        // ADR-012 / D-013: when Scene arrives from another launch
        // (expects_external), the ROIs are defined there — a missing local
        // zone definition is expected, not an error. The 05bedy composition
        // case: bed-monitor references zone "bed" defined by 04scene.
        let mut cfg = test_cfg();
        cfg.stream.as_mut().unwrap().expects_external = vec!["Scene".into()];
        cfg.components.insert(
            "bed-monitor".into(),
            component_spec_with_params(
                "mana-bed-monitor",
                zone_params(&[], &[("in_bed.bed_zone", "bed")]),
            ),
        );
        let streams = cfg.normalized_streams();
        let mut result = CheckResult::default();
        result.check_zones(&streams);
        assert!(
            !result.has_errors(),
            "zone provided by the Scene-producing launch must not be a local error: {:?}",
            result.errors
        );
    }

    #[test]
    fn zones_multiple_definitions_across_components() {
        let mut cfg = test_cfg();
        cfg.components.insert(
            "scene-spatial".into(),
            component_spec_with_params("mana-scene-spatial", zone_params(&["bed", "chair"], &[])),
        );
        cfg.components.insert(
            "bed-monitor".into(),
            component_spec_with_params(
                "mana-bed-monitor",
                zone_params(&[], &[("in_bed.bed_zone", "bed")]),
            ),
        );
        let result = run_all_checks(&cfg);
        assert!(
            !result.has_errors(),
            "bed_zone referencing defined ROI should pass: {:?}",
            result.errors
        );
    }

    #[test]
    fn zones_no_params_silent_pass() {
        let mut cfg = test_cfg();
        cfg.components.insert(
            "ingest".into(),
            component_spec("mana-ingest", vec![], vec!["/Frame"]),
        );
        let result = run_all_checks(&cfg);
        assert!(
            !result.has_errors(),
            "component without params passes silently: {:?}",
            result.errors
        );
    }

    #[test]
    fn env_hardcoded_ip_detected() {
        let mut cfg = test_cfg();
        cfg.components.insert(
            "ingest".into(),
            component_spec_with_params("mana-ingest", env_params(&[("host", "10.0.0.50")])),
        );
        let result = run_all_checks(&cfg);
        assert!(result.has_errors(), "hardcoded IP should fail");
        let msg = result
            .errors
            .iter()
            .find(|e| e.contains("10.0.0.50"))
            .expect("error mentions IP");
        assert!(msg.contains("hardcoded IP"), "error explains IP issue");
        assert!(
            msg.contains("environment variable"),
            "hint suggests env var"
        );
    }

    #[test]
    fn env_ip_with_port_detected() {
        let mut cfg = test_cfg();
        cfg.components.insert(
            "ingest".into(),
            component_spec_with_params("mana-ingest", env_params(&[("host", "10.0.0.50:8554")])),
        );
        let result = run_all_checks(&cfg);
        assert!(result.has_errors(), "IP with port should fail");
        let msg = result
            .errors
            .iter()
            .find(|e| e.contains("10.0.0.50"))
            .expect("error mentions IP");
        assert!(msg.contains("hardcoded IP"), "error explains IP issue");
    }

    #[test]
    fn env_localhost_benign() {
        let mut cfg = test_cfg();
        cfg.components.insert(
            "ingest".into(),
            component_spec_with_params("mana-ingest", env_params(&[("host", "127.0.0.1")])),
        );
        let result = run_all_checks(&cfg);
        assert!(
            !result.has_errors(),
            "127.0.0.1 should be benign: {:?}",
            result.errors
        );
    }

    #[test]
    fn env_localhost_url_benign() {
        let mut cfg = test_cfg();
        cfg.components.insert(
            "ingest".into(),
            component_spec_with_params(
                "mana-ingest",
                env_params(&[("uri", "rtsp://localhost:8554/stream")]),
            ),
        );
        let result = run_all_checks(&cfg);
        assert!(
            !result.has_errors(),
            "localhost in uri should be allowed: {:?}",
            result.errors
        );
    }

    #[test]
    fn env_tmp_path_detected() {
        let mut cfg = test_cfg();
        cfg.components.insert(
            "ingest".into(),
            component_spec_with_params(
                "mana-ingest",
                env_params(&[("cache_dir", "/tmp/mana-cache")]),
            ),
        );
        let result = run_all_checks(&cfg);
        assert!(result.has_errors(), "/tmp path should fail");
        let msg = result
            .errors
            .iter()
            .find(|e| e.contains("/tmp/"))
            .expect("error mentions /tmp");
        assert!(msg.contains("/var/lib/mana"), "hint suggests /var/lib/mana");
    }

    #[test]
    fn cadence_frames_without_hz_warns() {
        let mut cfg = test_cfg();
        let mut spec = component_spec_with_params(
            "mana-scene-spatial",
            frame_params(&[("poi_lock.lock_in_frames", 8)]),
        );
        spec.cadence_hz = None;
        cfg.components.insert("scene-spatial".into(), spec);
        let result = run_all_checks(&cfg);
        assert!(result.has_errors(), "frames without cadence should warn");
        let msg = result
            .errors
            .iter()
            .find(|e| e.contains("lock_in_frames"))
            .expect("error mentions frame param");
        assert!(msg.contains("cadence_hz"), "hint mentions cadence_hz");
    }

    #[test]
    fn cadence_frames_with_hz_validates_dwell() {
        let mut cfg = test_cfg();
        let mut spec = component_spec_with_params(
            "mana-scene-spatial",
            frame_params(&[("poi_lock.lock_in_frames", 1)]),
        );
        spec.cadence_hz = Some(1.0);
        cfg.components.insert("scene-spatial".into(), spec);
        let result = run_all_checks(&cfg);
        assert!(
            !result.has_errors(),
            "1 frame @ 1Hz = 1000ms, should be in range: {:?}",
            result.errors
        );
    }

    #[test]
    fn cadence_too_fast_dwell_rejected() {
        let mut cfg = test_cfg();
        let mut spec = component_spec_with_params(
            "mana-scene-spatial",
            frame_params(&[("poi_lock.lock_in_frames", 1)]),
        );
        spec.cadence_hz = Some(10.0);
        cfg.components.insert("scene-spatial".into(), spec);
        let result = run_all_checks(&cfg);
        assert!(
            result.has_errors(),
            "1 frame @ 10Hz = 100ms, below 500ms min"
        );
        let msg = result
            .errors
            .iter()
            .find(|e| e.contains("100 ms"))
            .expect("error mentions dwell");
        assert!(msg.contains("500 ms"), "hint mentions minimum");
    }

    #[test]
    fn cadence_too_slow_dwell_rejected() {
        let mut cfg = test_cfg();
        let mut spec = component_spec_with_params(
            "mana-scene-spatial",
            frame_params(&[("poi_lock.lock_in_frames", 100)]),
        );
        spec.cadence_hz = Some(1.0);
        cfg.components.insert("scene-spatial".into(), spec);
        let result = run_all_checks(&cfg);
        assert!(
            result.has_errors(),
            "100 frames @ 1Hz = 100s, above 30s max"
        );
        let msg = result
            .errors
            .iter()
            .find(|e| e.contains("100000 ms"))
            .expect("error mentions dwell");
        assert!(msg.contains("30 s"), "hint mentions maximum");
    }

    // ── E2 expects_external validation tests ──────────────────

    #[test]
    fn expects_external_channel_not_consumed_is_error() {
        let mut cfg = test_cfg();
        if let Some(ref mut s) = cfg.stream {
            s.expects_external = vec!["/Ghost".into()];
        }
        cfg.components.insert(
            "ingest".into(),
            component_spec("mana-ingest", vec!["/Frame"], vec!["/Frame"]),
        );
        // No component consumes /Ghost → error
        let result = run_all_checks(&cfg);
        assert!(
            result.has_errors(),
            "expects_external with no consumer should fail"
        );
        let msg = result
            .errors
            .iter()
            .find(|e| e.contains("/Ghost"))
            .expect("error mentions /Ghost");
        assert!(msg.contains("consume"), "error explains missing consume");
    }

    #[test]
    fn expects_external_consumed_by_component_passes() {
        let mut cfg = test_cfg();
        if let Some(ref mut s) = cfg.stream {
            s.expects_external = vec!["/Frame".into()];
        }
        cfg.components.insert(
            "ingest".into(),
            component_spec("mana-ingest", vec![], vec!["/Frame"]),
        );
        cfg.components.insert(
            "detect".into(),
            component_spec("mana-inference", vec!["/Frame"], vec!["/Detection"]),
        );
        // detect consumes /Frame, so expects_external is valid
        let result = run_all_checks(&cfg);
        assert!(
            !result.has_errors(),
            "expects_external consumed by component should pass: {:?}",
            result.errors
        );
    }

    // ── ADR12.2 external_timeout_secs range validation ──────

    fn make_external_stream(timeout_secs: u64) -> LaunchConfig {
        let mut cfg = test_cfg();
        if let Some(ref mut s) = cfg.stream {
            s.expects_external = vec!["/Frame".into()];
            s.external_timeout_secs = timeout_secs;
        }
        cfg.components.insert(
            "consumer".into(),
            component_spec("mana-consumer", vec!["/Frame"], vec![]),
        );
        cfg
    }

    #[test]
    fn external_timeout_secs_in_range_passes() {
        let cfg = make_external_stream(30);
        let result = run_all_checks(&cfg);
        assert!(!result.has_errors());
    }

    #[test]
    fn external_timeout_secs_below_minimum_fails() {
        let cfg = make_external_stream(2);
        let result = run_all_checks(&cfg);
        assert!(
            result.has_errors(),
            "external_timeout_secs=2 should fail (min=5)"
        );
    }

    #[test]
    fn external_timeout_secs_above_maximum_fails() {
        let cfg = make_external_stream(999);
        let result = run_all_checks(&cfg);
        assert!(
            result.has_errors(),
            "external_timeout_secs=999 should fail (max=300)"
        );
    }

    #[test]
    fn external_timeout_secs_no_externals_skips_check() {
        let mut cfg = test_cfg();
        if let Some(ref mut s) = cfg.stream {
            s.external_timeout_secs = 0;
        }
        let result = run_all_checks(&cfg);
        assert!(!result.has_errors());
    }

    /// D-017: an empty ecosystem vacuously satisfies `all_advanced` — the
    /// watchdog pings systemd while nothing is monitored. `--check` must
    /// reject this degenerate case.
    /// D-017: `check_streams_non_empty` rejects the degenerate case directly
    /// on an empty slice. The `normalized_streams()` path panics (expect) on
    /// empty configs today; the check documents the invariant for when that
    /// path softens (e.g., multi-tenant deploy without a default stream).
    #[test]
    fn empty_streams_slice_rejected() {
        let mut result = CheckResult::default();
        result.check_streams_non_empty(&[]);
        assert!(
            result.has_errors(),
            "empty stream slice must produce a check error (D-017)"
        );
    }

    #[test]
    fn non_empty_streams_slice_passes() {
        let mut result = CheckResult::default();
        let streams = test_cfg().normalized_streams();
        result.check_streams_non_empty(&streams);
        assert!(
            !result.has_errors(),
            "non-empty stream slice must pass the empty check"
        );
    }
}
