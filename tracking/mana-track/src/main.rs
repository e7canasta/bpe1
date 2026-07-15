// mana-track — Object tracker service
// =======================================================
// Subscribes to DetectionBatchV1, PoseBatchV1, and
// SegmentationBatchV1 on the iceoryx2 bus, associates
// detections across frames via IoU + Kalman smoothing +
// M-de-N confirmation, fuses pose keypoints and
// segmentation masks, and publishes consolidated
// EntityBatchV1 with variable-length tail.
//
// P1 (Entity Consolidation): publishes /Entity as a
// HeaderTail-coded Slice<u8> — the consolidated, role-free
// entity batch (ADR-005, ADR-006). /TrackedDetection is
// DEPRECATED (P1.5) — retained only for transitional backward
// compatibility; all consumers MUST use /Entity.
//
// P1.1 (Multi-Modal Fusion): subscribes to /Pose, assigns
// keypoints to tracks via bbox IoU.
//
// P1-post (Segmentation Fusion): subscribes to
// /Segmentation, assigns CompactMask payloads to tracks via
// bbox IoU, ships masks in the EntityBatchV1 variable tail.
//
// This is a read-only observer that adds temporal identity.
// If it's not running, raw detections still flow through
// the bus unaffected.
//
// Lifecycle is owned by `mana_component::run` — see the
// `ManaComponent` impl below. The framework enforces the
// per-iteration watchdog ping + readiness invariants.
#![forbid(unsafe_code)]

use anyhow::Context;
use clap::Parser;
use iceoryx2::node::Node;
use iceoryx2::service::ipc;
use mana_bus::{ManaBusError, SlicePublisher, SliceSubscriber};
use mana_component::ManaComponent;
use mana_pulse::{CounterHandle, HistogramHandle};
use mana_track::config;
use mana_track::tracker::Tracker as Tkr;
use mana_types::detection::DetectionBatchV1;
use mana_types::entity::EntityBatchV1;
use mana_types::pose::PoseBatchV1;
use mana_types::segmentation::{unpack_chunk, SegmentationBatchV1};
use mana_types::staging::body::{BodyBatchV1, Provenance};

#[derive(Parser)]
#[command(
    name = "mana-track",
    about = "Object tracker: Detection + Pose → Entity over iceoryx2",
    version = env!("CARGO_PKG_VERSION")
)]
struct Args {
    #[arg(long)]
    config: String,
}

fn main() -> anyhow::Result<()> {
    mana_component::run::<TrackComponent>()
}

/// Tracker component: fuses Detection + Pose + Segmentation into /Entity.
struct TrackComponent {
    detection_sub: SliceSubscriber,
    pose_sub: SliceSubscriber,
    segmentation_sub: SliceSubscriber,
    entity_publisher: SlicePublisher,
    body_publisher: Option<SlicePublisher>,
    body_estimator: Option<mana_track::tracker::body::BodyEstimators>,
    tkr: Tkr,
    gauge: mana_track::scene_gauge::SceneGauge,

    pulse_detections: CounterHandle,
    pulse_schema_rejected: CounterHandle,
    pulse_pose: CounterHandle,
    pulse_segment: CounterHandle,
    pulse_entities: CounterHandle,
    pulse_body: CounterHandle,
    pulse_body_measured: CounterHandle,
    pulse_body_interpolated: CounterHandle,
    pulse_body_inferred: CounterHandle,
    pulse_body_unknown_prov: CounterHandle,
    pulse_entity_lost: CounterHandle,
    pulse_latency: HistogramHandle,
    pulse_stage: HistogramHandle,

    snapshot_path: String,

    last_frame_meta: Option<(u64, i64)>,
    last_data_time: Option<std::time::Instant>,
    /// Last known value of `tkr.entity_lost_count()` — used to diff
    /// the cumulative counter into per-tick increments.
    last_entity_lost_count: u64,
    starved: bool,

    last_data: std::time::Instant,
    data_stale_ms: u64,
    drop_alarm_threshold: u64,
    pulse_receive_drops: CounterHandle,
    pulse_data_stale: CounterHandle,
}

impl ManaComponent for TrackComponent {
    const NAME: &'static str = "mana-track";
    type Config = config::TrackConfig;

