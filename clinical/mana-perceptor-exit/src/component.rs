//! Exit perceptor `ManaComponent` implementation.

use crate::config::{ExitConfig, PerceptorConfig};
use crate::signal_input::drain_posture_lying;
use crate::timeout::should_emit_bed_exit;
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
    BedExitData, CaptureMonoNs, ClinicalSignalV1, Provenance, SignalKind, SignalNature,
    SignalPayload, WallNs, TRACK_ID_AGGREGATE,
};
use mana_types::{now_mono_boot_ns, now_ns};
use std::time::Instant;

pub struct ExitPerceptor {
    signal_sub: SliceSubscriber,
    shell: ClinicalPerceptorShell,

    exit_timeout_ms: u64,
    stale_timeout_ms: u64,
    min_confidence: f32,

    last_lying: Option<Instant>,
    has_seen_lying: bool,
    last_data: Instant,

    pulse_signals: CounterHandle,
    pulse_receive_drops: CounterHandle,
    pulse_stale_ticks: CounterHandle,
}

impl ExitPerceptor {
    fn build_bed_exit_wire(producer_id: [u8; 16]) -> ClinicalSignalV1 {
        ClinicalSignalV1 {
            schema_version: ClinicalSignalV1::CURRENT_SCHEMA_VERSION,
            kind: SignalKind::BedExit,
            nature: SignalNature::Stimulus,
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
                bed_exit: BedExitData { _pad: [0u8; 32] },
            },
        }
    }
}

impl ManaComponent for ExitPerceptor {
    const NAME: &'static str = "mana-perceptor-exit";
    type Config = (String, String, mana_clinical_gating::QosConfig, ExitConfig);

    fn configure() -> anyhow::Result<(Self::Config, String)> {
        let config_path = config_path_from_args("config/exit.toml");
        let toml_str =
            std::fs::read_to_string(&config_path).context("read exit perceptor config")?;
        let config: PerceptorConfig =
            toml::from_str(&toml_str).context("parse exit perceptor config")?;
        let prefix = config.bus.service_prefix.clone();
        Ok((
            (prefix.clone(), config_path, config.qos, config.exit),
            prefix,
        ))
    }

    fn init(node: &Node<ipc::Service>, boot: Self::Config) -> anyhow::Result<Self> {
        let (prefix, config_path, qos, cfg) = boot;

        tracing::info!(
            cadence_ms = cfg.cadence_ms,
            exit_timeout_ms = cfg.exit_timeout_ms,
            "mana-perceptor-exit initialising"
        );

        let signal_topic = format!("{prefix}/ClinicalSignal");
        let signal_sub = SliceSubscriber::for_type_with_qos::<ClinicalSignalV1>(
            node,
            &signal_topic,
            qos.profile_for("ClinicalSignal"),
        )
        .context("subscribe /ClinicalSignal")?;

        let producer_id = *b"exit-perceptor__";
        let shell = ClinicalPerceptorShell::init(PerceptorShellConfig {
            node,
            prefix: &prefix,
            config_path,
            active_state_strings: &cfg.active_states,
            producer_id,
            source_id: "mana-perceptor-exit",
            cadence_ms: cfg.cadence_ms,
            state_ttl_ms: Some(cfg.state_ttl_ms),
            state_topic: "ClinicalState",
            signal_topic: "ClinicalSignal",
            qos: &qos,
        })?;

        tracing::info!(%signal_topic, "iceoryx2 services ready");

        Ok(Self {
            signal_sub,
            shell,
            exit_timeout_ms: cfg.exit_timeout_ms,
            stale_timeout_ms: cfg.stale_timeout_ms,
            min_confidence: cfg.min_confidence,
            last_lying: None,
            has_seen_lying: false,
            last_data: Instant::now(),
            pulse_signals: mana_pulse::counter("signals.emitted"),
            pulse_receive_drops: mana_pulse::counter("receive.drops"),
            pulse_stale_ticks: mana_pulse::counter("exit.stale_ticks"),
        })
    }

