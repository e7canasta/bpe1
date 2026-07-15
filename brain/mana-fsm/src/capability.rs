//! Capability — composability seam for FSM tree assembly.
//!
//! Each [`Capability`] is a factory that produces one FSM node from
//! domain configuration. The shell iterates registered capabilities,
//! calling [`Capability::build`] with a fresh [`FsmId`].
//!
//! Generic over the domain context `Ctx`. The eldercare domain pack
//! registers `Box<dyn Capability<EldercareContext>>`; the legacy path
//! registers `Box<dyn Capability<SceneContext>>`.
use alloc::boxed::Box;

use crate::context::FsmContextMut;
use crate::fsm::{FsmId, StateMachine};

/// Factory that produces an FSM node for the tree.
///
/// Implemented once per FSM type. The assembly iterates registered
/// capabilities, calling [`build`](Capability::build) with a fresh
/// [`FsmId`].
pub trait Capability<Ctx: FsmContextMut> {
    /// Produce a boxed FSM node or `None` if the capability is not
    /// applicable to the current configuration.
    fn build(&self, id: FsmId, ctx: &mut Ctx) -> Option<Box<dyn StateMachine<Ctx>>>;

    /// Human-readable name for diagnostics and logging.
    fn name(&self) -> &str;

    /// Priority order in the tree (lower = closer to root).
    /// Capabilities are sorted by this value before building.
    fn priority(&self) -> u32 {
        0
    }
}
