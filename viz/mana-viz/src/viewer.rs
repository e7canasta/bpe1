use crate::config::VizConfig;
use anyhow::Result;
use mana_rerun_common as rr;
use mana_rerun_common::LayerConfig;
use mana_types::detection::DetectionBatchV1;
use mana_types::entity::EntityBatchV1;
use mana_types::event::SceneEventV1;
use mana_types::frame::RawFrameV1;
use mana_types::pose::PoseBatchV1;
use mana_types::roi_cmd::RoiCommandV1;
use mana_types::scene_msg::SceneMsgV1;
use mana_types::segmentation::SegmentationBatchV1;
use mana_types::staging::body::BodyBatchV1;

const CAMERA: &str = "/world/camera/bgr";
const ENTITIES: &str = "/world/camera/entities";
const DETECTIONS: &str = "/world/camera/detections";
const POSE: &str = "/world/camera/pose";
const VELOCITIES: &str = "/world/camera/velocities";
const SCENE: &str = "/world/camera/scene";
const ZONES: &str = "/world/zones";
const EVENTS: &str = "/world/events";
const SEGMENTATION: &str = "/world/camera/segmentation/overlay";
const SIGNALS: &str = "/world/signals";
const BODY_SIGNALS: &str = "/world/signals/body";
const ROI: &str = "/world/camera/roi";
const BODY: &str = "/world/camera/body";

/// Must match the tracker's default `confidence_floor` in
/// `mana-track/src/config.rs` (`TrackerParams::default()`).
/// Ghost boxes show detections below this threshold that
/// the tracker will discard.
const TRACKER_CONFIDENCE_FLOOR: f32 = mana_types::TRACKER_DEFAULT_CONFIDENCE_FLOOR;

pub struct RerunViewer {
    rec: rerun::RecordingStream,
    prefix: String,
    frame_w: u32,
    frame_h: u32,
    capture_mono_ns: i64,
    layers: LayerConfig,
    render_resolution: Option<u32>,
}

impl RerunViewer {
    pub fn new(
        cfg: &VizConfig,
        mode: rr::BlueprintMode,
        layers: LayerConfig,
        prefix: &str,
    ) -> Result<Self> {
        let rerun_addr = cfg.effective_rerun_addr();
        let rec = if cfg.record() && !cfg.recording.path.is_empty() {
            rr::save_to_path("mana-viz", std::path::Path::new(&cfg.recording.path))?
        } else {
            rr::connect_to_viewer("mana-viz", &rerun_addr)?
        };

        rr::init_mana_blueprint_with_mode(&rec, mode)?;

        let prefix = prefix.trim_end_matches('/').to_string();

        tracing::info!(
            stream = %cfg.stream.id,
            addr = %rerun_addr,
            record = cfg.record(),
            mode = %mode,
            prefix = %prefix,
            layers = ?layers,
            "Rerun viewer connected"
        );

        Ok(Self {
            rec,
            prefix,
            frame_w: 0,
            frame_h: 0,
            capture_mono_ns: 0,
            layers,
            render_resolution: cfg.viz.render_resolution,
        })
    }

    pub fn from_stream(
        rec: rerun::RecordingStream,
        layers: LayerConfig,
        prefix: &str,
        render_resolution: Option<u32>,
    ) -> Self {
        let prefix = prefix.trim_end_matches('/').to_string();
        tracing::info!(
            prefix = %prefix,
            render_resolution = ?render_resolution,
            layers = ?layers,
            "Rerun viewer from stream"
        );
        Self {
            rec,
            prefix,
            frame_w: 0,
            frame_h: 0,
            capture_mono_ns: 0,
            layers,
            render_resolution,
        }
    }

    fn p(&self, suffix: &str) -> String {
        if self.prefix.is_empty() {
            suffix.to_string()
        } else {
            format!("{}{}", self.prefix, suffix)
        }
    }

    /// Drain the internal batcher so the gRPC sink pushes data to the viewer.
    /// Without this, a low-data stream (e.g. Monitor mode without --debug) can
    /// sit in the batcher long enough for the gRPC keepalive to expire,
    /// producing `Write messages call failed: transport error`.
    pub fn tick(&mut self) {
        if let Err(e) = self
            .rec
            .flush_with_timeout(std::time::Duration::from_millis(100))
        {
            tracing::warn!(error = %e, "rerun flush failed — viewer may be disconnected");
        }
    }

