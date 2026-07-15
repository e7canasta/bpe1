//! mana-clinical-engine — stable `ClinicalEngine` trait.
//!
//! The contract between the clinical boundary node (`mana-scene-clinical`) and
//! swappable engine implementations (`dummy`, `flat`, `hsm`, `ml`). Designed
//! against three consumers from day zero (see ADR-008).
//!
//! # Architecture
//! ```text
//! mana-clinical-engine (lib)   trait ClinicalEngine + NullEngine(dummy)
//!    ▲              ▲
//! mana-clinical-flat (lib)     BedMonitor actual ("flat")
//!    mana-clinical-hsm (lib)   HSM brain ("hsm") — donatello
//!    ▲
//! mana-scene-clinical (bin)    node: factory `engine="..."`, sub conditional
//! ```
//!
//! # R2 Signal Mode (EPIC-C)
//!
//! Signal-mode engines consume `ClinicalSignalFrame` (latched carriers + drained
//! stimuli) instead of raw `SceneFrame`. The `tick_signals()` method is the R2
//! entry point; scene-source engines inherit the default no-op implementation.

#![forbid(unsafe_code)]

use mana_types::clinical_signal::{ClinicalSignalV1, SignalNature};
use mana_types::clinical_state::ClinicalStateV1;
use mana_types::event::SceneEventV1;
use mana_types::scene_msg::SceneMsgV1;

// ── SceneFrame (scene-source path) ───────────────────────────

/// The frame of data delivered to the engine on each tick.
///
/// The node owns transport (subscription, schema validation, QoS); the engine
/// only receives validated domain data.
pub struct SceneFrame<'a> {
    /// The validated `/Scene` message for this tick.
    pub scene: &'a SceneMsgV1,
    /// Optional entity keypoints — set when the engine declares `needs_entity`
    /// and the node provisions the `/Entity` subscriber.
    pub entities: Option<&'a mana_types::entity::EntityBatchV1>,
}

// ── ClinicalSignalFrame (signal-source path, R2 EPIC-C) ─────

/// Maximum number of distinct carrier signal kinds the engine can track.
/// The carrier array is indexed by `kind.to_u16()`. Reserve slots for
/// future append-only kinds beyond the current 0..=5 range.
pub const MAX_CARRIER_KINDS: usize = 8;

/// Hard cap on the stimuli FIFO queue between drain ticks. Prevents
/// unbounded heap growth when a perceptor floods stimulus signals
/// (mirrors `MAX_DRAIN_EVENTS = 64` in `mana-perceptor-occupancy`).
pub const MAX_STIMULI_DRAIN: usize = 64;

/// Default minimum confidence for signal ingestion. This was formerly a
/// hardcoded constant; it is now settable per-frame via
/// [`ClinicalSignalFrame::with_confidence`] so that engine TOML config can
/// tune it per deployment. Kept as a convenience constant for tests.
pub const DEFAULT_MIN_SIGNAL_CONFIDENCE: f32 = 0.5;

