//! StateMachine trait — re-exported from `mana-fsm`.
//!
//! The kernel trait lives in [`mana_fsm::fsm::StateMachine`]. This module
//! re-exports it for backward compatibility.
//!
//! [`DynFsm`] is the concrete dynamic-dispatch type for the legacy tree
//! (all FSMs in the legacy tree share [`SceneContext`]).

pub use mana_fsm::fsm::{FsmId, StateMachine};

/// Dynamic-dispatch FSM for the domain tree — all domain FSMs share
/// [`SceneContext`] as their context type.
pub type DynFsm = dyn StateMachine<crate::SceneContext>;
