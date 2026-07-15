//! SceneEvent — FSM transition output.
//!
//! Emitted by [`StateMachine::feed`](super::StateMachine::feed) and published
//! via the Zenoh control plane. Carries no domain-specific payloads — domain
//! semantics are encoded in the `fsm`, `code`, and `detail` strings.

use alloc::string::String;
use serde::{Deserialize, Serialize};

/// An event produced by the FSM tree during a superloop cycle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum SceneEvent {
    /// An FSM transitioned state.
    #[serde(rename = "statechange")]
    StateChange {
        fsm: String,
        from: String,
        to: String,
    },
    /// A clinical or operational alert.
    #[serde(rename = "alert")]
    Alert {
        severity: String,
        code: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
        #[serde(default, skip_serializing_if = "core::ops::Not::not")]
        shadow: bool,
    },
    /// System-level status change.
    #[serde(rename = "systemstatus")]
    SystemStatus {
        mode: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        health_summary: Option<String>,
    },
}
