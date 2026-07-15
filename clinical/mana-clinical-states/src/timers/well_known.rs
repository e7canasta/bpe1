//! Canonical TimerId values — shared between timer registration
//! and composite condition construction.
//!
//! Every timer id in the system is defined here. Changing a scope
//! or name in this file updates every client that references it.

use crate::timers::id::{TimerId, TimerScope};

#[must_use]
pub fn is_night() -> TimerId {
    TimerId {
        scope: TimerScope::Scene,
        name: "is_night".into(),
    }
}

#[must_use]
pub fn on_floor_duration() -> TimerId {
    TimerId {
        scope: TimerScope::Person(0),
        name: "on_floor_duration".into(),
    }
}

#[must_use]
pub fn standing_duration() -> TimerId {
    TimerId {
        scope: TimerScope::Person(0),
        name: "standing_duration".into(),
    }
}

#[must_use]
pub fn lying_duration() -> TimerId {
    TimerId {
        scope: TimerScope::Person(0),
        name: "lying_duration".into(),
    }
}

#[must_use]
pub fn occupied_duration() -> TimerId {
    TimerId {
        scope: TimerScope::Bed("bed_0".into()),
        name: "occupied_duration".into(),
    }
}

#[must_use]
pub fn edge_duration() -> TimerId {
    TimerId {
        scope: TimerScope::Bed("bed_0".into()),
        name: "edge_duration".into(),
    }
}

#[must_use]
pub fn stillness_duration() -> TimerId {
    TimerId {
        scope: TimerScope::Bed("bed_0".into()),
        name: "stillness_duration".into(),
    }
}

#[must_use]
pub fn restlessness_duration() -> TimerId {
    TimerId {
        scope: TimerScope::Bed("bed_0".into()),
        name: "restlessness_duration".into(),
    }
}

#[must_use]
pub fn empty_duration() -> TimerId {
    TimerId {
        scope: TimerScope::Room,
        name: "empty_duration".into(),
    }
}

#[must_use]
pub fn resident_present_duration() -> TimerId {
    TimerId {
        scope: TimerScope::Room,
        name: "resident_present_duration".into(),
    }
}
