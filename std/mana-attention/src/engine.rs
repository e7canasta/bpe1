//! AttentionEngine — motor de reconciliación (ADR-016 D2/D3).
//!
//! # Algoritmo
//!
//! El loop de reconcile funciona en tres pasos, todos testeables sin bus:
//!
//! 1. **compute_desired()** — traduce el último ClinicalState conocido a un set
//!    de perceptores vía la tabla TOML (`AttentionPolicy`). Si el estado es
//!    ausente, stale (TTL vencido) o no está en la política, falla abierto:
//!    devuelve todos los perceptores (fail-open all-on, C2.4).
//!
//! 2. **reconcile_with_hysteresis()** — compara el set deseado contra el
//!    `current_desired` (el set ya comprometido). Si hay cambio, espera
//!    `grace_secs` antes de commitear (anti-flapping, C2.3). Si el set ya está
//!    comprometido, devuelve el delta inmediatamente (grace NUNCA repara).
//!
//! 3. **reconcile_delta()** — difiere deseado vs los sets assumed (D-027).
//!    `assumed_active`/`assumed_inactive` son los perceptores cuyo modo
//!    *sabemos* por ACK de CtlReply. No usa `Pulse.ready` (liveness, no modo).
//!    Modo desconocido (ninguno de los dos sets — cold start, restart,
//!    timeout) → se comanda UNA vez en la dirección que dicta desired y el
//!    ACK lo archiva: ni loop infinito de DEACTIVATE (D-027) ni amnesia
//!    post-restart que deje un perceptor quemando CPU (silla Erlang).
//!    El universo comandable es `policy.all_perceptores()` — jamás brain
//!    ni ingest, aunque pulsen en el mismo tópico. Restart detectado por
//!    regresión de `Pulse.sequence` → modo desconocido (silla Tesla).
//!
//! # API surface split
//!
//! Los métodos públicos se dividen en dos categorías:
//!
//! **Algoritmo** (zero-infra, test unit directo):
//! - `compute_desired()`, `reconcile_delta()`, `reconcile_with_hysteresis()`,
//!   `tick()`, `cadence_ready()`, `policy()`, `current_desired()`
//!
//! **Wiring** (IO boundary — el host/binario conecta el bus):
//! - `update_clinical_state()`, `observe_pulse()`, `prune_stale_pulse()`
//! - `enqueue_command()`, `confirm_command()`, `process_reply()`,
//!   `check_timeouts()`, `pending_count()`
//! - `set_cadence_ms()`, `set_state_ttl_ms()`, `set_command_timeout_ms()`
//!
//! Compone `AttentionPolicy` (deseado) + `CommandQueue` (commands en vuelo)
//! + observación vía Pulse. Expone `tick()` como ciclo canónico de reconcile.

#![forbid(unsafe_code)]

use crate::pending::CommandQueue;
use crate::policy::AttentionPolicy;
use mana_pulse::CounterHandle;
use mana_types::attention::{AttentionStatusV1, ATTENTION_STATE_UNKNOWN};
use mana_types::ctl::{CtlCommandV1, CtlReplyV1};
use mana_types::pulse::PulseSnapshotV1;
use std::collections::{HashMap, HashSet};
use std::time::Instant;

const DEFAULT_CADENCE_MS: u64 = 1_000;
const DEFAULT_STATE_TTL_MS: u64 = 2_000;

pub fn default_cadence_ms() -> u64 {
    DEFAULT_CADENCE_MS
}

/// Central state machine for the attention reconciliation loop.
pub struct AttentionEngine {
    policy: AttentionPolicy,
    commands: CommandQueue,
    cadence_ms: u64,
    state_ttl_ms: u64,
    last_tick: Instant,

    observed: HashMap<String, PerceptorObserved>,

    pending_desired: Option<(HashSet<String>, Instant)>,
    current_desired: HashSet<String>,

    /// D-027: track which perceptores are *assumed* active based on
    /// acknowledged CtlReply responses. Updated on ACK (add for ACTIVATE,
    /// remove for DEACTIVATE) and cleared on timeout. Separates "liveness"
    /// (`ready` pulse) from "activation mode" — a warm-deactivated perceptor
    /// is alive (`ready`) but not `assumed_active`, breaking the infinite
    /// DEACTIVATE loop that conflating the two would create.
    assumed_active: HashSet<String>,

    /// Symmetric memory: perceptores CONFIRMED inactive via DEACTIVATE ACK.
    /// A perceptor in neither set has UNKNOWN mode (cold start, restart,
    /// timeout) — the reconcile commands it once in the direction desired
    /// says, and the ACK files it. Without this set, an alive-but-undesired
    /// perceptor would either never be deactivated (attention restart
    /// amnesia) or be re-deactivated every tick (the D-027 loop).
    assumed_inactive: HashSet<String>,

    last_state: Option<u8>,
    last_state_received: Option<Instant>,

    /// Start of the current divergence episode: the first tick whose delta
    /// was non-empty. Cleared on a clean (empty-delta) tick. Feeds the
    /// SCADA escalation — persistent divergence means a perceptor is not
    /// converging and someone should hear about it, not grep for it.
    diverging_since: Option<Instant>,

    pulse_stale_state: CounterHandle,
    pulse_reconcile_ticks: CounterHandle,
    pulse_diverge_ticks: CounterHandle,
    pulse_perceptor_restarts: CounterHandle,
}

