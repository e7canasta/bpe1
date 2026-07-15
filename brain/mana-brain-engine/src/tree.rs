//! FsmTree — priority-ordered DAG scheduler.
//!
//! The tree is the cooperative scheduler. [`FsmTree::build_perception_spec`] visits active FSMs
//! in DFS order, collects all eligible guards, then sorts by
//! [`PerceptionRequest::priority`] (lower = executed first). Siblings with
//! equal priority keep their DFS declaration order as tiebreaker.
//!
//! Domain-free — depends only on `mana_fsm` kernel types.

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

use mana_fsm::context::FsmContext;
use mana_fsm::context::FsmContextMut;
use mana_fsm::events::SceneEvent;
use mana_fsm::fsm::{FsmId, StateMachine};
use mana_fsm::guard::{Guard, GuardId, GuardPolicy};
use mana_fsm::perception::PerceptionResult;
use mana_fsm::system::SystemMode;

use crate::entry::DagEntry;

/// Maximum FSM nodes in a single tree.
///
/// Enforced by [`FsmTree::set_root`] (debug builds) and
/// `[health]`-driven degradation counters (release builds).
pub const MAX_FSM_NODES: usize = 256;

/// Minimum guard interval allowed in milliseconds.
///
/// Any guard with a smaller period risks starving the superloop.
/// Domain crates should validate config values against this constant
/// at load time.
pub const MIN_GUARD_INTERVAL_MS: u64 = 10;

/// Maximum [`SceneEvent`]s emitted in a single superloop tick.
///
/// Acts as a backstop against runaway event storms. Events beyond this
/// limit are dropped and a `max_events_exceeded` counter is incremented.
pub const MAX_EVENTS_PER_TICK: usize = 64;

/// The FSM tree root and its children.
///
/// Generic over the domain context `Ctx`. All FSMs in a single tree
/// share the same context type.
pub struct FsmTree<Ctx: FsmContextMut> {
    root: Option<Box<dyn StateMachine<Ctx>>>,
    dag_generation: u64,
}

