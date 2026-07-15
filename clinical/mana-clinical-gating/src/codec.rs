//! WireCodec trait — bridges wire format ↔ discriminant for reactive gating.
//!
//! Decouples the perceptor shell from concrete wire types. Each vertical
//! (clinical, manufacture, surveillance) provides its own codec impl.

#![forbid(unsafe_code)]

use bytemuck::{Pod, Zeroable};
use std::fmt::Debug;

/// Codec bridging wire format ↔ discriminant for reactive gating.
///
/// Implementation must be a unit struct (zero-cost compile-time dispatch).
pub trait WireCodec {
    /// The state discriminant enum (e.g. ClinicalState).
    type Discriminant: Copy + Clone + Debug + PartialEq + Eq + Send + 'static;

    /// The wire format published on the bus (e.g. ClinicalStateV1).
    type Wire: Pod + Zeroable + Send + 'static;

    /// Decode the discriminant from raw SHM bytes.
    fn decode_state(bytes: &[u8]) -> Option<Self::Discriminant>;

    /// Parse the discriminant from a config string.
    fn parse_state(s: &str) -> Option<Self::Discriminant>;

    /// Human-readable list of valid state names (for error messages).
    fn valid_state_names() -> &'static str;
}

/// Default codec: ClinicalStateV1 ↔ ClinicalState.
///
/// Used by all existing clinical perceptors without any code change.
pub struct ClinicalCodec;

impl WireCodec for ClinicalCodec {
    type Discriminant = mana_types::clinical_state::ClinicalState;
    type Wire = mana_types::clinical_state::ClinicalStateV1;

    fn decode_state(bytes: &[u8]) -> Option<Self::Discriminant> {
        mana_types::clinical_state::ClinicalStateV1::decode_state(bytes)
    }

    fn parse_state(s: &str) -> Option<Self::Discriminant> {
        mana_types::clinical_state::ClinicalState::parse(s)
    }

    fn valid_state_names() -> &'static str {
        "idle, monitoring, exit_attempt, empty"
    }
}
