//! Config unit tests.

use super::*;

#[test]
fn defaults_when_no_dir() {
    let cfg = ServiceConfig::load(None).unwrap();
    assert_eq!(cfg.tick_idle_ms, 10);
    assert_eq!(cfg.fsm.person_detect_interval_ms, 2000);
    assert_eq!(cfg.fsm.models.person_detect, "yolo11n_detect_320_int8");
    assert!(cfg.rois.is_empty());
}

#[test]
fn default_fsm_has_sane_values() {
    let fsm = FsmConfig::default();
    assert_eq!(fsm.person_detect_interval_ms, 2000);
    assert_eq!(fsm.empty_timeout_ticks, 10);
    assert_eq!(fsm.fall_confirm_ticks, 3);
    assert_eq!(fsm.edge_alert_ticks, 3);
}

#[test]
fn partial_config_supports_all_fields() {
    let json = r#"{"tick_idle_ms": 20, "fsm": {"person_detect_interval_ms": 1000}}"#;
    let pc: PartialConfig = serde_json::from_str(json).unwrap();
    assert_eq!(pc.tick_idle_ms, Some(20));
    assert_eq!(pc.fsm.unwrap().person_detect_interval_ms, 1000);
}

#[test]
fn health_defaults_are_sane() {
    let h = BrainHealthConfig::default();
    assert_eq!(h.watchdog_timeout_secs, 60);
    assert_eq!(h.data_plane_degradation_threshold, 300);
    assert_eq!(h.spec_publish_degradation_threshold, 5);
}

#[test]
fn health_toml_parses_all_fields() {
    let toml = r#"
watchdog_timeout_secs = 120
data_plane_degradation_threshold = 100
spec_publish_degradation_threshold = 10
"#;
    let f: merger::BrainHealthFile = toml::from_str(toml).unwrap();
    assert_eq!(f.watchdog_timeout_secs, Some(120));
    assert_eq!(f.data_plane_degradation_threshold, Some(100));
    assert_eq!(f.spec_publish_degradation_threshold, Some(10));
}

#[test]
fn health_toml_omitted_fields_become_none() {
    let toml = "watchdog_timeout_secs = 30\n";
    let f: merger::BrainHealthFile = toml::from_str(toml).unwrap();
    assert_eq!(f.watchdog_timeout_secs, Some(30));
    assert!(f.data_plane_degradation_threshold.is_none());
    assert!(f.spec_publish_degradation_threshold.is_none());
}

#[test]
fn health_merge_preserves_base_until_overlay() {
    let mut cfg = ServiceConfig::default();
    // Simulate base/health.toml
    let base: merger::BrainHealthFile =
        toml::from_str("data_plane_degradation_threshold = 50\n").unwrap();
    base.merge_into(&mut cfg);
    assert_eq!(cfg.health.data_plane_degradation_threshold, 50);
    assert_eq!(cfg.health.spec_publish_degradation_threshold, 5); // default

    // Simulate overlay/health.toml overriding
    let overlay: merger::BrainHealthFile =
        toml::from_str("spec_publish_degradation_threshold = 3\n").unwrap();
    overlay.merge_into(&mut cfg);
    assert_eq!(cfg.health.data_plane_degradation_threshold, 50); // base survived
    assert_eq!(cfg.health.spec_publish_degradation_threshold, 3); // overlay took effect
}
