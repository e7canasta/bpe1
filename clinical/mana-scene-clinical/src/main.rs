//! Boundary node: transport + engine factory
//! ===========================================================================
//! The boundary node owns transport (subscription, QoS, publication) and
//! delegates clinical evaluation to a swappable engine behind the stable
//! `ClinicalEngine` trait. ADR-008.
//!
//! Engine selection: `engine = "..."` in TOML → compile-time factory.
//! The node never introspects the engine's config schema.

#![forbid(unsafe_code)]

use anyhow::Context;
use clap::Parser;
use iceoryx2::node::Node;
use iceoryx2::service::ipc;
use mana_bus::{ManaBusError, SlicePublisher, SliceSubscriber};
use mana_clinical_engine::{ClinicalEngine, ClinicalSignalFrame, SceneFrame};
use mana_component::ManaComponent;
use mana_pulse::{CounterHandle, HistogramHandle};
use mana_types::clinical_signal::ClinicalSignalV1;
use mana_types::clinical_state::ClinicalStateV1;
use mana_types::event::SceneEventV1;
use mana_types::scene_msg::SceneMsgV1;
use mana_types::world_event::WorldEventV1;

/// Upper bound on `/ClinicalSignal` messages drained per tick (bounded, Linux
/// kernel discipline — a flush from many perceptors must not stall the node).
const MAX_DRAIN_SIGNALS: usize = 128;

use mana_scene_clinical::config::{ClinicalConfig, ClinicalRule, RulesSource};

fn hash_source_id(id: &str) -> u32 {
    let mut hash: u32 = 0x811c9dc5;
    for byte in id.as_bytes() {
        hash ^= *byte as u32;
        hash = hash.wrapping_mul(0x01000193);
    }
    hash
}

/// Compile-time factory: match engine name → boxed impl.
fn build_engine(
    engine_name: &str,
    source_id: u32,
    rules_toml: &toml::Value,
) -> anyhow::Result<Box<dyn ClinicalEngine>> {
    match engine_name {
        "dummy" | "null" => Ok(Box::new(mana_clinical_engine::NullEngine)),
        "flat" => Ok(Box::new(mana_clinical_flat::FlatEngine::new(
            source_id, rules_toml,
        )?)),
        "hsm" => Ok(Box::new(mana_clinical_hsm::HsmEngine::new(
            source_id, rules_toml,
        )?)),
        _ => anyhow::bail!("unknown engine: {engine_name} (valid: dummy, flat, hsm)"),
    }
}

#[derive(Parser)]
#[command(
    name = "mana-scene-clinical",
    about = "Clinical boundary node: rules → engine → /SceneEvent"
)]
struct Args {
    #[arg(long)]
    config: String,
    /// Override the engine name (default: "flat").
    #[arg(long, default_value = "flat")]
    engine: String,
}

fn main() -> anyhow::Result<()> {
    mana_component::run::<ClinicalComponent>()
}

struct ClinicalBoot {
    cfg: ClinicalConfig,
    config_path: String,
    engine_name: String,
}

struct ClinicalComponent {
    config_path: String,
    rules_source: RulesSource,
    cfg: ClinicalConfig,
    rule_index_map: Vec<(ClinicalRule, usize)>,
    engine: Box<dyn ClinicalEngine>,
    publisher: SlicePublisher,
    clinical_state_publisher: SlicePublisher,
    scene_sub: Option<SliceSubscriber>,
    world_sub: Option<SliceSubscriber>,
    signal_sub: Option<SliceSubscriber>,
    /// Persistent signal frame (R2 signal-mode): carriers latch across ticks
    /// (sample-and-hold), stimuli are drained after each tick (edge-triggered).
    signal_frame: ClinicalSignalFrame,
    source_id: u32,

    // Health policy (from [health] TOML) + runtime state.
    stale_frame_us: u64,

