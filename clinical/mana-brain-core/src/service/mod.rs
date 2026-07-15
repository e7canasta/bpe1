//! BrainService — superloop orchestrator.
//!
//! The service runs a single-threaded superloop (PLC scan cycle pattern).
//! Each cycle: TIMERS → EVALUATE → SAMPLE(bus) → FEED → PUBLISH → YIELD.
//! Perception results arrive from mana-vision via mana-bus (data plane);
//! brain publishes SceneEvents via Zenoh (control plane).
//!
//! # Failure strategy (per-layer degradation)
//!
//! | Layer | Failure mode | Recovery |
//! |-------|-------------|----------|
//! | **Data plane** (mana-bus) | `Err` / `Ok(None)` on result read | Skip frame, increment `data_plane_degradation`. After 300 consecutive failures → Degraded mode. FSM retains last-known-good state. |
//! | **Control plane** (Zenoh) | Publish timeout, session drop | `tracing::error!`, increment `spec_degradation`. After 5 consecutive failures → Degraded mode. Zenoh auto-reconnects; events are NOT replayed (fire-and-forget). |
//! | **FSM tree** | `feed()` panics (bug) | Thread panic → tokio task restart. `BrainService::new()` reconstructs tree from config. Clinical state resets to `Empty`/`Standby` — alert downstream consumers. |
//! | **Spec publish** | DAG spec push fails | Increment `spec_degradation`; superloop continues with stale DAG. After 5 consecutive failures → Degraded mode. |
//! | **Event storm** | > [`MAX_EVENTS_PER_TICK`] events buffered | Drop excess events, emit `tracing::warn!(target: "events")`. FSMs are NOT throttled — the sink is protected. |
//!
//! # Watchdog
//!
//! A software watchdog (`watchdog_degradation`) fires if the superloop
//! stalls for > `watchdog_timeout_secs`. Degradation counters use
//! exponential backoff: `N` consecutive failures → Degraded mode,
//! `M` consecutive successes → Monitoring mode.
//!
//! [`MAX_EVENTS_PER_TICK`]: mana_brain_engine::tree::MAX_EVENTS_PER_TICK

pub(crate) mod builder;
mod lifecycle;
mod run;
mod zenoh;

#[cfg(test)]
mod tests;

use crate::bridge::{PerceptionSource, ResultReader, SpecPublisher};
use crate::config::{PartialConfig, ServiceConfig};
use crate::degradation::DegradationCounter;
use crate::states::timers::CompositeCondition;
use crate::states::tree::FsmTree;
use crate::states::SceneContext;
use crate::types::{HealthVector, SystemMode};
use crate::zenoh::{ServiceCommand, ZenohBridge};
use anyhow::Result;
use std::time::Instant;
use tokio::sync::watch;

/// Composite condition paired with its alert metadata.
pub(super) struct CompositeRule {
    pub condition: CompositeCondition,
    pub code: String,
    pub severity: String,
    pub emitted: bool,
    pub cooldown: Cooldown,
}

/// Cooldown state machine — prevents alert re-fire within `ticks` cycles.
#[derive(Debug, Clone)]
pub(super) struct Cooldown {
    ticks: u32,
    remaining: u32,
}

impl Cooldown {
    fn new(ticks: u32) -> Self {
        Self {
            ticks,
            remaining: 0,
        }
    }

    /// Activate the cooldown after emitting an alert.
    fn activate(&mut self) {
        self.remaining = self.ticks;
    }

    /// Tick the cooldown. Returns `true` when it expires.
    fn tick(&mut self) -> bool {
        self.remaining = self.remaining.saturating_sub(1);
        self.remaining == 0
    }
}

/// Main orchestrator.
pub struct BrainService {
    infra: ServiceInfra,
    state: ServiceState,
    domain: ServiceDomain,
}

/// I/O dependencies — Zenoh, channels, bus reader, spec publisher.
struct ServiceInfra {
    zenoh: ZenohBridge,
    cmd_rx: tokio::sync::mpsc::Receiver<ServiceCommand>,
    partial_rx: tokio::sync::mpsc::Receiver<PartialConfig>,
    shutdown_rx: watch::Receiver<bool>,
    result_reader: Box<dyn PerceptionSource>,
    spec_publisher: SpecPublisher,
}

/// Runtime state — mode, health, degradation, temporal counters.
struct ServiceState {
    mode: SystemMode,
    tick: u64,
    health: HealthVector,
    started_at: Instant,
    last_cycle_start: Instant,
    watchdog_timeout_secs: u64,
    watchdog_degradation: DegradationCounter,
    spec_degradation: DegradationCounter,
    data_plane_degradation: DegradationCounter,
}

/// Domain model — scene context, FSM tree, composites, config.
struct ServiceDomain {
    ctx: SceneContext,
    tree: FsmTree,
    composites: Vec<CompositeRule>,
    config: ServiceConfig,
    site_id: String,
    room_id: String,
}

impl BrainService {
    pub async fn new(
        config: ServiceConfig,
        shutdown_tx: watch::Sender<bool>,
        shutdown_rx: watch::Receiver<bool>,
    ) -> Result<Self> {
        let (zenoh, cmd_rx, partial_rx) = ZenohBridge::new(shutdown_tx.clone()).await?;

        let site_id = config.site_id.clone();
        let room_id = config.room_id.clone();
        let capabilities = crate::types::capabilities_from_config(&config);
        let mut ctx = SceneContext::new(capabilities);
        builder::populate_zones(&config, &mut ctx);
        let tree = builder::build_fsm_tree(&config, &mut ctx);

        ctx.set_mode(SystemMode::Standby);
        builder::register_standard_timers(&mut ctx);

        let result_reader: Box<dyn PerceptionSource> = Box::new(ResultReader::new(None));
        let spec_publisher =
            SpecPublisher::new(zenoh.session().clone(), format!("{site_id}/{room_id}"));

        Ok(Self {
            infra: ServiceInfra {
                zenoh,
                cmd_rx,
                partial_rx,
                shutdown_rx,
                result_reader,
                spec_publisher,
            },
            state: ServiceState {
                mode: SystemMode::Standby,
                tick: 0,
                health: HealthVector::default(),
                started_at: Instant::now(),
                last_cycle_start: Instant::now(),
                watchdog_timeout_secs: config.health.watchdog_timeout_secs,
                watchdog_degradation: DegradationCounter::new(1, 10),
                spec_degradation: DegradationCounter::new(
                    config.health.spec_publish_degradation_threshold,
                    1,
                ),
                data_plane_degradation: DegradationCounter::new(
                    config.health.data_plane_degradation_threshold,
                    1,
                ),
            },
            domain: ServiceDomain {
                ctx,
                tree,
                composites: builder::build_composites(),
                config,
                site_id,
                room_id,
            },
        })
    }
}