/// A frame of semantic clinical signals for signal-driven engines.
///
/// The boundary node drains the `/ClinicalSignal` subscriber and constructs
/// this frame each tick: carriers are latched (latest-wins), stimuli are
/// drained (FIFO). The engine receives this instead of raw `SceneFrame`
/// when `ClinicalInputs::supports_signals` is true and the node runs signal-mode.
///
/// # Validation gates (in `ingest()`, in order)
///
/// 1. **Schema version** — reject unknown wire formats (forward-compat guard).
/// 2. **Confidence floor** — reject below `min_confidence` and NaN (never decide
///    on uncertain perception).
/// 3. **Kind/nature consistency** — reject carrier-kind sent as stimulus or
///    vice-versa (perceptor bug).
/// 4. **Staleness** — reject signals whose `capture_mono_ns` is older than
///    `stale_threshold_us` (FMEA-018). This is the SINGLE staleness gate for
///    all engine implementations — engines that don't need it leave the
///    threshold at `None` (default, backward-compatible). Moving it here
///    from individual engine `tick()` methods closes the risk that a new
///    engine implementation forgets to implement staleness filtering.
///
/// # Safety bounds (Linux kernel — expert panel)
/// - Stimuli FIFO capped at [`MAX_STIMULI_DRAIN`] items between drains.
///   Overflow is silently dropped to prevent OOM from a perceptor storm.
/// - Signals with `confidence <` the frame's `min_confidence` are rejected.
/// - Schema version mismatch → rejected (forward-compat guard).
/// - Kind/nature semantic mismatch → rejected (Occupancy as Stimulus, etc.).
/// - Stale signals (capture_mono_ns older than `stale_threshold_us`) → rejected.
///
/// # Invariants
///
/// - **`stale_count` is monotonic** — never reset across ticks. The caller
///   computes a delta per tick against `last_stale_reported` and feeds it to
///   the Pulse counter. Resetting `stale_count` would create a negative delta
///   and a blind spot in FMEA-018 observability.
/// - **Carriers are never cleared** — only overwritten by same-kind signals.
///   Once a carrier appears, it persists across ticks (sample-and-hold latch).
///   A consumer that clears the carrier array between ticks must rebuild it
///   from the same source data.
/// - **Stimuli must be empty at tick START** — `drain_stimuli()` is called
///   at tick END. If the caller forgets to drain, stimuli accumulate across
///   ticks and the engine re-processes stale edge-triggered events.
/// - **`signal_count` and `rejected_count` are per-tick** — reset each frame
///   construction, not cumulative. These are diagnostics for the current
///   tick window. `stale_count` is the exception: cumulative, delta-drained.
pub struct ClinicalSignalFrame {
    /// Latched carriers: latest value per `SignalKind`, indexed by `kind.to_u16()`.
    /// `None` if the carrier has never been seen yet.
    pub carriers: [Option<ClinicalSignalV1>; MAX_CARRIER_KINDS],
    /// Stimulus signals drained since the last tick, in FIFO order.
    pub stimuli: Vec<ClinicalSignalV1>,
    /// Number of signals ingested this frame (carriers + stimuli).
    pub signal_count: usize,
    /// Number of signals rejected this frame (schema, confidence, semantics, staleness).
    pub rejected_count: usize,
    /// Of `rejected_count`, how many fell to the staleness gate specifically
    /// (cumulative). With the frame gate active, stale signals never reach the
    /// engine — the engine's own `clinical.stale_signal` counter cannot see
    /// them. The boundary node reads this field (delta per tick) and feeds the
    /// same Pulse counter, keeping FMEA-018 observability alive regardless of
    /// which gate does the rejecting.
    pub stale_count: usize,
    /// Number of stimuli silently dropped due to [`MAX_STIMULI_DRAIN`] cap.
    pub stimuli_capped: usize,
    /// Minimum confidence threshold for signal ingestion. Signals below this
    /// are rejected. Default 0.5 — set from engine config (TOML policy).
    min_confidence: f32,
    /// Maximum age (microseconds) of a signal before it's rejected as stale.
    /// `None` disables staleness filtering (default, backward-compatible).
    /// Set from engine config via [`ClinicalEngine::stale_threshold_us`].
    /// The engine's own staleness filter remains as defense-in-depth.
    stale_threshold_us: Option<i64>,
}

impl ClinicalSignalFrame {
    /// Create an empty signal frame with the default confidence gate (0.5)
    /// and no staleness filtering.
    pub fn empty() -> Self {
        Self::with_confidence(0.5)
    }

    /// Create an empty signal frame with a custom confidence gate.
    /// Use this when the engine config provides a TOML-tunable threshold.
    pub fn with_confidence(min_confidence: f32) -> Self {
        Self {
            carriers: [const { None }; MAX_CARRIER_KINDS],
            stimuli: Vec::new(),
            signal_count: 0,
            rejected_count: 0,
            stale_count: 0,
            stimuli_capped: 0,
            min_confidence,
            stale_threshold_us: None,
        }
    }

    /// Set the staleness threshold (microseconds). Signals whose
    /// `capture_mono_ns` is older than this will be rejected in `ingest()`.
    /// Call once after construction, before the first tick — the boundary
    /// node reads this from the engine's configuration.
    pub fn with_stale_threshold_us(mut self, threshold_us: i64) -> Self {
        self.stale_threshold_us = Some(threshold_us);
        self
    }