    pulse_scenes: CounterHandle,
    pulse_receive_drops: CounterHandle,
    pulse_world_events: CounterHandle,
    pulse_schema_rejected: CounterHandle,
    pulse_events: CounterHandle,
    pulse_latency: HistogramHandle,
    pulse_stage: HistogramHandle,
    pulse_frames_stale: CounterHandle,
    pulse_engine_tick_us: HistogramHandle,
    pulse_clinical_states: CounterHandle,
    pulse_clinical_state_transitions: CounterHandle,
    pulse_signals_received: CounterHandle,
    pulse_drain_overflow: CounterHandle,
    /// FMEA-018 visibility with the frame-level staleness gate (ADR-014 D1):
    /// stale signals rejected by `ClinicalSignalFrame::ingest()` never reach
    /// the engine, so the engine's `clinical.stale_signal` counter can't see
    /// them. The boundary feeds the SAME counter from the frame's
    /// `stale_count` delta each tick — one counter, two gates, no blind spot.
    pulse_frame_stale: CounterHandle,
    /// Last `signal_frame.stale_count` value already reported to Pulse
    /// (the frame's count is cumulative; we publish deltas).
    last_stale_reported: usize,
    pulse_data_stale: CounterHandle,
    last_data: std::time::Instant,
    data_stale_ms: u64,
    drop_alarm_threshold: u64,
}

impl ManaComponent for ClinicalComponent {
    const NAME: &'static str = "mana-scene-clinical";
    type Config = ClinicalBoot;

    fn configure() -> anyhow::Result<(Self::Config, String)> {
        let args = Args::parse();
        let cfg = ClinicalConfig::from_file(&args.config)?;
        let prefix = cfg.bus.service_prefix.clone();
        Ok((
            ClinicalBoot {
                cfg,
                config_path: args.config,
                engine_name: args.engine,
            },
            prefix,
        ))
    }