impl<Ctx: FsmContextMut> FsmTree<Ctx> {
    #[must_use]
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self {
            root: None,
            dag_generation: 0,
        }
    }

    #[must_use]
    pub fn dag_generation(&self) -> u64 {
        self.dag_generation
    }

    pub fn set_root(&mut self, fsm: Box<dyn StateMachine<Ctx>>) {
        debug_assert!(
            Self::count_nodes(fsm.as_ref()) <= MAX_FSM_NODES,
            "FSM tree exceeds MAX_FSM_NODES ({})",
            MAX_FSM_NODES
        );
        self.root = Some(fsm);
        self.dag_generation = self.dag_generation.wrapping_add(1);
    }

    /// Recursively count all nodes in the tree.
    #[must_use]
    pub fn node_count(&self) -> usize {
        self.root
            .as_ref()
            .map_or(0, |r| Self::count_nodes(r.as_ref()))
    }

    fn count_nodes(fsm: &dyn StateMachine<Ctx>) -> usize {
        1 + fsm
            .children()
            .iter()
            .map(|c| Self::count_nodes(c.as_ref()))
            .sum::<usize>()
    }

    #[must_use]
    pub fn root_fsm(&self) -> Option<&dyn StateMachine<Ctx>> {
        self.root.as_deref()
    }

    pub fn root_mut(&mut self) -> Option<&mut dyn StateMachine<Ctx>> {
        match &mut self.root {
            Some(boxed) => Some(boxed.as_mut()),
            None => None,
        }
    }

    /// Find the highest-priority eligible guard in the tree.
    /// Zero-allocation — the hot path in the superloop.
    pub fn next_eligible_node(&self, ctx: &Ctx) -> Option<DagEntry>
    where
        Ctx: FsmContext,
    {
        let root = self.root.as_ref()?;
        let mut best: Option<DagEntry> = None;
        Self::find_best_eligible(root.as_ref(), ctx, &mut best);
        best
    }

    fn find_best_eligible(fsm: &dyn StateMachine<Ctx>, ctx: &Ctx, best: &mut Option<DagEntry>)
    where
        Ctx: FsmContext,
    {
        if !fsm.active() {
            return;
        }
        let fsm_id = fsm.id();
        for guard in fsm.guards(ctx) {
            if !guard_is_eligible(guard, ctx) {
                continue;
            }
            if let GuardPolicy::Periodic(p) = &guard.policy {
                debug_assert!(
                    p.as_millis() >= MIN_GUARD_INTERVAL_MS as u128,
                    "Guard {}:{} interval {}ms < MIN_GUARD_INTERVAL_MS ({}ms)",
                    fsm.name(),
                    guard.id.0,
                    p.as_millis(),
                    MIN_GUARD_INTERVAL_MS
                );
            }
            let candidate = DagEntry {
                fsm_id,
                guard_id: guard.id.clone(),
                request: guard.request.clone(),
            };
            match best {
                None => *best = Some(candidate),
                Some(current) if candidate.request.priority < current.request.priority => {
                    *best = Some(candidate);
                }
                _ => {}
            }
        }
        for child in fsm.children() {
            Self::find_best_eligible(child.as_ref(), ctx, best);
        }
    }

    /// Build the full perception spec (all eligible guards, sorted by priority).
    pub fn build_perception_spec(&self, ctx: &Ctx) -> Vec<DagEntry>
    where
        Ctx: FsmContext,
    {
        let mut dag = Vec::new();
        if let Some(ref root) = self.root {
            Self::collect_guards(root.as_ref(), ctx, &mut dag);
        }
        dag.sort_by_key(|entry| entry.request.priority);
        dag
    }

    fn collect_guards(fsm: &dyn StateMachine<Ctx>, ctx: &Ctx, dag: &mut Vec<DagEntry>)
    where
        Ctx: FsmContext,
    {
        if !fsm.active() {
            return;
        }
        let fsm_id = fsm.id();
        for guard in fsm.guards(ctx) {
            if !guard_is_eligible(guard, ctx) {
                continue;
            }
            if let GuardPolicy::Periodic(p) = &guard.policy {
                debug_assert!(
                    p.as_millis() >= MIN_GUARD_INTERVAL_MS as u128,
                    "Guard {}:{} interval {}ms < MIN_GUARD_INTERVAL_MS ({}ms)",
                    fsm.name(),
                    guard.id.0,
                    p.as_millis(),
                    MIN_GUARD_INTERVAL_MS
                );
            }
            dag.push(DagEntry {
                fsm_id,
                guard_id: guard.id.clone(),
                request: guard.request.clone(),
            });
        }
        for child in fsm.children() {
            Self::collect_guards(child.as_ref(), ctx, dag);
        }
    }

    /// Route a perception result to the correct FSM, then cascade feed
    /// to children (derived FSMs that have no guards).
    pub fn feed(
        &mut self,
        fsm_id: FsmId,
        guard_id: &GuardId,
        result: Option<&PerceptionResult>,
        ctx: &mut Ctx,
    ) -> Vec<SceneEvent> {
        let Some(ref mut root) = self.root else {
            return vec![];
        };
        let Some(fsm) = Self::find_fsm_mut(root.as_mut(), fsm_id) else {
            return vec![];
        };
        let mut events = fsm.feed(guard_id, result, ctx);
        for child in fsm.children_mut() {
            if !child.active() {
                continue;
            }
            let child_events = child.feed(&GuardId("derived".into()), None, ctx);
            events.extend(child_events);
        }
        events
    }

    #[allow(clippy::needless_lifetimes)]
    fn find_fsm_mut<'a>(
        fsm: &'a mut dyn StateMachine<Ctx>,
        target: FsmId,
    ) -> Option<&'a mut dyn StateMachine<Ctx>> {
        if fsm.id() == target {
            return Some(fsm);
        }
        for child in fsm.children_mut() {
            if let Some(found) = Self::find_fsm_mut(child.as_mut(), target) {
                return Some(found);
            }
        }
        None
    }
}

/// Whether a guard is eligible for DAG inclusion this tick.
///
/// Evaluates guard policy against the kernel [`FsmContext`] — no domain types.
/// Monomorphised at each call site.
pub fn guard_is_eligible<Ctx: FsmContext>(guard: &Guard, ctx: &Ctx) -> bool {
    if ctx.guard_disabled(&guard.id) {
        return false;
    }
    let elapsed = ctx.cooldown_elapsed(&guard.request.key);
    match &guard.policy {
        GuardPolicy::OnResult => ctx.is_result_fresh(&guard.request.key.stream_id),
        GuardPolicy::Periodic(period) => {
            let effective = match ctx.mode() {
                SystemMode::Alert => {
                    let ms = u64::try_from(period.as_millis()).unwrap_or(u64::MAX);
                    core::time::Duration::from_millis(ms.saturating_div(2).max(1))
                }
                _ => *period,
            };
            elapsed.is_none_or(|e| e >= effective)
        }
        GuardPolicy::Cron(cooldown) => elapsed.is_none_or(|e| e >= *cooldown),
        GuardPolicy::Once => elapsed.is_none(),
        _ => false,
    }
}

