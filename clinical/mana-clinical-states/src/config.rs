//! Minimal FSM config types — extracted from mana-brain-core config for
//! the pure state machines. No zenoh/ureq deps.

/// Per-FSM configuration passed to `reconfigure()`.
///
/// In mana-412 the clinical engine populates this from its own TOML rules.
/// The struct mirrors the brain-core `FsmConfig` shape for code compat.
#[derive(Debug, Clone)]
pub struct FsmConfig {
    pub person_detect_interval_ms: u64,
    pub empty_timeout_ticks: u32,
    pub fall_confirm_ticks: u32,
    pub edge_alert_ticks: u32,
}

impl Default for FsmConfig {
    fn default() -> Self {
        Self {
            person_detect_interval_ms: 2000,
            empty_timeout_ticks: 10,
            fall_confirm_ticks: 3,
            edge_alert_ticks: 3,
        }
    }
}