#[derive(Debug, Clone)]
struct PerceptorObserved {
    last_pulse: Instant,
    /// Liveness signal, retained for future health-based pruning. NEVER use
    /// as an activation-mode proxy — that conflation is D-027.
    #[allow(dead_code)]
    is_ready: bool,
    /// `PulseSnapshotV1.sequence` of the last snapshot. Monotonic within a
    /// process lifetime — a REGRESSION means the perceptor restarted and
    /// came back in its boot-default mode, so both assumed sets are stale
    /// for it (dead-reckoning resync, no ABI change needed).
    last_sequence: u64,
}

impl AttentionEngine {
    pub fn new(policy: AttentionPolicy) -> Self {
        Self {
            policy,
            commands: CommandQueue::new(),
            cadence_ms: DEFAULT_CADENCE_MS,
            state_ttl_ms: DEFAULT_STATE_TTL_MS,
            last_tick: Instant::now(),
            observed: HashMap::new(),
            pending_desired: None,
            current_desired: HashSet::new(),
            assumed_active: HashSet::new(),
            assumed_inactive: HashSet::new(),
            last_state: None,
            last_state_received: None,
            diverging_since: None,
            pulse_stale_state: mana_pulse::counter("attention.state_stale"),
            pulse_reconcile_ticks: mana_pulse::counter("attention.reconcile_ticks"),
            pulse_diverge_ticks: mana_pulse::counter("attention.diverge_ticks"),
            pulse_perceptor_restarts: mana_pulse::counter("attention.perceptor_restarts"),
        }
    }

    pub fn set_cadence_ms(&mut self, ms: u64) {
        self.cadence_ms = ms;
    }

    pub fn set_state_ttl_ms(&mut self, ms: u64) {
        self.state_ttl_ms = ms;
    }

    pub fn set_command_timeout_ms(&mut self, ms: u64) {
        self.commands.set_command_timeout_ms(ms);
    }

    pub fn policy(&self) -> &AttentionPolicy {
        &self.policy
    }

    pub fn current_desired(&self) -> &HashSet<String> {
        &self.current_desired
    }

    pub fn pending_count(&self) -> usize {
        self.commands.len()
    }

    /// D-027: getter for tests. Active set tracked via CtlReply ACKs.
    #[cfg(test)]
    pub(crate) fn assumed_active_perceptores(&self) -> &HashSet<String> {
        &self.assumed_active
    }

    /// Test-only clock control: rewind every stored `Instant` by `d`,
    /// simulating elapsed time without sleeping. Sleeps in tests are the
    /// flakiness the repo already got bitten by — this is the antidote.
    #[cfg(test)]
    pub(crate) fn advance(&mut self, d: std::time::Duration) {
        fn back(i: &mut Instant, d: std::time::Duration) {
            if let Some(v) = i.checked_sub(d) {
                *i = v;
            }
        }
        if let Some(ref mut i) = self.last_state_received {
            back(i, d);
        }
        if let Some((_, ref mut i)) = self.pending_desired {
            back(i, d);
        }
        if let Some(ref mut i) = self.diverging_since {
            back(i, d);
        }
        back(&mut self.last_tick, d);
        for obs in self.observed.values_mut() {
            back(&mut obs.last_pulse, d);
        }
        self.commands.advance(d);
    }

    // ── CommandQueue delegation ───────────────────────────────────

    /// Build a `CtlCommandV1` and reserve a request_id.
    ///
    /// Does NOT publish the wire — the caller must loan/send
    /// [`PreparedCommand::wire`] through the bus, then hand the token back
    /// via [`confirm_command`] to start the timeout clock. The typestate
    /// makes the pairing structural: `confirm_command` only accepts a token
    /// this method minted, and `#[must_use]` flags a token that goes
    /// nowhere. Dropping the token (publish failed) merely wastes a
    /// request_id — harmless on a u64.
    ///
    /// Returns `None` when the queue is full (16 in-flight commands).
    pub fn enqueue_command(&mut self, target_name: &str, command: u8) -> Option<PreparedCommand> {
        self.commands
            .enqueue(target_name, command)
            .map(|(request_id, wire)| PreparedCommand {
                request_id,
                wire,
                target: target_name.to_string(),
                command,
            })
    }

    /// Call AFTER publishing the wire to the bus. Starts the timeout clock;
    /// the command is now tracked for [`process_reply`] correlation and
    /// [`check_timeouts`] expiry.
    pub fn confirm_command(&mut self, prepared: PreparedCommand) {
        self.commands
            .confirm(prepared.request_id, &prepared.target, prepared.command);
    }

    /// Test-only raw confirm with an arbitrary request_id — production code
    /// must go through the [`PreparedCommand`] typestate.
    #[cfg(test)]
    pub(crate) fn confirm_raw(&mut self, request_id: u64, target_name: &str, command: u8) {
        self.commands.confirm(request_id, target_name, command);
    }

    /// Feed a received `CtlReplyV1`. Returns the acknowledged target name on
    /// successful ACK, or `None` for failures / unknown request_ids.
    ///
    /// On ACK the engine updates `assumed_active` tracking (D-027):
    /// ACTIVATE ACK → target is added; DEACTIVATE ACK → target is removed.
    pub fn process_reply(&mut self, reply: &CtlReplyV1) -> Option<String> {
        if let Some((target, command)) = self.commands.process_reply(reply) {
            match command {
                CtlCommandV1::ACTIVATE => {
                    self.assumed_active.insert(target.clone());
                    self.assumed_inactive.remove(&target);
                }
                CtlCommandV1::DEACTIVATE => {
                    self.assumed_active.remove(&target);
                    self.assumed_inactive.insert(target.clone());
                }
                _ => {}
            }
            Some(target)
        } else {
            None
        }
    }

