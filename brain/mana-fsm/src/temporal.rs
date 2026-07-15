//! Temporal context — wall-clock and tick-time state updated once per cycle.

use serde::Serialize;

#[derive(Debug, Clone, Default)]
pub struct TemporalContext {
    pub tick_count: u64,
    pub ticks_in_current_mode: u64,
    pub time_of_day: TimeOfDay,
    pub phase_of_day: PhaseOfDay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum TimeOfDay {
    #[default]
    Night,
    Dawn,
    Morning,
    Afternoon,
    Dusk,
    Evening,
}

impl TimeOfDay {
    /// Derive from an hour in 0..23.
    #[must_use]
    pub fn from_hour(hour: u32) -> Self {
        match hour {
            22..=23 | 0..=5 => Self::Night,
            6..=7 => Self::Dawn,
            8..=11 => Self::Morning,
            12..=17 => Self::Afternoon,
            18..=19 => Self::Dusk,
            _ => Self::Evening,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum PhaseOfDay {
    #[default]
    SleepHours,
    WakeTransition,
    ActiveHours,
    RestHours,
    BedTransition,
}

impl PhaseOfDay {
    /// Derive from an hour in 0..23.
    #[must_use]
    pub fn from_hour(hour: u32) -> Self {
        match hour {
            22..=23 | 0..=6 => Self::SleepHours,
            7 => Self::WakeTransition,
            8..=17 => Self::ActiveHours,
            18..=19 => Self::RestHours,
            _ => Self::BedTransition,
        }
    }
}
