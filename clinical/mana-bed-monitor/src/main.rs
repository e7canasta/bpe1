//! Bed-monitoring sink node.
//! =========================================================
//! A pure /Scene consumer (like mana-bag): it publishes nothing on the bus,
//! it observes the role-enriched scene from mana-scene-spatial and drives a
//! room-level FSM (fsm.rs) that raises bed-monitoring events:
//!
//!   • ≥2 personas          → "habitación asistida"
//!   • residente POI en cama → "residente en cama"
//!   • residente POI→Active  → ALERTA "residente intentando levantarse"
//!
//! Events are surfaced via tracing: state changes at info, the get-up alert at
//! error with target "alarm" (the convention the rest of the pipeline uses so
//! the supervisor / log scrapers page on it). Keeping this a sink means it can
//! be added to a running graph without touching the clinical engine path.

#![forbid(unsafe_code)]

use anyhow::Context;
use clap::Parser;
use iceoryx2::node::Node;
use iceoryx2::service::ipc;
use mana_bus::{ManaBusError, SlicePublisher, SliceSubscriber};
use mana_component::ManaComponent;
use mana_pulse::CounterHandle;
use mana_types::bed_event::{hash_source_id, parts_label_es, BedEventV1, BedRoomState};
use mana_types::pose::PoseBatchV1;
use mana_types::scene_msg::SceneMsgV1;

mod config;
mod fsm;
mod in_bed;

use config::BedMonitorConfig;
use fsm::{heapless_events::Events, BedEvent, BedMonitor, RoomObservation, RoomState};
use in_bed::{InBedCfg, InBedMonitor};

/// Map the FSM's room state to the wire discriminant.
fn to_wire_state(s: RoomState) -> BedRoomState {
    match s {
        RoomState::Unknown => BedRoomState::Unknown,
        RoomState::Empty => BedRoomState::Empty,
        RoomState::Occupied => BedRoomState::Occupied,
        RoomState::ResidentInBed => BedRoomState::ResidentInBed,
        RoomState::Assisted => BedRoomState::Assisted,
    }
}

#[derive(Parser)]
#[command(
    name = "mana-bed-monitor",
    about = "Bed-monitoring sink: /Scene → room FSM → assisted / in-bed / get-up alerts"
)]
struct Args {
    #[arg(long)]
    config: String,
}

fn main() -> anyhow::Result<()> {
    mana_component::run::<BedMonitorComponent>()
}

struct BedMonitorComponent {
    subscriber: SliceSubscriber,
    publisher: SlicePublisher,
    monitor: BedMonitor,
    events: Events,
    stream_id: String,
    source_id: u32,

    // In-bed posture substate (opt-in). `pose_sub` is Some only when enabled.
    in_bed_cfg: InBedCfg,
    in_bed: InBedMonitor,
    pose_sub: Option<SliceSubscriber>,
    bed_zone: String,
    pose_stale_ms: u64,
    last_pose: Option<std::time::Instant>,

    // Heartbeat: periodic snapshot so late-joining subscribers/recorders sync.
    heartbeat_secs: u64,
    last_publish: std::time::Instant,

    // Optional append-only event log (JSON lines) tailed by the panel bridge.
    // The node stays UI-agnostic — it just appends every published event here.
    event_log: Option<std::path::PathBuf>,

    last_data: std::time::Instant,
    data_stale_ms: u64,
    drop_alarm_threshold: u64,

    pulse_scenes: CounterHandle,
    pulse_receive_drops: CounterHandle,
    pulse_schema_rejected: CounterHandle,
    pulse_state_changes: CounterHandle,
    pulse_alerts: CounterHandle,
    pulse_published: CounterHandle,
    pulse_publish_errors: CounterHandle,
    pulse_substate_changes: CounterHandle,
    pulse_data_stale: CounterHandle,
}

impl ManaComponent for BedMonitorComponent {
    const NAME: &'static str = "mana-bed-monitor";
    type Config = BedMonitorConfig;

