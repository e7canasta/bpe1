//! Clinical rule types
//! ===========================================================
//! Rule types used by the flat clinical engine (FlatEngine).
//! Node-level config (ClinicalConfig, stream, bus, qos) lives
//! in the boundary node (mana-scene-clinical).

use serde::{Deserialize, Serialize};

/// Clinical monitoring rules — ordered, one tracker per rule.
///
/// NOT `deny_unknown_fields`: the `[rules]` section is shared with the engine —
/// it also carries engine-specific keys (e.g. the HSM's `stream_id`,
/// `monitoring.*`) that the node ignores here and passes verbatim to the engine
/// (via the raw `[rules]` value). The nested `HeadGroup`/`ClinicalRule` stay
/// strict, so typos in the flat rule fields are still caught.
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct RulesSection {
    /// Data source for clinical evaluation.
    #[serde(default)]
    pub source: RulesSource,

    /// When source="world", the zone ordering must match the world model's zones.
    #[serde(default)]
    pub world_zones: Vec<String>,

    /// Each clinical rule watches a named zone with hysteresis thresholds.
    /// Used when `heads` is empty (single-head mode).
    #[serde(default = "default_clinical_rules")]
    pub clinical: Vec<ClinicalRule>,

    /// Multi-head mode: independent policy groups sharing the same backbone.
    #[serde(default)]
    pub heads: Vec<HeadGroup>,
}

/// Data source for clinical rule evaluation.
#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Default)]
#[serde(rename_all = "snake_case")]
pub enum RulesSource {
    #[default]
    Scene,
    World,
    /// R2 signal-mode: consume `/ClinicalSignal` (semantic signals from
    /// perceptor daemons) and drive the engine via `tick_signals()`. The
    /// canonical mode for the HSM engine — the workflow is a scan-cycle PLC
    /// over latched carriers + drained stimuli, blind to perception origin.
    Signals,
}

/// One independent head (policy group) in multi-head mode.
///
/// ADR-005: heads are never degraded/stale. Every head is evaluated every tick
/// (scan-cycle PLC). Observability counters go to `/Pulse` but never affect
/// evaluation cadence.
#[derive(Debug, Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct HeadGroup {
    pub name: String,
    #[serde(default)]
    pub clinical: Vec<ClinicalRule>,
}

/// One clinical monitoring rule.
#[derive(Debug, Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct ClinicalRule {
    pub zone: String,
    pub on_enter: String,
    pub on_exit: String,
    #[serde(default = "default_entry_confirm")]
    pub entry_confirm_secs: f32,
    #[serde(default = "default_exit_confirm")]
    pub exit_confirm_secs: f32,

    // ── Posture-aware bed monitoring ──────────────
    #[serde(default)]
    pub require_poi: bool,
    #[serde(default)]
    pub exit_attempt_label: String,
    #[serde(default = "default_exit_attempt_confirm")]
    pub exit_attempt_confirm_secs: f32,

    // ── Intra-zone dwell events ───────────────────────
    #[serde(default)]
    pub dwell_event_label: String,
    #[serde(default)]
    pub dwell_event_secs: f32,

    // ── Edge proximity risk ───────────────────────────
    #[serde(default)]
    pub edge_risk_label: String,
    #[serde(default = "default_edge_risk_threshold")]
    pub edge_risk_threshold: f32,
    #[serde(default = "default_edge_risk_secs")]
    pub edge_risk_secs: f32,

    // ── Head-in-bed posture gate ──────────────────────
    #[serde(default)]
    pub require_head_in_bed: bool,

    // ── Visitor detection ────────────────────────────
    #[serde(default)]
    pub visitor_enter_label: String,
    #[serde(default)]
    pub visitor_leave_label: String,
    #[serde(default = "default_visitor_confirm_frames")]
    pub visitor_confirm_frames: u32,
}

fn default_entry_confirm() -> f32 {
    1.0
}
fn default_exit_confirm() -> f32 {
    1.0
}
fn default_exit_attempt_confirm() -> f32 {
    1.0
}
fn default_visitor_confirm_frames() -> u32 {
    10
}
fn default_edge_risk_threshold() -> f32 {
    0.15
}
fn default_edge_risk_secs() -> f32 {
    5.0
}

