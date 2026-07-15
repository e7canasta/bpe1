//! Pose perceptor `ManaComponent` implementation.

use crate::config::{PerceptorConfig, PoseConfig, PoseSource};
use crate::detection_input::drain_detection;
use crate::entity_input::drain_entity;
use crate::posture::{build_posture_wire, classify_pose, posture_signal_kind};
use anyhow::Context;
use iceoryx2::node::Node;
use iceoryx2::service::ipc;
use mana_bus::SliceSubscriber;
use mana_clinical_gating::{
    config_path_from_args, ClinicalPerceptorShell, PerceptorShellConfig, TickAction,
};
use mana_clinical_states::Posture;
use mana_component::ManaComponent;
use mana_pulse::CounterHandle;
use mana_types::clinical_signal::SignalKind;
use mana_types::detection::DetectionBatchV1;
use mana_types::entity::EntityBatchV1;
use std::time::Instant;

pub struct PosePerceptor {
    entity_sub: SliceSubscriber,
    detect_sub: Option<SliceSubscriber>,
    shell: ClinicalPerceptorShell,

    pose_source: PoseSource,
    posture_thresholds: mana_clinical_states::PostureThresholds,
    min_confidence: f32,
    frame_width: u32,
    frame_height: u32,
    stale_timeout_ms: u64,

    last_data: Instant,
    last_signal_kind: Option<SignalKind>,

    pulse_signals_lying: CounterHandle,
    pulse_signals_upright: CounterHandle,
    pulse_entity_frames: CounterHandle,
    pulse_detect_frames: CounterHandle,
    pulse_stale_ticks: CounterHandle,
}

impl ManaComponent for PosePerceptor {
    const NAME: &'static str = "mana-perceptor-pose";
    type Config = (String, String, mana_clinical_gating::QosConfig, PoseConfig);

    fn configure() -> anyhow::Result<(Self::Config, String)> {
        let config_path = config_path_from_args("config/pose.toml");
        let toml_str =
            std::fs::read_to_string(&config_path).context("read pose perceptor config")?;
        let config: PerceptorConfig =
            toml::from_str(&toml_str).context("parse pose perceptor config")?;
        let prefix = config.bus.service_prefix.clone();
        Ok((
            (prefix.clone(), config_path, config.qos, config.pose),
            prefix,
        ))
    }

    fn init(node: &Node<ipc::Service>, boot: Self::Config) -> anyhow::Result<Self> {
        let (prefix, config_path, qos, cfg) = boot;

        tracing::info!(
            pose_source = ?cfg.pose_source,
            cadence_ms = cfg.cadence_ms,
            min_confidence = cfg.min_confidence,
            "mana-perceptor-pose initialising"
        );

        let entity_topic = format!("{prefix}/Entity");
        let detect_topic = format!("{prefix}/Detection");

        let entity_sub = SliceSubscriber::for_type_with_qos::<EntityBatchV1>(
            node,
            &entity_topic,
            qos.profile_for("Entity"),
        )
        .context("subscribe /Entity")?;

        let detect_sub = SliceSubscriber::for_type_with_qos::<DetectionBatchV1>(
            node,
            &detect_topic,
            qos.profile_for("Detection"),
        )
        .ok();

        let producer_id = *b"pose-perceptor__";
        let shell = ClinicalPerceptorShell::init(PerceptorShellConfig {
            node,
            prefix: &prefix,
            config_path,
            active_state_strings: &cfg.active_states,
            producer_id,
            source_id: "mana-perceptor-pose",
            cadence_ms: cfg.cadence_ms,
            state_ttl_ms: Some(cfg.state_ttl_ms),
            state_topic: "ClinicalState",
            signal_topic: "ClinicalSignal",
            qos: &qos,
        })?;

        tracing::info!(
            %entity_topic,
            %detect_topic,
            detect_available = detect_sub.is_some(),
            "iceoryx2 services ready"
        );

        Ok(Self {
            entity_sub,
            detect_sub,
            shell,
            pose_source: cfg.pose_source,
            posture_thresholds: cfg.posture.to_thresholds(),
            min_confidence: cfg.min_confidence,
            frame_width: cfg.frame_width,
            frame_height: cfg.frame_height,
            stale_timeout_ms: cfg.stale_timeout_ms,
            last_data: Instant::now(),
            last_signal_kind: None,
            pulse_signals_lying: mana_pulse::counter("signals.posture_lying"),
            pulse_signals_upright: mana_pulse::counter("signals.posture_upright"),
            pulse_entity_frames: mana_pulse::counter("entity.frames"),
            pulse_detect_frames: mana_pulse::counter("detection.frames"),
            pulse_stale_ticks: mana_pulse::counter("posture.stale_ticks"),
        })
    }