    /// Expire commands whose deadline has passed. Returns target names of
    /// the timed-out commands so the caller can re-evaluate.
    ///
    /// A timeout means the perceptor's mode is UNKNOWN — it leaves both
    /// assumed sets. The next tick re-commands it in whichever direction
    /// `desired` dictates (ACTIVATE if desired, DEACTIVATE if alive and
    /// undesired); convergence is via redundant idempotent commands (D-027).
    ///
    /// Call this once per reconcile tick, before computing the delta.
    pub fn check_timeouts(&mut self) -> Vec<String> {
        let timed_out = self.commands.check_timeouts();
        let mut targets = Vec::with_capacity(timed_out.len());
        for (name, _command) in timed_out {
            self.assumed_active.remove(&name);
            self.assumed_inactive.remove(&name);
            targets.push(name);
        }
        targets
    }

    // ── ClinicalState ──────────────────────────────────────────────

    /// Feed a decoded `ClinicalState` discriminant. `None` = cold start
    /// or bus error. The engine tracks staleness via its own monotonic clock.
    pub fn update_clinical_state(&mut self, state_discriminant: Option<u8>) {
        self.last_state = state_discriminant;
        if state_discriminant.is_some() {
            self.last_state_received = Some(Instant::now());
        }
    }

    // ── Pulse observation ──────────────────────────────────────────

    /// Feed one `PulseSnapshotV1`. Source name is decoded from `source_id`.
    ///
    /// Detects restarts via `sequence` regression (monotonic per process
    /// lifetime): a restarted perceptor is back in its boot-default mode,
    /// so both assumed sets are cleared for it — the next reconcile
    /// re-commands it per desired and the ACK re-files it. This is the
    /// dead-reckoning resync: ACKs alone drift across perceptor restarts
    /// faster than the pulse-prune window.
    pub fn observe_pulse(&mut self, snapshot: &PulseSnapshotV1) {
        let name = mana_utils::source_id_to_str(&snapshot.source_id);
        if let Some(prev) = self.observed.get(name) {
            if snapshot.sequence < prev.last_sequence {
                self.assumed_active.remove(name);
                self.assumed_inactive.remove(name);
                self.pulse_perceptor_restarts.inc();
                tracing::info!(
                    perceptor = %name,
                    prev_sequence = prev.last_sequence,
                    new_sequence = snapshot.sequence,
                    "pulse sequence regressed — perceptor restarted, mode unknown \
                     until re-commanded (counter: attention.perceptor_restarts)"
                );
            }
        }
        self.observed.insert(
            name.to_string(),
            PerceptorObserved {
                last_pulse: Instant::now(),
                is_ready: snapshot.ready == u8::from(mana_types::pulse::PulseReady::Ready),
                last_sequence: snapshot.sequence,
            },
        );
    }

    /// Remove perceptores unseen for longer than `stale_timeout_ms`.
    /// Also clears BOTH assumed sets for pruned perceptores — a perceptor
    /// that stopped pulsing may have crashed; when it returns its mode is
    /// unknown and the reconcile re-commands it.
    pub fn prune_stale_pulse(&mut self, stale_timeout_ms: u64) {
        let now = Instant::now();
        let stale_names: Vec<String> = self
            .observed
            .iter()
            .filter(|(_name, obs)| {
                now.duration_since(obs.last_pulse).as_millis() > stale_timeout_ms as u128
            })
            .map(|(name, _)| name.clone())
            .collect();
        for name in stale_names {
            self.observed.remove(&name);
            self.assumed_active.remove(&name);
            self.assumed_inactive.remove(&name);
        }
    }

    // NOTE: there is deliberately NO cold-start seeding of `assumed_active`
    // from Pulse. Ready is liveness, never mode (D-027): a warm-deactivated
    // perceptor pulses Ready, and seeding it as active would suppress its
    // ACTIVATE forever — a silent monitoring hole. The cost of not seeding
    // is one burst of redundant, idempotent ACTIVATEs at attention restart.
    // Tripwire: `cold_start_ready_pulse_does_not_suppress_activate`.

    // ── Reconcile core ────────────────────────────────────────────

    /// Is the fail-open all-on path active (state absent or stale)?
    fn state_fail_open(&self) -> bool {
        let absent = self.last_state_received.is_none();
        let stale = self
            .last_state_received
            .is_some_and(|last| last.elapsed().as_millis() > self.state_ttl_ms as u128);
        absent || stale
    }

    /// Desired active set given current clinical state. Returns a reference
    /// to the policy's internal set (zero-clone) for normal operation, and
    /// a reference to `all_perceptores` for fail-open.
    pub fn compute_desired(&self) -> &HashSet<String> {
        if self.state_fail_open() {
            return self.policy.all_perceptores();
        }

        match self
            .last_state
            .and_then(|disc| self.policy.desired_for(disc))
        {
            Some(desired) => desired,
            None => self.policy.all_perceptores(),
        }
    }

    /// Wire status for `{prefix}/AttentionStatus` (C2.2 AC: "publica su
    /// desired state, para status"). Carries desired AND assumed so
    /// `mana-ctl attention` can render deseado/asumido/vivo (D-028).
    /// Names are sorted for a deterministic wire image.
    pub fn status(&self, timestamp_ns: i64) -> AttentionStatusV1 {
        let mut desired: Vec<&String> = self.current_desired.iter().collect();
        desired.sort();
        let mut assumed: Vec<&String> = self.assumed_active.iter().collect();
        assumed.sort();
        AttentionStatusV1::new(
            timestamp_ns,
            self.pending_desired.is_none(),
            self.state_fail_open(),
            self.last_state.unwrap_or(ATTENTION_STATE_UNKNOWN),
            desired.into_iter(),
            assumed.into_iter(),
        )
    }

