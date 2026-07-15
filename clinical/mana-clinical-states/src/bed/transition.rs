//! Pure transition table for Bed Occupancy.
//!
//! Given the current leaf state, an observation, and spatial overlap,
//! returns the next leaf — or `None` if no transition.
//!
//! # Parameters
//!
//! - `current_leaf`: the current [`BedLeaf`](super::occupancy::BedLeaf).
//! - `event`: the domain event.
//! - `in_bed_overlap`: whether the resident's bbox overlaps the bed ROI.
//!
//! # Decision table (evaluated top-to-bottom)
//!
//! See [`bed_transition`] for the full clinical rationale.

use super::occupancy::{BedEvent, BedLeaf};
use crate::Posture;

/// Pure transition engine for the Bed HSM.
///
/// Stateless: takes current leaf + observation + spatial overlap,
/// returns the next leaf or `None` if no change.
///
/// Uses [`BedLeaf`] enum matching — renaming a variant breaks at
/// compile time instead of silently skipping transitions.
pub(crate) fn bed_transition(
    current_leaf: BedLeaf,
    event: &BedEvent,
    in_bed_overlap: bool,
) -> Option<BedLeaf> {
    use BedEvent::{Observation, TimerElapsed, Vacated};
    use BedLeaf::{
        Empty, Restless, SittingBack, SittingEdge, Sleeping, StandingEdge, TryingToSitUp,
    };

    // TimerElapsed is informational — no transition.
    if matches!(event, TimerElapsed { .. }) {
        return None;
    }

    let (posture, _location) = match event {
        Observation { posture, location } => (*posture, *location),
        Vacated => {
            return if current_leaf == Empty {
                None
            } else {
                Some(Empty)
            }
        }
        _ => return None,
    };

    // ── Universal exits: Standing/Crouching/OutOfView → Empty ──
    // StandingEdge is exempt: a person who just stood up from the bed edge
    // may still be right next to the bed — they haven't necessarily left.
    match posture {
        Posture::Standing | Posture::Crouching | Posture::OutOfView => {
            if current_leaf == Empty || current_leaf == StandingEdge {
                return None;
            }
            return Some(Empty);
        }
        _ => {}
    }

    // ── Per-state transition rules ──
    let new_leaf = match current_leaf {
        Empty => match posture {
            Posture::Lying => Sleeping,
            Posture::Sitting if in_bed_overlap => SittingBack,
            Posture::Sitting => SittingEdge,
            _ => Empty,
        },

        Sleeping => match posture {
            Posture::Lying => Sleeping,
            Posture::Sitting => TryingToSitUp,
            _ => Restless,
        },

        Restless => match posture {
            Posture::Lying => Restless,
            Posture::Sitting => TryingToSitUp,
            _ => Empty,
        },

        TryingToSitUp => match posture {
            Posture::Sitting if in_bed_overlap => SittingBack,
            Posture::Lying => Restless,
            _ => Empty,
        },

        SittingBack => match posture {
            Posture::Sitting if in_bed_overlap => SittingBack,
            Posture::Sitting => SittingEdge,
            Posture::Lying => Sleeping,
            _ => Empty,
        },

        SittingEdge => match posture {
            Posture::Sitting => SittingEdge,
            Posture::Lying => Sleeping,
            _ => Empty,
        },

        StandingEdge => match posture {
            Posture::Standing => StandingEdge,
            _ => Empty,
        },
    };

    if new_leaf == current_leaf {
        None
    } else {
        Some(new_leaf)
    }
}