    fn tick(&mut self) -> anyhow::Result<bool> {
        if let Some(toml_str) = self.shell.poll_reconfigure() {
            match toml::from_str::<PerceptorConfig>(&toml_str) {
                Ok(new_cfg) => {
                    self.shell.set_cadence_ms(new_cfg.exit.cadence_ms);
                    self.exit_timeout_ms = new_cfg.exit.exit_timeout_ms;
                    self.min_confidence = new_cfg.exit.min_confidence;
                    tracing::info!(
                        exit_timeout_ms = self.exit_timeout_ms,
                        "exit perceptor reconfigured"
                    );
                }
                Err(e) => {
                    self.shell.emit_safety(
                        mana_clinical_gating::reason::CONFIG_INVALID,
                        mana_clinical_gating::severity::CRITICAL,
                        &format!("exit perceptor reconfigure parse failed: {e}"),
                    );
                    tracing::warn!(error = %e, "reconfigure parse failed");
                }
            }
        }

        let exit_timeout_ms = self.exit_timeout_ms;
        let stale_timeout_ms = self.stale_timeout_ms;
        let min_confidence = self.min_confidence;
        let producer_id = self.shell.producer_id();

        let current_state = self.shell.drain_clinical_state();

        let drain = drain_posture_lying(
            &self.signal_sub,
            min_confidence,
            self.last_lying,
            self.has_seen_lying,
            &self.pulse_receive_drops,
        );
        self.last_lying = drain.last_lying;
        self.has_seen_lying = drain.saw_lying;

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

        if !should_emit_bed_exit(self.has_seen_lying, self.last_lying, exit_timeout_ms) {
            return self.shell.finalize_action(current_state, TickAction::Idle);
        }

        let absent_ms = self
            .last_lying
            .map(|t| t.elapsed().as_millis())
            .unwrap_or(u128::MAX);

        tracing::info!(absent_ms, "BedExit stimulus emitted");
        self.pulse_signals.inc();
        self.last_lying = None;
        self.has_seen_lying = false;

        self.shell.finalize_action(
            current_state,
            TickAction::Emit(Self::build_bed_exit_wire(producer_id)),
        )
    }

    fn enter_safe_state(&mut self) {
        tracing::info!(
            signals = self.pulse_signals.get(),
            stale = self.pulse_stale_ticks.get(),
            "exit perceptor entering safe state"
        );
        self.shell.log_clinical_state_safe_state(Self::NAME);
    }
}

#[cfg(test)]
mod tests {
    use mana_types::clinical_signal::{BedExitData, SignalKind as SK};
    use mana_types::clinical_signal::{
        CaptureMonoNs, ClinicalSignalV1, Provenance, SignalKind, SignalNature, SignalPayload,
        WallNs,
    };

    #[test]
    fn bed_exit_signal_is_stimulus() {
        let wire = ClinicalSignalV1 {
            schema_version: ClinicalSignalV1::CURRENT_SCHEMA_VERSION,
            kind: SK::BedExit,
            nature: SignalNature::Stimulus,
            _pad: 0,
            _pad_align: [0u8; 4],
            confidence: 0.99,
            track_id: 3,
            capture_mono_ns: CaptureMonoNs(100),
            wall_ns: WallNs(200),
            provenance: Provenance {
                producer_id: *b"exit-perceptor__",
                model_fingerprint: [0u8; 16],
                evidence_code: 0,
                _pad: 0,
            },
            payload: SignalPayload {
                bed_exit: BedExitData { _pad: [0u8; 32] },
            },
        };
        assert_eq!(wire.kind, SignalKind::BedExit);
        assert!(wire.is_stimulus());
        assert!(!wire.is_carrier());
    }

    #[test]
    fn producer_id_16_bytes() {
        assert_eq!(b"exit-perceptor__".len(), 16);
    }
}
