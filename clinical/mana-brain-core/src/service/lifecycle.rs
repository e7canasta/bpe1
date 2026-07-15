use anyhow::Result;
use tracing::{info, warn};

use crate::states::SceneEvent;
use crate::types::SystemMode;
use crate::zenoh::STATUS_SYNC_INTERVAL_TICKS;

use super::BrainService;

const HEALTH_EVENT_INTERVAL_TICKS: u64 = 30;

impl BrainService {
    // ── Helpers ────────────────────────────────────────────────────

    fn emit_system_status(&mut self, health_summary: String) {
        self.domain.ctx.emit(vec![SceneEvent::SystemStatus {
            mode: self.state.mode.to_string(),
            health_summary: Some(health_summary),
        }]);
    }

    // ── Mode transitions ──────────────────────────────────────────

    pub(super) fn set_mode(&mut self, mode: SystemMode) {
        info!("Mode transition: {} → {}", self.state.mode, mode);
        self.state.mode = mode;
        self.domain.ctx.set_mode(mode);
    }

    /// Reset all degradation counters when exiting Degraded via
    /// external command (operator or acknowledge).  Internal recoveries
    /// (watchdog, spec-publish) do NOT call this — each subsistema
    /// manages its own counter state to avoid cross-contamination.
    pub(super) fn reset_degradation_counters_if_exiting(&mut self) {
        if self.state.mode != SystemMode::Degraded {
            self.state.watchdog_degradation.reset();
            self.state.spec_degradation.reset();
            self.state.data_plane_degradation.reset();
        }
    }

    // ── Cycle helpers ────────────────────────────────────────────

    pub(super) fn cycle_cleanup(&mut self) {
        self.state.tick += 1;
        self.state.health.uptime_secs = self.state.started_at.elapsed().as_secs();
        self.state.health.cycle_count = self.state.tick;
        self.domain.ctx.mark_tick(self.state.started_at.elapsed());

        // Track cycle latency
        let latency_ms = self.state.last_cycle_start.elapsed().as_secs_f64() * 1000.0;
        self.state.health.cycle_latency_ms = Some(latency_ms);
        self.state.health.max_cycle_latency_ms = Some(
            self.state
                .health
                .max_cycle_latency_ms
                .map_or(latency_ms, |prev| prev.max(latency_ms)),
        );

        self.check_watchdog();
        self.check_data_plane_heartbeat();

        if self.state.tick % HEALTH_EVENT_INTERVAL_TICKS == 0 {
            self.emit_system_status(format!(
                "uptime={}s tick={}",
                self.state.health.uptime_secs, self.state.tick
            ));
        }

        if self.state.tick % STATUS_SYNC_INTERVAL_TICKS == 0 {
            self.sync_status();
        }
    }

    pub(super) async fn yield_cycle(&mut self, sleep: bool) -> bool {
        let ms = match self.state.mode {
            SystemMode::Alert => 0,
            SystemMode::Degraded if sleep => self.domain.config.tick_idle_ms.saturating_mul(2),
            _ if sleep => self.domain.config.tick_idle_ms,
            _ => 0,
        };
        let tick_delay = tokio::time::sleep(tokio::time::Duration::from_millis(ms));
        tokio::pin!(tick_delay);

        tokio::select! {
            () = &mut tick_delay => false,
            _ = self.infra.shutdown_rx.changed() => true,
        }
    }

    pub(super) fn do_shutdown(&mut self) -> Result<()> {
        info!("Shutdown signal received");
        self.set_mode(SystemMode::Shutdown);
        self.sync_status();
        Ok(())
    }

    // ── Watchdog ──────────────────────────────────────────────────

    fn check_watchdog(&mut self) {
        if self.state.mode == SystemMode::Shutdown {
            return;
        }
        let elapsed = self.state.last_cycle_start.elapsed().as_secs();

        if elapsed > self.state.watchdog_timeout_secs {
            self.state.health.watchdog_timeouts =
                self.state.health.watchdog_timeouts.saturating_add(1);
            if self.state.watchdog_degradation.record_failure()
                && matches!(self.state.mode, SystemMode::Monitoring | SystemMode::Alert)
            {
                warn!("Watchdog timeout: {}s — entering Degraded", elapsed);
                self.set_mode(SystemMode::Degraded);
                self.emit_system_status(format!(
                    "watchdog: cycle latency {}s exceeds limit {}s",
                    elapsed, self.state.watchdog_timeout_secs
                ));
                self.sync_status();
            }
        } else if self.state.watchdog_degradation.record_success()
            && !self.state.spec_degradation.degraded
            && !self.state.data_plane_degradation.degraded
        {
            info!("Watchdog healthy — recovering to Monitoring");
            self.set_mode(SystemMode::Monitoring);
            self.emit_system_status("watchdog: recovered".into());
            self.sync_status();
        }
    }

    // ── Data-plane heartbeat ──────────────────────────────────

    /// Detect mana-vision silence: if no perception results arrive for
    /// `data_plane_degradation.failure_threshold` consecutive cycles,
    /// transition to Degraded.  Recovery is instant on first new result.
    fn check_data_plane_heartbeat(&mut self) {
        if self.state.mode == SystemMode::Shutdown {
            return;
        }
        if self.infra.result_reader.drained_any() {
            let recovered = self.state.data_plane_degradation.record_success();
            if recovered
                && !self.state.watchdog_degradation.degraded
                && !self.state.spec_degradation.degraded
            {
                info!("Data plane recovered — returning to Monitoring");
                self.set_mode(SystemMode::Monitoring);
                self.emit_system_status("data-plane: recovered".into());
                self.sync_status();
            }
        } else if self.state.data_plane_degradation.record_failure()
            && matches!(self.state.mode, SystemMode::Monitoring | SystemMode::Alert)
        {
            let silent = self.state.data_plane_degradation.cycles_silent();
            warn!(
                "Data plane silence: {} cycles without perception results — entering Degraded",
                silent
            );
            self.set_mode(SystemMode::Degraded);
            self.emit_system_status(format!("data-plane: {silent} cycles without results"));
            self.sync_status();
        }
    }
}
