// mana-viz — Rerun visualization consumer
// =======================================================
// Subscribes to ALL services and renders them in Rerun.
// This is a read-only consumer. If it's not running, the
// pipeline continues unaffected.
//
// Entity hierarchy:
//   /stream/{id}/camera/frame        ← RawFrameV1 (image)
//   /stream/{id}/Entity              ← EntityBatchV1 (tracked entities)
//   /stream/{id}/detections          ← DetectionBatchV1 (raw detections)
//   /stream/{id}/pose/keypoints      ← PoseBatchV1 (points)
//   /stream/{id}/zones               ← ZoneV1 boxes
//   /stream/{id}/scene_entities      ← SceneEntityV1 boxes
//   /stream/{id}/segmentation/overlay ← RGBA overlay
//   /stream/{id}/scene/events        ← SceneEventV1 (text log)
//   /stream/{id}/body                  ← BodyBatchV1 (body part primitives)
//
// Scalar metrics are emitted at world/signals/{stage}/*
// and appear in the Signals TimeSeriesView.
//
// # Safety
// Rerun SDK uses its own FFI. All unsafe is confined to the rerun crate.
#![forbid(unsafe_code)]

use clap::Parser;
use mana_bus::{current_node, SliceSubscriber};
use mana_rerun_common as rr;
use mana_types::alarm::AlarmV1;
use mana_types::detection::DetectionBatchV1;
use mana_types::entity::EntityBatchV1;
use mana_types::event::SceneEventV1;
use mana_types::frame::RawFrameV1;
use mana_types::pose::PoseBatchV1;
use mana_types::roi_cmd::RoiCommandV1;
use mana_types::scene_msg::SceneMsgV1;
use mana_types::segmentation::SegmentationBatchV1;
use mana_types::staging::body::BodyBatchV1;
use std::collections::HashMap;
use std::time::Duration;

const POLL_IDLE: Duration = Duration::from_millis(10);

mod config;
mod viewer;

#[derive(Parser)]
#[command(name = "mana-viz", about = "Rerun visualization consumer")]
struct Args {
    #[arg(long)]
    config: String,

    /// Blueprint layout: monitor (4 panels), debug (6 panels), analysis (1 cam + 3 time-series),
    /// compare (A/B side-by-side). Default: monitor.
    #[arg(long, default_value = "monitor")]
    mode: String,

    /// Enable ghost boxes, zone-aware colors, velocity overlays, and debug
    /// metrics (counts, confidences). Independent of --mode.
    /// Prefer [workspace.layers] in the TOML config instead; this flag is a
    /// legacy shortcut that enables `LayerConfig::debug()`.
    #[arg(long)]
    debug: bool,

    /// Entity-path prefix for multi-run comparison (e.g. `/a`, `/b`).
    /// Logs all data under `{prefix}/world/...`. Default: empty (bare `world/...`).
    #[arg(long, default_value = "")]
    prefix: String,
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();
    let args = Args::parse();
    let cfg = config::VizConfig::from_file(&args.config)?;

    let layout_name = cfg
        .workspace
        .as_ref()
        .map(|ws| ws.name.as_str())
        .unwrap_or(args.mode.as_str());

    let layers = cfg
        .workspace
        .as_ref()
        .map(|ws| ws.layers)
        .unwrap_or_else(|| {
            if args.debug {
                rr::LayerConfig::debug()
            } else {
                rr::LayerConfig::default()
            }
        });

    if cfg.workspace.is_none() && args.debug {
        tracing::warn!("--debug is deprecated; use [workspace.layers] in the TOML config");
    }

    let rerun_addr = cfg.effective_rerun_addr();
    tracing::info!(
        stream = %cfg.stream.id,
        rerun_addr = %rerun_addr,
        record = cfg.record(),
        layout = %layout_name,
        layers = ?layers,
        "mana-viz starting"
    );

