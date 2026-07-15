//! mana-scene-spatial/src/main.rs — Entry point for scene₀
//! ===========================================================
//! Scene₀ subscribes to /Entity (consolidated perception entities),
//! evaluates spatial containment against ROIs, assigns EntityRole,
//! and publishes role-enriched SceneMsgV1 on /Scene.
//!
//! ADR-002: /Scene is the public topic connecting scene₀ to scene₁.
//! ADR-005: EntityRole lives in SceneEntityV1 (on /Scene), never in EntityV1.
//!
//! Lifecycle is owned by `mana_component::run` — see the `ManaComponent`
//! impl. Scene₀ is a pure, stateless-per-frame geometric transform; the
//! only retained state is the PoiLock hysteresis machine.

#![forbid(unsafe_code)]

use anyhow::Context;
use clap::Parser;
use iceoryx2::node::Node;
use iceoryx2::service::ipc;
use mana_bus::{EntityBatch, SlicePublisher, SliceSubscriber};
use mana_component::ManaComponent;
use mana_pulse::{CounterHandle, HistogramHandle};
use mana_types::entity::EntityBatchV1;
use mana_types::entity::MAX_ENTITIES;
use mana_types::scene_msg::{SceneMsgV1, MAX_SCENE_ENTITIES};
use mana_types::staging::body::BodyBatchV1;

mod bbox;
mod config;
mod line_zone;
mod poi_lock;
mod polygon_zone;
mod roi;
mod role;

// End-to-end seam test: pose → PoiLock → role → clinical (see seam_test.rs).
#[cfg(test)]
mod seam_test;

#[derive(Parser)]
#[command(
    name = "mana-scene-spatial",
    about = "Scene spatial: Entity → zones → /Scene"
)]
struct Args {
    #[arg(long)]
    config: String,
}

fn main() -> anyhow::Result<()> {
    mana_component::run::<SpatialComponent>()
}

/// Scene₀ component: /Entity → zone containment + roles → /Scene.
struct SpatialComponent {
    subscriber: SliceSubscriber,
    body_subscriber: SliceSubscriber,
    publisher: SlicePublisher,
    rois: roi::RoiZones,
    poi_lock: poi_lock::PoiLock,
    membership: config::ZoneMembershipConfig,
    source_id: [u8; 48],
    last_data: std::time::Instant,
    last_body_batch: Option<BodyBatchV1>,
    data_timeout_ms: u64,
    drop_alarm_threshold: u64,

    pulse_dropped: CounterHandle,
    pulse_receive_drops: CounterHandle,
    pulse_publish_errors: CounterHandle,
    pulse_entities: CounterHandle,
    pulse_scene_pub: CounterHandle,
    pulse_latency: HistogramHandle,
    pulse_stage: HistogramHandle,
    pulse_line_crossings: CounterHandle,
    pulse_data_stale: CounterHandle,
}

// If no /Entity data arrives for this long, the component is blind —
// upstream (ingest, detect, track) may be frozen. Report explicitly
// rather than silently returning Ok(false) forever.
// Actual thresholds read from [health] in launch TOML (default: 10s, 10 drops).

impl ManaComponent for SpatialComponent {
    const NAME: &'static str = "mana-scene-spatial";
    type Config = config::SpatialConfig;

    fn configure() -> anyhow::Result<(Self::Config, String)> {
        let args = Args::parse();
        let cfg = config::SpatialConfig::from_file(&args.config)?;
        let prefix = cfg.bus.service_prefix.clone();
        Ok((cfg, prefix))
    }

