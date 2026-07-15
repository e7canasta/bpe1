//! Capability — composability seam for FSM tree construction.
//!
//! Each [`Capability`] knows how to build its FSM node from config.
//! The [`build_fsm_tree`](crate::service::builder::build_fsm_tree)
//! function assembles the tree by invoking capabilities in order.
//!
//! # Migration path
//!
//! [`mana_fsm::Capability<Ctx>`] (kernel) is the target trait — generic
//! over `Ctx: FsmContextMut`, no `ServiceConfig` coupling. This module's
//! [`Capability`] bridges the legacy `ServiceConfig`-dependent assembly.
//! Post-P3, the shell will use the kernel trait directly.
//!
//! # Re-exports
//!
//! Kernel [`Capability`](mana_fsm::Capability) is re-exported here as
//! [`KernelCapability`] for gradual migration of capability implementors.

use super::service_config::ServiceConfig;
use crate::{FsmId, SceneContext};
use mana_fsm::fsm::StateMachine;

/// Factory that produces an FSM node for the tree.
///
/// Implemented once per FSM type.  The assembly iterates registered
/// capabilities, calling [`build`](Capability::build) with a fresh
/// [`FsmId`] and the service config.
pub trait Capability {
    /// Produce a boxed FSM node or `None` if the capability is not
    /// applicable to the current config.
    fn build(
        &self,
        id: FsmId,
        config: &ServiceConfig,
        ctx: &mut SceneContext,
    ) -> Option<Box<dyn StateMachine<SceneContext>>>;

    /// Human-readable name for diagnostics and logging.
    fn name(&self) -> &str;

    /// Priority order in the tree (lower = closer to root).
    /// Capabilities are sorted by this value before building.
    fn priority(&self) -> u32 {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verify that the trait compiles and can be implemented by a unit struct.
    #[test]
    fn capability_trait_is_object_safe() {
        struct Stub;
        impl Capability for Stub {
            fn build(
                &self,
                _id: FsmId,
                _config: &ServiceConfig,
                _ctx: &mut SceneContext,
            ) -> Option<Box<dyn StateMachine<SceneContext>>> {
                None
            }
            fn name(&self) -> &str {
                "stub"
            }
        }

        let cap: Box<dyn Capability> = Box::new(Stub);
        assert_eq!(cap.name(), "stub");
        assert!(cap.priority() == 0);
    }
}
