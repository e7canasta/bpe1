//! AttentionPolicy — tabla TOML que mapea ClinicalState → set activo de perceptores.
//!
//! Diseño de ADR-016 D4 (política TOML con unidades físicas) y D3 (MRP degenerado v1).

#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};

/// Policy table mapping `ClinicalState` discriminant → set of perceptor names.
///
/// Deserialized from the standalone `attention.toml` the host loads
/// (root-level knobs FIRST — a `[policy]` header claims everything below it):
///
/// ```toml
/// grace_secs = 10
/// fail_mode = "all-on"
/// # optional D4 knobs (ms) — omitted = engine defaults:
/// # state_ttl_ms = 2000
/// # command_timeout_ms = 10000
/// # cadence_ms = 1000
/// # divergence_alarm_ms = 30000   # 0 disables the Alarm escalation
/// # force_active = ["pose"]       # SCADA forced points (maintenance)
///
/// [policy]
/// idle = ["occupancy", "pose", "edge", "exit", "head-edge"]
/// monitoring = ["occupancy", "pose", "edge", "exit", "head-edge"]
/// exit_attempt = ["occupancy", "pose", "edge", "exit", "head-edge"]
/// empty = ["occupancy"]
/// ```
///
/// The `[attention]` section of a launch TOML mirrors this shape
/// (`mana-registry::config::AttentionSection`) for the `--check` path.
#[derive(Debug, Clone)]
pub struct AttentionPolicy {
    state_map: HashMap<u8, HashSet<String>>,
    all_perceptores: HashSet<String>,
    pub grace_secs: u64,
    pub fail_mode: FailMode,
    /// D4 knobs (physical units, ms). `None` = engine default. The host
    /// applies them via the engine setters at startup.
    pub state_ttl_ms: Option<u64>,
    pub command_timeout_ms: Option<u64>,
    pub cadence_ms: Option<u64>,
    /// Persistent-divergence escalation threshold (ms). `None` = host
    /// default (30 000 ms). `Some(0)` disables the alarm.
    pub divergence_alarm_ms: Option<u64>,
    /// SCADA forced points: perceptores unioned into EVERY state's set at
    /// parse time (maintenance override — "keep pose on while I debug the
    /// camera"). Kept here for status/debug surfaces; the union is already
    /// baked into `state_map`/`all_perceptores`, so the hot path stays
    /// zero-clone.
    pub force_active: Vec<String>,
}

/// Failure strategy when ClinicalState is unavailable (D-024 / C2.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FailMode {
    #[default]
    AllOn,
}

impl AttentionPolicy {
    pub fn desired_for(&self, state_discriminant: u8) -> Option<&HashSet<String>> {
        self.state_map.get(&state_discriminant)
    }

    pub(crate) fn all_perceptores(&self) -> &HashSet<String> {
        &self.all_perceptores
    }

    #[cfg(test)]
    pub(crate) fn test_from_parts(
        state_map: HashMap<u8, HashSet<String>>,
        all: HashSet<String>,
        grace_secs: u64,
    ) -> Self {
        Self {
            state_map,
            all_perceptores: all,
            grace_secs,
            fail_mode: FailMode::AllOn,
            state_ttl_ms: None,
            command_timeout_ms: None,
            cadence_ms: None,
            divergence_alarm_ms: None,
            force_active: Vec::new(),
        }
    }
}

// ── TOML deserialization ─────────────────────────────────────────────

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PolicyToml {
    #[serde(default)]
    policy: std::collections::BTreeMap<String, Vec<String>>,
    #[serde(default = "default_grace_secs")]
    grace_secs: u64,
    #[serde(default)]
    fail_mode: FailMode,
    state_ttl_ms: Option<u64>,
    command_timeout_ms: Option<u64>,
    cadence_ms: Option<u64>,
    divergence_alarm_ms: Option<u64>,
    #[serde(default)]
    force_active: Vec<String>,
}

fn default_grace_secs() -> u64 {
    10
}