    fn init(node: &Node<ipc::Service>, cfg: Self::Config) -> anyhow::Result<Self> {
        tracing::info!(
            stream = %cfg.stream.id,
            rois = cfg.rois().len(),
            "mana-scene-spatial wiring transport"
        );

        // Build ROI zones from config.
        let rois = roi::RoiZones::from_config(&cfg)?;
        let membership = cfg.membership;

        // Initialize PoiLock state machine (P3.2). Zone name comes from
        // TOML config — no hardcoded "bed" string.
        let bed_zone_idx = rois
            .ordered_zones()
            .iter()
            .position(|z| z.name == cfg.poi_lock.zone)
            .context(format!(
                "poi_lock.zone '{}' does not match any configured zone name",
                cfg.poi_lock.zone
            ))? as u8;
        let poi_lock = poi_lock::PoiLock::new(cfg.poi_lock, bed_zone_idx);

        let prefix = &cfg.bus.service_prefix;
        let entity_service = format!("{prefix}/Entity");
        let scene_service = format!("{prefix}/Scene");

        // Entity subscriber (HeaderTail wire — Slice<u8>). Per-topic QoS (ADR-016).
        let subscriber = SliceSubscriber::for_type_with_qos::<EntityBatchV1>(
            node,
            &entity_service,
            cfg.qos.profile_for("Entity"),
        )?;

        // Body subscriber — consumes /Body (BodyPartV1 primitives per entity)
        // for PoiLock containment. Soft dependency: PoiLock falls back to raw
        // keypoints when /Body is not available.
        let body_service = format!("{prefix}/Body");
        let body_subscriber = SliceSubscriber::for_type_with_qos::<BodyBatchV1>(
            node,
            &body_service,
            cfg.qos.profile_for("Body"),
        )?;

        // SceneMsgV1 publisher (Slice<[u8]> via mana_bus — unified transport).
        let publisher = SlicePublisher::for_type_with_qos::<SceneMsgV1>(
            node,
            &scene_service,
            64,
            cfg.qos.profile_for("Scene"),
        )
        .context("create Scene SlicePublisher")?;

        // Build source_id from stream ID.
        let mut source_id = [0u8; 48];
        let sid_bytes = cfg.stream.id.as_bytes();
        let copy_len = sid_bytes.len().min(48);
        source_id[..copy_len].copy_from_slice(&sid_bytes[..copy_len]);
        if sid_bytes.len() > 48 {
            tracing::warn!(
                stream_id = %cfg.stream.id,
                "source_id truncated to 48 bytes — wire format limit"
            );
        }

        tracing::info!(entity_svc = %entity_service, scene_svc = %scene_service, "iceoryx2 services ready");

        Ok(Self {
            subscriber,
            body_subscriber,
            publisher,
            rois,
            poi_lock,
            membership,
            source_id,
            last_data: std::time::Instant::now(),
            last_body_batch: None,
            data_timeout_ms: cfg.health.data_stale_ms,
            drop_alarm_threshold: cfg.health.drop_alarm_threshold,
            pulse_dropped: mana_pulse::counter("frames.dropped_malformed"),
            pulse_receive_drops: mana_pulse::counter("receive.drops"),
            pulse_publish_errors: mana_pulse::counter("publish.errors"),
            pulse_entities: mana_pulse::counter("entities.processed"),
            pulse_scene_pub: mana_pulse::counter("scene_msg.published"),
            pulse_latency: mana_pulse::histogram("scene.latency_us"),
            pulse_stage: mana_pulse::histogram("spatial.stage_us"),
            pulse_line_crossings: mana_pulse::counter("line.crossings"),
            pulse_data_stale: mana_pulse::counter("data.stale"),
        })
    }