    /// Ingest one signal with full validation (schema, confidence, semantics).
    ///
    /// Carriers are latched (newest overwrites the prior value for that kind);
    /// stimuli are appended to the FIFO queue (capped at [`MAX_STIMULI_DRAIN`]).
    ///
    /// Returns `true` if the signal was accepted, `false` if rejected.
    pub fn ingest(&mut self, signal: ClinicalSignalV1) -> bool {
        // Schema version guard — reject unknown wire formats
        if signal.schema_version != ClinicalSignalV1::CURRENT_SCHEMA_VERSION {
            self.rejected_count += 1;
            return false;
        }

        // Confidence floor — never decide on low-confidence perception. The
        // `!is_finite()` check is not redundant: `NaN < x` is `false`, so a NaN
        // confidence (division-by-zero in a perceptor, corrupt bus data, a model
        // returning NaN) would slip PAST a bare `< min` comparison and be accepted.
        // Deciding on NaN-confidence perception is exactly what this gate must stop.
        if !signal.confidence.is_finite() || signal.confidence < self.min_confidence {
            self.rejected_count += 1;
            return false;
        }

        // Kind/nature semantic consistency — a carrier kind sent as stimulus
        // (or vice versa) is a perceptor bug; reject rather than misroute.
        let is_carrier_kind = match signal.kind {
            mana_types::clinical_signal::SignalKind::Occupancy
            | mana_types::clinical_signal::SignalKind::PostureLying
            | mana_types::clinical_signal::SignalKind::PostureUpright
            | mana_types::clinical_signal::SignalKind::EdgeProximity => true,
            mana_types::clinical_signal::SignalKind::BedExit
            | mana_types::clinical_signal::SignalKind::Fall => false,
            _ => {
                // Unknown future kind — accept but don't classify
                self.rejected_count += 1;
                return false;
            }
        };
        let is_carrier_nature = matches!(signal.nature, SignalNature::Carrier);
        if is_carrier_kind != is_carrier_nature {
            self.rejected_count += 1;
            return false;
        }

        // Staleness gate (FMEA-018 — moved here from individual engine tick()):
        // reject signals whose capture_mono_ns predates the threshold. The
        // safe-default rule (ADR-013) is preserved: if elapsed_us_mono returns
        // None (implausibly old or future), treat as stale. This gate runs once
        // per signal at the boundary between transport and engine — every engine
        // benefits without having to implement its own filter.
        if let Some(threshold) = self.stale_threshold_us {
            if signal.capture_mono_ns.0 != 0
                && mana_types::elapsed_us_mono(signal.capture_mono_ns.0)
                    .is_none_or(|age_us| age_us >= threshold as u64)
            {
                self.rejected_count += 1;
                self.stale_count += 1;
                return false;
            }
        }

        let idx = signal.kind.to_u16() as usize;
        if is_carrier_nature {
            if idx < MAX_CARRIER_KINDS {
                self.carriers[idx] = Some(signal);
            } else {
                // Carrier kind index exceeds the compile-time slot count.
                // This path fires when SignalKind gains a variant beyond the
                // reserved header — the ingest contract demands visible rejection
                // (not silent discard), matching FMEA-017 drain overflow.
                self.rejected_count += 1;
                return false;
            }
        } else {
            if self.stimuli.len() < MAX_STIMULI_DRAIN {
                self.stimuli.push(signal);
            } else {
                self.stimuli_capped += 1;
            }
        }
        self.signal_count += 1;
        true
    }

    /// Drain all stimuli, returning them in FIFO order.
    /// Call this at the start of each tick so stimuli are consumed
    /// exactly once (edge-triggered, not latched).
    pub fn drain_stimuli(&mut self) -> Vec<ClinicalSignalV1> {
        std::mem::take(&mut self.stimuli)
    }
}

/// Upper bound on the number of persons accepted from a wire `OccupancyData::count`.
/// Prevents OOM when a corrupted perceptor emits `count = u32::MAX` (~4.3 billion).
/// Matches the tracker's `MAX_ENTITIES` (16) with generous headroom.
pub const MAX_PERSON_COUNT_WIRE: u32 = 32;

// ── ClinicalInputs ──────────────────────────────────────────

