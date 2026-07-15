//! Guard — perception request emitted by an FSM node.
use alloc::string::String;

use core::time::Duration;

use serde::{Deserialize, Serialize};

/// Opaque guard identifier — a compact `String`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GuardId(pub String);

/// Uniquely identifies a perception model + ROI + stream combination.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, PartialOrd, Ord)]
pub struct PerceptionKey {
    pub model_id: String,
    pub roi_id: String,
    pub stream_id: String,
}

/// Which semantic perception channel a guard subscribes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum ChannelKind {
    /// Person detections: bbox + keypoints + mask.
    Person,
    /// Object detections: bbox + class + keypoints + mask.
    Object,
}

/// A perception request issued by an FSM guard.
#[derive(Debug, Clone, Serialize)]
pub struct PerceptionRequest {
    pub key: PerceptionKey,
    pub channel_kind: ChannelKind,
    pub roi: Option<crate::types::BBox>,
    pub target_size: (u32, u32),
    pub priority: u8,
}

/// When a guard's perception request enters the DAG.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum GuardPolicy {
    /// Execute when a fresh perception result arrived for this stream.
    OnResult,
    /// Execute every `T` ms regardless of result freshness.
    Periodic(Duration),
    /// Execute at most once every `T` ms (first tick always eligible).
    Cron(Duration),
    /// Execute exactly once (until the parent FSM re-enables).
    Once,
}

/// A guard — a pending perception request with scheduling metadata.
#[derive(Debug, Clone)]
pub struct Guard {
    pub id: GuardId,
    pub policy: GuardPolicy,
    pub request: PerceptionRequest,
}

impl Guard {
    #[must_use]
    pub fn new(id: GuardId, policy: GuardPolicy, request: PerceptionRequest) -> Self {
        Self {
            id,
            policy,
            request,
        }
    }
}