/// Parse `[attention]` TOML into an `AttentionPolicy`.
///
/// State names must match `ClinicalState::parse()`. Unknown names are
/// rejected. An empty policy table is rejected.
pub fn parse_policy_toml(raw: &str) -> anyhow::Result<AttentionPolicy> {
    let cfg: PolicyToml = toml::from_str(raw)?;

    if cfg.policy.is_empty() {
        return Err(anyhow::anyhow!(
            "attention.policy.policy is empty — at least one state→set entry is required"
        ));
    }

    let mut state_map = HashMap::new();
    let mut all_perceptores = HashSet::new();

    for (state_name, perceptor_names) in &cfg.policy {
        let state =
            mana_types::clinical_state::ClinicalState::parse(state_name).ok_or_else(|| {
                anyhow::anyhow!(
                    "unknown ClinicalState '{state_name}' in attention.policy \
                     — valid values: idle, monitoring, exit_attempt, empty"
                )
            })?;
        if perceptor_names.is_empty() {
            return Err(anyhow::anyhow!(
                "attention.policy: state '{state_name}' maps to an empty set — \
                 deaf state rejected (D6 invariant: never turn off the sense \
                 that wakes you; a state with no active perceptores can never \
                 observe its own exit transition)"
            ));
        }
        let mut set: HashSet<String> = perceptor_names.iter().cloned().collect();
        // SCADA forced points: baked into every state at parse time so
        // compute_desired stays a zero-clone table lookup.
        set.extend(cfg.force_active.iter().cloned());
        all_perceptores.extend(perceptor_names.iter().cloned());
        state_map.insert(state as u8, set);
    }
    all_perceptores.extend(cfg.force_active.iter().cloned());

    Ok(AttentionPolicy {
        state_map,
        all_perceptores,
        grace_secs: cfg.grace_secs,
        fail_mode: cfg.fail_mode,
        state_ttl_ms: cfg.state_ttl_ms,
        command_timeout_ms: cfg.command_timeout_ms,
        cadence_ms: cfg.cadence_ms,
        divergence_alarm_ms: cfg.divergence_alarm_ms,
        force_active: cfg.force_active,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_valid() {
        let toml = r#"
[policy]
monitoring = ["occupancy", "pose"]
empty = ["occupancy"]
"#;
        let policy = parse_policy_toml(toml).unwrap();
        let desired = policy
            .desired_for(mana_types::clinical_state::ClinicalState::Monitoring as u8)
            .unwrap();
        assert!(desired.contains("occupancy"));
        assert!(desired.contains("pose"));
    }

    #[test]
    fn parse_empty_rejected() {
        assert!(parse_policy_toml("[policy]\n").is_err());
    }

    #[test]
    fn parse_unknown_state_rejected() {
        let err = parse_policy_toml("[policy]\nwalking = [\"occupancy\"]\n")
            .unwrap_err()
            .to_string();
        assert!(err.contains("walking"));
        assert!(err.contains("valid values"));
    }

    #[test]
    fn parse_bad_fail_mode_rejected() {
        let toml = "[policy]\nmonitoring = [\"occupancy\"]\nfail_mode = \"partial\"\n";
        assert!(parse_policy_toml(toml).is_err());
    }

    #[test]
    fn parse_defaults() {
        let policy = parse_policy_toml("[policy]\nmonitoring = [\"occupancy\"]\n").unwrap();
        assert_eq!(policy.grace_secs, 10);
        assert_eq!(policy.fail_mode, FailMode::AllOn);
        assert_eq!(policy.state_ttl_ms, None);
        assert_eq!(policy.command_timeout_ms, None);
        assert_eq!(policy.cadence_ms, None);
    }

    #[test]
    fn parse_deaf_state_rejected() {
        // D6 invariant at the host boundary: the registry check protects the
        // --check path, but a hand-launched binary must refuse too.
        let err = parse_policy_toml("[policy]\nempty = []\nmonitoring = [\"occupancy\"]\n")
            .unwrap_err()
            .to_string();
        assert!(err.contains("empty"), "error names the deaf state: {err}");
        assert!(
            err.contains("deaf state"),
            "error cites the invariant: {err}"
        );
    }

    #[test]
    fn force_active_unioned_into_every_state() {
        // SCADA forced point: pose stays on even in empty (maintenance
        // override), without touching the per-state tables.
        let toml = "force_active = [\"pose\"]\n\n[policy]\nmonitoring = [\"occupancy\", \"pose\"]\nempty = [\"occupancy\"]\n";
        let policy = parse_policy_toml(toml).unwrap();
        let empty = policy
            .desired_for(mana_types::clinical_state::ClinicalState::Empty as u8)
            .unwrap();
        assert!(empty.contains("pose"), "forced point present in empty");
        assert!(empty.contains("occupancy"));
        assert!(policy.all_perceptores().contains("pose"));
        assert_eq!(policy.force_active, vec!["pose"]);
    }

    #[test]
    fn parse_physical_knobs() {
        // Root-level keys must come BEFORE the [policy] table header.
        let toml = "state_ttl_ms = 3000\ncommand_timeout_ms = 5000\ncadence_ms = 500\n\
                    \n[policy]\nmonitoring = [\"occupancy\"]\n";
        let policy = parse_policy_toml(toml).unwrap();
        assert_eq!(policy.state_ttl_ms, Some(3000));
        assert_eq!(policy.command_timeout_ms, Some(5000));
        assert_eq!(policy.cadence_ms, Some(500));
    }
}