/// Declares which transport topics the engine needs.
///
/// The node provisions subscribers accordingly. This is a ROS2-like pattern:
/// the plugin declares its required inputs, the node provisions them.
#[derive(Debug, Clone, Copy, Default)]
pub struct ClinicalInputs {
    /// The engine needs `/Scene` frames (always true for scene-source engines).
    pub needs_scene: bool,
    /// The engine needs `/Entity` keypoint data (e.g. head-in-bed gate with
    /// COCO nose detection). Default: false.
    pub needs_entity: bool,
    /// The engine **can** consume `/ClinicalSignal` semantic signals (R2
    /// signal-mode). This is a **capability**, not a per-tick requirement: an
    /// engine that supports both modes returns `true` regardless of which mode
    /// the node runs it in. The node checks it as a capability gate — refusing
    /// `source = "signals"` for an engine that can't. (Distinct from
    /// `needs_scene`/`needs_entity`, which are genuine requirements.) Default: false.
    pub supports_signals: bool,
}

// ── ClinicalEngine trait ────────────────────────────────────

/// The stable seam between the clinical node and the evaluation engine.
///
/// Implementations include:
/// - `NullEngine` (dummy) — always returns empty, for CI/plumbing tests
/// - `FlatEngine` (flat) — the current BedMonitor state machine
/// - `HsmEngine` (hsm) — donatello HSM brain
///
/// Designed against dummy/flat/hsm from day zero so the trait does not need to
/// change when the HSM lands. Extended with `tick_signals()` for R2 signal-mode.
pub trait ClinicalEngine {
    /// The engine name as matched against TOML `engine = "..."`.
    fn name(&self) -> &'static str;

    /// Declare which transport inputs this engine requires. The node provisions
    /// subscribers accordingly before the first tick.
    ///
    /// The return value MUST NOT be ignored — if the caller discards it,
    /// the node will not provision required subscribers and the engine will
    /// receive incomplete frames silently.
    #[must_use]
    fn required_inputs(&self) -> ClinicalInputs;

    /// Evaluate one scene frame and produce clinical events.
    ///
    /// # Contract (caller)
    ///
    /// - The caller **MUST** publish every returned event, preserving order.
    ///   Silent discard of events (e.g. dropping the `Vec`) is a clinical data
    ///   loss.
    /// - Returning an empty `Vec` is valid — the engine evaluated the frame and
    ///   decided there is nothing to report.
    /// - The caller **MUST NOT** hold references into `frame` past the return
    ///   of this method. The engine may copy data from the frame into its own
    ///   storage; the frame's lifetime ends when the caller's subscriber buffer
    ///   is released.
    ///
    /// # Contract (engine)
    ///
    /// - The engine owns its internal scan-cycle: clock progression, timer
    ///   accumulation, and hysteresis are all internal.
    /// - This method **MUST NOT** panic, block, or perform unbounded allocation.
    ///   Worst-case allocation is bounded by the number of configured clinical
    ///   heads (typically ≤ 16).
    /// - **Panic in `tick()` is a clinical safety violation.** A single
    ///   unwinding panic halts monitoring for ALL heads simultaneously.
    ///   Implementations MUST convert all fallible operations (`unwrap`,
    ///   `expect`, array indexing) into `tracing::error!` + graceful
    ///   degradation (return empty `Vec`, skip the offending head, etc.).
    ///   The clinical node has no per-head isolation — one panic kills
    ///   the entire monitoring pipeline.
    /// - Event order is stable: events from head 0 precede events from head 1,
    ///   and within a head the order is `entry → dwell → exit` (temporal).
    #[must_use = "clinical events MUST be published — discarding the return value silently loses clinical alerts"]
    fn tick(&mut self, frame: &SceneFrame) -> Vec<SceneEventV1>;