    pub fn log_frame(&mut self, frame: &RawFrameV1, pixel_data: &[u8]) -> Result<()> {
        self.frame_w = frame.width;
        self.frame_h = frame.height;
        self.capture_mono_ns = frame.capture_mono_ns;
        let data = match self.render_resolution {
            Some(max_res) => {
                let max_dim = frame.width.max(frame.height);
                if max_dim > max_res {
                    block_downscale(pixel_data, frame.width, frame.height, max_res)
                } else {
                    pixel_data.to_vec()
                }
            }
            None => pixel_data.to_vec(),
        };
        rr::log_frame_rgb24_owned(&self.rec, &self.p(CAMERA), frame, data)
    }

    pub fn log_roi(&self, cmd: &RoiCommandV1) -> Result<()> {
        if self.frame_w == 0 || self.frame_h == 0 {
            return Ok(());
        }
        rr::log_roi_2d(
            &self.rec,
            &self.p(ROI),
            cmd,
            rr::FrameSize::new(self.frame_w, self.frame_h),
        )
    }

    pub fn log_entities(&mut self, batch: &EntityBatchV1) -> Result<()> {
        if self.frame_w == 0 || self.frame_h == 0 {
            return Ok(());
        }
        let frame = rr::FrameSize::new(self.frame_w, self.frame_h);
        if self.layers.entities {
            rr::log_tracked_entities_2d(
                &self.rec,
                &self.p(ENTITIES),
                batch,
                rr::EntityLabel::WithConfidence,
                frame,
            );
        }
        if self.layers.velocities {
            rr::log_velocities_2d(&self.rec, &self.p(VELOCITIES), batch, frame)?;
        }
        rr::log_latency_metric(
            &self.rec,
            &self.p(SIGNALS),
            "tracking",
            batch.timestamp_ns,
            self.capture_mono_ns,
        );
        rr::log_entity_count(&self.rec, batch, &self.p(SIGNALS));
        if self.layers.detailed_metrics {
            rr::log_tracking_metrics(&self.rec, batch, &self.p(SIGNALS));
        }
        tracing::debug!(
            frame_id = batch.frame_id,
            entities = batch.entity_count,
            "entities logged"
        );
        Ok(())
    }

    pub fn log_detections(&mut self, batch: &DetectionBatchV1) -> Result<()> {
        if self.frame_w == 0 || self.frame_h == 0 {
            return Ok(());
        }
        let frame = rr::FrameSize::new(self.frame_w, self.frame_h);
        if self.layers.detections {
            if self.layers.ghosts {
                rr::log_detections_with_ghosts(
                    &self.rec,
                    &self.p(DETECTIONS),
                    batch,
                    frame,
                    TRACKER_CONFIDENCE_FLOOR,
                )?;
            } else {
                rr::log_detections_2d(&self.rec, &self.p(DETECTIONS), batch, frame)?;
            }
        }
        rr::log_latency_metric(
            &self.rec,
            &self.p(SIGNALS),
            "detection",
            batch.timestamp_ns,
            self.capture_mono_ns,
        );
        rr::log_detection_count(&self.rec, batch, &self.p(SIGNALS));
        if self.layers.detailed_metrics {
            rr::log_detection_metrics(&self.rec, batch, &self.p(SIGNALS));
        }
        tracing::debug!(
            frame_id = batch.frame_id,
            detections = batch.count,
            "detections logged"
        );
        Ok(())
    }

    pub fn log_poses(&mut self, batch: &PoseBatchV1) -> Result<()> {
        if self.frame_w == 0 || self.frame_h == 0 {
            return Ok(());
        }
        if self.layers.poses {
            rr::log_poses_2d(
                &self.rec,
                &self.p(POSE),
                batch,
                rr::PoseStyle::Labels,
                rr::FrameSize::new(self.frame_w, self.frame_h),
            );
        }
        rr::log_latency_metric(
            &self.rec,
            &self.p(SIGNALS),
            "pose",
            batch.timestamp_ns,
            self.capture_mono_ns,
        );
        rr::log_pose_count(&self.rec, batch, &self.p(SIGNALS));
        if self.layers.detailed_metrics {
            rr::log_pose_metrics(&self.rec, batch, &self.p(SIGNALS));
        }
        tracing::debug!(
            frame_id = batch.frame_id,
            poses = batch.count,
            "poses logged"
        );
        Ok(())
    }

