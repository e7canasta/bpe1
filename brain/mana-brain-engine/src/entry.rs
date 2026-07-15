use mana_fsm::fsm::FsmId;
use mana_fsm::guard::{GuardId, PerceptionRequest};

/// A single row in the DAG — one eligible perception to execute.
///
/// Produced by the hot path ([`super::FsmTree::next_eligible_node`],
/// zero-allocation scan) and the status path
/// ([`super::FsmTree::build_perception_spec`], full sorted deque).
///
/// # Field contract
///
/// | Field | Writer | Reader | Semantics |
/// |-------|--------|--------|-----------|
/// | `fsm_id` | `FsmTree` traversal | `FsmTree::feed` routing | Which FSM owns the guard |
/// | `guard_id` | `FsmTree` traversal | `FsmTree::feed` routing, failure tracking | Which guard of the FSM |
/// | `request` | `Guard` definition (config) | `BrainService` superloop | What to observe (model, stream, ROI, priority) |
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct DagEntry {
    pub fsm_id: FsmId,
    pub guard_id: GuardId,
    pub request: PerceptionRequest,
}