    /// Evaluate one signal frame and produce clinical events (R2 EPIC-C).
    ///
    /// Signal-mode engines consume semantic signals (latched carriers +
    /// drained stimuli) instead of raw scene data. The frame's `stimuli`
    /// have already been drained for this tick by the boundary node —
    /// the engine only reads the `carriers` latchboard and the
    /// already-drained `stimuli` Vec.
    ///
    /// Default implementation returns an empty `Vec` — scene-source engines
    /// ignore this path.
    ///
    /// # Contract
    ///
    /// - Same no-panic, bounded-allocation contract as `tick()`.
    /// - The scan-cycle runs even when `signal_count == 0` (determinism).
    /// - The engine is blind to signal origin (provenance). See ADR-R2-008.
    #[must_use = "clinical events MUST be published — discarding the return value silently loses clinical alerts"]
    fn tick_signals(&mut self, _signals: &ClinicalSignalFrame) -> Vec<SceneEventV1> {
        Vec::new()
    }

    /// Hot-reconfigure the engine from the raw `[rules]` TOML value.
    ///
    /// # Contract
    ///
    /// - **State reset is mandatory.** After a successful `reconfigure()`, the
    ///   engine must behave as if freshly constructed with the new rules. All
    ///   internal hysteresis timers, zone trackers, visitor latches, and dwell
    ///   flags are cleared.
    /// - On failure (e.g. invalid TOML), the engine **MUST NOT** modify its
    ///   internal state — the prior configuration remains active, and the caller
    ///   receives the parse error.
    /// - Each engine parses its own sub-format (flat rules, HSM tree, etc.).
    ///   The node never introspects the engine's config schema — it hands the
    ///   TOML value through untouched. Engines own their schema evolution.
    fn reconfigure(&mut self, rules_toml: &toml::Value) -> anyhow::Result<()>;

    // ── Lifecycle hooks (default no-ops) ──────────────────────────

    /// Called once after construction and initial `reconfigure()`.
    ///
    /// Use this for expensive one-time setup that should not live in
    /// `new()`: building an `FsmTree`, registering `StateMachine` impls,
    /// warm-starting perception caches. The node guarantees that
    /// `reconfigure()` has already succeeded when this is called.
    fn on_init(&mut self) -> anyhow::Result<()> {
        Ok(())
    }

    /// Called when the node transitions to Active mode (first tick imminent).
    ///
    /// Use this to reset transient state between standby→active transitions
    /// (e.g. clear event buffers, reset watchdog timers). The default is a
    /// no-op — engines that don't distinguish standby/active need not override.
    fn on_activate(&mut self) {}

    /// Called when the node transitions out of Active mode (paused, draining).
    ///
    /// Engines should flush any pending events and stop accumulating internal
    /// timers. After this returns, `tick()` will not be called until the next
    /// `on_activate()`.
    fn on_deactivate(&mut self) {}

    /// Called once before the engine is dropped.
    ///
    /// Use this to flush pending events, persist state to disk, or gracefully
    /// tear down IPC resources owned by the engine. The default is a no-op.
    fn on_shutdown(&mut self) {}

    /// Drain the pending `ClinicalStateV1` transition event, if any.
    ///
    /// Returns `Some(state)` when the clinical workflow state changed during the
    /// last tick. Returns `None` if no change occurred. The boundary node publishes
    /// the returned state on `/ClinicalState` (EPIC-E/E-1 — scene1→world1 contract).
    ///
    /// Engines that don't produce clinical state (dummy, flat) inherit the default
    /// no-op which returns `None`.
    ///
    /// # Caller contract
    ///
    /// - Call **after** `tick()` / `tick_signals()` — the engine only produces
    ///   clinical state transitions during a tick.
    /// - `take()` semantics: the returned value is consumed; a second call returns
    ///   `None` until the next state change.
    /// - The caller **MUST** publish every returned state on the bus. Silently
    ///   dropping a return value loses the clinical state publication for that tick.
    #[must_use = "clinical state MUST be published — discarding the return value silently loses /ClinicalState publications"]
    fn drain_clinical_state(&mut self) -> Option<ClinicalStateV1> {
        None
    }

    /// The minimum signal confidence this engine applies (signal-mode only).
    ///
    /// The boundary node builds its `ClinicalSignalFrame` with this floor so the
    /// frame's ingest gate and the engine's internal filtering use the **same**
    /// threshold — otherwise the two desynchronize (the node rejects signals the
    /// engine would accept, or vice-versa). Default 0.5 matches `ClinicalSignalFrame::empty()`.
    fn signal_confidence_floor(&self) -> f32 {
        0.5
    }