fn default_clinical_rules() -> Vec<ClinicalRule> {
    vec![
        ClinicalRule {
            zone: "bed".into(),
            on_enter: "PatientInBed".into(),
            on_exit: "PatientLeftBed".into(),
            entry_confirm_secs: 2.0,
            exit_confirm_secs: 2.0,
            require_poi: false,
            exit_attempt_label: String::new(),
            exit_attempt_confirm_secs: 1.0,
            dwell_event_label: String::new(),
            dwell_event_secs: 0.0,
            edge_risk_label: String::new(),
            edge_risk_threshold: 0.15,
            edge_risk_secs: 5.0,
            require_head_in_bed: false,
            visitor_enter_label: String::new(),
            visitor_leave_label: String::new(),
            visitor_confirm_frames: 10,
        },
        ClinicalRule {
            zone: "door_bathroom".into(),
            on_enter: "BathroomEntered".into(),
            on_exit: "BathroomLeft".into(),
            entry_confirm_secs: 1.0,
            exit_confirm_secs: 1.0,
            require_poi: false,
            exit_attempt_label: String::new(),
            exit_attempt_confirm_secs: 1.0,
            dwell_event_label: String::new(),
            dwell_event_secs: 0.0,
            edge_risk_label: String::new(),
            edge_risk_threshold: 0.15,
            edge_risk_secs: 5.0,
            require_head_in_bed: false,
            visitor_enter_label: String::new(),
            visitor_leave_label: String::new(),
            visitor_confirm_frames: 10,
        },
        ClinicalRule {
            zone: "door_room".into(),
            on_enter: "RoomEntered".into(),
            on_exit: "RoomLeft".into(),
            entry_confirm_secs: 1.0,
            exit_confirm_secs: 1.0,
            require_poi: false,
            exit_attempt_label: String::new(),
            exit_attempt_confirm_secs: 1.0,
            dwell_event_label: String::new(),
            dwell_event_secs: 0.0,
            edge_risk_label: String::new(),
            edge_risk_threshold: 0.15,
            edge_risk_secs: 5.0,
            require_head_in_bed: false,
            visitor_enter_label: String::new(),
            visitor_leave_label: String::new(),
            visitor_confirm_frames: 10,
        },
    ]
}

impl Default for RulesSection {
    fn default() -> Self {
        Self {
            source: RulesSource::default(),
            world_zones: Vec::new(),
            clinical: default_clinical_rules(),
            heads: Vec::new(),
        }
    }
}

impl RulesSection {
    /// Reject configurations the engine can't reason about. Restores the
    /// duplicate-head guard lost in the EPIC-0 split from the flat `BedMonitor`
    /// (donatello EPIC-G/G-5): two heads sharing a name make per-head state
    /// (visitor counters, timers) ambiguous.
    pub fn validate(&self) -> anyhow::Result<()> {
        for (i, h) in self.heads.iter().enumerate() {
            if self.heads[..i].iter().any(|prev| prev.name == h.name) {
                anyhow::bail!(
                    "duplicate head name '{}' — head names must be unique",
                    h.name
                );
            }
        }
        Ok(())
    }
}

/// Encode a string label into a fixed-size 16-byte wire field.
pub fn encode_label(label: &str) -> [u8; 16] {
    let mut buf = [0u8; 16];
    let bytes = label.as_bytes();
    let len = bytes.len().min(16);
    buf[..len].copy_from_slice(&bytes[..len]);
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_rules_have_labels() {
        let rules = RulesSection::default();
        assert_eq!(rules.clinical.len(), 3);
        assert_eq!(rules.clinical[0].zone, "bed");
        assert_eq!(rules.clinical[0].on_enter, "PatientInBed");
        assert_eq!(rules.clinical[0].on_exit, "PatientLeftBed");
    }

    #[test]
    fn validate_rejects_duplicate_head_names() {
        // G-5 regression: the duplicate-head guard lost in the EPIC-0 split.
        let mut rules = RulesSection::default();
        rules.heads = vec![
            HeadGroup {
                name: "bed".into(),
                clinical: vec![],
            },
            HeadGroup {
                name: "bed".into(),
                clinical: vec![],
            },
        ];
        assert!(
            rules.validate().is_err(),
            "duplicate head names must be rejected"
        );
    }

    #[test]
    fn validate_accepts_unique_head_names() {
        let mut rules = RulesSection::default();
        rules.heads = vec![
            HeadGroup {
                name: "bed".into(),
                clinical: vec![],
            },
            HeadGroup {
                name: "fall".into(),
                clinical: vec![],
            },
        ];
        assert!(rules.validate().is_ok());
    }

    #[test]
    fn encode_label_exact_16_bytes_fits() {
        let buf = encode_label("1234567890123456");
        assert_eq!(&buf[..], b"1234567890123456");
    }

    #[test]
    fn encode_label_truncates() {
        let buf = encode_label("VeryLongLabelNameExceeds16");
        assert_eq!(&buf[..16], b"VeryLongLabelNam");
    }

    #[test]
    fn encode_label_pads_zeros() {
        let buf = encode_label("Hi");
        assert_eq!(&buf[..2], b"Hi");
        assert!(buf[2..].iter().all(|&b| b == 0));
    }
}