    fn init(node: &Node<ipc::Service>, boot: Self::Config) -> anyhow::Result<Self> {
        let ClinicalBoot {
            cfg,
            config_path,
            engine_name,
        } = boot;
        let rules_source = cfg.rules.source;

        tracing::info!(
            stream = %cfg.stream.id,
            source = ?rules_source,
            engine = %engine_name,
            "mana-scene-clinical wiring transport"
        );

        let source_id = hash_source_id(&cfg.stream.id);

        // Build the engine from the raw [rules] TOML section
        // Pass the RAW [rules] table to the engine — re-serializing the parsed
        // RulesSection would drop every key it doesn't model (the HSM's stream_id,
        // monitoring.*), leaving the engine with no bed config. See config.rs.
        let engine = build_engine(&engine_name, source_id, &cfg.rules_raw)?;
        let inputs = engine.required_inputs();
        tracing::info!(engine = engine.name(), ?inputs, "clinical engine ready");
        // EPIC-H/H-1: honour the trait contract or fail loud. The node cannot yet
        // provision /Entity (deferred to v0.3.0), so a *scene-mode* engine that
        // requires it (e.g. `pose_source = "keypoints"`) must NOT be started —
        // silently feeding it `entities: None` would degrade posture to bbox
        // without anyone knowing. Fail at boot, not in silence.
        //
        // This guard is scene-mode only: in signal-mode the engine never receives
        // a SceneFrame from the node — the pose-detector consumes /Entity and emits
        // PostureLying/Upright signals, so `needs_entity` does not apply here.
        if rules_source == RulesSource::Scene && inputs.needs_entity {
            anyhow::bail!(
                "engine '{}' requires /Entity (keypoints) in scene-mode but the node cannot \
                 provision it yet (/Entity subscriber deferred to v0.3.0). Set \
                 `pose_source = \"bbox\"`, use `source = \"signals\"`, or wait for the /Entity \
                 wiring. Refusing to start with incomplete frames.",
                engine.name()
            );
        }

        // Map each clinical rule's zone name → positional index (world-source only)
        let rule_index_map: Vec<(ClinicalRule, usize)> = cfg
            .rules
            .clinical
            .iter()
            .enumerate()
            .map(|(i, r)| (r.clone(), i))
            .collect();

        let prefix = &cfg.bus.service_prefix;
        let scene_event_service = format!("{prefix}/SceneEvent");
        let clinical_state_service = format!("{prefix}/ClinicalState");

        let publisher = SlicePublisher::new_with_qos(
            node,
            &scene_event_service,
            std::mem::align_of::<SceneEventV1>(),
            Some(std::mem::size_of::<SceneEventV1>()),
            cfg.qos.profile_for("SceneEvent"),
        )?;

        let clinical_state_publisher = SlicePublisher::new_with_qos(
            node,
            &clinical_state_service,
            std::mem::align_of::<ClinicalStateV1>(),
            Some(std::mem::size_of::<ClinicalStateV1>()),
            cfg.qos.profile_for("ClinicalState"),
        )?;

        let scene_sub: Option<SliceSubscriber> = if rules_source == RulesSource::Scene {
            Some(
                SliceSubscriber::for_type_with_qos::<SceneMsgV1>(
                    node,
                    &format!("{prefix}/Scene"),
                    cfg.qos.profile_for("Scene"),
                )
                .context("subscribe /Scene")?,
            )
        } else {
            None
        };
        let world_sub: Option<SliceSubscriber> = if rules_source == RulesSource::World {
            Some(
                SliceSubscriber::for_type_with_qos::<WorldEventV1>(
                    node,
                    &format!("{prefix}/World"),
                    cfg.qos.profile_for("World"),
                )
                .context("subscribe /World")?,
            )
        } else {
            None
        };
        // R2 signal-mode: provision the /ClinicalSignal subscriber. Gate on the
        // engine's declared capability — `source = "signals"` with an engine that
        // does not support signal-mode (flat/dummy) would run blind. Fail loud.
        let signal_sub: Option<SliceSubscriber> = if rules_source == RulesSource::Signals {
            if !inputs.supports_signals {
                anyhow::bail!(
                    "source = \"signals\" but engine '{}' does not support signal-mode \
                     (supports_signals = false). Use engine = \"hsm\", or set a scene/world source.",
                    engine.name()
                );
            }
            Some(
                SliceSubscriber::for_type_with_qos::<ClinicalSignalV1>(
                    node,
                    &format!("{prefix}/ClinicalSignal"),
                    cfg.qos.profile_for("ClinicalSignal"),
                )
                .context("subscribe /ClinicalSignal")?,
            )
        } else {
            None
        };

        tracing::info!(
            scene_svc = format!("{prefix}/Scene"),
            world_svc = format!("{prefix}/World"),
            signal_svc = format!("{prefix}/ClinicalSignal"),
            scene_event_svc = %scene_event_service,
            clinical_state_svc = %clinical_state_service,
            "iceoryx2 services ready"
        );

        // Read Copy health thresholds before `cfg` is moved into Self.
        let stale_frame_us = cfg.health.stale_frame_us;
        let data_stale_ms = cfg.health.data_stale_ms;
        let drop_alarm_threshold = cfg.health.drop_alarm_threshold;
        // Sync the signal frame's confidence gate with the engine's floor so the
        // node and engine filter at the same threshold (no desync). Read before
        // `engine` is moved into Self.
        let mut signal_frame =
            ClinicalSignalFrame::with_confidence(engine.signal_confidence_floor());
        // Same pattern for staleness: the frame's ingest gate and the engine's
        // internal filter use the same threshold. If the engine doesn't support
        // staleness filtering, the gate is a no-op (None). Engines retain their
        // own filter as defense-in-depth (the engine's tick_signals may re-filter).
        if let Some(stale_us) = engine.stale_threshold_us() {
            signal_frame = signal_frame.with_stale_threshold_us(stale_us);
        }

        Ok(Self {
            config_path,
            rules_source,
            cfg,
            rule_index_map,
            engine,
            publisher,
            clinical_state_publisher,
            scene_sub,
            world_sub,
            signal_sub,
            signal_frame,
            source_id,
            stale_frame_us,
            pulse_scenes: mana_pulse::counter("scenes.received"),
            pulse_receive_drops: mana_pulse::counter("receive.drops"),
            pulse_world_events: mana_pulse::counter("world_events.received"),
            pulse_schema_rejected: mana_pulse::counter("schema.rejected"),
            pulse_events: mana_pulse::counter("scene_events.published"),
            pulse_latency: mana_pulse::histogram("scene_event.latency_us"),
            pulse_stage: mana_pulse::histogram("clinical.stage_us"),
            pulse_frames_stale: mana_pulse::counter("frames.stale"),
            pulse_engine_tick_us: mana_pulse::histogram("engine.tick_us"),
            pulse_clinical_states: mana_pulse::counter("clinical_state.published"),
            pulse_clinical_state_transitions: mana_pulse::counter("clinical_state.transitions"),
            pulse_signals_received: mana_pulse::counter("signals.received"),
            pulse_drain_overflow: mana_pulse::counter("clinical.drain_overflow"),
            // Same label the HSM engine registers — the registry hands back the
            // same counter, so frame-gate and engine-gate rejections sum.
            pulse_frame_stale: mana_pulse::counter("clinical.stale_signal"),
            last_stale_reported: 0,
            pulse_data_stale: mana_pulse::counter("data.stale"),
            last_data: std::time::Instant::now(),
            data_stale_ms,
            drop_alarm_threshold,
        })
    }