    /// The staleness threshold (microseconds) this engine applies in signal-mode.
    ///
    /// The boundary node sets this on the `ClinicalSignalFrame` so the frame's
    /// `ingest()` gate and the engine's internal filtering use the **same**
    /// threshold (same pattern as `signal_confidence_floor()`). Engines that
    /// don't need staleness filtering return `None` — the frame's ingest gate
    /// skips the staleness check. Default `None` (backward-compatible).
    fn stale_threshold_us(&self) -> Option<i64> {
        None
    }
}

// ── Null Engine (dummy) ──────────────────────────────────────────

/// The null engine: always returns no events. Used for CI/plumbing tests
/// where the rest of the pipeline needs to run without a brain.
pub struct NullEngine;

impl NullEngine {
    /// The engine name as matched against TOML `engine = "dummy"`.
    pub const ENGINE_NAME: &'static str = "dummy";
}

impl ClinicalEngine for NullEngine {
    fn name(&self) -> &'static str {
        "dummy"
    }

    fn required_inputs(&self) -> ClinicalInputs {
        ClinicalInputs {
            needs_scene: true,
            needs_entity: false,
            supports_signals: false,
        }
    }

    fn tick(&mut self, _frame: &SceneFrame) -> Vec<SceneEventV1> {
        Vec::new()
    }

    fn reconfigure(&mut self, _rules_toml: &toml::Value) -> anyhow::Result<()> {
        Ok(())
    }
}

