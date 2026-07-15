//! Edge perceptor `ManaComponent` implementation.

use crate::config::{BedRoiConfig, EdgeConfig, PerceptorConfig};
use crate::entity_input::drain_entity_edge;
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
    SignalPayload, WallNs, TRACK_ID_AGGREGATE,
};
use mana_types::entity::EntityBatchV1;
use mana_types::{now_mono_boot_ns, now_ns};
use std::time::Instant;

pub struct EdgePerceptor {
    entity_sub: SliceSubscriber,
    shell: ClinicalPerceptorShell,

    stale_timeout_ms: u64,
    bed_roi: BedRoiConfig,
    edge_margin_px: u32,
    min_confidence: f32,
    require_poi: bool,

    last_data: Instant,
    last_edge: EdgePosition,

    pulse_signals: CounterHandle,
    pulse_entity_frames: CounterHandle,
    pulse_stale_ticks: CounterHandle,
    /// FMEA-012: incremented when POI-role selection falls back to the first
    /// person (the edge perceptor cannot confirm the selected entity is the
    /// patient). Surfaces the visitor-vs-patient blind spot.
    pulse_poi_fallback: CounterHandle,
}

impl EdgePerceptor {
    fn build_edge_wire(producer_id: [u8; 16], edge_margin_px: u32) -> ClinicalSignalV1 {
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
                evidence_code: 0,
                _pad: 0,
            },
            payload: SignalPayload {
                edge_proximity: EdgeProximityData {
                    distance_mm: -(edge_margin_px as f32),
                    _pad: [0u8; 28],
                },
            },
        }
    }
}

impl ManaComponent for EdgePerceptor {
    const NAME: &'static str = "mana-perceptor-edge";
    type Config = (String, String, mana_clinical_gating::QosConfig, EdgeConfig);

    fn configure() -> anyhow::Result<(Self::Config, String)> {
        let config_path = config_path_from_args("config/edge.toml");
        let toml_str =
            std::fs::read_to_string(&config_path).context("read edge perceptor config")?;
        let config: PerceptorConfig =
            toml::from_str(&toml_str).context("parse edge perceptor config")?;
        let prefix = config.bus.service_prefix.clone();
        Ok((
            (prefix.clone(), config_path, config.qos, config.edge),
            prefix,
        ))
    }

    fn init(node: &Node<ipc::Service>, boot: Self::Config) -> anyhow::Result<Self> {
        let (prefix, config_path, qos, cfg) = boot;

        tracing::info!(
            cadence_ms = cfg.cadence_ms,
            edge_margin_px = cfg.edge_margin_px,
            roi = ?cfg.bed_roi,
            require_poi = cfg.require_poi,
            "mana-perceptor-edge initialising"
        );

        let entity_topic = format!("{prefix}/Entity");
        let entity_sub = SliceSubscriber::for_type_with_qos::<EntityBatchV1>(
            node,
            &entity_topic,
            qos.profile_for("Entity"),
        )
        .context("subscribe /Entity")?;

        let producer_id = *b"edge-perceptor__";
        let shell = ClinicalPerceptorShell::init(PerceptorShellConfig {
            node,
            prefix: &prefix,
            config_path,
            active_state_strings: &cfg.active_states,
            producer_id,
            source_id: "mana-perceptor-edge",
            cadence_ms: cfg.cadence_ms,
            state_ttl_ms: Some(cfg.state_ttl_ms),
            state_topic: "ClinicalState",
            signal_topic: "ClinicalSignal",
            qos: &qos,
        })?;

        tracing::info!(%entity_topic, "iceoryx2 services ready");

        Ok(Self {
            entity_sub,
            shell,
            stale_timeout_ms: cfg.stale_timeout_ms,
            bed_roi: cfg.bed_roi,
            edge_margin_px: cfg.edge_margin_px,
            min_confidence: cfg.min_confidence,
            require_poi: cfg.require_poi,
            last_data: Instant::now(),
            last_edge: EdgePosition::None,
            pulse_signals: mana_pulse::counter("signals.emitted"),
            pulse_entity_frames: mana_pulse::counter("entity.frames"),
            pulse_stale_ticks: mana_pulse::counter("edge.stale_ticks"),
            pulse_poi_fallback: mana_pulse::counter("edge.poi_fallback"),
        })
    }

    fn tick(&mut self) -> anyhow::Result<bool> {
        if let Some(toml_str) = self.shell.poll_reconfigure() {
            match toml::from_str::<PerceptorConfig>(&toml_str) {
                Ok(new_cfg) => {
                    self.shell.set_cadence_ms(new_cfg.edge.cadence_ms);
                    self.bed_roi = new_cfg.edge.bed_roi;
                    self.edge_margin_px = new_cfg.edge.edge_margin_px;
                    self.require_poi = new_cfg.edge.require_poi;
                    tracing::info!(
                        edge_margin_px = self.edge_margin_px,
                        require_poi = self.require_poi,
                        "edge perceptor reconfigured"
                    );
                }
                Err(e) => {
                    self.shell.emit_safety(
                        mana_clinical_gating::reason::CONFIG_INVALID,
                        mana_clinical_gating::severity::CRITICAL,
                        &format!("edge perceptor reconfigure parse failed: {e}"),
                    );
                    tracing::warn!(error = %e, "reconfigure parse failed");
                }
            }
        }

        let bed_roi = self.bed_roi;
        let edge_margin_px = self.edge_margin_px;
        let min_confidence = self.min_confidence;
        let require_poi = self.require_poi;
        let stale_timeout_ms = self.stale_timeout_ms;
        let producer_id = self.shell.producer_id();

        let current_state = self.shell.drain_clinical_state();

        let drain = drain_entity_edge(
            &self.entity_sub,
            min_confidence,
            require_poi,
            bed_roi,
            edge_margin_px,
            &self.pulse_entity_frames,
            &self.pulse_poi_fallback,
        );

        if drain.got_data {
            self.last_data = Instant::now();
        }

        // FMEA-012 / ADR-013: POI fallback is expected every tick while EntityV1
        // is role-free (ADR-005). Don't spam — fire a power-of-two warn so the
        // operator sees it once, then periodically, rather than every frame.
        if self.pulse_poi_fallback.get().is_power_of_two() && self.pulse_poi_fallback.get() > 0 {
            let count = self.pulse_poi_fallback.get();
            tracing::warn!(
                poi_fallbacks = count,
                "edge perceptor: {count} POI-role fallbacks — the perceptor cannot \
                 confirm the selected entity is the patient (EntityV1 is role-free \
                 per ADR-005). Edge alerts may fire on visitors. \
                 See docs: POI role blind spot in mana-clinical-gating/src/entity.rs."
            );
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
            TickAction::Emit(Self::build_edge_wire(producer_id, edge_margin_px)),
        )?;

        if emitted {
            self.pulse_signals.inc();
            self.last_edge = edge;
            tracing::debug!(edge = edge.label(), "edge proximity signal emitted");
        }

        Ok(emitted)
    }

    fn enter_safe_state(&mut self) {
        tracing::info!(
            signals = self.pulse_signals.get(),
            entity_frames = self.pulse_entity_frames.get(),
            stale = self.pulse_stale_ticks.get(),
            poi_fallback = self.pulse_poi_fallback.get(),
            "edge perceptor entering safe state"
        );
        self.shell.log_clinical_state_safe_state(Self::NAME);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn producer_id_16_bytes() {
        assert_eq!(b"edge-perceptor__".len(), 16);
    }
}