    fn tick(&mut self) -> anyhow::Result<bool> {
        // Safety gate: if upstream stopped producing ANY data, the component
        // is blind — report explicitly rather than silently looping Ok(false).
        let stale_ms = self.last_data.elapsed().as_millis() as u64;
        if stale_ms > self.data_stale_ms {
            self.pulse_data_stale.inc();
            if self.pulse_data_stale.get().is_power_of_two() {
                tracing::error!(
                        target: "alarm",
                        stale_ms,
                        threshold_ms = self.data_stale_ms,
                    total_stale_ticks = self.pulse_data_stale.get(),
                    "BLIND ALARM — no input data for {}s; upstream (scene-spatial/world) may be frozen. \
                     Clinical rules are blind — patient monitoring is degraded.",
                    stale_ms / 1000
                );
            }
        }
        // Drop escalation: accumulated receive.drops → auto-alarm.
        // No need to run doctor — operator sees this in logs immediately.
        let drops = self.pulse_receive_drops.get();
        if drops >= self.drop_alarm_threshold && drops.is_power_of_two() {
            tracing::error!(
                target: "alarm",
                total_drops = drops,
                source = ?self.rules_source,
                "DROP ALARM — {} input drops accumulated. Upstream publisher may be stalled \
                 or the bus is degraded. Check scene-spatial / world health with \
                 `mana-topic hz` and `mana-ctl doctor`.",
                drops
            );
        }
        // Hot-reconfigure: /CtlCommand RECONFIGURE → re-read TOML, rebuild engine.
        if mana_pulse::is_reconfigure_requested() {
            match ClinicalConfig::from_file(&self.config_path) {
                Ok(new_cfg) => {
                    if new_cfg.rules.source != self.rules_source {
                        tracing::warn!(
                            old = ?self.rules_source,
                            new = ?new_cfg.rules.source,
                            "rules_source changed — restart the component for it to take effect"
                        );
                    }
                    // Raw [rules] to the engine (same reason as init).
                    self.engine.reconfigure(&new_cfg.rules_raw)?;
                    self.cfg = new_cfg;
                    tracing::info!(engine = self.engine.name(), "reconfigured clinical engine");
                }
                Err(e) => {
                    tracing::warn!(error = %e, "reconfigure failed — keeping current engine");
                }
            }
            mana_pulse::clear_reconfigure();
        }

        let tick_start = std::time::Instant::now();
        let events: Vec<SceneEventV1> = match self.rules_source {
            RulesSource::Scene => {
                let sub = match &self.scene_sub {
                    Some(s) => s,
                    None => {
                        tracing::error!("scene_sub not initialised for Scene rules_source");
                        return Ok(false);
                    }
                };
                let validated = match sub.receive_latest_checked::<SceneMsgV1>() {
                    Ok(Some(v)) => v,
                    Ok(None) => {
                        self.pulse_receive_drops.inc();
                        return Ok(false);
                    }
                    Err(ManaBusError::UnknownSchemaVersion { got: v, .. }) => {
                        self.pulse_schema_rejected.inc();
                        if self.pulse_schema_rejected.get().is_power_of_two() {
                            tracing::warn!(
                                schema = v,
                                expected = SceneMsgV1::CURRENT_SCHEMA_VERSION,
                                total_rejected = self.pulse_schema_rejected.get(),
                                "/Scene schema mismatch"
                            );
                        }
                        return Ok(false);
                    }
                    Err(e) => {
                        self.pulse_receive_drops.inc();
                        tracing::error!(error = %e, "/Scene receive/validation error");
                        return Ok(false);
                    }
                };
                let msg: &SceneMsgV1 = validated.typed();

                self.last_data = std::time::Instant::now();
                self.pulse_scenes.inc();

                // EPIC-H/H-3: staleness. A frozen upstream (camera / scene-spatial)
                // keeps the last `/Scene` sample available; without this check the
                // engine would accumulate timers on a frame that is no longer live.
                // "Nothing happening" is normal for a watched patient — but a stale
                // *input* is a blind spot, and the node must know it is blind.
                // `elapsed_us_since` returns None across an NTP step; in that case
                // we cannot judge age, so we proceed (don't block on uncertainty).
                if let Some(age_us) = mana_types::elapsed_us_since(msg.timestamp_ns) {
                    self.pulse_latency.observe(age_us);
                    if age_us > self.stale_frame_us {
                        self.pulse_frames_stale.inc();
                        if self.pulse_frames_stale.get().is_power_of_two() {
                            tracing::warn!(
                                age_ms = age_us / 1000,
                                threshold_ms = self.stale_frame_us / 1000,
                                total_stale = self.pulse_frames_stale.get(),
                                "/Scene input is stale — upstream may be frozen; degrading (frame not evaluated)"
                            );
                        }
                        // Degrade: don't evaluate a stale frame as if it were live.
                        return Ok(false);
                    }
                }

                let frame = SceneFrame {
                    scene: msg,
                    entities: None, // /Entity subscriber deferred to v0.3.0
                };
                let engine_start = std::time::Instant::now();
                let events = self.engine.tick(&frame);
                self.pulse_engine_tick_us
                    .observe(engine_start.elapsed().as_micros() as u64);
                events
            }
            RulesSource::World => {
                let sub = match &self.world_sub {
                    Some(s) => s,
                    None => {
                        tracing::error!("world_sub not initialised for World rules_source");
                        return Ok(false);
                    }
                };
                let validated = match sub.receive_latest_checked::<WorldEventV1>() {
                    Ok(Some(v)) => v,
                    Ok(None) => {
                        self.pulse_receive_drops.inc();
                        return Ok(false);
                    }
                    Err(ManaBusError::UnknownSchemaVersion { got: v, .. }) => {
                        self.pulse_schema_rejected.inc();
                        if self.pulse_schema_rejected.get().is_power_of_two() {
                            tracing::warn!(
                                schema = v,
                                expected = WorldEventV1::CURRENT_SCHEMA_VERSION,
                                total_rejected = self.pulse_schema_rejected.get(),
                                "/World schema mismatch"
                            );
                        }
                        return Ok(false);
                    }
                    Err(e) => {
                        self.pulse_receive_drops.inc();
                        tracing::warn!(error = %e, "/World receive/validation error");
                        return Ok(false);
                    }
                };
                let we: &WorldEventV1 = validated.typed();

                self.last_data = std::time::Instant::now();
                self.pulse_world_events.inc();
                mana_clinical_flat::world_eval::evaluate_world(
                    std::slice::from_ref(we),
                    &self.rule_index_map,
                    &self.cfg.rules.world_zones,
                    self.source_id,
                )
            }
            RulesSource::Signals => {
                // R2 signal-mode: drain /ClinicalSignal into the persistent frame.
                // Carriers latch (sample-and-hold, latest-wins per kind); stimuli
                // queue (FIFO, must not be dropped). Drain ALL (bounded) — unlike
                // scene/world (latest-only), a stimulus like BedExit cannot be lost.
                if let Some(sub) = &self.signal_sub {
                    let mut drained = 0usize;
                    for _ in 0..MAX_DRAIN_SIGNALS {
                        match sub.receive() {
                            Ok(Some(sample)) => {
                                match bytemuck::try_from_bytes::<ClinicalSignalV1>(sample.payload())
                                {
                                    Ok(sig) => {
                                        self.last_data = std::time::Instant::now();
                                        self.signal_frame.ingest(*sig);
                                        self.pulse_signals_received.inc();
                                        drained += 1;
                                    }
                                    Err(_) => {
                                        self.pulse_schema_rejected.inc();
                                        if self.pulse_schema_rejected.get().is_power_of_two() {
                                            tracing::warn!(
                                                total_rejected = self.pulse_schema_rejected.get(),
                                                "/ClinicalSignal cast failed — malformed signal"
                                            );
                                        }
                                    }
                                }
                            }
                            Ok(None) => {
                                self.pulse_receive_drops.inc();
                                break;
                            }
                            Err(e) => {
                                self.pulse_receive_drops.inc();
                                tracing::warn!(error = %e, "/ClinicalSignal receive error");
                                break;
                            }
                        }
                    }
                    if drained >= MAX_DRAIN_SIGNALS {
                        // Kernel discipline: a count proxy ("128 drained → overflow")
                        // reports false positives when exactly 128 signals arrive
                        // and the queue is empty. Confirm with one extra receive().
                        // The probe sample is INGESTED, never discarded — a clinical
                        // signal (a BedExit stimulus is a discrete event that will
                        // not be re-emitted) is never sacrificed for a diagnostic
                        // counter; that loss is exactly what FMEA-017 is about.
                        if let Ok(Some(sample)) = sub.receive() {
                            match bytemuck::try_from_bytes::<ClinicalSignalV1>(sample.payload()) {
                                Ok(sig) => {
                                    self.last_data = std::time::Instant::now();
                                    self.signal_frame.ingest(*sig);
                                    self.pulse_signals_received.inc();
                                }
                                Err(_) => {
                                    self.pulse_schema_rejected.inc();
                                }
                            }
                            self.pulse_drain_overflow.inc();
                            if self.pulse_drain_overflow.get().is_power_of_two() {
                                tracing::warn!(
                                    total_overflows = self.pulse_drain_overflow.get(),
                                    cap = MAX_DRAIN_SIGNALS,
                                    "clinical signal drain overflow — {MAX_DRAIN_SIGNALS}-signal cap exceeded; \
                                     probe signal ingested, remaining signals stay queued for next tick. \
                                     FMEA-017: perceptor burst may delay signal delivery \
                                     (counter: clinical.drain_overflow)"
                                );
                            }
                        }
                    }
                } else {
                    tracing::error!("signal_sub not initialised for Signals rules_source");
                    return Ok(false);
                }

                // FMEA-018: publish staleness rejections made by the frame gate
                // (delta — the frame's stale_count is cumulative). Without this,
                // the frame-level gate (ADR-014 D1) silently absorbs what the
                // engine's clinical.stale_signal counter used to report.
                let frame_stale = self.signal_frame.stale_count;
                if frame_stale > self.last_stale_reported {
                    for _ in self.last_stale_reported..frame_stale {
                        self.pulse_frame_stale.inc();
                    }
                    self.last_stale_reported = frame_stale;
                }

                let engine_start = std::time::Instant::now();
                let events = self.engine.tick_signals(&self.signal_frame);
                self.pulse_engine_tick_us
                    .observe(engine_start.elapsed().as_micros() as u64);

                // Stimuli are edge-triggered: consumed by this tick, cleared now so
                // the next tick does not re-process them. Carriers persist (latch).
                self.signal_frame.drain_stimuli();

                events
            }
        };

        let mut published = false;
        for wire in &events {
            tracing::info!(
                event_type = ?wire.event_type,
                frame_id = wire.frame_id,
                "scene event emitted"
            );
            'event_pub: {
                let mut sample = match self
                    .publisher
                    .loan_slice(std::mem::size_of::<SceneEventV1>())
                {
                    Ok(s) => s,
                    Err(e) => {
                        tracing::warn!("scene event loan error: {e:#}");
                        break 'event_pub;
                    }
                };
                sample
                    .payload_mut()
                    .copy_from_slice(bytemuck::bytes_of(wire));
                if let Err(e) = sample.send() {
                    tracing::warn!("scene event send error: {e:#}");
                } else {
                    self.pulse_events.inc();
                    published = true;
                }
            }
        }
        if published {
            let stage_us = tick_start.elapsed().as_micros() as u64;
            self.pulse_stage.observe(stage_us);
        }