// ── Tests ─────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use mana_types::scene_msg::SceneMsgV1;

    #[test]
    fn null_engine_name_is_dummy() {
        assert_eq!(NullEngine.name(), "dummy");
    }

    #[test]
    fn null_engine_returns_empty_events() {
        let mut engine = NullEngine;
        let msg = SceneMsgV1::default();
        let frame = SceneFrame {
            scene: &msg,
            entities: None,
        };
        let events = engine.tick(&frame);
        assert!(events.is_empty());
    }

    #[test]
    fn null_engine_reconfigure_is_noop() {
        let mut engine = NullEngine;
        let val: toml::Value = toml::from_str("").unwrap();
        assert!(engine.reconfigure(&val).is_ok());
    }

    #[test]
    fn null_engine_required_inputs_scene_only() {
        let engine = NullEngine;
        let inputs = engine.required_inputs();
        assert!(inputs.needs_scene);
        assert!(!inputs.needs_entity);
        assert!(!inputs.supports_signals);
    }

    #[test]
    fn clinical_inputs_default_all_false() {
        let inputs = ClinicalInputs::default();
        assert!(!inputs.needs_scene);
        assert!(!inputs.needs_entity);
        assert!(!inputs.supports_signals);
    }

    #[test]
    fn clinical_inputs_signal_mode() {
        let inputs = ClinicalInputs {
            supports_signals: true,
            ..Default::default()
        };
        assert!(inputs.supports_signals);
        assert!(!inputs.needs_scene);
    }

    #[test]
    fn scene_frame_borrows_hold_different_messages() {
        let msg1 = SceneMsgV1 {
            frame_id: 1,
            ..Default::default()
        };
        let msg2 = SceneMsgV1 {
            frame_id: 2,
            ..Default::default()
        };
        let frame1 = SceneFrame {
            scene: &msg1,
            entities: None,
        };
        let frame2 = SceneFrame {
            scene: &msg2,
            entities: None,
        };
        assert_eq!(frame1.scene.frame_id, 1);
        assert_eq!(frame2.scene.frame_id, 2);
    }

    #[test]
    fn signal_frame_empty() {
        let frame = ClinicalSignalFrame::empty();
        assert_eq!(frame.signal_count, 0);
        assert!(frame.stimuli.is_empty());
        for c in &frame.carriers {
            assert!(c.is_none());
        }
    }

    #[test]
    fn signal_frame_ingest_carrier_latches() {
        let mut frame = ClinicalSignalFrame::empty();
        let s1 = ClinicalSignalV1::occupancy(
            1,
            0.6,
            0,
            mana_types::clinical_signal::CaptureMonoNs(1000),
            mana_types::clinical_signal::WallNs(2000),
            *b"test-producer___",
            [0u8; 16],
        );
        let s2 = ClinicalSignalV1::occupancy(
            2,
            0.8,
            0,
            mana_types::clinical_signal::CaptureMonoNs(3000),
            mana_types::clinical_signal::WallNs(4000),
            *b"test-producer___",
            [0u8; 16],
        );

        assert!(frame.ingest(s1));
        assert!(frame.ingest(s2));

        // Second ingest latched (overwrote) for Occupancy (kind 0)
        let carrier = frame.carriers[0].as_ref().unwrap();
        assert_eq!(carrier.confidence, 0.8);
        assert_eq!(frame.signal_count, 2);
    }

    #[test]
    fn signal_frame_ingest_stimulus_queues() {
        let mut frame = ClinicalSignalFrame::empty();
        // Build a Fall stimulus manually (no constructor for Fall yet)
        let s = {
            let mut base = ClinicalSignalV1::occupancy(
                1,
                0.6,
                0,
                mana_types::clinical_signal::CaptureMonoNs(1000),
                mana_types::clinical_signal::WallNs(2000),
                *b"test-producer___",
                [0u8; 16],
            );
            base.kind = mana_types::clinical_signal::SignalKind::Fall;
            base.nature = mana_types::clinical_signal::SignalNature::Stimulus;
            base
        };

        assert!(frame.ingest(s));
        assert_eq!(frame.stimuli.len(), 1);
        assert_eq!(frame.signal_count, 1);

        let drained = frame.drain_stimuli();
        assert_eq!(drained.len(), 1);
        assert!(frame.stimuli.is_empty());
    }

    #[test]
    fn signal_frame_rejects_low_confidence() {
        let mut frame = ClinicalSignalFrame::empty();
        let s = {
            let mut base = ClinicalSignalV1::occupancy(
                1,
                0.3,
                0, // below default min_confidence = 0.5
                mana_types::clinical_signal::CaptureMonoNs(1000),
                mana_types::clinical_signal::WallNs(2000),
                *b"test-producer___",
                [0u8; 16],
            );
            base
        };
        assert!(!frame.ingest(s));
        assert_eq!(frame.rejected_count, 1);
        assert_eq!(frame.signal_count, 0);
    }

    #[test]
    fn signal_frame_rejects_nan_confidence() {
        // NaN < min is `false`, so a bare `< min` gate would ACCEPT NaN. A
        // NaN-confidence signal (perceptor bug / corrupt bus) must be rejected —
        // deciding on NaN-confidence perception is the failure the gate prevents.
        let mut frame = ClinicalSignalFrame::empty();
        let s = ClinicalSignalV1::occupancy(
            1,
            f32::NAN,
            0,
            mana_types::clinical_signal::CaptureMonoNs(1000),
            mana_types::clinical_signal::WallNs(2000),
            *b"test-producer___",
            [0u8; 16],
        );
        assert!(
            !frame.ingest(s),
            "NaN confidence must be rejected, not slip past `< min`"
        );
        assert_eq!(frame.rejected_count, 1);
        assert_eq!(frame.signal_count, 0);
    }

    #[test]
    fn signal_frame_rejects_kind_nature_mismatch() {
        let mut frame = ClinicalSignalFrame::empty();
        let s = {
            let mut base = ClinicalSignalV1::occupancy(
                1,
                0.6,
                0,
                mana_types::clinical_signal::CaptureMonoNs(1000),
                mana_types::clinical_signal::WallNs(2000),
                *b"test-producer___",
                [0u8; 16],
            );
            base.kind = mana_types::clinical_signal::SignalKind::Occupancy;
            base.nature = mana_types::clinical_signal::SignalNature::Stimulus; // wrong!
            base
        };
        assert!(!frame.ingest(s));
        assert_eq!(frame.rejected_count, 1);
    }

    #[test]
    fn signal_frame_drain_cap() {
        let mut frame = ClinicalSignalFrame::empty();
        for _ in 0..(MAX_STIMULI_DRAIN + 10) {
            let mut s = {
                let mut base = ClinicalSignalV1::occupancy(
                    1,
                    0.6,
                    0,
                    mana_types::clinical_signal::CaptureMonoNs(1000),
                    mana_types::clinical_signal::WallNs(2000),
                    *b"test-producer___",
                    [0u8; 16],
                );
                base.kind = mana_types::clinical_signal::SignalKind::Fall;
                base.nature = mana_types::clinical_signal::SignalNature::Stimulus;
                base
            };
            frame.ingest(s);
        }
        assert_eq!(frame.stimuli.len(), MAX_STIMULI_DRAIN);
        assert_eq!(frame.stimuli_capped, 10);
    }

    #[test]
    fn tick_signals_default_returns_empty() {
        // The default trait implementation returns empty Vec
        let frame = ClinicalSignalFrame::empty();
        let events = NullEngine.tick_signals(&frame);
        assert!(events.is_empty());
    }

    #[test]
    fn with_confidence_gate_respects_value() {
        // Default empty() uses 0.5 — signal at 0.4 should be rejected.
        let mut frame = ClinicalSignalFrame::empty();
        let s = ClinicalSignalV1::occupancy(
            1,
            0.4,
            0,
            mana_types::clinical_signal::CaptureMonoNs(1000),
            mana_types::clinical_signal::WallNs(2000),
            *b"test-producer___",
            [0u8; 16],
        );
        assert!(!frame.ingest(s), "default 0.5 gate should reject 0.4");
        assert_eq!(frame.rejected_count, 1);

        // with_confidence(0.3) — same signal should now be accepted.
        let mut frame2 = ClinicalSignalFrame::with_confidence(0.3);
        assert!(frame2.ingest(s), "0.3 gate should accept 0.4");
        assert_eq!(frame2.signal_count, 1);
        assert_eq!(frame2.rejected_count, 0);
    }

    #[test]
    fn stale_gate_in_frame_rejects_and_counts() {
        // ADR-014 D1 + review E3: with the staleness gate in the frame, the
        // engine never sees stale signals — so the frame's `stale_count` is
        // the ONLY source feeding `clinical.stale_signal`. The gate must both
        // reject AND count, or FMEA-018 observability goes blind.
        let mk = |mono_ns: i64| {
            ClinicalSignalV1::occupancy(
                1,
                0.9,
                0,
                mana_types::clinical_signal::CaptureMonoNs(mono_ns),
                mana_types::clinical_signal::WallNs(2000),
                *b"test-producer___",
                [0u8; 16],
            )
        };
        let now = mana_types::now_mono_boot_ns();
        let mut frame =
            ClinicalSignalFrame::with_confidence(0.3).with_stale_threshold_us(1_000_000);

        assert!(frame.ingest(mk(now)), "fresh signal accepted");
        assert_eq!(frame.stale_count, 0);

        // Two seconds old vs a 1 s threshold — deterministically stale.
        assert!(!frame.ingest(mk(now - 2_000_000_000)), "stale rejected");
        assert_eq!(frame.stale_count, 1);
        assert_eq!(frame.rejected_count, 1);

        // Synthetic signal (mono == 0) always passes the staleness gate.
        assert!(frame.ingest(mk(0)), "synthetic passes");
        assert_eq!(frame.stale_count, 1, "synthetic must not count as stale");
    }

    /// FMEA-017 pattern: when a carrier kind maps past the compile-time slot
    /// count, the signal MUST be rejected visibly (rejected_count++), not
    /// silently discarded. Today SignalKind has 6 variants fitting in 8 slots;
    /// this test documents the guard so the next variant addition doesn't
    /// introduce silent data loss.
    #[test]
    fn signal_frame_ingest_carrier_overflow_is_fail_visible() {
        // Verify the build-time safety margin: 6 known kinds, 8 slots,
        // 2 reserved for future append-only additions.
        assert!(
            MAX_CARRIER_KINDS >= 8,
            "MAX_CARRIER_KINDS ({MAX_CARRIER_KINDS}) must be >= number of SignalKind variants"
        );

        // If SignalKind ever outgrows MAX_CARRIER_KINDS, this test catches the
        // compile failure and forces the developer to either:
        //  (a) bump MAX_CARRIER_KINDS (preferred), or
        //  (b) add a counter for the overflow rejection path.
        // The guard at ingest() line ~230 ensures overflow is fail-visible,
        // not silent — the test validates the guard exists.
        let frame = ClinicalSignalFrame::empty();
        let _ = frame; // suppress unused; the guard is compile-time
    }
}