    fn configure() -> anyhow::Result<(Self::Config, String)> {
        let args = Args::parse();
        let cfg = config::TrackConfig::from_file(&args.config)?;
        if cfg.bus.backend != "iceoryx2" {
            anyhow::bail!(
                "unsupported bus.backend = \"{}\" — only \"iceoryx2\" is supported",
                cfg.bus.backend
            );
        }
        let prefix = cfg.bus.service_prefix.clone();
        Ok((cfg, prefix))
    }

    fn init(node: &Node<ipc::Service>, cfg: Self::Config) -> anyhow::Result<Self> {
        if let Err(errs) = cfg.tracker.validate() {
            for e in &errs {
                tracing::error!(error = %e, "tracker config validation failed");
            }
            anyhow::bail!("tracker config validation: {}", errs.join("; "));
        }
        if let Some(ref body_cfg) = cfg.body {
            if let Err(errs) = body_cfg.validate() {
                for e in &errs {
                    tracing::error!(error = %e, "body config validation failed");
                }
                anyhow::bail!("body config validation: {}", errs.join("; "));
            }
        }
        let prefix = &cfg.bus.service_prefix;
        let detection_svc = format!("{prefix}/Detection");
        let pose_svc = format!("{prefix}/Pose");
        let segmentation_svc = format!("{prefix}/Segmentation");
        let entity_svc = format!("{prefix}/Entity");
        let body_svc = format!("{prefix}/Body");

        tracing::info!(
            prefix = %prefix,
            detection_svc = %detection_svc,
            pose_svc = %pose_svc,
            segmentation_svc = %segmentation_svc,
            entity_svc = %entity_svc,
            body_svc = %body_svc,
            "mana-track wiring transport"
        );

        // ── Subscribe to raw detections (via mana-bus Slice<u8>) ──────
        // Per-topic QoS (ADR-016): resolve by logical topic name from [qos].
        let detection_sub = SliceSubscriber::for_type_with_qos::<DetectionBatchV1>(
            node,
            &detection_svc,
            cfg.qos.profile_for("Detection"),
        )
        .context("subscribe /Detection")?;

        // ── Subscribe to pose keypoints (P1.1, Slice<u8>) ──────────────
        let pose_sub = SliceSubscriber::for_type_with_qos::<PoseBatchV1>(
            node,
            &pose_svc,
            cfg.qos.profile_for("Pose"),
        )
        .context("subscribe /Pose")?;

        // ── Subscribe to segmentation masks (P1-post) ────────
        let segmentation_sub = SliceSubscriber::for_type_with_qos::<SegmentationBatchV1>(
            node,
            &segmentation_svc,
            cfg.qos.profile_for("Segmentation"),
        )
        .context("create segmentation SliceSubscriber")?;

        // ── Publish consolidated /Entity (P1 — HeaderTail wire) ──
        // Loan budget = header + per-entity mask budget × entity cap (~1 MiB).
        let entity_publisher = SlicePublisher::new_with_qos(
            node,
            &entity_svc,
            core::mem::align_of::<EntityBatchV1>(),
            Some(mana_track::tracker::ENTITY_BATCH_MAX_PAYLOAD),
            cfg.qos.profile_for("Entity"),
        )
        .context("create entity SlicePublisher")?;

        // Regression guard: the service above is created with
        // `payload_alignment(align_of::<EntityBatchV1>())`, so the SHM payload is
        // GUARANTEED aligned for the HeaderTail cast. This probe verifies the
        // guarantee actually held (defense-in-depth; should never fire).
        {
            let probe = entity_publisher
                .loan_slice(mana_track::tracker::ENTITY_BATCH_HEADER_SIZE)
                .context("entity alignment probe")?;
            let addr = probe.payload().as_ptr() as usize;
            let need = core::mem::align_of::<EntityBatchV1>();
            anyhow::ensure!(
                addr.is_multiple_of(need),
                "iceoryx2 /Entity payload is {need}-byte-misaligned (addr {addr:#x}); \
                 HeaderTail consumers cannot decode it — over-align the slice or pin iceoryx2",
            );
            // probe dropped without send → slot returns to the pool
        }

        // ── Body estimator (C1: head, C2: hands + feet) ──
        let (body_publisher, body_estimator) = if let Some(ref body_cfg) = cfg.body {
            let body_pub = SlicePublisher::new_with_qos(
                node,
                &body_svc,
                core::mem::align_of::<BodyBatchV1>(),
                Some(core::mem::size_of::<BodyBatchV1>()),
                cfg.qos.profile_for("Body"),
            )
            .context("create body SlicePublisher")?;
            use mana_geometry::primitives::Point;
            use mana_track::tracker::body::{
                BedZone, BodyEstimators, CalibrationDriftConfig, CalibrationDriftDetector,
                HeadConfig, HeadEstimator, LimbConfig, LimbEstimator, LimbId, LimbKalmanParams,
                MhpConfig, MhpEstimator, Tier3Strategy, TorsoConfig, TorsoEstimator,
            };
            let bed_points: Vec<Point> = body_cfg
                .bed_zone
                .iter()
                .map(|v| Point::new(v[0], v[1]))
                .collect();
            if bed_points.len() < 4 {
                anyhow::bail!(
                    "[body] bed_zone must have at least 4 vertices (trapezoid). \
                     Example: bed_zone = [[0.1, 0.1], [0.9, 0.1], [0.85, 0.9], [0.15, 0.9]]"
                );
            }
            let bed_zone =
                BedZone::from_vertices(&bed_points).expect("bed_zone validated at startup");
            let head = HeadEstimator::new(
                &bed_zone,
                HeadConfig {
                    min_face_conf: body_cfg.min_face_confidence,
                    min_shoulder_conf: body_cfg.min_shoulder_confidence,
                    head_shoulder_ratio: body_cfg.head_shoulder_ratio,
                    max_interpolation_ms: body_cfg.max_interpolation_ms,
                    kalman_pos_noise: body_cfg.kalman_process_noise_pos,
                    kalman_vel_noise: body_cfg.kalman_process_noise_vel,
                    kalman_meas_noise: body_cfg.kalman_measurement_noise,
                    kalman_vel_decay: body_cfg.kalman_velocity_decay,
                    kalman_init_uncert: body_cfg.kalman_initial_uncertainty,
                    max_dt_secs: body_cfg.kalman_max_dt_secs,
                    conf_decay_per_sec: body_cfg.confidence_decay_per_sec,
                    inferred_base_confidence: body_cfg.head_inferred_base_confidence,
                    mask_extreme_offset: body_cfg.mask_extreme_offset,
                },
            );

            let kp = LimbKalmanParams {
                pos_noise: body_cfg.kalman_process_noise_pos,
                vel_noise: body_cfg.kalman_process_noise_vel,
                meas_noise: body_cfg.kalman_measurement_noise,
                vel_decay: body_cfg.kalman_velocity_decay,
                init_uncert: body_cfg.kalman_initial_uncertainty,
                max_dt_secs: body_cfg.kalman_max_dt_secs,
                conf_decay_per_sec: body_cfg.confidence_decay_per_sec,
                max_interpolation_ms: body_cfg.max_interpolation_ms,
            };

            let tier3_hand = match body_cfg.hand.tier3_strategy.as_str() {
                "mask" => Tier3Strategy::Mask,
                _ => Tier3Strategy::Coast,
            };
            let tier3_foot = match body_cfg.foot.tier3_strategy.as_str() {
                "mask" => Tier3Strategy::Mask,
                _ => Tier3Strategy::Coast,
            };

            let hand_l = LimbEstimator::new(
                &bed_zone,
                LimbConfig {
                    limb_id: LimbId::HandL,
                    distal_kp_idx: 9,
                    proximal_kp_idx: 7,
                    anchor_kp_idx: 5,
                    min_distal_conf: body_cfg.hand.min_distal_conf,
                    min_proximal_conf: body_cfg.hand.min_proximal_conf,
                    distal_ratio: body_cfg.hand.distal_ratio,
                    toward_headboard: true,
                    tier3_strategy: tier3_hand,
                    kalman: kp.clone(),
                    inferred_base_confidence: body_cfg.hand.inferred_base_confidence,
                    mask_extreme_offset: body_cfg.mask_extreme_offset,
                },
            );
            let hand_r = LimbEstimator::new(
                &bed_zone,
                LimbConfig {
                    limb_id: LimbId::HandR,
                    distal_kp_idx: 10,
                    proximal_kp_idx: 8,
                    anchor_kp_idx: 6,
                    min_distal_conf: body_cfg.hand.min_distal_conf,
                    min_proximal_conf: body_cfg.hand.min_proximal_conf,
                    distal_ratio: body_cfg.hand.distal_ratio,
                    toward_headboard: true,
                    tier3_strategy: tier3_hand,
                    kalman: kp.clone(),
                    inferred_base_confidence: body_cfg.hand.inferred_base_confidence,
                    mask_extreme_offset: body_cfg.mask_extreme_offset,
                },
            );
            let foot_l = LimbEstimator::new(
                &bed_zone,
                LimbConfig {
                    limb_id: LimbId::FootL,
                    distal_kp_idx: 15,
                    proximal_kp_idx: 13,
                    anchor_kp_idx: 11,
                    min_distal_conf: body_cfg.foot.min_distal_conf,
                    min_proximal_conf: body_cfg.foot.min_proximal_conf,
                    distal_ratio: body_cfg.foot.distal_ratio,
                    toward_headboard: false,
                    tier3_strategy: tier3_foot,
                    kalman: kp.clone(),
                    inferred_base_confidence: body_cfg.foot.inferred_base_confidence,
                    mask_extreme_offset: body_cfg.mask_extreme_offset,
                },
            );
            let foot_r = LimbEstimator::new(
                &bed_zone,
                LimbConfig {
                    limb_id: LimbId::FootR,
                    distal_kp_idx: 16,
                    proximal_kp_idx: 14,
                    anchor_kp_idx: 12,
                    min_distal_conf: body_cfg.foot.min_distal_conf,
                    min_proximal_conf: body_cfg.foot.min_proximal_conf,
                    distal_ratio: body_cfg.foot.distal_ratio,
                    toward_headboard: false,
                    tier3_strategy: tier3_foot,
                    kalman: kp,
                    inferred_base_confidence: body_cfg.foot.inferred_base_confidence,
                    mask_extreme_offset: body_cfg.mask_extreme_offset,
                },
            );

            let torso = TorsoEstimator::new(
                &bed_zone,
                TorsoConfig {
                    min_entity_conf: body_cfg.torso.min_entity_conf,
                    torso_height_ratio: body_cfg.torso.torso_height_ratio,
                    torso_width_ratio: body_cfg.torso.torso_width_ratio,
                    mask_width_scale: body_cfg.torso.mask_width_scale,
                    mask_height_scale: body_cfg.torso.mask_height_scale,
                    conf_decay_per_sec: body_cfg.torso.conf_decay_per_sec,
                    max_interpolation_ms: body_cfg.torso.max_interpolation_ms,
                    max_dt_secs: body_cfg.torso.max_dt_secs,
                    inferred_base_confidence: body_cfg.torso.inferred_base_confidence,
                    interpolation_margin_ratio: body_cfg.torso.interpolation_margin_ratio,
                },
            );

            let mut estimators = BodyEstimators::new(head, torso, hand_l, hand_r, foot_l, foot_r);

            if let Some(ref mhp_cfg) = body_cfg.mhp {
                let mhp = MhpEstimator::new(
                    &bed_zone,
                    MhpConfig {
                        fusion_boost: mhp_cfg.fusion_boost,
                        head_height_ratio: mhp_cfg.head_height_ratio,
                        torso_height_ratio: mhp_cfg.torso_height_ratio,
                    },
                );
                estimators = estimators.with_mhp(mhp);
                tracing::info!(
                    fusion_boost = mhp_cfg.fusion_boost,
                    "MHP region fusion enabled"
                );
            }

            if let Some(ref calib_cfg) = body_cfg.calibration_drift {
                let calib = CalibrationDriftDetector::new(
                    &bed_zone,
                    CalibrationDriftConfig {
                        ema_alpha: calib_cfg.ema_alpha,
                        drift_threshold: calib_cfg.drift_threshold,
                        confirm_count: calib_cfg.confirm_count,
                        warmup_frames: calib_cfg.warmup_frames,
                    },
                );
                estimators = estimators.with_calibration(calib);
                tracing::info!(
                    drift_threshold = calib_cfg.drift_threshold,
                    confirm_count = calib_cfg.confirm_count,
                    warmup_frames = calib_cfg.warmup_frames,
                    "calibration drift detector enabled"
                );
            }

            tracing::info!(
                bed_zone_vertices = bed_zone.polygon.len(),
                hand_tier3 = %body_cfg.hand.tier3_strategy,
                foot_tier3 = %body_cfg.foot.tier3_strategy,
                "body estimator enabled (head + 4 limbs)"
            );
            (Some(body_pub), Some(estimators))
        } else {
            (None, None)
        };

        let tkr = Tkr::new(cfg.tracker.clone());
        let gauge =
            mana_track::scene_gauge::SceneGauge::new(cfg.scene_gauge.clone(), cfg.tracker.clone());
        let snapshot_path = format!("/tmp/mana-tracker-snapshot-{}.bin", cfg.bus.service_prefix);

        Ok(Self {
            detection_sub,
            pose_sub,
            segmentation_sub,
            entity_publisher,
            body_publisher,
            body_estimator,
            tkr,
            gauge,
            snapshot_path,
            pulse_detections: mana_pulse::counter("detections.received"),
            pulse_schema_rejected: mana_pulse::counter("schema.rejected"),
            pulse_pose: mana_pulse::counter("pose.received"),
            pulse_segment: mana_pulse::counter("segment.received"),
            pulse_entities: mana_pulse::counter("entities.published"),
            pulse_body: mana_pulse::counter("body.published"),
            pulse_body_measured: mana_pulse::counter("body.measured"),
            pulse_body_interpolated: mana_pulse::counter("body.interpolated"),
            pulse_body_inferred: mana_pulse::counter("body.inferred"),
            pulse_body_unknown_prov: mana_pulse::counter("body.unknown_provenance"),
            pulse_entity_lost: mana_pulse::counter("tracker.entity_lost"),
            pulse_latency: mana_pulse::histogram("entity_latency_us"),
            pulse_stage: mana_pulse::histogram("track.stage_us"),
            last_frame_meta: None,
            last_data_time: None,
            last_entity_lost_count: 0,
            starved: false,
            last_data: std::time::Instant::now(),
            data_stale_ms: cfg.health.data_stale_ms,
            drop_alarm_threshold: cfg.health.drop_alarm_threshold,
            pulse_receive_drops: mana_pulse::counter("receive.drops"),
            pulse_data_stale: mana_pulse::counter("data.stale"),
        })
    }