    fn tick(&mut self) -> anyhow::Result<bool> {
        if let Some(toml_str) = self.shell.poll_reconfigure() {
            match toml::from_str::<PerceptorConfig>(&toml_str) {
                Ok(new_cfg) => {
                    self.pose_source = new_cfg.pose.pose_source;
                    self.posture_thresholds = new_cfg.pose.posture.to_thresholds();
                    self.shell.set_cadence_ms(new_cfg.pose.cadence_ms);
                    self.min_confidence = new_cfg.pose.min_confidence;
                    self.frame_width = new_cfg.pose.frame_width;
                    self.frame_height = new_cfg.pose.frame_height;
                    tracing::info!(
                        pose_source = ?self.pose_source,
                        cadence_ms = self.shell.cadence_ms(),
                        "pose perceptor reconfigured"
                    );
                }
                Err(e) => {
                    self.shell.emit_safety(
                        mana_clinical_gating::reason::CONFIG_INVALID,
                        mana_clinical_gating::severity::CRITICAL,
                        &format!("pose perceptor reconfigure parse failed: {e}"),
                    );
                    tracing::warn!(error = %e, "reconfigure parse failed — keeping current config");
                }
            }
        }

        let pose_source = self.pose_source;
        let posture_thresholds = self.posture_thresholds;
        let min_confidence = self.min_confidence;
        let frame_width = self.frame_width;
        let frame_height = self.frame_height;
        let stale_timeout_ms = self.stale_timeout_ms;
        let producer_id = self.shell.producer_id();

        let current_state = self.shell.drain_clinical_state();

        let entity_data = drain_entity(&self.entity_sub, min_confidence, &self.pulse_entity_frames);
        let mut got_data = entity_data.is_some();

        let detect_bbox = if entity_data.is_some() {
            None
        } else if let Some(ref mut sub) = self.detect_sub {
            let bb = drain_detection(
                sub,
                min_confidence,
                frame_width,
                frame_height,
                &self.pulse_detect_frames,
            );
            got_data = got_data || bb.is_some();
            bb
        } else {
            None
        };

        if got_data {
            self.last_data = Instant::now();
        }

        if self.last_data.elapsed().as_millis() > stale_timeout_ms as u128 {
            self.pulse_stale_ticks.inc();
            if self.pulse_stale_ticks.get().is_power_of_two() {
                tracing::warn!(
                    elapsed_ms = self.last_data.elapsed().as_millis(),
                    timeout_ms = stale_timeout_ms,
                    total_stale = self.pulse_stale_ticks.get(),
                    "/Entity or /Detection is stale — degrading posture confidence"
                );
            }
            return self.shell.finalize_action(current_state, TickAction::Idle);
        }

        let (posture, confidence) = match (entity_data, detect_bbox) {
            (Some((bbox, kps)), _) => {
                let conf = bbox.conf;
                (
                    classify_pose(pose_source, bbox, kps, &posture_thresholds),
                    conf,
                )
            }
            (None, Some(bbox)) => {
                let conf = bbox.conf;
                (
                    classify_pose(pose_source, bbox, Vec::new(), &posture_thresholds),
                    conf,
                )
            }
            (None, None) => {
                return self.shell.finalize_action(current_state, TickAction::Idle);
            }
        };

        if posture == Posture::OutOfView || confidence < min_confidence {
            return self.shell.finalize_action(current_state, TickAction::Idle);
        }

        if !self.shell.cadence_ready() {
            return self.shell.finalize_action(current_state, TickAction::Idle);
        }

        let new_kind = match posture_signal_kind(posture) {
            Some(k) => k,
            None => return self.shell.finalize_action(current_state, TickAction::Idle),
        };
        if self.last_signal_kind == Some(new_kind) {
            return self.shell.finalize_action(current_state, TickAction::Idle);
        }

        let wire = build_posture_wire(posture, confidence, pose_source, producer_id);
        let emitted = self
            .shell
            .finalize_action(current_state, TickAction::Emit(wire))?;

        if emitted {
            match posture {
                Posture::Lying => self.pulse_signals_lying.inc(),
                _ => self.pulse_signals_upright.inc(),
            }
            self.last_signal_kind = Some(new_kind);
            tracing::debug!(?posture, kind = ?new_kind, "posture signal emitted");
        }

        Ok(emitted)
    }

    fn enter_safe_state(&mut self) {
        tracing::info!(
            lying = self.pulse_signals_lying.get(),
            upright = self.pulse_signals_upright.get(),
            entity_frames = self.pulse_entity_frames.get(),
            stale = self.pulse_stale_ticks.get(),
            "pose perceptor entering safe state"
        );
        self.shell.log_clinical_state_safe_state(Self::NAME);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn producer_id_is_16_bytes() {
        assert_eq!(b"pose-perceptor__".len(), 16);
    }
}
