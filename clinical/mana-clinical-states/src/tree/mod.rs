//! FsmTree — re-export shim from mana-brain-engine.
//!
//! Provides `FsmTree` and `guard_is_eligible` from the kernel engine crate,
//! with `SceneContext` as the default `Ctx` type for legacy compatibility.

use crate::SceneContext;
use mana_brain_engine::FsmTree as EngineTree;

pub use mana_brain_engine::guard_is_eligible;
pub use mana_brain_engine::DagEntry;

/// FsmTree with `SceneContext` as the default context type.
///
/// Legacy code uses this alias. New domain packs should use
/// `mana_brain_engine::FsmTree<TheirContext>` directly.
pub type FsmTree = EngineTree<SceneContext>;

#[cfg(test)]
mod tests;
