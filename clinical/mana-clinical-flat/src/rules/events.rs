//! Event construction by rule index
//!
//! ADR-006: Events fire ONCE per state transition, not continuously.
//! Builds a [`SceneEventV1`] from a bed posture transition with the
//! rule's configured label.

use crate::config::encode_label;
use crate::state::BedTransition;
use mana_types::event::*;

/// Build a [`SceneEventV1`] from a bed posture transition.
pub(crate) fn build_bed_event(
    transition: BedTransition,
    rule: &crate::config::ClinicalRule,
    fid: u64,
    ts: i64,
    conf: f32,
    source_id: u32,
) -> Option<SceneEventV1> {
    let label = match transition {
        BedTransition::LyingDown => encode_label(&rule.on_enter),
        BedTransition::ExitAttempt => encode_label(&rule.exit_attempt_label),
        BedTransition::LeftBed => encode_label(&rule.on_exit),
        BedTransition::Dwell => encode_label(&rule.dwell_event_label),
        BedTransition::EdgeRisk => encode_label(&rule.edge_risk_label),
    };
    Some(SceneEventV1::from_custom(&label, fid, ts, conf, source_id))
}