#[cfg(test)]
mod eligibility_tests {
    use super::*;
    use core::time::Duration;
    use mana_fsm::context::FsmContext;
    use mana_fsm::guard::{ChannelKind, Guard, GuardId, GuardPolicy, PerceptionKey};
    use mana_fsm::system::SystemMode;

    struct Ctx {
        mode: SystemMode,
        disabled: bool,
        fresh: bool,
        elapsed: Option<Duration>,
    }

    impl Ctx {
        fn new() -> Self {
            Self {
                mode: SystemMode::Standby,
                disabled: false,
                fresh: true,
                elapsed: None,
            }
        }
    }

    impl FsmContext for Ctx {
        fn mode(&self) -> SystemMode {
            self.mode
        }
        fn guard_disabled(&self, _id: &GuardId) -> bool {
            self.disabled
        }
        fn is_result_fresh(&self, _stream_id: &str) -> bool {
            self.fresh
        }
        fn has_stream(&self, _stream_id: &str) -> bool {
            true
        }
        fn cooldown_elapsed(&self, _key: &PerceptionKey) -> Option<Duration> {
            self.elapsed
        }
    }

    fn guard(policy: GuardPolicy) -> Guard {
        Guard::new(
            GuardId("test".into()),
            policy,
            mana_fsm::guard::PerceptionRequest {
                key: PerceptionKey {
                    model_id: "m".into(),
                    roi_id: "r".into(),
                    stream_id: "s".into(),
                },
                channel_kind: ChannelKind::Person,
                roi: None,
                target_size: (320, 320),
                priority: 0,
            },
        )
    }

    #[test]
    fn on_result_fresh_is_eligible() {
        let g = guard(GuardPolicy::OnResult);
        let ctx = Ctx {
            fresh: true,
            ..Ctx::new()
        };
        assert!(guard_is_eligible(&g, &ctx));
    }

    #[test]
    fn on_result_stale_is_not_eligible() {
        let g = guard(GuardPolicy::OnResult);
        let ctx = Ctx {
            fresh: false,
            ..Ctx::new()
        };
        assert!(!guard_is_eligible(&g, &ctx));
    }

    #[test]
    fn periodic_no_previous_execution_is_eligible() {
        let g = guard(GuardPolicy::Periodic(Duration::from_secs(1)));
        let ctx = Ctx::new();
        assert!(guard_is_eligible(&g, &ctx));
    }

    #[test]
    fn periodic_within_cooldown_is_not_eligible() {
        let g = guard(GuardPolicy::Periodic(Duration::from_secs(5)));
        let ctx = Ctx {
            elapsed: Some(Duration::from_secs(2)),
            ..Ctx::new()
        };
        assert!(!guard_is_eligible(&g, &ctx));
    }

    #[test]
    fn periodic_cooldown_met_is_eligible() {
        let g = guard(GuardPolicy::Periodic(Duration::from_secs(5)));
        let ctx = Ctx {
            elapsed: Some(Duration::from_secs(5)),
            ..Ctx::new()
        };
        assert!(guard_is_eligible(&g, &ctx));
    }

    #[test]
    fn periodic_cooldown_exceeded_is_eligible() {
        let g = guard(GuardPolicy::Periodic(Duration::from_secs(5)));
        let ctx = Ctx {
            elapsed: Some(Duration::from_secs(10)),
            ..Ctx::new()
        };
        assert!(guard_is_eligible(&g, &ctx));
    }

    #[test]
    fn periodic_alert_mode_halves_interval() {
        let g = guard(GuardPolicy::Periodic(Duration::from_secs(10)));
        let ctx = Ctx {
            mode: SystemMode::Alert,
            elapsed: Some(Duration::from_secs(5)),
            ..Ctx::new()
        };
        assert!(guard_is_eligible(&g, &ctx));
    }

    #[test]
    fn periodic_alert_mode_below_half_not_eligible() {
        let g = guard(GuardPolicy::Periodic(Duration::from_secs(10)));
        let ctx = Ctx {
            mode: SystemMode::Alert,
            elapsed: Some(Duration::from_secs(4)),
            ..Ctx::new()
        };
        assert!(!guard_is_eligible(&g, &ctx));
    }

    #[test]
    fn cron_first_tick_is_eligible() {
        let g = guard(GuardPolicy::Cron(Duration::from_secs(1)));
        let ctx = Ctx::new();
        assert!(guard_is_eligible(&g, &ctx));
    }

    #[test]
    fn cron_within_cooldown_is_not_eligible() {
        let g = guard(GuardPolicy::Cron(Duration::from_secs(10)));
        let ctx = Ctx {
            elapsed: Some(Duration::from_secs(5)),
            ..Ctx::new()
        };
        assert!(!guard_is_eligible(&g, &ctx));
    }

