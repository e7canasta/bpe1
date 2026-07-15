//! FsmId — opaque node identifier and StateMachine trait.
use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

use crate::context::{FsmContext, FsmContextMut};
use crate::events::SceneEvent;
use crate::guard::{Guard, GuardId};
use crate::perception::PerceptionResult;
use core::any::Any;
use core::fmt::Debug;

/// Opaque node identifier — a compact `u32` index.
///
/// Every [`StateMachine`] has a unique [`FsmId`] assigned during tree
/// construction. The superloop uses this for O(1) FSM routing via
/// integer comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize)]
pub struct FsmId(pub u32);

impl core::fmt::Display for FsmId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Finite State Machine — the kernel composability contract.
///
/// Generic over a domain context `Ctx: FsmContextMut`. The domain crate
/// supplies its concrete context type (e.g. `SceneContext`). The kernel
/// scheduler (`FsmTree<Ctx>`) calls `guards()` with only the read-only
/// [`FsmContext`] subset, so FSMs cannot mutate state during scheduling.
///
/// # Vtable profile
///
/// `guards()` and `feed()` dispatch through a single vtable per FSM in the
/// DFS traversal (1 static call per node, ~2 cycles on modern predictors).
/// `guard_is_eligible` is monomorphised per call site — the true hot path
/// (called per guard, not per FSM) has zero dynamic dispatch.
///
/// # Anti-pattern
///
/// Do NOT implement this trait for `dyn StateMachine`. The trait is
/// designed for concrete FSM types with a known `Ctx`.
pub trait StateMachine<Ctx: FsmContextMut>: Debug {
    fn id(&self) -> FsmId;

    /// Human-readable name for status display and logging.
    fn name(&self) -> &'static str {
        ""
    }

    fn active(&self) -> bool;
    fn set_active(&mut self, active: bool);

    /// Display name of the current state (e.g. "Occupied").
    fn state_display(&self) -> &'static str;

    /// Produce perception guards for this tick.
    ///
    /// Returns a borrowed slice of precomputed guards — zero allocation
    /// on the hot path. Implementors should compute guards once in
    /// [`StateMachine::new`] and return references here.
    ///
    /// Receives only the read-only kernel context — no mutation, no
    /// domain types. Monomorphised at call site.
    #[must_use = "guards must be collected into the perception DAG"]
    fn guards(&self, ctx: &dyn FsmContext) -> &[Guard] {
        let _ = ctx;
        &[]
    }

    /// Incorporate perception output into the FSM's internal state.
    ///
    /// `Some(result)` — fresh perception data. The FSM reads
    /// bounding-boxes, keypoints, and classifications directly.
    ///
    /// `None` — cascaded child feed. The parent FSM has already written
    /// shared context. The child reads from `ctx`.
    fn feed(
        &mut self,
        guard_id: &GuardId,
        result: Option<&PerceptionResult>,
        ctx: &mut Ctx,
    ) -> Vec<SceneEvent> {
        let _ = (guard_id, result, ctx);
        vec![]
    }

    fn children(&self) -> &[Box<dyn StateMachine<Ctx>>] {
        &[]
    }

    fn children_mut(&mut self) -> &mut [Box<dyn StateMachine<Ctx>>] {
        &mut []
    }

    /// Patch timing thresholds in-place without losing clinical state.
    ///
    /// Domain crates downcast `config` to their concrete config type.
    /// Default no-op — derived/timer-only FSMs may not need this.
    fn reconfigure(&mut self, _config: &dyn Any) -> bool {
        false
    }
}

/// Sentinel context for domain-agnostic FSMs that don't need a domain
/// blackboard (e.g. unit tests, replay stubs).
///
/// Implements both [`FsmContext`] and [`FsmContextMut`] with
/// always-false / no-op defaults. Used as the default `Ctx` parameter
/// when the domain context is not specified.
#[derive(Debug, Default)]
pub struct NoContext;

impl FsmContext for NoContext {
    fn mode(&self) -> crate::system::SystemMode {
        crate::system::SystemMode::Standby
    }
    fn guard_disabled(&self, _id: &GuardId) -> bool {
        false
    }
    fn is_result_fresh(&self, _stream_id: &str) -> bool {
        true
    }
    fn has_stream(&self, _stream_id: &str) -> bool {
        true
    }
    fn cooldown_elapsed(&self, _key: &crate::guard::PerceptionKey) -> Option<core::time::Duration> {
        None
    }
}

impl FsmContextMut for NoContext {
    fn set_mode(&mut self, _mode: crate::system::SystemMode) {}
    fn record_execution(&mut self, _key: &crate::guard::PerceptionKey) {}
    fn disable_guard(&mut self, _id: &GuardId) {}
    fn enable_guard(&mut self, _id: &GuardId) {}
    fn clear_disabled_guards(&mut self) {}
}
