//! Monotonic clock with rollback and forward-jump guards.

use core::time::Duration;

/// Maximum forward jump per tick (5 s) — bounds NTP slew / source restart error.
const MAX_FORWARD_JUMP_NS: u64 = 5_000_000_000;

/// Derived monotonic-time accumulator for FSM timers and guard cooldowns.
///
/// Never goes backwards and never jumps forward by more than one frame's worth
/// of time, regardless of source-clock behaviour.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct MonotonicClock {
    /// Wall-clock `timestamp_ns` of the last tick — source clock, not monotonic.
    last_tick_ns: u64,
    /// Monotonic proxy derived from source timestamps.
    monotonic_ns: u64,
}

impl MonotonicClock {
    /// Advance from a source timestamp (`frame.scene.timestamp_ns` or signal `wall_ns`).
    pub(crate) fn advance(&mut self, raw_ns: i64) -> Duration {
        let raw_ns = raw_ns.max(0) as u64;
        let delta_ns = raw_ns
            .saturating_sub(self.last_tick_ns)
            .min(MAX_FORWARD_JUMP_NS);
        self.monotonic_ns = self.monotonic_ns.saturating_add(delta_ns);
        self.last_tick_ns = raw_ns;
        Duration::from_nanos(self.monotonic_ns)
    }
}
