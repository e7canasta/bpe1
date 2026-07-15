//! Head-edge perceptor `ManaComponent` implementation.
//!
//! Subscribes to `/Body`, extracts Head point primitives, and emits
//! EdgeProximity signals when the head is near the bed ROI edge.
//! Uses the same `ClinicalSignalV1` / `SignalKind::EdgeProximity` contract
//! as the existing edge perceptor, but with a different producer_id and
//! evidence code for audit-trail comparison.
//!
//! ## Spike comparison (C1-T7): head-point vs bbox edge detection
//!
//! | Axis          | mana-perceptor-edge (existing) | mana-perceptor-head-edge (spike) |
//! |---------------|-------------------------------|----------------------------------|
//! | Data source   | /Entity (person bbox)         | /Body (Head point primitive)     |
//! | Coordinate    | Pixel space (u32)             | Normalised [0,1] (f32)           |
//! | Precision     | Coarse — whole person bbox    | Fine — head centre point         |
//! | Availability  | Always (bbox from detector)   | Conditional — needs [body] config|
//! |               |                               | + face/shoulders/mask data       |
//! | Evidence code | EVIDENCE_BBOX_TO_EDGE (4)     | EVIDENCE_HEAD_TO_EDGE (5)        |
//! | Producer ID   | edge-perceptor__              | head-edge-prcpt_                 |
//! | Clinical case | Person near any bed edge      | Head specifically near bed edge  |
//! |               |                               | (\"cabeza fuera de cama\")        |
//!
//! **Conclusion:** The head-point approach is clinically more precise for
//! the "head outside bed" scenario (the person's body can be centred while
//! their head is at the edge). The bbox approach has higher availability
//! (always works, even without face keypoints). The two signals running in
//! parallel on the same bag provide a diff-able baseline for the brain to
//! fuse or the operator to compare.
//!
//! **Ergonomics verdict:** The /Body contract (point primitives in
//! normalised coords + provenance + confidence) made this spike a clean
//! one-file perceptor with zero coordinate-conversion hacks. The same
//! pattern extends to hands/feet in C2.

use crate::body_input::drain_body_head_edge;
use crate::config::{HeadEdgeConfig, PerceptorConfig};
use crate::geometry::EdgePosition;
use anyhow::Context;
use iceoryx2::node::Node;
use iceoryx2::service::ipc;
use mana_bus::SliceSubscriber;
use mana_clinical_gating::{
    config_path_from_args, ClinicalPerceptorShell, PerceptorShellConfig, TickAction,
};
use mana_component::ManaComponent;
use mana_pulse::CounterHandle;
use mana_types::clinical_signal::{
    CaptureMonoNs, ClinicalSignalV1, EdgeProximityData, Provenance, SignalKind, SignalNature,
    SignalPayload, WallNs, EVIDENCE_HEAD_TO_EDGE, TRACK_ID_AGGREGATE,
};
use mana_types::staging::body::BodyBatchV1;
use mana_types::{now_mono_boot_ns, now_ns};
use std::time::Instant;

pub struct HeadEdgePerceptor {
    body_sub: SliceSubscriber,
    shell: ClinicalPerceptorShell,

    stale_timeout_ms: u64,
    roi_norm: [f32; 4],
    margin_norm: f32,
    min_confidence: f32,

    last_data: Instant,
    last_edge: EdgePosition,

    pulse_signals: CounterHandle,
    pulse_body_frames: CounterHandle,
    pulse_stale_ticks: CounterHandle,
}

impl HeadEdgePerceptor {
    fn build_edge_wire(producer_id: [u8; 16]) -> ClinicalSignalV1 {
        ClinicalSignalV1 {
            schema_version: ClinicalSignalV1::CURRENT_SCHEMA_VERSION,
            kind: SignalKind::EdgeProximity,
            nature: SignalNature::Carrier,
            _pad: 0,
            _pad_align: [0u8; 4],
            confidence: 1.0,
            track_id: TRACK_ID_AGGREGATE,
            capture_mono_ns: CaptureMonoNs(now_mono_boot_ns()),
            wall_ns: WallNs(now_ns()),
            provenance: Provenance {
                producer_id,
                model_fingerprint: [0u8; 16],
                evidence_code: EVIDENCE_HEAD_TO_EDGE,
                _pad: 0,
            },
            payload: SignalPayload {
                edge_proximity: EdgeProximityData {
                    distance_mm: 0.0, // head-point edge detection uses normalised coords
                    _pad: [0u8; 28],
                },
            },
        }
    }
}

impl ManaComponent for HeadEdgePerceptor {
    const NAME: &'static str = "mana-perceptor-head-edge";
    type Config = (
        String,
        String,
        mana_clinical_gating::QosConfig,
        HeadEdgeConfig,
    );

    fn configure() -> anyhow::Result<(Self::Config, String)> {
        let config_path = config_path_from_args("config/head-edge.toml");
        let toml_str =
            std::fs::read_to_string(&config_path).context("read head-edge perceptor config")?;
        let config: PerceptorConfig =
            toml::from_str(&toml_str).context("parse head-edge perceptor config")?;
        config
            .validate()
            .map_err(|e| anyhow::anyhow!("invalid head-edge config: {}", e.join("; ")))?;
        let prefix = config.bus.service_prefix.clone();
        Ok((
            (prefix.clone(), config_path, config.qos, config.head_edge),
            prefix,
        ))
    }

