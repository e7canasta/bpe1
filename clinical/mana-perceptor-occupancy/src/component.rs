//! Occupancy perceptor `ManaComponent` implementation.

use crate::config::{OccupancyConfig, PerceptorConfig};
use crate::debounce::debounce_occupancy;
use crate::world_input::drain_world_events;
use anyhow::Context;
use iceoryx2::node::Node;
use iceoryx2::service::ipc;
use mana_bus::SliceSubscriber;
use mana_clinical_gating::{
    config_path_from_args, ClinicalPerceptorShell, PerceptorShellConfig, TickAction,
};
use mana_component::ManaComponent;
use mana_pulse::CounterHandle;
use mana_types::clinical_signal::{CaptureMonoNs, ClinicalSignalV1, WallNs, TRACK_ID_AGGREGATE};
use mana_types::world_event::WorldEventV1;
use mana_types::{now_mono_boot_ns, now_ns};
use std::time::Instant;

pub struct OccupancyPerceptor {
    world_sub: SliceSubscriber,
    shell: ClinicalPerceptorShell,

    zone_index: u8,
    confirm_ticks: u32,
    stale_timeout_ms: u64,
    max_occupancy_tracks: u32,

    emitted_count: u32,
    pending_count: u32,
    stable_ticks: u32,
    occupied_tracks: Vec<u64>,
    last_world_event: Instant,

    pulse_signals: CounterHandle,
    pulse_world_events: CounterHandle,
    pulse_schema_rejected: CounterHandle,
    pulse_changes: CounterHandle,
    pulse_stale_ticks: CounterHandle,
    pulse_drain_capped: CounterHandle,
}

impl ManaComponent for OccupancyPerceptor {
    const NAME: &'static str = "mana-perceptor-occupancy";
    type Config = (
        String,
        String,
        mana_clinical_gating::QosConfig,
        OccupancyConfig,
    );

    fn configure() -> anyhow::Result<(Self::Config, String)> {
        let config_path = config_path_from_args("config/occupancy.toml");
        let toml_str =
            std::fs::read_to_string(&config_path).context("read occupancy perceptor config")?;
        let config: PerceptorConfig =
            toml::from_str(&toml_str).context("parse occupancy perceptor config")?;
        // Prefix from [bus] (matches the pipeline), not env — see BusSection.
        let prefix = config.bus.service_prefix.clone();
        Ok((
            (prefix.clone(), config_path, config.qos, config.occupancy),
            prefix,
        ))
    }

    fn init(node: &Node<ipc::Service>, boot: Self::Config) -> anyhow::Result<Self> {
        let (prefix, config_path, qos, cfg) = boot;

        tracing::info!(
            cadence_ms = cfg.cadence_ms,
            confirm_ticks = cfg.confirm_ticks,
            "mana-perceptor-occupancy initialising"
        );

        let world_topic = format!("{prefix}/World");
        let world_sub = SliceSubscriber::for_type_with_qos::<WorldEventV1>(
            node,
            &world_topic,
            qos.profile_for("World"),
        )
        .context("subscribe /World")?;

        let producer_id = *b"occup-perceptor_";
        let shell = ClinicalPerceptorShell::init(PerceptorShellConfig {
            node,
            prefix: &prefix,
            config_path,
            active_state_strings: &cfg.active_states,
            producer_id,
            source_id: "mana-perceptor-occupancy",
            cadence_ms: cfg.cadence_ms,
            state_ttl_ms: Some(cfg.state_ttl_ms),
            state_topic: "ClinicalState",
            signal_topic: "ClinicalSignal",
            qos: &qos,
        })?;

        tracing::info!(%world_topic, "iceoryx2 services ready");

        Ok(Self {
            world_sub,
            shell,
            zone_index: cfg.zone_index,
            confirm_ticks: cfg.confirm_ticks,
            stale_timeout_ms: cfg.stale_timeout_ms,
            max_occupancy_tracks: cfg.max_occupancy_tracks,
            emitted_count: 0,
            pending_count: 0,
            stable_ticks: 0,
            occupied_tracks: Vec::with_capacity(cfg.max_occupancy_tracks as usize),
            last_world_event: Instant::now(),
            pulse_signals: mana_pulse::counter("signals.emitted"),
            pulse_world_events: mana_pulse::counter("world_events.received"),
            pulse_schema_rejected: mana_pulse::counter("schema.rejected"),
            pulse_changes: mana_pulse::counter("occupancy.changes"),
            pulse_stale_ticks: mana_pulse::counter("occupancy.stale_ticks"),
            pulse_drain_capped: mana_pulse::counter("occupancy.drain_capped"),
        })
    }

