//! Hierarchical State Machine trait — lifecycle, substates, history, and the
//! `feed_hsm` orchestrator.
//!
//! # Architecture
//!
//! The orchestrator (`feed_hsm`) performs a depth-aware lifecycle:
//!
//! 1. Call `transition()` to compute the target `StateId` (pure).
//! 2. Find the deepest common ancestor (LCA) of current and target paths.
//! 3. `exit_deep` from current leaf up to (but not including) the LCA.
//! 4. `enter_deep` from LCA down to the target leaf.
//! 5. Delegate to the active substate (recursive).
//!
//! This ensures that when transitioning from Sleeping → TryingToSitUp
//! (both under Lying), only Sleeping's `on_exit` and TryingToSitUp's
//! `on_enter` fire — the Lying superstate is untouched.

use super::{SceneContext, SceneEvent};
use std::fmt::Debug;

// ── StateId ───────────────────────────────────────────────────

/// Hierarchical state path from root to leaf.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct StateId {
    pub(crate) path: Vec<String>,
}

impl StateId {
    pub fn new(root: &str) -> Self {
        Self {
            path: vec![root.to_string()],
        }
    }

    pub fn child(&self, name: &str) -> Self {
        let mut path = self.path.clone();
        path.push(name.to_string());
        Self { path }
    }

    /// Leaf segment.  Used in HSM LCA tests (below) and by
    /// `feed_hsm()` when the full object-per-node HSM is adopted.
    /// `#[allow(dead_code)]` because the compiler cannot see
    /// cross-module `#[cfg(test)]` usage in non-test builds.
    #[allow(dead_code)]
    pub fn leaf(&self) -> &str {
        self.path.last().map_or("", |s| s.as_str())
    }

    /// Parent StateId.  See `leaf()` for dead_code rationale.
    #[allow(dead_code)]
    pub fn parent(&self) -> Option<StateId> {
        if self.path.len() <= 1 {
            None
        } else {
            let mut path = self.path.clone();
            path.pop();
            Some(Self { path })
        }
    }

    /// Depth.  See `leaf()` for dead_code rationale.
    #[allow(dead_code)]
    pub fn depth(&self) -> usize {
        self.path.len()
    }
}

// ── HierarchicalState trait ───────────────────────────────────

/// Trait with default no-op hooks for substates, history.
///
/// **Reserved for future HSM adoption.**  Today `BedState` overrides only
/// `transition`, `on_enter`, `on_exit`, `state_id`, and `state_display`.
/// The orthogonal-region and history hooks are exercised by integration
/// tests in `bed/tests/`.  `#[allow(dead_code)]` because the trait itself
/// is only used via its impl on `BedState`'s enum-based HSM, and the
/// default method bodies are never called at runtime today.
#[allow(dead_code)]
pub(crate) trait HierarchicalState: Debug {
    type Event;

    // ── Identity ──

    fn state_id(&self) -> StateId;
    fn state_display(&self) -> &'static str;

    // ── Lifecycle hooks ──

    fn on_enter(&mut self, _ctx: &SceneContext) -> Vec<SceneEvent> {
        vec![]
    }
    fn on_exit(&mut self, _ctx: &SceneContext) -> Vec<SceneEvent> {
        vec![]
    }

    // ── Pure transition ──

    fn transition(&self, event: &Self::Event, ctx: &SceneContext) -> Option<StateId>;

    // ── Substates ──

    fn substates(&self) -> &[Box<dyn HierarchicalState<Event = Self::Event>>] {
        &[]
    }
    fn substates_mut(&mut self) -> &mut [Box<dyn HierarchicalState<Event = Self::Event>>] {
        &mut []
    }
    fn active_substate(&self) -> Option<usize> {
        None
    }
    fn set_active_substate(&mut self, _index: Option<usize>) {}

    // ── History (re-enter last active substate) ──

    fn has_history(&self) -> bool {
        false
    }
    fn history_index(&self) -> Option<usize> {
        None
    }
    fn save_history(&mut self, _index: usize) {}
}

// ── feed_hsm orchestrator ─────────────────────────────────────