    fn tick(&mut self) -> anyhow::Result<bool> {
        let tick_start = std::time::Instant::now();

        // Safety gate: if upstream stopped producing data, the component is
        // blind — report degradation explicitly rather than silently looping.
        let stale_ms = self.last_data.elapsed().as_millis() as u64;
        if stale_ms > self.data_timeout_ms {
            self.pulse_data_stale.inc();
            if self.pulse_data_stale.get().is_power_of_two() {
                tracing::error!(
                    target: "alarm",
                    stale_ms,
                    threshold_ms = self.data_timeout_ms,
                    total_stale_ticks = self.pulse_data_stale.get(),
                    "BLIND ALARM — no /Entity data for {}s; upstream (ingest/detect/track) may be frozen. \
                     Scene construction is blind — patient monitoring is degraded.",
                    stale_ms / 1000
                );
            }
        }
        // Realtime-native: keep-last QoS — always act on the freshest scene,
        // never drain a backlog of stale frames. Matches mana-track.
        let sample = match self.subscriber.receive_latest() {
            Ok(Some(s)) => {
                self.last_data = std::time::Instant::now();
                s
            }
            Ok(None) => {
                self.pulse_receive_drops.inc();
                let d = self.pulse_receive_drops.get();
                if d == self.drop_alarm_threshold
                    || (d > self.drop_alarm_threshold && d.is_power_of_two())
                {
                    tracing::error!(
                        target: "alarm",
                        total_drops = d,
                        "DROP ALARM — {} /Entity receive drops (Ok(None)). \
                         Upstream entity publisher may have stalled or the topic is empty. \
                         Check mana-ingest / mana-inference / mana-track health.",
                        d
                    );
                }
                return Ok(false);
            }
            Err(e) => {
                self.pulse_receive_drops.inc();
                let d = self.pulse_receive_drops.get();
                if d == self.drop_alarm_threshold
                    || (d > self.drop_alarm_threshold && d.is_power_of_two())
                {
                    tracing::error!(
                        target: "alarm",
                        total_drops = d,
                        error = %e,
                        "DROP ALARM — {} /Entity receive errors. Bus may be degraded.",
                        d
                    );
                }
                tracing::error!(error = %e, "entity receive error — retrying");
                return Ok(false);
            }
        };
        let payload: &[u8] = sample.payload();

        // Drain /Body — keep-last semantics, same as /Entity.
        // Soft dependency: PoiLock falls back to raw keypoints when /Body is absent.
        if let Ok(Some(body_sample)) = self.body_subscriber.receive_latest() {
            let payload: &[u8] = body_sample.payload();
            match bytemuck::try_from_bytes::<BodyBatchV1>(payload) {
                Ok(bp) => self.last_body_batch = Some(*bp),
                Err(e) => {
                    tracing::warn!(error = %e, "skipping malformed /Body sample");
                }
            }
        }

        // Parse HeaderTail<EntityBatchV1> — cannot use receive_latest_checked
        // because EntityBatchV1 uses variable-length RLE encoding (CompactMask),
        // which is not a plain Pod struct. Schema validation is deferred to
        // EntityBatch::parse(), which rejects mismatched versions.
        // Malformed samples are logged and skipped — scene₀ must not crash on bad frames.
        let ht = match EntityBatch::parse(payload) {
            Ok(ht) => ht,
            Err(e) => {
                self.pulse_dropped.inc();
                let d = self.pulse_dropped.get();
                if d == 1 || d.is_multiple_of(100) {
                    tracing::warn!(error = %e, dropped_frames = d, "skipping malformed /Entity sample");
                }
                return Ok(false);
            }
        };
        let batch = ht.header();

        // Count person entities (class_id == 0).
        let person_count = batch.valid().iter().filter(|e| e.class_id == 0).count();
        let person_count = (person_count as u8).min(MAX_SCENE_ENTITIES as u8);

        // Build SceneMsgV1: zone containment + role assignment per entity.
        let msg = role::build_scene_msg(
            batch.valid(),
            batch.frame_id,
            batch.timestamp_ns,
            self.rois.ordered_zones(),
            &self.membership,
            &self.source_id,
            person_count,
            &mut self.poi_lock,
            self.last_body_batch.as_ref(),
        );

        // ── Line zone crossing detection ───────────────
        // Slice tracker_ids from the entity batch — no Vec allocation.
        let valid = batch.valid();
        let n = valid.len().min(MAX_ENTITIES);
        let mut tid_buf: [u64; MAX_ENTITIES] = [0; MAX_ENTITIES];
        for i in 0..n {
            tid_buf[i] = valid[i].track_id;
        }
        let ids = &tid_buf[..n];
        for (name, lz) in self.rois.line_zones_mut() {
            for evt in &lz.trigger(valid, ids) {
                self.pulse_line_crossings.inc();
                tracing::info!(
                    zone = %name,
                    direction = ?evt.direction,
                    detection_index = evt.detection_index,
                    frame_id = batch.frame_id,
                    "line crossed"
                );
            }
        }

        self.pulse_entities.add(person_count as u64);

        // End-to-end latency from entity timestamp to now. Skip the sample on a
        // wall-clock step rather than record a false 0 / spike (see
        // mana_types::elapsed_us_since).
        if let Some(latency_us) = mana_types::elapsed_us_since(batch.timestamp_ns) {
            self.pulse_latency.observe(latency_us);
        }

        // Publish on /Scene — loan and send errors are non-fatal.
        let mut produced = false;
        let msg_bytes: &[u8] = bytemuck::bytes_of(&msg);
        match self.publisher.loan_slice(msg_bytes.len()) {
            Ok(mut sample) => {
                sample.payload_mut().copy_from_slice(msg_bytes);
                if let Err(e) = sample.send() {
                    self.pulse_publish_errors.inc();
                    tracing::warn!("scene send error: {e:#}");
                } else {
                    self.pulse_scene_pub.inc();
                    let stage_us = tick_start.elapsed().as_micros() as u64;
                    self.pulse_stage.observe(stage_us);
                    produced = true;
                }
            }
            Err(e) => {
                self.pulse_publish_errors.inc();
                tracing::warn!("scene loan error: {e:#}");
            }
        }
        Ok(produced)
    }
}