    fn configure() -> anyhow::Result<(Self::Config, String)> {
        let args = Args::parse();
        let cfg = BedMonitorConfig::from_file(&args.config)?;
        let prefix = cfg.bus.service_prefix.clone();
        Ok((cfg, prefix))
    }

    fn init(node: &Node<ipc::Service>, cfg: Self::Config) -> anyhow::Result<Self> {
        let prefix = &cfg.bus.service_prefix;
        let scene_service = format!("{prefix}/Scene");
        let bed_event_service = format!("{prefix}/BedEvent");

        tracing::info!(
            stream = %cfg.stream.id,
            scene_svc = %scene_service,
            bed_event_svc = %bed_event_service,
            "mana-bed-monitor wiring transport"
        );

        let subscriber = SliceSubscriber::for_type_with_qos::<SceneMsgV1>(
            node,
            &scene_service,
            cfg.qos.profile_for("Scene"),
        )
        .context("subscribe /Scene")?;

        let publisher = SlicePublisher::new_with_qos(
            node,
            &bed_event_service,
            std::mem::align_of::<BedEventV1>(),
            Some(std::mem::size_of::<BedEventV1>()),
            cfg.qos.profile_for("BedEvent"),
        )
        .context("create /BedEvent publisher")?;

        // In-bed substate: subscribe to /Pose ONLY when enabled — a disabled
        // subprofile must not consume a /Pose slot or evaluate anything.
        let in_bed_settings = &cfg.bed_monitor.in_bed;
        let in_bed_cfg = in_bed_settings.to_in_bed_cfg();
        let pose_sub = if in_bed_cfg.enabled {
            let pose_service = format!("{prefix}/Pose");
            tracing::info!(
                pose_svc = %pose_service,
                bed_zone = %in_bed_settings.bed_zone,
                edge_margin = in_bed_settings.edge_margin,
                "in-bed posture substate ENABLED — subscribing to /Pose"
            );
            Some(
                SliceSubscriber::for_type_with_qos::<PoseBatchV1>(
                    node,
                    &pose_service,
                    cfg.qos.profile_for("Pose"),
                )
                .context("subscribe /Pose")?,
            )
        } else {
            None
        };

        Ok(Self {
            subscriber,
            publisher,
            monitor: BedMonitor::new(cfg.bed_monitor.to_fsm_cfg()),
            events: Events::default(),
            source_id: hash_source_id(&cfg.stream.id),
            stream_id: cfg.stream.id,
            in_bed_cfg,
            in_bed: InBedMonitor::new(in_bed_cfg),
            pose_sub,
            bed_zone: in_bed_settings.bed_zone.clone(),
            pose_stale_ms: in_bed_settings.pose_stale_ms,
            last_pose: None,
            heartbeat_secs: cfg.bed_monitor.heartbeat_secs,
            last_publish: std::time::Instant::now(),
            event_log: {
                let p = cfg.bed_monitor.event_log_path.trim();
                (!p.is_empty()).then(|| std::path::PathBuf::from(p))
            },
            last_data: std::time::Instant::now(),
            data_stale_ms: cfg.health.data_stale_ms,
            drop_alarm_threshold: cfg.health.drop_alarm_threshold,
            pulse_scenes: mana_pulse::counter("scenes.received"),
            pulse_receive_drops: mana_pulse::counter("receive.drops"),
            pulse_schema_rejected: mana_pulse::counter("schema.rejected"),
            pulse_state_changes: mana_pulse::counter("room.state_changes"),
            pulse_alerts: mana_pulse::counter("bed.alerts"),
            pulse_published: mana_pulse::counter("bed_event.published"),
            pulse_publish_errors: mana_pulse::counter("publish.errors"),
            pulse_substate_changes: mana_pulse::counter("bed.substate_changes"),
            pulse_data_stale: mana_pulse::counter("data.stale"),
        })
    }