    let bus_prefix =
        std::env::var("MANA_BUS_PREFIX").unwrap_or_else(|_| cfg.bus.service_prefix.clone());
    let pulse_service = format!("{bus_prefix}/Pulse");
    let source_id = std::env::var("MANA_SOURCE_ID").unwrap_or_else(|_| {
        tracing::warn!(
            source_id = %cfg.stream.id,
            "MANA_SOURCE_ID not set — assuming standalone mode, falling back to stream.id from TOML"
        );
        cfg.stream.id.clone()
    });
    let _pulse = mana_pulse::init(&source_id, &pulse_service);

    let rec = if cfg.record() && !cfg.recording.path.is_empty() {
        rr::save_to_path("mana-viz", std::path::Path::new(&cfg.recording.path))?
    } else {
        rr::connect_to_viewer("mana-viz", &rerun_addr)?
    };

    let mut viewer = if let Some(ref ws_cfg) = cfg.workspace {
        rr::init_mana_blueprint_from_workspace(&rec, ws_cfg)?;
        viewer::RerunViewer::from_stream(rec, layers, &args.prefix, cfg.viz.render_resolution)
    } else {
        let mode = match args.mode.as_str() {
            "monitor" => rr::BlueprintMode::Monitor,
            "debug" => rr::BlueprintMode::Debug,
            "analysis" => rr::BlueprintMode::Analysis,
            "compare" => rr::BlueprintMode::Compare,
            other => {
                anyhow::bail!("unknown mode '{other}'. Options: monitor, debug, analysis, compare")
            }
        };
        viewer::RerunViewer::new(&cfg, mode, layers, &args.prefix)?
    };

    let node = current_node();

    // # Subscriber lifetime in iceoryx2 vs ROS 2
    //
    // Unlike ROS 2 (socket-based discovery), iceoryx2 uses shared memory. Once a
    // subscriber attaches to a service via `open_or_create()`, the shared-memory
    // segment lives as long as at least one participant (pub or sub) is alive. If
    // the publisher dies and restarts, the subscriber continues to receive data
    // transparently — no reconnect loop needed. The `if let Ok(ref sub) = ...`
    // pattern below guards only against **creation-time** failures (QoS mismatch,
    // out of shared memory); a successfully created subscriber stays valid for the
    // lifetime of the process.

    let frame_topic = format!("{bus_prefix}/Frame");
    let entity_topic = format!("{bus_prefix}/Entity");
    let detection_topic = format!("{bus_prefix}/Detection");
    let pose_topic = format!("{bus_prefix}/Pose");
    let seg_topic = format!("{bus_prefix}/Segmentation");
    let scene_topic = format!("{bus_prefix}/Scene");
    let scene_event_topic = format!("{bus_prefix}/SceneEvent");
    let roi_topic = format!("{bus_prefix}/RoiCommand");
    let body_topic = format!("{bus_prefix}/Body");
    let alarm_topic = format!("{bus_prefix}/Alarm");

    let frame_sub = SliceSubscriber::for_type_with_qos::<RawFrameV1>(
        node,
        &frame_topic,
        cfg.qos.profile_for("Frame"),
    )?;
    let entity_sub = SliceSubscriber::for_type_with_qos::<EntityBatchV1>(
        node,
        &entity_topic,
        cfg.qos.profile_for("Entity"),
    )?;
    let detection_sub = SliceSubscriber::for_type_with_qos::<DetectionBatchV1>(
        node,
        &detection_topic,
        cfg.qos.profile_for("Detection"),
    );
    let pose_sub = SliceSubscriber::for_type_with_qos::<PoseBatchV1>(
        node,
        &pose_topic,
        cfg.qos.profile_for("Pose"),
    );
    let seg_sub = SliceSubscriber::for_type_with_qos::<SegmentationBatchV1>(
        node,
        &seg_topic,
        cfg.qos.profile_for("Segmentation"),
    );
    let scene_sub = SliceSubscriber::for_type_with_qos::<SceneMsgV1>(
        node,
        &scene_topic,
        cfg.qos.profile_for("Scene"),
    );
    let scene_event_sub = SliceSubscriber::for_type_with_qos::<SceneEventV1>(
        node,
        &scene_event_topic,
        cfg.qos.profile_for("SceneEvent"),
    );
    let roi_cmd_sub = SliceSubscriber::for_type::<RoiCommandV1>(node, &roi_topic);
    let body_sub = SliceSubscriber::for_type_with_qos::<BodyBatchV1>(
        node,
        &body_topic,
        cfg.qos.profile_for("Body"),
    );
    let alarm_sub = SliceSubscriber::for_type::<AlarmV1>(node, &alarm_topic);

