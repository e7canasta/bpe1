use chrono::Utc;
use tracing::{info, warn};

use crate::states::{SceneContext, SceneEvent};
use crate::types::{FsmStateEntry, StatusSnapshot, SystemMode};
use crate::zenoh::ServiceCommand;

use super::BrainService;

impl BrainService {
    // ── Zenoh commands ────────────────────────────────────────────

    pub(super) fn process_commands(&mut self) {
        while let Ok(cmd) = self.infra.cmd_rx.try_recv() {
            match cmd {
                ServiceCommand::SetMode(target) => {
                    if self.state.mode.can_transition_to(target) {
                        self.set_mode(target);
                        self.reset_degradation_counters_if_exiting();
                        self.sync_status();
                    } else {
                        warn!(
                            "Blocked invalid transition: {} → {}",
                            self.state.mode, target
                        );
                    }
                }
                ServiceCommand::AcknowledgeAlert => {
                    if self.state.mode == SystemMode::Alert {
                        info!("Alert acknowledged — returning to Monitoring");
                        self.set_mode(SystemMode::Monitoring);
                        self.reset_degradation_counters_if_exiting();
                        self.sync_status();
                    } else {
                        warn!(
                            "AcknowledgeAlert ignored — not in Alert mode (current: {})",
                            self.state.mode
                        );
                    }
                }
            }
        }
    }

    pub(super) fn apply_partial_config(&mut self) {
        while let Ok(partial) = self.infra.partial_rx.try_recv() {
            info!("Applying partial config");

            if let Some(ref fsm) = partial.fsm {
                self.domain.config.fsm = fsm.clone();
                self.reconfigure_tree(fsm);
            }
            if let Some(rois) = partial.rois {
                self.domain.config.rois = rois;
                self.domain.ctx.capabilities =
                    crate::types::capabilities_from_config(&self.domain.config);
            }
            if let Some(ms) = partial.tick_idle_ms {
                self.domain.config.tick_idle_ms = ms;
            }

            self.sync_status();
        }
    }

    fn reconfigure_tree(&mut self, fsm_config: &crate::config::FsmConfig) {
        fn walk(
            fsm: &mut dyn mana_fsm::fsm::StateMachine<SceneContext>,
            cfg: &crate::config::FsmConfig,
        ) {
            fsm.reconfigure(cfg);
            for child in fsm.children_mut() {
                walk(child.as_mut(), cfg);
            }
        }
        if let Some(root) = self.domain.tree.root_mut() {
            walk(root, fsm_config);
        }
    }

    // ── Event publishing ──────────────────────────────────────────

    /// Scan events for critical alerts and escalate to Alert mode.
    /// Lives here as the publish phase responsibility.
    fn escalate_to_alert_if_critical(&mut self, events: &[SceneEvent]) {
        for event in events {
            if let SceneEvent::Alert { severity, code, .. } = event {
                if severity == "critical" && self.state.mode == SystemMode::Monitoring {
                    info!("Critical alert '{}' — transitioning to Alert mode", code);
                    self.set_mode(SystemMode::Alert);
                }
            }
        }
    }

    pub(super) async fn publish_events(&mut self) {
        let events = self.domain.ctx.drain_events();
        self.escalate_to_alert_if_critical(&events);

        let trace_id = uuid::Uuid::new_v4();
        let timestamp = Utc::now().to_rfc3339();
        let site_id = &self.domain.site_id;
        let room_id = &self.domain.room_id;

        use crate::zenoh::{EventTopic, ZenohEvent};

        for event in &events {
            let topic = EventTopic::from_event(event);

            match serde_json::to_value(event) {
                Ok(event_payload) => {
                    let wire = ZenohEvent {
                        event_id: uuid::Uuid::new_v4(),
                        timestamp: timestamp.clone(),
                        site_id: site_id.clone(),
                        room_id: room_id.clone(),
                        trace_id,
                        payload: event_payload,
                    };
                    match serde_json::to_value(&wire) {
                        Ok(json) => {
                            if let Err(e) = self.infra.zenoh.publish_known_event(topic, json).await
                            {
                                warn!("Failed to publish event: {}", e);
                            } else {
                                self.state.health.events_published =
                                    self.state.health.events_published.saturating_add(1);
                            }
                        }
                        Err(e) => warn!("Failed to serialize ZenohEvent: {e}"),
                    }
                }
                Err(e) => warn!("Failed to serialize event: {e}"),
            }
        }
    }

    // ── Status sync ───────────────────────────────────────────────

    pub(super) fn sync_status(&self) {
        let fsm_states = self.collect_fsm_states();
        let mut health = self.state.health.clone();
        health.cycles_without_data = self.state.data_plane_degradation.cycles_silent();
        self.infra.zenoh.sync_status(StatusSnapshot {
            mode: self.state.mode,
            tick: self.state.tick,
            health,
            capabilities: self.domain.ctx.capabilities.clone(),
            fsm_states,
        });
    }

    fn collect_fsm_states(&self) -> Vec<FsmStateEntry> {
        let mut states = vec![];
        if let Some(fsm) = self.domain.tree.root_fsm() {
            Self::collect_states_recursive(fsm, &mut states);
        }
        states
    }

    fn collect_states_recursive(
        fsm: &dyn mana_fsm::fsm::StateMachine<SceneContext>,
        out: &mut Vec<FsmStateEntry>,
    ) {
        out.push(FsmStateEntry {
            id: fsm.name().to_string(),
            state: fsm.state_display().to_string(),
            active: fsm.active(),
        });
        for child in fsm.children() {
            Self::collect_states_recursive(child.as_ref(), out);
        }
    }
}
