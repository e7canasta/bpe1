//! Attention invariant check (C2.5 — D6)
//!
//! ADR-016 D6: "The active set of each state must cover the signals
//! consumed by the outgoing transitions of that state."
//!
//! For v1 (degenerate MRP), this reduces to: no ClinicalState may have
//! an empty active set — a "deaf" state that would never detect a
//! transition because no perceptor produces any signal.

use crate::config::AttentionSection;

use super::CheckResult;

impl CheckResult {
    /// C2.5: validate that every ClinicalState in the attention.policy
    /// has at least one active perceptor. Empty [] creates a deaf state
    /// that can never transition — forbidden by D6.
    pub(super) fn check_attention_policy_no_deaf_states(
        &mut self,
        attention: Option<&AttentionSection>,
    ) {
        let Some(section) = attention else {
            // No [attention] section — not an error. The policy is optional
            // and the system falls back to local gating (D-024 fail-open).
            return;
        };

        if section.policy.is_empty() {
            self.diagnostics.push(
                "[attention.policy] is empty — all perceptores will run \
                 with local gating only (D-024). No deaf-state invariant \
                 can be validated. If attention-based activation is \
                 intended, add at least one state→set entry."
                    .into(),
            );
            return;
        }

        for (state_name, perceptor_names) in &section.policy {
            if perceptor_names.is_empty() {
                self.errors.push(format!(
                    "attention.policy state '{}' has an empty active set — \
                     this creates a DEAF STATE (invariant D6). The system \
                     would never detect transitions from this state because \
                     no perceptor is active. Add at least one perceptor name \
                     to the active set.\n\
                     \n  Example: {} = [\"occupancy\"]\n\
                     \n  Full invariant (ADR-016 D6): \"The active set of \
                     each state must cover the signals consumed by the \
                     outgoing transitions of that state.\"",
                    state_name, state_name
                ));
            } else {
                // Validate each state name is a known ClinicalState discriminant.
                let known = mana_types::clinical_state::ClinicalState::parse(state_name);
                if known.is_none() {
                    self.errors.push(format!(
                        "attention.policy: unknown ClinicalState '{}' — \
                         valid values are: idle, monitoring, exit_attempt, empty",
                        state_name
                    ));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AttentionSection;
    use crate::config::FailMode;
    use std::collections::HashMap;

    fn section_with(policy: HashMap<String, Vec<String>>) -> AttentionSection {
        AttentionSection {
            policy,
            grace_secs: 10,
            fail_mode: FailMode::AllOn,
            state_ttl_ms: None,
            command_timeout_ms: None,
            cadence_ms: None,
            divergence_alarm_ms: None,
            force_active: Vec::new(),
        }
    }

    #[test]
    fn valid_policy_passes() {
        let mut policy = HashMap::new();
        policy.insert("monitoring".into(), vec!["occupancy".into(), "pose".into()]);
        policy.insert("empty".into(), vec!["occupancy".into()]);
        let section = section_with(policy);

        let mut result = CheckResult::default();
        result.check_attention_policy_no_deaf_states(Some(&section));
        assert!(result.errors.is_empty());
    }

    #[test]
    fn room_empty_with_empty_array_is_deaf_state_error() {
        let mut policy = HashMap::new();
        policy.insert("empty".into(), vec![]);
        let section = section_with(policy);

        let mut result = CheckResult::default();
        result.check_attention_policy_no_deaf_states(Some(&section));
        assert!(!result.errors.is_empty());
        let err = result.errors[0].to_lowercase();
        assert!(
            err.contains("deaf state"),
            "error must cite 'deaf state' (invariant D6)"
        );
        assert!(
            err.contains("empty"),
            "error must mention the offending state name 'empty'"
        );
        assert!(err.contains("invariant"), "error must cite the invariant");
    }

    #[test]
    fn unknown_state_name_is_error() {
        let mut policy = HashMap::new();
        policy.insert("walking".into(), vec!["occupancy".into()]);
        let section = section_with(policy);

        let mut result = CheckResult::default();
        result.check_attention_policy_no_deaf_states(Some(&section));
        assert!(!result.errors.is_empty());
        assert!(
            result.errors[0].contains("walking"),
            "error must cite the offending state name"
        );
    }

    #[test]
    fn missing_attention_section_is_not_an_error() {
        let mut result = CheckResult::default();
        result.check_attention_policy_no_deaf_states(None);
        assert!(result.errors.is_empty());
        assert!(result.diagnostics.is_empty());
    }

    #[test]
    fn empty_policy_map_gives_diagnostic_not_error() {
        let section = section_with(HashMap::new());
        let mut result = CheckResult::default();
        result.check_attention_policy_no_deaf_states(Some(&section));
        assert!(result.errors.is_empty());
        assert!(!result.diagnostics.is_empty());
    }

    #[test]
    fn all_states_have_non_empty_set_passes() {
        let mut policy = HashMap::new();
        policy.insert("idle".into(), vec!["occupancy".into()]);
        policy.insert("monitoring".into(), vec!["occupancy".into(), "pose".into()]);
        policy.insert("exit_attempt".into(), vec!["occupancy".into()]);
        policy.insert("empty".into(), vec!["occupancy".into()]);
        let section = section_with(policy);

        let mut result = CheckResult::default();
        result.check_attention_policy_no_deaf_states(Some(&section));
        assert!(result.errors.is_empty());
    }
}
