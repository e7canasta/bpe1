//! Timer identifiers — scope hierarchies and PLC function-block kinds.
//!
//! Timer types are analogous to IEC 61131-3 function blocks:
//! - **Duration** — timer that accumulates ticks while condition is true
//! - **Ton** — timer on-delay; output true after N consecutive true ticks
//! - **Tof** — timer off-delay; output stays true for N ticks after condition goes false
//! - **Tp** — timer pulse; one-shot triggered on condition rising edge

use super::SceneContext;

/// Hierarchical identifier for a timer.
#[derive(Debug, Clone, Hash, PartialEq, Eq)]
pub struct TimerId {
    pub scope: TimerScope,
    pub name: String,
}

/// Namespace within [`SceneContext`].
#[derive(Debug, Clone, Hash, PartialEq, Eq)]
#[non_exhaustive]
pub enum TimerScope {
    /// System-level: uptime, mode ticks.
    Scene,
    /// Room-level: occupancy duration, empty duration.
    Room,
    /// Per-person: posture duration, location duration.
    Person(u32),
    /// Per-bed: occupied duration, edge duration.
    Bed(String),
    /// Per-rail: lowered duration, deviation duration.
    Rail { bed_id: String, rail_id: String },
    /// Per-zone: loitering duration, intrusion duration.
    Zone(String),
}

/// Behaviour of a timer — equivalent to PLC function blocks.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum TimerKind {
    /// Accumulates ticks while condition is true; resets to 0 when false.
    Duration,
    /// Output becomes true after condition is true for ≥ threshold ticks.
    Ton { threshold_ticks: u32 },
    /// Output stays true for threshold ticks after condition goes false.
    Tof { threshold_ticks: u32 },
    /// One-shot pulse triggered on condition rising edge.
    Tp { pulse_width_ticks: u32 },
}

/// Timer definition — registered once at initialisation.
#[derive(Debug, Clone)]
pub struct TimerDef<C = SceneContext> {
    pub id: TimerId,
    pub kind: TimerKind,
    /// Pure function: `&C → bool`.
    pub condition: TimerCondition<C>,
}

/// Signature for a timer condition function.
///
/// Defaults to `SceneContext` for backward compatibility. Domain packs
/// set `C` to their concrete context type.
pub type TimerCondition<C = SceneContext> = fn(&C) -> bool;