    tracing::info!(
        frame = %frame_topic,
        entity = %entity_topic,
        detection = detection_sub.is_ok(),
        pose = pose_sub.is_ok(),
        seg = seg_sub.is_ok(),
        scene = scene_sub.is_ok(),
        scene_event = scene_event_sub.is_ok(),
        body = body_sub.is_ok(),
        "subscribed to services"
    );

    if pose_sub.is_err() && seg_sub.is_err() && scene_sub.is_err() && scene_event_sub.is_err() {
        tracing::warn!(
            "mana-viz running in DEGRADED mode — all optional services \
             (Pose, Segmentation, Scene, SceneEvent) failed to subscribe. \
             The viewer will only show frames, entities, and detections. \
             Check that inference, scene-spatial, and tracking are running."
        );
    }

    let mut tick = 0u64;
    let mut last_alarm_seq: HashMap<String, u64> = HashMap::new();
    loop {
        let loop_start = std::time::Instant::now();
        if mana_pulse::is_shutdown_requested() {
            tracing::info!("shutdown requested — stopping");
            return Ok(());
        }
        let mut beat = mana_pulse::Tick::begin();

        match frame_sub.receive_latest() {
            Ok(Some(sample)) => {
                let data = sample.payload();
                let header_size = std::mem::size_of::<RawFrameV1>();
                if data.len() >= header_size {
                    if let Some(frame) = RawFrameV1::try_from_bytes(&data[..header_size]) {
                        let pixel_data = &data[header_size..];
                        if let Err(e) = viewer.log_frame(&frame, pixel_data) {
                            tracing::warn!(error = %e, "frame logging failed");
                        } else {
                            beat.produced();
                        }
                        tick += 1;
                    }
                }
            }
            Ok(None) => {}
            Err(e) => tracing::warn!(error = %e, "frame receive error"),
        }

        match entity_sub.receive_latest() {
            Ok(Some(sample)) => match bytemuck::try_from_bytes::<EntityBatchV1>(sample.payload()) {
                Ok(batch) => {
                    if let Err(e) = viewer.log_entities(batch) {
                        tracing::warn!(error = %e, "entity logging failed");
                    }
                }
                Err(e) => tracing::warn!(error = %e, "entity parse error"),
            },
            Ok(None) => {}
            Err(e) => tracing::warn!(error = %e, "entity receive error"),
        }

        if let Ok(ref sub) = detection_sub {
            match sub.receive_latest() {
                Ok(Some(sample)) => {
                    match bytemuck::try_from_bytes::<DetectionBatchV1>(sample.payload()) {
                        Ok(batch) => {
                            if let Err(e) = viewer.log_detections(batch) {
                                tracing::warn!(error = %e, "detection logging failed");
                            }
                        }
                        Err(e) => tracing::warn!(error = %e, "detection parse error"),
                    }
                }
                Ok(None) => {}
                Err(e) => tracing::warn!(error = %e, "detection receive error"),
            }
        }

        if let Ok(ref sub) = pose_sub {
            match sub.receive_latest() {
                Ok(Some(sample)) => {
                    match bytemuck::try_from_bytes::<PoseBatchV1>(sample.payload()) {
                        Ok(batch) => {
                            if let Err(e) = viewer.log_poses(batch) {
                                tracing::warn!(error = %e, "pose logging failed");
                            }
                        }
                        Err(e) => tracing::warn!(error = %e, "pose parse error"),
                    }
                }
                Ok(None) => {}
                Err(e) => tracing::warn!(error = %e, "pose receive error"),
            }
        }

        if let Ok(ref sub) = scene_sub {
            match sub.receive_latest() {
                Ok(Some(sample)) => {
                    match bytemuck::try_from_bytes::<SceneMsgV1>(sample.payload()) {
                        Ok(msg) => {
                            if let Err(e) = viewer.log_scene_msg(msg) {
                                tracing::warn!(error = %e, "scene msg logging failed");
                            }
                        }
                        Err(e) => tracing::warn!(error = %e, "scene msg parse error"),
                    }
                }
                Ok(None) => {}
                Err(e) => tracing::warn!(error = %e, "scene receive error"),
            }
        }

        if let Ok(ref sub) = seg_sub {
            match sub.receive_latest() {
                Ok(Some(sample)) => {
                    if let Some((batch, payloads)) =
                        mana_types::segmentation::unpack_chunk(sample.payload())
                    {
                        if let Err(e) = viewer.log_segments(batch, &payloads) {
                            tracing::warn!(error = %e, "segment logging failed");
                        }
                    }
                }
                Ok(None) => {}
                Err(e) => tracing::warn!(error = %e, "segment receive error"),
            }
        }

        if let Ok(ref sub) = scene_event_sub {
            match sub.receive_latest() {
                Ok(Some(sample)) => {
                    let data = sample.payload();
                    if let Ok(event) = bytemuck::try_from_bytes::<SceneEventV1>(data) {
                        if let Err(e) = viewer.log_scene_event(event) {
                            tracing::warn!(error = %e, "scene event logging failed");
                        }
                    }
                }
                Ok(None) => {}
                Err(e) => tracing::warn!(error = %e, "scene event receive error"),
            }
        }

        if let Ok(ref sub) = roi_cmd_sub {
            match sub.receive_latest() {
                Ok(Some(sample)) => {
                    if let Ok(cmd) = bytemuck::try_from_bytes::<RoiCommandV1>(sample.payload()) {
                        tracing::info!(
                            mode = cmd.mode,
                            x = cmd.x,
                            y = cmd.y,
                            w = cmd.w,
                            h = cmd.h,
                            "ROI overlay drawn in rerun"
                        );
                        if let Err(e) = viewer.log_roi(cmd) {
                            tracing::warn!(error = %e, "roi logging failed");
                        }
                    }
                }
                Ok(None) => {}
                Err(e) => tracing::warn!(error = %e, "roi receive error"),
            }
        }

        // ── Body subscriber ─────────────────────────────────
        if let Ok(ref sub) = body_sub {
            match sub.receive_latest() {
                Ok(Some(sample)) => {
                    match bytemuck::try_from_bytes::<BodyBatchV1>(sample.payload()) {
                        Ok(batch) => {
                            if let Err(e) = viewer.log_body(batch) {
                                tracing::warn!(error = %e, "body logging failed");
                            }
                        }
                        Err(e) => tracing::warn!(error = %e, "body parse error"),
                    }
                }
                Ok(None) => {}
                Err(e) => tracing::warn!(error = %e, "body receive error"),
            }
        }

        // ── Alarm subscriber ─────────────────────────────────
        if let Ok(ref sub) = alarm_sub {
            match sub.receive_latest() {
                Ok(Some(sample)) => {
                    if let Ok(alarm) = bytemuck::try_from_bytes::<AlarmV1>(sample.payload()) {
                        let sid = alarm.source_id_str().to_string();
                        let last = last_alarm_seq.entry(sid).or_default();
                        if alarm.sequence > *last {
                            *last = alarm.sequence;
                            let sev_str = format!("{:?}", alarm.severity());
                            viewer.log_alarm(
                                alarm.source_id_str(),
                                &sev_str,
                                alarm.code,
                                alarm.message_str(),
                            );
                            tracing::warn!(
                                severity = sev_str,
                                source_id = alarm.source_id_str(),
                                code = alarm.code,
                                message = alarm.message_str(),
                                "alarm received"
                            );
                        }
                    }
                }
                Ok(None) => {}
                Err(e) => tracing::warn!(error = %e, "alarm receive error"),
            }
        }

        if tick > 0 && tick.is_multiple_of(100) {
            tracing::info!(tick, "rendered");
        }

        viewer.tick();
        let loop_us = loop_start.elapsed().as_micros() as u64;
        viewer.log_viewer_loop_us(loop_us);
        drop(beat);
        std::thread::sleep(POLL_IDLE);
    }
}
