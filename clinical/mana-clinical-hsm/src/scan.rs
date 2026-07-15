//! Unified FSM scan cycle — shared by scene and signal input paths.

use mana_clinical_states::{tree::FsmTree, FsmId, SceneContext, SceneEvent};
use mana_types::event::SceneEventV1;

use crate::config::{EventMappingConfig, GuardPolicyType};
use crate::event_map::{self, FrameMeta};

/// Run one FSM scan cycle after context has been populated by the adapter.
///
/// Both input paths (scene / signal) build a `FrameMeta` — no fabricated
/// `SceneFrame` needed for signal-mode.
pub(crate) fn run_scan_cycle(
    tree: &mut FsmTree,
    ctx: &mut SceneContext,
    guard_policy: GuardPolicyType,
    stream_id: &str,
    meta: FrameMeta,
    source_id: u32,
    event_mapping: &EventMappingConfig,
) -> Vec<SceneEventV1> {
    ctx.mark_result_fresh(stream_id);

    let eligible = tree.next_eligible_node(ctx);

    let mut fsm_events: Vec<SceneEvent> = Vec::new();
    if let Some(ref entry) = eligible {
        if entry.fsm_id != FsmId(0) {
            tracing::debug!(
                fsm_id = ?entry.fsm_id,
                "non-RoomOccupancy FSM won priority race — passing None for PerceptionResult"
            );
        }
        fsm_events = tree.feed(entry.fsm_id, &entry.guard_id, None, ctx);
        if guard_policy == GuardPolicyType::Periodic {
            ctx.record_execution(&entry.request.key);
        }
    } else {
        tracing::warn!(
            "no eligible guard in FSM tree — engine tick produced no FSM events. \
             Tree may be empty or root FSM is inactive."
        );
    }

    fsm_events.extend(ctx.drain_events());

    event_map::convert(&fsm_events, meta, source_id, event_mapping)
}