    fn tick(&mut self) -> anyhow::Result<bool> {
        if let Some(toml_str) = self.shell.poll_reconfigure() {
            match toml::from_str::<PerceptorConfig>(&toml_str) {
                Ok(new_cfg) => {
                    self.shell.set_cadence_ms(new_cfg.occupancy.cadence_ms);
                    self.confirm_ticks = new_cfg.occupancy.confirm_ticks;
                    self.pending_count = self.occupied_tracks.len() as u32;
                    self.stable_ticks = 0;
                    tracing::info!(
                        cadence_ms = self.shell.cadence_ms(),
                        confirm_ticks = self.confirm_ticks,
                        "occupancy perceptor reconfigured"
                    );
                }
                Err(e) => {
                    self.shell.emit_safety(
                        mana_clinical_gating::reason::CONFIG_INVALID,
                        mana_clinical_gating::severity::CRITICAL,
                        &format!("occupancy perceptor reconfigure parse failed: {e}"),
                    );
                    tracing::warn!(error = %e, "reconfigure parse failed — keeping current config");
                }
            }
        }

        let zone_index = self.zone_index;
        let confirm_ticks = self.confirm_ticks;
        let stale_timeout_ms = self.stale_timeout_ms;
        let max_occupancy_tracks = self.max_occupancy_tracks;
        let producer_id = self.shell.producer_id();

        let current_state = self.shell.drain_clinical_state();

        let drain = drain_world_events(
            &self.world_sub,
            zone_index,
            &mut self.occupied_tracks,
            max_occupancy_tracks,
            &self.pulse_world_events,
            &self.pulse_schema_rejected,
            &self.pulse_drain_capped,
        );

        if drain.got_events {
            self.last_world_event = Instant::now();
        }

        if self.last_world_event.elapsed().as_millis() > stale_timeout_ms as u128 {
            self.pulse_stale_ticks.inc();
            if self.pulse_stale_ticks.get().is_power_of_two() {
                tracing::warn!(
                    elapsed_ms = self.last_world_event.elapsed().as_millis(),
                    timeout_ms = stale_timeout_ms,
                    total_stale = self.pulse_stale_ticks.get(),
                    "/World is stale — world0 may be down; degrading occupancy confidence"
                );
            }
            return self.shell.finalize_action(current_state, TickAction::Idle);
        }

        let confirmed = match debounce_occupancy(
            drain.count,
            &mut self.pending_count,
            &mut self.stable_ticks,
            confirm_ticks,
            self.emitted_count,
        ) {
            Some(c) => c,
            None => return self.shell.finalize_action(current_state, TickAction::Idle),
        };

        if !self.shell.cadence_ready() {
            return self.shell.finalize_action(current_state, TickAction::Idle);
        }

        let wire = ClinicalSignalV1::occupancy(
            confirmed,
            1.0,
            TRACK_ID_AGGREGATE,
            CaptureMonoNs(now_mono_boot_ns()),
            WallNs(now_ns()),
            producer_id,
            [0u8; 16],
        );

        let prev = self.emitted_count;
        let emitted = self
            .shell
            .finalize_action(current_state, TickAction::Emit(wire))?;

        if emitted {
            self.emitted_count = confirmed;
            self.pulse_signals.inc();
            self.pulse_changes.inc();
            tracing::debug!(count = confirmed, prev = prev, "occupancy signal emitted");
        }

        Ok(emitted)
    }

    fn enter_safe_state(&mut self) {
        tracing::info!(
            signals = self.pulse_signals.get(),
            changes = self.pulse_changes.get(),
            stale = self.pulse_stale_ticks.get(),
            "occupancy perceptor entering safe state"
        );
        self.shell.log_clinical_state_safe_state(Self::NAME);
    }
}

#[cfg(test)]
mod tests {
    use mana_types::clinical_signal::SignalKind;

    #[test]
    fn producer_id_is_exactly_16_bytes() {
        assert_eq!(b"occup-perceptor_".len(), 16);
    }

    #[test]
    fn clinical_signal_occupancy_round_trip() {
        use mana_types::clinical_signal::{CaptureMonoNs, ClinicalSignalV1, WallNs};
        let wire = ClinicalSignalV1::occupancy(
            2,
            1.0,
            0,
            CaptureMonoNs(1_000_000),
            WallNs(1_700_000_000_000_000_000),
            *b"occup-perceptor_",
            [0u8; 16],
        );
        let bytes = bytemuck::bytes_of(&wire);
        let s2 = ClinicalSignalV1::try_from_bytes(bytes).expect("round-trip");
        assert_eq!(s2.kind, SignalKind::Occupancy);
        assert_eq!(s2.occupancy_data().unwrap().count, 2);
    }
}