    fn init(node: &Node<ipc::Service>, boot: Self::Config) -> anyhow::Result<Self> {
        let (prefix, config_path, qos, cfg) = boot;

        tracing::info!(
            cadence_ms = cfg.cadence_ms,
            margin_norm = cfg.head_margin_norm,
            roi = ?cfg.bed_roi_norm,
            "mana-perceptor-head-edge initialising (spike C1-T7)"
        );

        let body_topic = format!("{prefix}/Body");
        let body_sub = SliceSubscriber::for_type_with_qos::<BodyBatchV1>(
            node,
            &body_topic,
            qos.profile_for("Body"),
        )
        .context("subscribe /Body")?;

        let producer_id = *b"head-edge-prcpt_";
        let shell = ClinicalPerceptorShell::init(PerceptorShellConfig {
            node,
            prefix: &prefix,
            config_path,
            active_state_strings: &cfg.active_states,
            producer_id,
            source_id: "mana-perceptor-head-edge",
            cadence_ms: cfg.cadence_ms,
            state_ttl_ms: Some(cfg.state_ttl_ms),
            state_topic: "ClinicalState",
            signal_topic: "ClinicalSignal",
            qos: &qos,
        })?;

        tracing::info!(%body_topic, "iceoryx2 services ready");

        Ok(Self {
            body_sub,
            shell,
            stale_timeout_ms: cfg.stale_timeout_ms,
            roi_norm: cfg.bed_roi_norm,
            margin_norm: cfg.head_margin_norm,
            min_confidence: cfg.min_confidence,
            last_data: Instant::now(),
            last_edge: EdgePosition::None,
            pulse_signals: mana_pulse::counter("signals.emitted"),
            pulse_body_frames: mana_pulse::counter("body.frames"),
            pulse_stale_ticks: mana_pulse::counter("head_edge.stale_ticks"),
        })
    }

    fn tick(&mut self) -> anyhow::Result<bool> {
        if let Some(toml_str) = self.shell.poll_reconfigure() {
            match toml::from_str::<PerceptorConfig>(&toml_str) {
                Ok(new_cfg) => {
                    if let Err(errs) = new_cfg.validate() {
                        tracing::warn!(errors = %errs.join("; "), "head-edge perceptor reconfigure rejected");
                    } else {
                        let c = &new_cfg.head_edge;
                        self.shell.set_cadence_ms(c.cadence_ms);
                        self.roi_norm = c.bed_roi_norm;
                        self.margin_norm = c.head_margin_norm;
                        self.min_confidence = c.min_confidence;
                        self.stale_timeout_ms = c.stale_timeout_ms;
                        tracing::info!(
                            cadence_ms = c.cadence_ms,
                            margin_norm = c.head_margin_norm,
                            stale_timeout_ms = c.stale_timeout_ms,
                            min_confidence = c.min_confidence,
                            "head-edge perceptor reconfigured"
                        );
                    }
                }
                Err(e) => {
                    self.shell.emit_safety(
                        mana_clinical_gating::reason::CONFIG_INVALID,
                        mana_clinical_gating::severity::CRITICAL,
                        &format!("head-edge perceptor reconfigure parse failed: {e}"),
                    );
                    tracing::warn!(error = %e, "reconfigure parse failed");
                }
            }
        }

        let roi_norm = self.roi_norm;
        let margin_norm = self.margin_norm;
        let min_confidence = self.min_confidence;
        let stale_timeout_ms = self.stale_timeout_ms;
        let producer_id = self.shell.producer_id();

        let current_state = self.shell.drain_clinical_state();

        let drain = drain_body_head_edge(
            &self.body_sub,
            min_confidence,
            roi_norm,
            margin_norm,
            &self.pulse_body_frames,
        );

        if drain.got_data {
            self.last_data = Instant::now();
        }

        if self.last_data.elapsed().as_millis() > stale_timeout_ms as u128 {
            self.pulse_stale_ticks.inc();
            return self.shell.finalize_action(current_state, TickAction::Idle);
        }

        if !self.shell.cadence_ready() {
            return self.shell.finalize_action(current_state, TickAction::Idle);
        }

        if drain.edge == EdgePosition::None || drain.edge == self.last_edge {
            return self.shell.finalize_action(current_state, TickAction::Idle);
        }

        let edge = drain.edge;
        let emitted = self.shell.finalize_action(
            current_state,
            TickAction::Emit(Self::build_edge_wire(producer_id)),
        )?;

        if emitted {
            self.pulse_signals.inc();
            self.last_edge = edge;
            tracing::debug!(edge = edge.label(), "head-edge proximity signal emitted");
        }

        Ok(emitted)
    }

    fn enter_safe_state(&mut self) {
        tracing::info!(
            signals = self.pulse_signals.get(),
            body_frames = self.pulse_body_frames.get(),
            stale = self.pulse_stale_ticks.get(),
            "head-edge perceptor entering safe state"
        );
        self.shell.log_clinical_state_safe_state(Self::NAME);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn producer_id_16_bytes() {
        assert_eq!(b"head-edge-prcpt_".len(), 16);
    }
}