        // EPIC-E/E-1: Drain and publish /ClinicalState after the engine tick.
        // world1 consumes this to build the per-subject clinical timeline.
        if let Some(cs) = self.engine.drain_clinical_state() {
            'cs_pub: {
                let mut sample = match self
                    .clinical_state_publisher
                    .loan_slice(std::mem::size_of::<ClinicalStateV1>())
                {
                    Ok(s) => s,
                    Err(e) => {
                        tracing::warn!("clinical state loan error: {e:#}");
                        break 'cs_pub;
                    }
                };
                sample
                    .payload_mut()
                    .copy_from_slice(bytemuck::bytes_of(&cs));
                if let Err(e) = sample.send() {
                    tracing::warn!("clinical state send error: {e:#}");
                } else {
                    self.pulse_clinical_states.inc();
                    self.pulse_clinical_state_transitions.inc();
                    tracing::info!(
                        state = ?cs.state,
                        prev = ?cs.prev_state,
                        trigger_kind = ?cs.trigger_signal_kind,
                        "clinical state published"
                    );
                    published = true;
                }
            }
        }

        Ok(published)
    }

    /// EPIC-H/H-5: on SIGTERM/SIGINT, record a final health summary before the
    /// node stops emitting. The engine holds no external resources (its state
    /// drops with the box), so safe-state here is forensic: a clinical audit
    /// wants the last-known health of a node that just went down.
    fn enter_safe_state(&mut self) {
        tracing::info!(
            engine = self.engine.name(),
            events_published = self.pulse_events.get(),
            frames_stale = self.pulse_frames_stale.get(),
            clinical_states = self.pulse_clinical_states.get(),
            clinical_transitions = self.pulse_clinical_state_transitions.get(),
            "clinical node entering safe state — final health summary"
        );
    }
}