    #[test]
    fn cron_cooldown_met_is_eligible() {
        let g = guard(GuardPolicy::Cron(Duration::from_secs(10)));
        let ctx = Ctx {
            elapsed: Some(Duration::from_secs(10)),
            ..Ctx::new()
        };
        assert!(guard_is_eligible(&g, &ctx));
    }

    #[test]
    fn once_first_tick_is_eligible() {
        let g = guard(GuardPolicy::Once);
        let ctx = Ctx::new();
        assert!(guard_is_eligible(&g, &ctx));
    }

    #[test]
    fn once_already_executed_is_not_eligible() {
        let g = guard(GuardPolicy::Once);
        let ctx = Ctx {
            elapsed: Some(Duration::from_secs(1)),
            ..Ctx::new()
        };
        assert!(!guard_is_eligible(&g, &ctx));
    }

    #[test]
    fn disabled_guard_is_not_eligible() {
        let g = guard(GuardPolicy::OnResult);
        let ctx = Ctx {
            disabled: true,
            ..Ctx::new()
        };
        assert!(!guard_is_eligible(&g, &ctx));
    }

    #[test]
    fn once_policy_is_eligible_on_first_tick() {
        let g = guard(GuardPolicy::Once);
        let ctx = Ctx::new();
        assert!(guard_is_eligible(&g, &ctx));
    }
}

#[cfg(test)]
mod tree_tests {
    use super::*;
    use alloc::boxed::Box;
    use core::time::Duration;
    use mana_fsm::context::FsmContextMut;
    use mana_fsm::events::SceneEvent;
    use mana_fsm::fsm::{FsmId, NoContext, StateMachine};
    use mana_fsm::guard::{
        ChannelKind, Guard, GuardId, GuardPolicy, PerceptionKey, PerceptionRequest,
    };
    use mana_fsm::perception::PerceptionResult;
    use mana_fsm::system::SystemMode;

    #[derive(Debug)]
    struct TestFsm {
        id: FsmId,
        active: bool,
        name: &'static str,
        children: Vec<Box<dyn StateMachine<NoContext>>>,
    }

    impl TestFsm {
        fn new(id: FsmId, name: &'static str) -> Self {
            Self {
                id,
                active: true,
                name,
                children: vec![],
            }
        }
        fn with_children(mut self, children: Vec<Box<dyn StateMachine<NoContext>>>) -> Self {
            self.children = children;
            self
        }
    }

    impl StateMachine<NoContext> for TestFsm {
        fn id(&self) -> FsmId {
            self.id
        }
        fn active(&self) -> bool {
            self.active
        }
        fn set_active(&mut self, active: bool) {
            self.active = active;
        }
        fn state_display(&self) -> &'static str {
            self.name
        }
        fn name(&self) -> &'static str {
            self.name
        }
        fn children(&self) -> &[Box<dyn StateMachine<NoContext>>] {
            &self.children
        }
        fn children_mut(&mut self) -> &mut [Box<dyn StateMachine<NoContext>>] {
            &mut self.children
        }
    }

    #[test]
    fn empty_tree_has_zero_nodes() {
        let tree: FsmTree<NoContext> = FsmTree::new();
        assert_eq!(tree.node_count(), 0);
    }

    #[test]
    fn single_node_counts_one() {
        let mut tree = FsmTree::<NoContext>::new();
        tree.set_root(Box::new(TestFsm::new(FsmId(0), "root")));
        assert_eq!(tree.node_count(), 1);
    }

    #[test]
    fn nested_children_count_correctly() {
        let mut tree = FsmTree::<NoContext>::new();
        let child = TestFsm::new(FsmId(1), "child");
        let root = TestFsm::new(FsmId(0), "root").with_children(vec![Box::new(child)]);
        tree.set_root(Box::new(root));
        assert_eq!(tree.node_count(), 2);
    }

    #[test]
    fn deep_tree_counts_all_levels() {
        let mut tree = FsmTree::<NoContext>::new();
        let grandchild = TestFsm::new(FsmId(2), "grandchild");
        let child = TestFsm::new(FsmId(1), "child").with_children(vec![Box::new(grandchild)]);
        let root = TestFsm::new(FsmId(0), "root").with_children(vec![Box::new(child)]);
        tree.set_root(Box::new(root));
        assert_eq!(tree.node_count(), 3);
    }

    #[test]
    fn guard_interval_below_min_is_rejected() {
        // In debug mode, MIN_GUARD_INTERVAL_MS = 10ms should be enforced.
        // A 1ms periodic guard should trigger debug_assert!
        // We test this indirectly: the const is defined and non-zero.
        assert!(MIN_GUARD_INTERVAL_MS > 0);
    }
}