    pub fn log_body(&mut self, batch: &BodyBatchV1) -> Result<()> {
        if self.frame_w == 0 || self.frame_h == 0 {
            return Ok(());
        }
        if self.layers.body_parts {
            rr::log_body_parts_2d(
                &self.rec,
                &self.p(BODY),
                batch,
                rr::FrameSize::new(self.frame_w, self.frame_h),
            );
        }
        rr::log_body_confidence_timeseries(&self.rec, &self.p(BODY_SIGNALS), batch);
        tracing::debug!(
            frame_id = batch.frame_id,
            entities = batch.entity_count,
            "body parts logged"
        );
        Ok(())
    }

    pub fn log_scene_msg(&mut self, msg: &SceneMsgV1) -> Result<()> {
        if self.frame_w == 0 || self.frame_h == 0 {
            return Ok(());
        }
        if self.layers.zones {
            rr::log_zones_2d(&self.rec, &self.p(ZONES), msg);
        }
        if self.layers.scene {
            if self.layers.zone_colors {
                rr::log_scene_entities_colored_2d(&self.rec, &self.p(SCENE), msg)?;
            } else {
                rr::log_scene_entities_2d(&self.rec, &self.p(SCENE), msg)?;
            }
        }
        rr::log_latency_metric(
            &self.rec,
            &self.p(SIGNALS),
            "scene",
            msg.timestamp_ns,
            self.capture_mono_ns,
        );
        rr::log_scene_basic_metrics(&self.rec, msg, &self.p(SIGNALS));
        if self.layers.detailed_metrics {
            rr::log_scene_metrics(&self.rec, msg, &self.p(SIGNALS));
        }
        tracing::debug!(
            frame_id = msg.frame_id,
            entities = msg.entity_count,
            "scene msg logged"
        );
        Ok(())
    }

    pub fn log_segments(&mut self, batch: &SegmentationBatchV1, payloads: &[&[u8]]) -> Result<()> {
        if self.frame_w == 0 || self.frame_h == 0 {
            return Ok(());
        }
        if self.layers.segmentation {
            rr::log_segmentation_overlay(&self.rec, &self.p(SEGMENTATION), batch, payloads)?;
        }
        tracing::debug!(
            frame_id = batch.frame_id,
            segments = batch.count,
            "segmentation overlay rendered"
        );
        Ok(())
    }

    pub fn log_scene_event(&mut self, event: &SceneEventV1) -> Result<()> {
        if self.layers.scene_events {
            rr::log_scene_event_text(&self.rec, &self.p(EVENTS), event)?;
        }
        rr::log_latency_metric(
            &self.rec,
            &self.p(SIGNALS),
            "scene_event",
            event.timestamp_ns,
            self.capture_mono_ns,
        );
        Ok(())
    }

    pub fn log_viewer_loop_us(&self, us: u64) {
        let path = self.p(&format!("{SIGNALS}/latency/viewer_loop_s"));
        if let Err(e) = self
            .rec
            .log(&*path, &rerun::Scalars::single(us as f64 / 1_000_000.0))
        {
            tracing::warn!(%e, %us, "viewer loop latency log failed");
        }
    }

    pub fn log_alarm(&self, source_id: &str, severity: &str, code: u32, message: &str) {
        let entity_path = self.p(&format!("/alarms/{source_id}"));
        let body = format!("## {severity}: {source_id} (code {code})\n{message}");
        if let Err(e) = rr::log_static_text(&self.rec, &entity_path, &body) {
            tracing::warn!(error = %e, "alarm text log failed");
        }
    }
}

fn block_downscale(src: &[u8], w: u32, h: u32, max_res: u32) -> Vec<u8> {
    let max_dim = w.max(h);
    let factor = ((max_dim as f64) / (max_res as f64)).ceil() as u32;
    if factor <= 1 {
        return src.to_vec();
    }
    let mut dst = vec![0u8; src.len()];
    for by in 0..h / factor {
        for bx in 0..w / factor {
            let sx = bx * factor;
            let sy = by * factor;
            let si = ((sy * w + sx) * 3) as usize;
            let (r, g, b) = (src[si], src[si + 1], src[si + 2]);
            for dy in 0..factor {
                for dx in 0..factor {
                    let tx = sx + dx;
                    let ty = sy + dy;
                    if tx < w && ty < h {
                        let di = ((ty * w + tx) * 3) as usize;
                        dst[di] = r;
                        dst[di + 1] = g;
                        dst[di + 2] = b;
                    }
                }
            }
        }
    }
    dst
}