    fn tick(&mut self) -> anyhow::Result<bool> {
        // Blind gate: no /Scene for too long → the monitor is not watching.
        let stale_ms = self.last_data.elapsed().as_millis() as u64;
        if stale_ms > self.data_stale_ms {
            self.pulse_data_stale.inc();
            if self.pulse_data_stale.get().is_power_of_two() {
                tracing::error!(
                    target: "alarm",
                    stale_ms,
                    threshold_ms = self.data_stale_ms,
                    "BLIND ALARM — no /Scene for {}s; scene-spatial may be frozen. \
                     Bed monitoring is degraded.",
                    stale_ms / 1000
                );
            }
        }

        // Realtime-native: act on the freshest scene only, never drain backlog.
        let validated = match self.subscriber.receive_latest_checked::<SceneMsgV1>() {
            Ok(Some(v)) => v,
            Ok(None) => {
                // No fresh /Scene since the last poll. This is the NORMAL idle
                // case for a sink polling faster than scene-spatial produces
                // (keep-last topic) — NOT a drop. Counting it would flood a
                // false DROP ALARM every tick. A genuinely stalled upstream is
                // caught by the staleness (BLIND ALARM) gate above. Idle tick.
                return Ok(false);
            }
            Err(ManaBusError::UnknownSchemaVersion { got: v, .. }) => {
                self.pulse_schema_rejected.inc();
                if self.pulse_schema_rejected.get().is_power_of_two() {
                    tracing::warn!(
                        schema = v,
                        expected = SceneMsgV1::CURRENT_SCHEMA_VERSION,
                        "/Scene schema mismatch — skipping"
                    );
                }
                return Ok(false);
            }
            Err(e) => {
                // A real transport fault (not idle). Count and escalate on
                // threshold — genuine errors should surface a DROP ALARM.
                self.pulse_receive_drops.inc();
                let d = self.pulse_receive_drops.get();
                if d == self.drop_alarm_threshold
                    || (d > self.drop_alarm_threshold && d.is_power_of_two())
                {
                    tracing::error!(
                        target: "alarm",
                        total_drops = d,
                        error = %e,
                        "DROP ALARM — {} /Scene receive errors. Bus may be degraded.",
                        d
                    );
                }
                tracing::warn!(error = %e, "/Scene receive error — retrying");
                return Ok(false);
            }
        };

        let msg: &SceneMsgV1 = validated.typed();
        self.last_data = std::time::Instant::now();
        self.pulse_scenes.inc();

        let obs = RoomObservation::from_scene(msg);
        self.monitor.observe(obs, &mut self.events);

        // NOTE on readiness: consuming a fresh /Scene IS the unit of work for
        // this sink, so we return Ok(true) below whether or not an event was
        // emitted. "Nothing changed" is the normal, healthy state for a watched
        // patient — but readiness is sticky-decayed (mark_produced, ~5s window),
        // so only marking produced on rare state changes would let the watchdog
        // declare the node not-ready and kill+restart it. As long as scenes flow
        // we are actively monitoring → ready.

        for evt in self.events.iter() {
            let wire = match evt {
                BedEvent::StateChanged { from, to } => {
                    self.pulse_state_changes.inc();
                    tracing::info!(
                        target: "bed_monitor",
                        stream = %self.stream_id,
                        frame_id = msg.frame_id,
                        from = from.label_es(),
                        to = to.label_es(),
                        n_present = obs.n_present,
                        "estado de sala: {}",
                        to.label_es()
                    );
                    BedEventV1::state_change(
                        msg.frame_id,
                        msg.timestamp_ns,
                        self.source_id,
                        to_wire_state(*from),
                        to_wire_state(*to),
                        obs.n_present,
                    )
                }
                BedEvent::Alert(alert) => {
                    self.pulse_alerts.inc();
                    tracing::error!(
                        target: "alarm",
                        stream = %self.stream_id,
                        frame_id = msg.frame_id,
                        "🔴 ALERTA — {}",
                        alert.label_es()
                    );
                    BedEventV1::get_up_alert(
                        msg.frame_id,
                        msg.timestamp_ns,
                        self.source_id,
                        obs.n_present,
                    )
                }
            };
            self.publish(&wire);
            self.last_publish = std::time::Instant::now();
        }

        // ── In-bed posture substate (nested HSM under ResidentInBed) ──
        // Only active when enabled AND the room is a lone resident in bed.
        if self.in_bed_cfg.enabled {
            self.evaluate_in_bed(msg);
        }

        // ── Heartbeat: periodic snapshot of the current state ──────────
        // So a subscriber joining mid-stream (recorder, dashboard) syncs to the
        // current state within one heartbeat, instead of waiting for the next
        // transition. Edge-only events leave a late joiner blind; this fixes it.
        if self.heartbeat_secs > 0 && self.last_publish.elapsed().as_secs() >= self.heartbeat_secs {
            let hb = BedEventV1::heartbeat(
                msg.frame_id,
                msg.timestamp_ns,
                self.source_id,
                to_wire_state(self.monitor.state()),
                self.in_bed.substate(),
                obs.n_present,
            );
            self.publish(&hb);
            self.last_publish = std::time::Instant::now();
        }

        Ok(true)
    }