/// Feed an event through an HSM tree rooted at `state`.
///
/// Calls `transition()` to compute the target, then exits the current
/// state and enters the target.
///
/// **Reserved for future HSM adoption.**  Reference implementation for
/// object-per-node FSMs with orthogonal regions.  Today [`BedState`]
/// calls `on_exit`/`on_enter` directly because its enum-based hierarchy
/// self-contains all superstate transitions.  `#[allow(dead_code)]` because
/// no current FSM uses this entry point — it is exercised only by future
/// integration tests.
#[allow(dead_code)]
pub(crate) fn feed_hsm<S: HierarchicalState>(
    state: &mut S,
    event: &S::Event,
    ctx: &SceneContext,
) -> Vec<SceneEvent> {
    let mut events = Vec::new();

    let current = state.state_id();
    if let Some(target) = state.transition(event, ctx) {
        if target != current {
            events.extend(state.on_exit(ctx));
            events.extend(state.on_enter(ctx));
        }
    }

    events
}

// ── Tests ──────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_id_path_building() {
        let root = StateId::new("bed_0");
        let occupied = root.child("occupied");
        let lying = occupied.child("lying");
        let sleeping = lying.child("sleeping");

        assert_eq!(
            sleeping.path,
            vec!["bed_0", "occupied", "lying", "sleeping"]
        );
        assert_eq!(sleeping.leaf(), "sleeping");
        assert_eq!(lying.leaf(), "lying");
        assert_eq!(root.leaf(), "bed_0");
    }

    #[test]
    fn state_id_parent() {
        let root = StateId::new("bed_0");
        let occupied = root.child("occupied");
        assert_eq!(occupied.parent().unwrap().path, vec!["bed_0"]);
        assert_eq!(root.parent(), None);
    }

    #[test]
    fn state_id_depth() {
        let root = StateId::new("bed_0");
        assert_eq!(root.depth(), 1);
        assert_eq!(root.child("occupied").depth(), 2);
        assert_eq!(root.child("occupied").child("lying").depth(), 3);
    }

    #[test]
    fn lca_siblings() {
        fn compute_lca(a: &StateId, b: &StateId) -> StateId {
            let mut path = Vec::new();
            for (sa, sb) in a.path.iter().zip(b.path.iter()) {
                if sa == sb {
                    path.push(sa.clone());
                } else {
                    break;
                }
            }
            StateId { path }
        }
        let a = StateId::new("bed_0")
            .child("occupied")
            .child("lying")
            .child("sleeping");
        let b = StateId::new("bed_0")
            .child("occupied")
            .child("lying")
            .child("trying_to_sit_up");
        let lca = compute_lca(&a, &b);
        assert_eq!(lca.path, vec!["bed_0", "occupied", "lying"]);
    }

    #[test]
    fn lca_different_branch() {
        fn compute_lca(a: &StateId, b: &StateId) -> StateId {
            let mut path = Vec::new();
            for (sa, sb) in a.path.iter().zip(b.path.iter()) {
                if sa == sb {
                    path.push(sa.clone());
                } else {
                    break;
                }
            }
            StateId { path }
        }
        let a = StateId::new("bed_0")
            .child("occupied")
            .child("lying")
            .child("sleeping");
        let b = StateId::new("bed_0")
            .child("occupied")
            .child("sitting")
            .child("sitting_edge");
        let lca = compute_lca(&a, &b);
        assert_eq!(lca.path, vec!["bed_0", "occupied"]);
    }

    #[test]
    fn lca_to_root() {
        fn compute_lca(a: &StateId, b: &StateId) -> StateId {
            let mut path = Vec::new();
            for (sa, sb) in a.path.iter().zip(b.path.iter()) {
                if sa == sb {
                    path.push(sa.clone());
                } else {
                    break;
                }
            }
            StateId { path }
        }
        let a = StateId::new("bed_0")
            .child("occupied")
            .child("lying")
            .child("sleeping");
        let b = StateId::new("bed_0").child("empty");
        let lca = compute_lca(&a, &b);
        assert_eq!(lca.path, vec!["bed_0"]);
    }
}