    /// Milliseconds the current divergence episode has lasted, if any.
    /// `None` = last tick's delta was empty (converged or in grace).
    pub fn diverging_for_ms(&self) -> Option<u64> {
        self.diverging_since
            .map(|since| since.elapsed().as_millis() as u64)
    }

    /// Diff desired vs observed → (to_activate, to_deactivate).
    ///
    /// Uses the assumed sets (confirmed via CtlReply ACK) as the canonical
    /// signal of perceptor activation mode, NOT `Pulse.ready` which signals
    /// liveness (a warm-deactivated perceptor is alive but not active).
    ///
    /// Three rules, each ending in an ACK that silences it:
    /// 1. desired ∧ ¬assumed_active → ACTIVATE (mode unknown or confirmed
    ///    off — command it on).
    /// 2. assumed_active ∧ ¬desired → DEACTIVATE (confirmed on, unwanted).
    /// 3. observed-alive ∧ ∈ policy universe ∧ ¬desired ∧ mode unknown
    ///    (neither assumed set) → DEACTIVATE. Covers attention-restart
    ///    amnesia: a perceptor left running that attention no longer
    ///    remembers activating. The `assumed_inactive` ACK stops rule 3
    ///    from ever looping (D-027); the policy-universe filter keeps
    ///    attention from ever commanding brain/ingest/anything whose Pulse
    ///    merely shares the topic.
    ///
    /// Skips perceptores with in-flight commands to avoid re-commanding.
    pub fn reconcile_delta(&self, desired: &HashSet<String>) -> (HashSet<String>, HashSet<String>) {
        let mut to_activate = HashSet::new();
        let mut to_deactivate = HashSet::new();
        let in_flight = self.commands.in_flight_perceptores();

        for name in desired {
            if in_flight.contains(name) || self.assumed_active.contains(name) {
                continue;
            }
            to_activate.insert(name.clone());
        }

        for name in &self.assumed_active {
            if in_flight.contains(name) || desired.contains(name) {
                continue;
            }
            to_deactivate.insert(name.clone());
        }

        for name in self.observed.keys() {
            if !self.policy.all_perceptores().contains(name)
                || desired.contains(name)
                || self.assumed_active.contains(name)
                || self.assumed_inactive.contains(name)
                || in_flight.contains(name)
            {
                continue;
            }
            to_deactivate.insert(name.clone());
        }

        (to_activate, to_deactivate)
    }

    /// Hysteresis gate (C2.3): commit desired set only after `grace_secs`.
    /// Returns `(committed, to_activate, to_deactivate)`.
    ///
    /// Grace gates CHANGES of the desired set — never repair. A set already
    /// committed stays committed: the delta keeps running every tick, so a
    /// dead perceptor is re-activated at reconcile cadence, not once per
    /// grace window.
    pub fn reconcile_with_hysteresis(
        &mut self,
        desired: &HashSet<String>,
    ) -> (bool, HashSet<String>, HashSet<String>) {
        if *desired == self.current_desired {
            self.pending_desired = None;
            let (to_a, to_d) = self.reconcile_delta(desired);
            return (true, to_a, to_d);
        }
        let grace = std::time::Duration::from_secs(self.policy.grace_secs);
        if grace.is_zero() {
            self.current_desired = desired.clone();
            let (to_a, to_d) = self.reconcile_delta(desired);
            return (true, to_a, to_d);
        }

        let now = Instant::now();
        match &self.pending_desired {
            Some((pending, since)) if pending == desired => {
                if now.duration_since(*since) >= grace {
                    self.current_desired = desired.clone();
                    self.pending_desired = None;
                    let (to_a, to_d) = self.reconcile_delta(desired);
                    return (true, to_a, to_d);
                }
                (false, HashSet::new(), HashSet::new())
            }
            _ => {
                self.pending_desired = Some((desired.clone(), now));
                (false, HashSet::new(), HashSet::new())
            }
        }
    }

    /// One full reconciliation tick. Returns commands to emit on the bus.
    pub fn tick(&mut self) -> TickResult {
        self.pulse_reconcile_ticks.inc();
        self.last_tick = Instant::now();

        let desired = self.compute_desired().clone();
        let (committed, to_activate, to_deactivate) = self.reconcile_with_hysteresis(&desired);

        if to_activate.is_empty() && to_deactivate.is_empty() {
            self.diverging_since = None;
        } else {
            self.diverging_since.get_or_insert_with(Instant::now);
        }

        if !to_activate.is_empty() || !to_deactivate.is_empty() {
            self.pulse_diverge_ticks.inc();
            if self.pulse_diverge_ticks.get().is_power_of_two() {
                let pending = self.commands.len();
                tracing::warn!(
                    diverge_ticks = self.pulse_diverge_ticks.get(),
                    to_activate = to_activate.len(),
                    to_deactivate = to_deactivate.len(),
                    pending,
                    "attention: reconciliation producing commands — \
                     perceptores not yet matching desired set. \
                     Check Pulse health and CtlReply delivery. \
                     (counter: attention.diverge_ticks)"
                );
            }
        }

        if self
            .last_state_received
            .is_some_and(|last| last.elapsed().as_millis() > self.state_ttl_ms as u128)
        {
            self.pulse_stale_state.inc();
            if self.pulse_stale_state.get().is_power_of_two() {
                tracing::warn!(
                    stale_count = self.pulse_stale_state.get(),
                    state_ttl_ms = self.state_ttl_ms,
                    "attention: ClinicalState is stale — fail-open all-on active. \
                     Check brain health. (counter: attention.state_stale)"
                );
            }
        }

        TickResult {
            to_activate: to_activate.into_iter().collect(),
            to_deactivate: to_deactivate.into_iter().collect(),
            current_desired: if committed {
                self.current_desired.iter().cloned().collect()
            } else {
                vec![]
            },
            committed,
        }
    }