    fn enter_safe_state(&mut self) {
        tracing::info!(
            state = self.monitor.state().label_es(),
            substate = self.in_bed.substate().label_es(),
            scenes = self.pulse_scenes.get(),
            state_changes = self.pulse_state_changes.get(),
            substate_changes = self.pulse_substate_changes.get(),
            alerts = self.pulse_alerts.get(),
            published = self.pulse_published.get(),
            "bed-monitor entering safe state — final summary"
        );
    }
}

impl BedMonitorComponent {
    /// Evaluate the in-bed posture substate. No-op unless the room is a lone
    /// resident in bed and a fresh /Pose is available. Publishes substate
    /// transitions (LimbNearEdge / LimbOutOfBed / HeadOffBed / InBedSettled).
    fn evaluate_in_bed(&mut self, msg: &SceneMsgV1) {
        // Substate only lives inside ResidentInBed. Anywhere else, drop it so a
        // later re-entry starts clean (and no stale substate lingers).
        if self.monitor.state() != RoomState::ResidentInBed {
            self.in_bed.reset();
            return;
        }

        // Need the bed rectangle from this scene.
        let Some(rect) = in_bed::bed_rect_from_scene(msg, &self.bed_zone) else {
            return;
        };

        // Drain the freshest /Pose. Missing/occluded/stale → don't evaluate
        // (leave the substate as-is; a stale skeleton must not raise an alert).
        let Some(sub) = &self.pose_sub else { return };
        let batch = match sub.receive_latest_checked::<PoseBatchV1>() {
            Ok(Some(v)) => {
                self.last_pose = Some(std::time::Instant::now());
                v
            }
            Ok(None) => {
                // No new pose since last poll — normal. Only bail out of
                // evaluation if the last pose is now too old.
                if self
                    .last_pose
                    .is_none_or(|t| t.elapsed().as_millis() as u64 > self.pose_stale_ms)
                {
                    self.in_bed.reset();
                }
                return;
            }
            Err(ManaBusError::UnknownSchemaVersion { .. }) => {
                self.pulse_schema_rejected.inc();
                return;
            }
            Err(e) => {
                tracing::warn!(error = %e, "/Pose receive error — skipping substate");
                return;
            }
        };
        let pose_batch: &PoseBatchV1 = batch.typed();

        // Staleness on the pose's own timestamp (frozen upstream keeps the last
        // sample available — an old skeleton must not drive alerts).
        if let Some(age_us) = mana_types::elapsed_us_since(pose_batch.timestamp_ns) {
            if age_us / 1000 > self.pose_stale_ms {
                self.in_bed.reset();
                return;
            }
        }

        let Some(pose) = in_bed::best_pose(pose_batch) else {
            return;
        };

        let (assessed, parts) = in_bed::assess(&rect, pose, &self.in_bed_cfg);
        let Some(evt) = self.in_bed.observe(assessed, parts) else {
            return;
        };

        self.pulse_substate_changes.inc();
        // Head off bed is a strong (fall-risk) alert; other substate changes are
        // informational (near-edge / limb-out / resettled).
        let wire = BedEventV1::in_bed_event(
            msg.frame_id,
            msg.timestamp_ns,
            self.source_id,
            evt.kind,
            evt.substate,
            evt.parts,
        );
        match evt.substate {
            mana_types::bed_event::BedSubstate::HeadOffBed => {
                self.pulse_alerts.inc();
                tracing::error!(
                    target: "alarm",
                    stream = %self.stream_id,
                    frame_id = msg.frame_id,
                    parts = parts_label_es(evt.parts),
                    "🔴 ALERTA — {} ({})",
                    evt.substate.label_es(),
                    parts_label_es(evt.parts)
                );
            }
            _ => {
                tracing::info!(
                    target: "bed_monitor",
                    stream = %self.stream_id,
                    frame_id = msg.frame_id,
                    parts = parts_label_es(evt.parts),
                    "subestado en cama: {}",
                    evt.substate.label_es()
                );
            }
        }
        self.publish(&wire);
        self.last_publish = std::time::Instant::now();
    }

