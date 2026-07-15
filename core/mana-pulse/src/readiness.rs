//! mana-pulse/src/readiness.rs — Process-global readiness + Tick guard.
//!
//! The `Readiness` state machine lives in [`mana_metrics`] (pure mechanism,
//! zero agency deps). This module provides the **policy** layer: a single
//! process-global `READINESS` static and the free functions / [`Tick`] guard
//! that operate on it.
//!
//! See `mana_metrics::Readiness` for the mechanism documentation (freshness
//! windows, epoch initialization, oscillation immunity).

use mana_metrics::Readiness;

/// The process-global readiness state.
///
/// Initialized at process start via `const` construction. The `Tick` guard
/// and the free functions below operate on this instance.
pub(crate) static READINESS: Readiness = Readiness::new();

/// Record that the component produced fresh output (the **readiness** signal).
/// Call once per tick that did meaningful work.
///
/// Readiness is freshness-based: [`crate::snapshot`] reports ready as long as a
/// `mark_produced` happened within the readiness window. Components using the
/// [`Tick`] guard or `mana_component::run` get this automatically.
pub fn mark_produced() {
    READINESS.mark_produced();
}

/// Notify the observability subsystem that the main loop completed one full
/// iteration — the **liveness** signal.
///
/// Call this at the **bottom** of each tick so the pulse publisher can detect
/// a hung loop. If the loop stops pinging for longer than the liveness window,
/// [`crate::snapshot`] reports `ready = 0` regardless of production freshness.
///
/// Components using `mana_component::run` (or the [`Tick`] guard) get this
/// automatically. Standalone loops must call it manually.
pub fn main_loop_ping() {
    READINESS.main_loop_ping();
}

/// Set the staleness threshold for the main-loop ping (liveness).
///
/// If the loop hasn't pinged in this many seconds, [`crate::snapshot`] reports
/// `ready = 0`. Default 5 s. A value of 0 keeps the default.
pub fn set_main_loop_timeout_secs(secs: u32) {
    READINESS.set_main_loop_timeout_secs(secs);
}

/// Set the staleness threshold for production (readiness).
///
/// If no [`mark_produced`] happens within this many seconds, [`crate::snapshot`]
/// reports the component not-ready (alive but starved/degraded). Default 5 s.
/// Bump it for services whose normal tick is longer than the default window.
/// A value of 0 keeps the default.
pub fn set_readiness_timeout_secs(secs: u32) {
    READINESS.set_readiness_timeout_secs(secs);
}

/// **Deprecated** — readiness is now a freshness signal driven by
/// [`mark_produced`]. Prefer the [`Tick`] guard (or `mana_component::run`).
///
/// Retained as a shim: `set_ready(true)` records a production (equivalent to
/// [`mark_produced`]); `set_ready(false)` is a no-op (staleness of
/// [`mark_produced`] reports not-ready on its own). This keeps any stray
/// caller behaving sanely without reintroducing the instantaneous-flag
/// oscillation that caused false not-ready escalations.
#[deprecated(
    since = "0.8.0",
    note = "use the Tick guard / mark_produced(); readiness is freshness-based. Will be removed in v0.10."
)]
pub fn set_ready(ready: bool) {
    if ready {
        mark_produced();
    }
}

/// RAII guard for one iteration of a component main loop.
///
/// This is the single primitive that makes the two safety-critical
/// per-iteration invariants **impossible to forget**, regardless of loop
/// shape (sync poll, async source, or engine superloop):
///
/// - **Liveness:** [`main_loop_ping`] fires on `Drop` — even on early
///   `return`/`continue`/`?`/panic. A loop that holds a `Tick` cannot go
///   watchdog-blind.
/// - **Readiness:** defaults to `false` (fail-safe). Call [`Tick::produced`]
///   only when the iteration published fresh output. Forgetting means the
///   supervisor sees `ready=0` and escalates — it never silently masks a
///   stalled component.
///
/// Synchronous components get this for free via `mana_component::run`.
/// Bespoke loops (async ingest, the inference engine superloop) construct
/// a `Tick` at the top of each iteration and call [`Tick::produced`] on the
/// success path:
///
/// ```ignore
/// loop {
///     if mana_pulse::is_shutdown_requested() { break; }
///     let mut tick = mana_pulse::Tick::begin();
///     // ... do work ...
///     if published { tick.produced(); }
///     // tick drops here → main_loop_ping() (+ mark_produced() if produced)
/// }
/// ```
///
/// Liveness (the ping) fires unconditionally on `Drop`; readiness
/// ([`mark_produced`]) only when [`Tick::produced`] was called. Both are
/// freshness signals — see [`mark_produced`] and [`main_loop_ping`].
#[must_use = "hold the Tick for the whole loop iteration; dropping it pings the watchdog and reports readiness"]
pub struct Tick {
    produced: bool,
}

impl Tick {
    /// Begin one loop iteration.
    ///
    /// Liveness ([`main_loop_ping`]) fires unconditionally on `Drop`, even on
    /// early return/`?`/panic, so a loop holding a `Tick` can never go
    /// watchdog-blind. Readiness defaults to `false` — call [`Tick::produced`]
    /// only when the iteration published fresh output.
    pub fn begin() -> Self {
        Self { produced: false }
    }

    /// Mark this iteration as having produced fresh output.
    ///
    /// Sets the readiness signal that keeps [`crate::snapshot`] reporting
    /// `ready = 1`. Forgetting this means the supervisor sees `ready = 0`
    /// and escalates — it never silently masks a stalled component.
    pub fn produced(&mut self) {
        self.produced = true;
    }
}

impl Drop for Tick {
    fn drop(&mut self) {
        if self.produced {
            mark_produced();
        }
        main_loop_ping();
    }
}