    pub fn cadence_ready(&self) -> bool {
        self.last_tick.elapsed().as_millis() >= self.cadence_ms as u128
    }
}

// ── PreparedCommand ─────────────────────────────────────────────────

/// Typestate token for the enqueue→publish→confirm protocol: minted by
/// [`AttentionEngine::enqueue_command`], consumed by
/// [`AttentionEngine::confirm_command`]. The compiler now enforces what a
/// doc comment used to ask politely.
#[must_use = "a PreparedCommand must be published and confirmed — \
             dropping it silently un-tracks the command"]
pub struct PreparedCommand {
    request_id: u64,
    wire: CtlCommandV1,
    target: String,
    command: u8,
}

impl PreparedCommand {
    /// The wire bytes to loan/send on the bus.
    pub fn wire(&self) -> &CtlCommandV1 {
        &self.wire
    }

    pub fn request_id(&self) -> u64 {
        self.request_id
    }
}

// ── TickResult ──────────────────────────────────────────────────────

#[derive(Debug, Default)]
#[must_use = "TickResult contains commands that must be published — \
             dropping it silently disables the activation loop"]
pub struct TickResult {
    pub to_activate: Vec<String>,
    pub to_deactivate: Vec<String>,
    pub current_desired: Vec<String>,
    pub committed: bool,
}