    /// Append one published event as a JSON line to the event log (if
    /// configured). This is the node's only UI-facing output — a neutral log
    /// tailed by the panel bridge. `to_state`/`substate` of the last line are
    /// always the current state (heartbeats keep it fresh). Best-effort; a
    /// write error is sampled and never takes down monitoring.
    fn append_event_log(&self, wire: &BedEventV1) {
        use std::io::Write;
        let Some(path) = &self.event_log else { return };

        let kind = wire.kind_enum().map(|k| k.label()).unwrap_or("unknown");
        let room = wire.to_state_enum().unwrap_or(BedRoomState::Unknown);
        let sub = wire
            .substate_enum()
            .unwrap_or(mana_types::bed_event::BedSubstate::NotMonitored);
        let updated_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);

        // Machine keys (for mapping) + Spanish labels (for display). All values
        // are enum strings / config id → no JSON escaping needed.
        let line = format!(
            "{{\"kind\":\"{}\",\"room_state\":\"{}\",\"room_state_label\":\"{}\",\
             \"substate\":\"{}\",\"substate_label\":\"{}\",\"parts\":\"{}\",\
             \"n_present\":{},\"frame_id\":{},\"timestamp_ns\":{},\
             \"updated_ms\":{},\"stream\":\"{}\"}}\n",
            kind,
            room.key(),
            room.label_es(),
            sub.key(),
            sub.label_es(),
            parts_label_es(wire.parts),
            wire.n_present,
            wire.frame_id,
            wire.timestamp_ns,
            updated_ms,
            self.stream_id,
        );

        let write = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .and_then(|mut f| f.write_all(line.as_bytes()));
        if let Err(e) = write {
            if self.pulse_publish_errors.get().is_multiple_of(64) {
                tracing::warn!(error = %e, path = %path.display(), "event log append failed");
            }
        }
    }

    /// Publish a bed event on /BedEvent (and mirror it to the event log). Loan/
    /// send errors are non-fatal — a dropped event must not take down the monitor.
    fn publish(&self, wire: &BedEventV1) {
        self.append_event_log(wire);
        let bytes: &[u8] = bytemuck::bytes_of(wire);
        match self.publisher.loan_slice(bytes.len()) {
            Ok(mut sample) => {
                sample.payload_mut().copy_from_slice(bytes);
                if let Err(e) = sample.send() {
                    self.pulse_publish_errors.inc();
                    tracing::warn!("bed event send error: {e:#}");
                } else {
                    self.pulse_published.inc();
                }
            }
            Err(e) => {
                self.pulse_publish_errors.inc();
                tracing::warn!("bed event loan error: {e:#}");
            }
        }
    }
}