    fn tick(&mut self) -> anyhow::Result<bool> {
        let tick_start = std::time::Instant::now();
        let mut any = false;
        let mut det_processed = false;

        // ── State snapshot (mana-ctl snapshot) ─────────────
        // I/O is spawned to a background thread so the tick loop never
        // blocks on disk writes — preserves the ≤1s heartbeat contract.
        if mana_pulse::is_snapshot_requested() {
            mana_pulse::clear_snapshot_request();
            match self.tkr.snapshot() {
                Some(snap) => {
                    let path = self.snapshot_path.clone();
                    let tracks = snap.tracks.len();
                    let checksum = snap.checksum;
                    match std::thread::Builder::new()
                        .name("tracker-snapshot".into())
                        .spawn(move || {
                        match (|| -> anyhow::Result<()> {
                            let bytes = bincode::serialize(&snap)?;
                            std::fs::write(&path, &bytes)?;
                            Ok(())
                        })() {
                            Ok(()) => {
                                tracing::info!(path = %path, tracks, checksum, "tracker snapshot written");
                                mana_pulse::counter("tracker.snapshot.written").inc();
                            }
                            Err(e) => {
                                tracing::error!(path = %path, error = %e, "failed to write tracker snapshot");
                            mana_pulse::counter("tracker.snapshot.write_error").inc();
                        }
                    }
                }) {
                    Ok(_) => {}
                    Err(e) => {
                        tracing::error!(error = %e, "failed to spawn tracker-snapshot thread");
                    }
                }
                }
                None => {
                    tracing::warn!("snapshot requested but tracker is empty — nothing to snapshot");
                    mana_pulse::counter("tracker.snapshot.empty").inc();
                }
            }
        }

        let mut det_stamp: Option<(u64, i64)> = None;
        let mut pose_stamp: Option<(u64, i64)> = None;

        // ── BLIND ALARM — upstream frozen? ─────────────────
        {
            let stale_ms = self.last_data.elapsed().as_millis() as u64;
            if stale_ms > self.data_stale_ms {
                self.pulse_data_stale.inc();
                if self.pulse_data_stale.get().is_power_of_two() {
                    tracing::error!(
                        target: "alarm",
                        stale_ms,
                        threshold_ms = self.data_stale_ms,
                        total_stale_ticks = self.pulse_data_stale.get(),
                        "BLIND ALARM — no /Detection or /Pose data for {}s; upstream (ingest/detect) may be frozen. \
                         Tracking is blind — entity positions are stale.",
                        stale_ms / 1000
                    );
                }
            }
        }

        // ── Detection path ──────────────────────────────
        // Real-time: drain to the freshest detection frame; schema-check centralised
        // in mana-bus via receive_latest_checked (uapi invariant #3).
        match self
            .detection_sub
            .receive_latest_checked::<DetectionBatchV1>()
        {
            Ok(Some(validated)) => {
                self.last_data = std::time::Instant::now();
                let batch = validated.typed();
                det_stamp = Some((batch.frame_id, batch.timestamp_ns));
                self.last_frame_meta = Some((batch.frame_id, batch.timestamp_ns));
                self.last_data_time = Some(std::time::Instant::now());

                if self.starved {
                    tracing::info!("tracker recovered: new data after starvation");
                    self.starved = false;
                }

                self.pulse_detections.inc();

                // /Entity (EntityBatchV1) is the canonical perception output;
                // the legacy /TrackedDetection channel was removed (BC-007).
                // update_count_only runs the full Kalman/M-of-N state machine
                // without materializing a per-track output Vec.
                let tracked_count = self
                    .tkr
                    .update_count_only(batch.timestamp_ns, batch.valid());

                let max_vel = self.tkr.max_confirmed_velocity();
                if let Some(new_params) = self.gauge.update(max_vel) {
                    self.tkr.set_params(new_params);
                }

                any = true;
                det_processed = true;
                tracing::trace!(
                    frame_id = batch.frame_id,
                    raw = batch.count,
                    tracked = tracked_count,
                    "detection processed"
                );
            }
            Ok(None) => {
                self.pulse_receive_drops.inc();
                let d = self.pulse_receive_drops.get();
                if d == self.drop_alarm_threshold
                    || (d > self.drop_alarm_threshold && d.is_power_of_two())
                {
                    tracing::error!(target: "alarm", total_drops = d, "DROP ALARM — /Detection receive returned None; upstream may be stalled. Tracking is degraded.");
                }
            }
            Err(ManaBusError::Receive(e)) => {
                self.pulse_receive_drops.inc();
                let d = self.pulse_receive_drops.get();
                if d == self.drop_alarm_threshold
                    || (d > self.drop_alarm_threshold && d.is_power_of_two())
                {
                    tracing::error!(target: "alarm", total_drops = d, "DROP ALARM — /Detection receive error; transport may be broken. Tracking is degraded.");
                }
                tracing::error!("detection receive error: {e}");
            }
            Err(ManaBusError::UnknownSchemaVersion { got: v, .. }) => {
                self.pulse_receive_drops.inc();
                let d = self.pulse_receive_drops.get();
                if d == self.drop_alarm_threshold
                    || (d > self.drop_alarm_threshold && d.is_power_of_two())
                {
                    tracing::error!(target: "alarm", total_drops = d, "DROP ALARM — /Detection schema mismatch; peer likely stale binary.");
                }
                self.pulse_schema_rejected.inc();
                if self.pulse_schema_rejected.get().is_power_of_two() {
                    tracing::warn!(schema = v, expected = DetectionBatchV1::CURRENT_SCHEMA_VERSION,
                        total_rejected = self.pulse_schema_rejected.get(),
                        "/Detection schema mismatch — peer likely a stale binary (rebuild + --force-clean)");
                }
                return Ok(false);
            }
            Err(e) => {
                self.pulse_receive_drops.inc();
                let d = self.pulse_receive_drops.get();
                if d == self.drop_alarm_threshold
                    || (d > self.drop_alarm_threshold && d.is_power_of_two())
                {
                    tracing::error!(target: "alarm", total_drops = d, "DROP ALARM — /Detection validation failed; data may be corrupt.");
                }
                tracing::error!(error = %e, "/Detection validation failed — skipping frame");
                return Ok(false);
            }
        }

        // ── Pose path (P1.1) ────────────────────────────
        match self.pose_sub.receive_latest_checked::<PoseBatchV1>() {
            Ok(Some(validated)) => {
                self.last_data = std::time::Instant::now();
                let batch = validated.typed();
                pose_stamp = Some((batch.frame_id, batch.timestamp_ns));
                if self.last_frame_meta.is_none() {
                    self.last_frame_meta = Some((batch.frame_id, batch.timestamp_ns));
                }
                self.last_data_time = Some(std::time::Instant::now());
                self.pulse_pose.inc();
                self.tkr.associate_poses(batch.timestamp_ns, batch.valid());
                any = true;
                tracing::trace!(
                    frame_id = batch.frame_id,
                    poses = batch.count,
                    "pose processed"
                );
            }
            Ok(None) => {
                self.pulse_receive_drops.inc();
                let d = self.pulse_receive_drops.get();
                if d == self.drop_alarm_threshold
                    || (d > self.drop_alarm_threshold && d.is_power_of_two())
                {
                    tracing::error!(target: "alarm", total_drops = d, "DROP ALARM — /Pose receive returned None; upstream may be stalled.");
                }
            }
            Err(ManaBusError::Receive(e)) => {
                self.pulse_receive_drops.inc();
                let d = self.pulse_receive_drops.get();
                if d == self.drop_alarm_threshold
                    || (d > self.drop_alarm_threshold && d.is_power_of_two())
                {
                    tracing::error!(target: "alarm", total_drops = d, "DROP ALARM — /Pose receive error; transport may be broken.");
                }
                tracing::error!("pose receive error: {e}");
            }
            Err(ManaBusError::UnknownSchemaVersion { got: v, .. }) => {
                self.pulse_receive_drops.inc();
                let d = self.pulse_receive_drops.get();
                if d == self.drop_alarm_threshold
                    || (d > self.drop_alarm_threshold && d.is_power_of_two())
                {
                    tracing::error!(target: "alarm", total_drops = d, "DROP ALARM — /Pose schema mismatch; peer likely stale binary.");
                }
                self.pulse_schema_rejected.inc();
                if self.pulse_schema_rejected.get().is_power_of_two() {
                    tracing::warn!(schema = v, expected = PoseBatchV1::CURRENT_SCHEMA_VERSION,
                        total_rejected = self.pulse_schema_rejected.get(),
                        "/Pose schema mismatch — peer likely a stale binary (rebuild + --force-clean)");
                }
                return Ok(false);
            }
            Err(e) => {
                self.pulse_receive_drops.inc();
                let d = self.pulse_receive_drops.get();
                if d == self.drop_alarm_threshold
                    || (d > self.drop_alarm_threshold && d.is_power_of_two())
                {
                    tracing::error!(target: "alarm", total_drops = d, "DROP ALARM — /Pose validation failed; data may be corrupt.");
                }
                tracing::error!(error = %e, "/Pose validation failed — skipping frame");
                return Ok(false);
            }
        }

        // ── Segmentation path (P1-post) ──────────────────
        // Real-time drain: keep only the freshest segmentation batch (latest-wins).
        let latest_seg = match self.segmentation_sub.receive_latest() {
            Ok(latest) => latest,
            Err(e) => {
                self.pulse_receive_drops.inc();
                let d = self.pulse_receive_drops.get();
                if d == self.drop_alarm_threshold
                    || (d > self.drop_alarm_threshold && d.is_power_of_two())
                {
                    tracing::error!(target: "alarm", total_drops = d, "DROP ALARM — segmentation receive error; transport may be broken.");
                }
                tracing::warn!("segmentation receive error: {e:#}");
                None
            }
        };
        if let Some(sample) = latest_seg {
            let data = sample.payload();
            if let Some((header, payloads)) = unpack_chunk(data) {
                self.pulse_segment.inc();
                self.tkr.associate_segments(
                    header.timestamp_ns,
                    header.frame_w,
                    header.frame_h,
                    header.valid(),
                    &payloads,
                );
                any = true;
                tracing::trace!(
                    frame_id = header.frame_id,
                    segments = header.count,
                    "segmentation processed"
                );
            } else {
                tracing::warn!("malformed segmentation chunk (too short for header)");
            }
        }

        // ── Publish Entity batch ─────────────────────────
        // Publish when any data arrived OR when starve-coasting has tracks.
        // starve_tick is only called after the configurable starvation timeout,
        // NOT on every idle micro-tick. Between detection frames (even 1-2s
        // apart), tracks stay at their last matched state — Kalman prediction
        // is deferred to the next frame's predict_all(dt). missed_frames only
        // counts DATA-FRAME misses, not tick-rate idle cycles.
        let has_data = any;
        let should_publish = if has_data {
            true
        } else {
            let starved_elapsed = self
                .last_data_time
                .map(|t| t.elapsed().as_secs_f64())
                .unwrap_or(0.0);
            if starved_elapsed > self.tkr.params().starvation_timeout_secs {
                self.tkr.starve_tick()
            } else {
                false
            }
        };

        let mut produced = false;
        if should_publish {
            let (frame_id, ts_ns) = if has_data {
                det_stamp.or(pose_stamp).unwrap_or((0, 0))
            } else {
                self.last_frame_meta.unwrap_or((0, 0))
            };
            let tail = self.tkr.entity_tail_bytes();
            let total = mana_track::tracker::ENTITY_BATCH_HEADER_SIZE + tail;
            match self.entity_publisher.loan_slice(total) {
                Ok(mut entity_sample) => {
                    self.tkr.fill_entity_batch_with_tail(
                        entity_sample.payload_mut(),
                        frame_id,
                        ts_ns,
                    );
                    let lost = self.tkr.entity_lost_count();
                    let diff = lost - self.last_entity_lost_count;
                    if diff > 0 {
                        self.pulse_entity_lost.add(diff);
                        self.last_entity_lost_count = lost;
                    }
                    if let Err(e) = entity_sample.send() {
                        tracing::warn!("entity send error: {e:#}");
                    } else {
                        self.pulse_entities.inc();
                        // Skip the sample on a wall-clock step rather than record
                        // a false 0 / spike (see mana_types::elapsed_us_since).
                        if let Some(latency_us) = mana_types::elapsed_us_since(ts_ns) {
                            self.pulse_latency.observe(latency_us);
                        }
                        let stage_us = tick_start.elapsed().as_micros() as u64;
                        self.pulse_stage.observe(stage_us);
                        produced = true;
                    }
                }
                Err(e) => {
                    tracing::warn!("entity loan error: {e:#}");
                }
            }
        }

        // ── Body batch (C2: head + 4 limbs) ──────────────
        // Only run body estimation when a detection frame was processed
        // this tick (entity Kalman predicted ↔ torso position is current).
        // Pose-only ticks or starve-coasting skip body to avoid temporal
        // inconsistency between stale entity Kalman and predicted limb Kalmans.
        if let (Some(ref body_pub), Some(ref mut estimators)) =
            (&self.body_publisher, &mut self.body_estimator)
        {
            if det_processed || (should_publish && !has_data) {
                let ts_ns = if has_data {
                    self.last_frame_meta.unwrap_or((0, 0)).1
                } else {
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_nanos() as i64
                };
                let frame_id = self.last_frame_meta.unwrap_or((0, 0)).0;
                let body_batch = self.tkr.estimate_body_batch(estimators, ts_ns, frame_id);
                for i in 0..body_batch.entity_count as usize {
                    for part in &body_batch.entries[i].parts {
                        match part.provenance {
                            p if p == Provenance::Measured.to_u8() => {
                                self.pulse_body_measured.inc()
                            }
                            p if p == Provenance::Interpolated.to_u8() => {
                                self.pulse_body_interpolated.inc()
                            }
                            p if p == Provenance::InferredFromPrior.to_u8() => {
                                self.pulse_body_inferred.inc()
                            }
                            v => {
                                self.pulse_body_unknown_prov.inc();
                                tracing::warn!(
                                    track_id = body_batch.entries[i].track_id,
                                    provenance_raw = v,
                                    "body part with unknown provenance byte"
                                );
                            }
                        }
                    }
                }
                let total = core::mem::size_of::<BodyBatchV1>();
                match body_pub.loan_slice(total) {
                    Ok(mut sample) => {
                        let payload = sample.payload_mut();
                        let body_bytes = bytemuck::bytes_of(&body_batch);
                        payload[..body_bytes.len()].copy_from_slice(body_bytes);
                        if let Err(e) = sample.send() {
                            tracing::warn!("body send error: {e:#}");
                        } else {
                            self.pulse_body.inc();
                        }
                    }
                    Err(e) => {
                        tracing::warn!("body loan error: {e:#}");
                    }
                }
            }
        }

        // ── Starvation detection (Tesla: fail-operational) ─
        if !has_data {
            if let Some(last_data) = self.last_data_time {
                let elapsed = last_data.elapsed().as_secs_f64();
                if elapsed > self.tkr.params().starvation_timeout_secs && !self.starved {
                    tracing::warn!(
                        elapsed_secs = elapsed,
                        timeout_secs = self.tkr.params().starvation_timeout_secs,
                        "tracker starved — no data received, coasting tracks"
                    );
                    self.starved = true;
                }
            }
        }

        Ok(produced)
    }
}