// ── Tests ───────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use mana_types::ctl::{CtlCommandV1, CtlReplyV1};
    use mana_types::pulse::PulseReady;
    use std::collections::HashMap;

    fn empty_policy() -> AttentionPolicy {
        AttentionPolicy::test_from_parts(
            HashMap::new(),
            ["occupancy".into(), "pose".into()].into_iter().collect(),
            10,
        )
    }

    fn test_policy() -> AttentionPolicy {
        let mut state_map = HashMap::new();
        state_map.insert(
            mana_types::clinical_state::ClinicalState::Monitoring as u8,
            ["occupancy".into(), "pose".into()].into_iter().collect(),
        );
        state_map.insert(
            mana_types::clinical_state::ClinicalState::Empty as u8,
            ["occupancy".into()].into_iter().collect(),
        );
        AttentionPolicy::test_from_parts(
            state_map,
            ["occupancy".into(), "pose".into()].into_iter().collect(),
            10,
        )
    }

    #[test]
    fn compute_desired_cold_start_all_on() {
        let engine = AttentionEngine::new(empty_policy());
        let desired = engine.compute_desired();
        assert!(desired.contains("occupancy"));
        assert!(desired.contains("pose"));
    }

    #[test]
    fn compute_desired_fresh_state_not_in_policy_all_on() {
        let mut engine = AttentionEngine::new(test_policy());
        engine.update_clinical_state(Some(mana_types::clinical_state::ClinicalState::Idle as u8));
        let desired = engine.compute_desired();
        assert!(desired.contains("occupancy"));
        assert!(desired.contains("pose"));
    }

    #[test]
    fn compute_desired_stale_state_all_on() {
        // Empty maps to {occupancy} only. When the state goes stale, the
        // fail-open must widen to ALL perceptores — pose reappears.
        let mut engine = AttentionEngine::new(test_policy());
        engine.set_state_ttl_ms(10);
        engine.update_clinical_state(Some(mana_types::clinical_state::ClinicalState::Empty as u8));
        let fresh = engine.compute_desired();
        assert!(!fresh.contains("pose"), "fresh Empty state excludes pose");

        engine.advance(std::time::Duration::from_millis(30));
        let stale = engine.compute_desired();
        assert!(
            stale.contains("pose") && stale.contains("occupancy"),
            "stale state must fail open to all perceptores"
        );
    }

    #[test]
    fn hysteresis_stable_committed_set_keeps_repairing() {
        // Review post-C2: grace gates CHANGES, never repair. With a long
        // grace and an already-committed set, a dead perceptor must get its
        // ACTIVATE on the very next tick — not one per grace window.
        let mut policy = test_policy();
        policy.grace_secs = 3600;
        let mut engine = AttentionEngine::new(policy);
        let desired: HashSet<String> = ["occupancy".into()].into_iter().collect();
        engine.current_desired = desired.clone();

        let (committed, to_activate, _) = engine.reconcile_with_hysteresis(&desired);
        assert!(committed, "stable set stays committed without new grace");
        assert!(
            to_activate.contains("occupancy"),
            "repair delta runs on every tick for the committed set"
        );
    }

    #[test]
    fn reconcile_delta_activate_not_observed() {
        let engine = AttentionEngine::new(test_policy());
        let desired: HashSet<String> = ["occupancy".into(), "pose".into()].into_iter().collect();
        let (to_activate, _to_deactivate) = engine.reconcile_delta(&desired);
        assert!(to_activate.contains("occupancy"));
        assert!(to_activate.contains("pose"));
        assert!(_to_deactivate.is_empty());
    }

    #[test]
    fn reconcile_delta_skip_in_flight() {
        let mut engine = AttentionEngine::new(test_policy());
        engine.confirm_raw(0, "occupancy", CtlCommandV1::ACTIVATE);
        let desired: HashSet<String> = ["occupancy".into()].into_iter().collect();
        let (to_activate, _to_deactivate) = engine.reconcile_delta(&desired);
        assert!(to_activate.is_empty());
    }

    #[test]
    fn reconcile_delta_deactivate_active_but_not_desired() {
        let mut engine = AttentionEngine::new(test_policy());
        engine.assumed_active.insert("pose".into());
        let desired: HashSet<String> = ["occupancy".into()].into_iter().collect();
        let (_to_activate, to_deactivate) = engine.reconcile_delta(&desired);
        assert!(to_deactivate.contains("pose"));
    }

    #[test]
    fn cold_start_ready_pulse_does_not_suppress_activate() {
        // Regression for the removed cold-start seeding: Ready is liveness,
        // never mode (D-027). A warm-deactivated perceptor pulses Ready at
        // attention restart — it must still receive its ACTIVATE, or the
        // system believes active a perceptor that is off (silent hole).
        let mut policy = test_policy();
        policy.grace_secs = 0;
        let mut engine = AttentionEngine::new(policy);
        let mut snap = PulseSnapshotV1::default();
        snap.source_id[..4].copy_from_slice(b"pose");
        snap.ready = u8::from(PulseReady::Ready);
        engine.observe_pulse(&snap);

        // Cold start: state absent → fail-open all-on desired set.
        let result = engine.tick();
        assert!(
            result.to_activate.contains(&"pose".to_string()),
            "Ready pulse must not seed assumed_active at cold start"
        );
    }

    #[test]
    fn reconcile_delta_warm_deactivated_does_not_loop() {
        // D-027: a warm-deactivated perceptor (DEACTIVATE ACK'd →
        // assumed_inactive) is alive and pulsing Ready. The reconcile must
        // NOT emit DEACTIVATE for it again — the ACK is what silences the
        // loop.
        let mut engine = AttentionEngine::new(test_policy());
        let mut snap = PulseSnapshotV1::default();
        snap.source_id[..4].copy_from_slice(b"pose");
        snap.ready = u8::from(PulseReady::Ready);
        engine.observe_pulse(&snap);
        // The DEACTIVATE round-trip: command confirmed, ACK received.
        engine.confirm_raw(0, "pose", CtlCommandV1::DEACTIVATE);
        engine.process_reply(&CtlReplyV1::ack(0));
        let desired: HashSet<String> = ["occupancy".into()].into_iter().collect();
        let (_to_activate, to_deactivate) = engine.reconcile_delta(&desired);
        assert!(
            to_deactivate.is_empty(),
            "ACK'd warm-deactivated perceptor must not cause DEACTIVATE loop"
        );
    }

    #[test]
    fn attention_restart_amnesia_deactivates_unknown_alive_once() {
        // Erlang chair: attention restarts with empty assumed sets while a
        // perceptor it once activated keeps running. Alive ∧ ¬desired ∧ mode
        // unknown → exactly ONE DEACTIVATE; the ACK files it and the rule
        // goes quiet.
        let mut engine = AttentionEngine::new(test_policy());
        let mut snap = PulseSnapshotV1::default();
        snap.source_id[..4].copy_from_slice(b"pose");
        snap.ready = u8::from(PulseReady::Ready);
        engine.observe_pulse(&snap);

        let desired: HashSet<String> = ["occupancy".into()].into_iter().collect();
        let (_, to_deactivate) = engine.reconcile_delta(&desired);
        assert!(
            to_deactivate.contains("pose"),
            "alive perceptor with unknown mode and undesired must be deactivated"
        );

        // Round-trip the command; after the ACK the delta is silent.
        engine.confirm_raw(1, "pose", CtlCommandV1::DEACTIVATE);
        engine.process_reply(&CtlReplyV1::ack(1));
        let (_, to_deactivate) = engine.reconcile_delta(&desired);
        assert!(to_deactivate.is_empty(), "post-ACK the rule must go quiet");
    }

    #[test]
    fn never_commands_outside_policy_universe() {
        // brain, ingest, viz — anything pulsing on the shared topic that is
        // NOT in the policy's perceptor universe must never receive a
        // command, no matter how undesired it looks.
        let mut engine = AttentionEngine::new(test_policy());
        let mut snap = PulseSnapshotV1::default();
        snap.source_id[..5].copy_from_slice(b"brain");
        snap.ready = u8::from(PulseReady::Ready);
        engine.observe_pulse(&snap);
        let desired: HashSet<String> = ["occupancy".into()].into_iter().collect();
        let (to_activate, to_deactivate) = engine.reconcile_delta(&desired);
        assert!(!to_activate.contains("brain"));
        assert!(
            !to_deactivate.contains("brain"),
            "policy-universe filter must protect non-perceptores"
        );
    }

    #[test]
    fn status_reports_desired_committed_and_fail_open() {
        // C2.2 AC: attention publishes its desired state for status. Cold
        // start = fail-open + unknown state; after a fresh state + commit,
        // the wire carries the committed set sorted.
        let mut policy = test_policy();
        policy.grace_secs = 0;
        let mut engine = AttentionEngine::new(policy);

        let cold = engine.status(1);
        assert_eq!(cold.fail_open, 1, "cold start is fail-open");
        assert_eq!(
            cold.clinical_state,
            mana_types::attention::ATTENTION_STATE_UNKNOWN
        );
        assert_eq!(cold.desired_count, 0, "nothing committed yet");

        engine.update_clinical_state(Some(
            mana_types::clinical_state::ClinicalState::Monitoring as u8,
        ));
        let _ = engine.tick();
        let status = engine.status(2);
        assert_eq!(status.fail_open, 0);
        assert_eq!(status.committed, 1);
        let names: Vec<&str> = status.desired_names().collect();
        assert_eq!(
            names,
            vec!["occupancy", "pose"],
            "sorted deterministic order"
        );
    }

    #[test]
    fn divergence_episode_tracks_and_clears() {
        let mut policy = test_policy();
        policy.grace_secs = 0;
        let mut engine = AttentionEngine::new(policy);
        engine.update_clinical_state(Some(
            mana_types::clinical_state::ClinicalState::Monitoring as u8,
        ));
        assert!(engine.diverging_for_ms().is_none(), "no tick yet");
        let _ = engine.tick(); // wants occupancy+pose, nothing assumed → diverging
        assert!(engine.diverging_for_ms().is_some());

        engine.assumed_active.insert("occupancy".into());
        engine.assumed_active.insert("pose".into());
        let _ = engine.tick(); // converged → episode cleared
        assert!(engine.diverging_for_ms().is_none());
    }

    #[test]
    fn pulse_sequence_regression_clears_assumed_sets() {
        // Tesla chair: assumed_active is dead reckoning; the sequence
        // regression is the ground-truth resync. A perceptor that restarts
        // (sequence resets) is back in boot-default mode — both assumptions
        // are stale.
        let mut engine = AttentionEngine::new(test_policy());
        let mut snap = PulseSnapshotV1::default();
        snap.source_id[..4].copy_from_slice(b"pose");
        snap.ready = u8::from(PulseReady::Ready);
        snap.sequence = 500;
        engine.observe_pulse(&snap);
        engine.assumed_active.insert("pose".into());

        snap.sequence = 3; // restarted process, fresh counter
        engine.observe_pulse(&snap);
        assert!(
            !engine.assumed_active_perceptores().contains("pose"),
            "sequence regression must clear assumed_active"
        );
        // And the reconcile re-activates it if desired says so.
        let desired: HashSet<String> = ["occupancy".into(), "pose".into()].into_iter().collect();
        let (to_activate, _) = engine.reconcile_delta(&desired);
        assert!(to_activate.contains("pose"));
    }

    #[test]
    fn hysteresis_with_grace_zero_instantly_commits() {
        let mut policy = test_policy();
        policy.grace_secs = 0;
        let mut engine = AttentionEngine::new(policy);
        let desired: HashSet<String> = ["occupancy".into()].into_iter().collect();
        let (committed, to_a, _) = engine.reconcile_with_hysteresis(&desired);
        assert!(committed);
        assert!(to_a.contains("occupancy"));
    }

    #[test]
    fn hysteresis_does_not_commit_before_grace() {
        let mut policy = test_policy();
        policy.grace_secs = 60;
        let mut engine = AttentionEngine::new(policy);
        let desired: HashSet<String> = ["occupancy".into()].into_iter().collect();
        let (committed, to_a, to_d) = engine.reconcile_with_hysteresis(&desired);
        assert!(!committed);
        assert!(to_a.is_empty());
        assert!(to_d.is_empty());
    }

    #[test]
    fn hysteresis_commits_after_grace() {
        let mut policy = test_policy();
        policy.grace_secs = 0;
        let mut engine = AttentionEngine::new(policy);
        let desired: HashSet<String> = ["occupancy".into()].into_iter().collect();
        let (committed, _, _) = engine.reconcile_with_hysteresis(&desired);
        assert!(committed);
        assert_eq!(engine.current_desired().len(), 1);
        assert!(engine.current_desired().contains("occupancy"));
    }

    #[test]
    fn hysteresis_resets_on_different_desired() {
        let mut policy = test_policy();
        policy.grace_secs = 60;
        let mut engine = AttentionEngine::new(policy);
        let a: HashSet<String> = ["occupancy".into()].into_iter().collect();
        let b: HashSet<String> = ["occupancy".into(), "pose".into()].into_iter().collect();
        engine.reconcile_with_hysteresis(&a);
        let (committed, _, _) = engine.reconcile_with_hysteresis(&b);
        assert!(!committed);
    }

    #[test]
    fn hysteresis_keeps_stable_desired_across_ticks() {
        let mut policy = test_policy();
        policy.grace_secs = 60;
        let mut engine = AttentionEngine::new(policy);
        let desired: HashSet<String> = ["occupancy".into()].into_iter().collect();
        assert!(!engine.reconcile_with_hysteresis(&desired).0);
        assert!(!engine.reconcile_with_hysteresis(&desired).0);
    }

    #[test]
    fn pending_command_tracks_timeout() {
        let mut engine = AttentionEngine::new(test_policy());
        engine.set_command_timeout_ms(100);
        engine.confirm_raw(0, "occupancy", CtlCommandV1::ACTIVATE);
        assert_eq!(engine.pending_count(), 1);
        engine.advance(std::time::Duration::from_millis(150));
        let timed_out = engine.check_timeouts();
        assert_eq!(timed_out.len(), 1);
        assert_eq!(timed_out[0], "occupancy");
        assert_eq!(engine.pending_count(), 0);
    }

    #[test]
    fn max_pending_commands_drops_overflow() {
        let mut engine = AttentionEngine::new(test_policy());
        for _ in 0..16 {
            let prepared = engine
                .enqueue_command("occupancy", CtlCommandV1::ACTIVATE)
                .unwrap();
            engine.confirm_command(prepared);
        }
        assert!(engine
            .enqueue_command("pose", CtlCommandV1::ACTIVATE)
            .is_none());
    }

    #[test]
    fn process_reply_ack_removes_pending() {
        let mut engine = AttentionEngine::new(test_policy());
        engine.confirm_raw(0, "occupancy", CtlCommandV1::ACTIVATE);
        let target = engine.process_reply(&CtlReplyV1::ack(0));
        assert_eq!(target, Some("occupancy".to_string()));
        assert_eq!(engine.pending_count(), 0);
    }

    #[test]
    fn process_reply_error_removes_pending() {
        let mut engine = AttentionEngine::new(test_policy());
        engine.confirm_raw(1, "pose", CtlCommandV1::ACTIVATE);
        let target = engine.process_reply(&CtlReplyV1::error(1));
        assert_eq!(target, None);
        assert_eq!(engine.pending_count(), 0);
    }

    #[test]
    fn fail_open_all_on_when_state_absent() {
        let mut engine = AttentionEngine::new(test_policy());
        engine.update_clinical_state(None);
        let desired = engine.compute_desired();
        assert!(desired.contains("occupancy"));
        assert!(desired.contains("pose"));
    }

    #[test]
    fn tick_with_no_observed_emits_activate() {
        let mut policy = test_policy();
        policy.grace_secs = 0;
        let mut engine = AttentionEngine::new(policy);
        engine.update_clinical_state(Some(
            mana_types::clinical_state::ClinicalState::Monitoring as u8,
        ));
        let result = engine.tick();
        assert!(result.committed);
        assert!(result.to_activate.contains(&"occupancy".to_string()));
        assert!(result.to_activate.contains(&"pose".to_string()));
        assert!(result.to_deactivate.is_empty());
    }

    #[test]
    fn convergence_perceptor_dead_then_restarted() {
        // After an ACTIVATE ACK the perceptor is in assumed_active. When
        // assumed_active is cleared (crash, timeout), re-activation fires.
        let mut policy = test_policy();
        policy.grace_secs = 0;
        let mut engine = AttentionEngine::new(policy);
        engine.update_clinical_state(Some(
            mana_types::clinical_state::ClinicalState::Monitoring as u8,
        ));
        // Simulate ACTIVATE ACK for both → they're assumed active
        engine.assumed_active.insert("occupancy".into());
        engine.assumed_active.insert("pose".into());
        let t1 = engine.tick();
        assert!(t1.to_activate.is_empty());
        assert!(t1.to_deactivate.is_empty());

        engine.assumed_active.remove("pose");
        let t2 = engine.tick();
        assert!(
            t2.to_activate.contains(&"pose".to_string()),
            "pose removed from assumed_active must trigger re-activation"
        );
        assert!(t2.to_deactivate.is_empty());

        engine.assumed_active.insert("pose".into());
        let t3 = engine.tick();
        assert!(t3.to_activate.is_empty());
        assert!(t3.to_deactivate.is_empty());
    }

    // ── D-027 assumed_active tests ────────────────────────────────

    #[test]
    fn d027_activate_ack_adds_to_assumed_active() {
        let mut engine = AttentionEngine::new(test_policy());
        engine.confirm_raw(0, "occupancy", CtlCommandV1::ACTIVATE);
        let target = engine.process_reply(&CtlReplyV1::ack(0));
        assert_eq!(target, Some("occupancy".to_string()));
        assert!(engine.assumed_active_perceptores().contains("occupancy"));
    }

    #[test]
    fn d027_deactivate_ack_removes_from_assumed_active() {
        let mut engine = AttentionEngine::new(test_policy());
        engine.assumed_active.insert("occupancy".into());
        engine.confirm_raw(0, "occupancy", CtlCommandV1::DEACTIVATE);
        let target = engine.process_reply(&CtlReplyV1::ack(0));
        assert_eq!(target, Some("occupancy".to_string()));
        assert!(!engine.assumed_active_perceptores().contains("occupancy"));
    }

    #[test]
    fn d027_activate_timeout_clears_assumed_active() {
        let mut engine = AttentionEngine::new(test_policy());
        engine.assumed_active.insert("occupancy".into());
        engine.set_command_timeout_ms(1);
        engine.confirm_raw(0, "occupancy", CtlCommandV1::ACTIVATE);
        engine.advance(std::time::Duration::from_millis(10));
        let timed_out = engine.check_timeouts();
        assert_eq!(timed_out.len(), 1);
        // Timeout on ACTIVATE means we don't know if it worked → remove
        assert!(!engine.assumed_active_perceptores().contains("occupancy"));
    }

    #[test]
    fn d027_error_reply_does_not_affect_assumed_active() {
        let mut engine = AttentionEngine::new(test_policy());
        engine.assumed_active.insert("pose".into());
        engine.confirm_raw(1, "pose", CtlCommandV1::DEACTIVATE);
        let target = engine.process_reply(&CtlReplyV1::error(1));
        assert_eq!(target, None);
        assert!(engine.assumed_active_perceptores().contains("pose"));
    }

    #[test]
    fn d027_reconcile_uses_assumed_not_liveness() {
        let mut engine = AttentionEngine::new(test_policy());
        engine.assumed_active.insert("occupancy".into());
        let desired: HashSet<String> = ["occupancy".into(), "pose".into()].into_iter().collect();
        let (to_activate, to_deactivate) = engine.reconcile_delta(&desired);
        assert!(
            to_activate.contains("pose"),
            "pose not in assumed_active → needs ACTIVATE"
        );
        assert!(
            !to_activate.contains("occupancy"),
            "occupancy already in assumed_active → no ACTIVATE"
        );
        assert!(to_deactivate.is_empty());
    }
}
