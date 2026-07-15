use std::time::Instant;
use tracing::{info, warn};

use super::BrainService;
use crate::states::tree::DagEntry;
use crate::types::SystemMode;

impl BrainService {
    /// Run the superloop until shutdown.
    ///
    /// PLC scan cycle (5 phases):
    /// 1. TIMERS  → Evaluate timer conditions
    /// 2. EVALUATE → Find next eligible DAG node + publish DAG spec
    /// 3. SAMPLE+FEED → Read perception result from bus, feed FSM tree
    /// 4. COMPOSITES → Evaluate composite alert rules
    /// 5. PUBLISH → Send SceneEvents via Zenoh
    pub async fn run(&mut self) -> crate::error::Result<()> {
        info!("Superloop started — mode: {}", self.state.mode);
        self.sync_status();

        loop {
            let had_work = self.run_one_cycle().await;
            if self.yield_cycle(!had_work).await {
                return Ok(self.do_shutdown()?);
            }
        }
    }

    /// Execute one PLC scan cycle (phases 0–5). Returns `true` if work was done.
    ///
    /// Exposed as `pub(super)` for integration tests.
    pub(super) async fn run_one_cycle(&mut self) -> bool {
        self.state.last_cycle_start = Instant::now();

        // 0. Reset result freshness from previous cycle
        self.domain.ctx.clear_stale_results();

        // 1. TIMERS
        self.domain.ctx.evaluate_timers();

        // 2. EVALUATE + publish DAG spec if changed
        let had_work = if let Some(node) = self.do_evaluate() {
            match self
                .infra
                .spec_publisher
                .publish_if_changed(&self.domain.tree, &self.domain.ctx)
                .await
            {
                Ok(()) => {
                    let recovered = self.state.spec_degradation.record_success();
                    if recovered
                        && !self.state.watchdog_degradation.degraded
                        && !self.state.data_plane_degradation.degraded
                    {
                        info!("Spec publish recovered — returning to Monitoring");
                        self.set_mode(SystemMode::Monitoring);
                        self.sync_status();
                    }
                }
                Err(e) => {
                    warn!("spec publish: {e}");
                    if self.state.spec_degradation.record_failure()
                        && self.state.mode == SystemMode::Monitoring
                    {
                        warn!(
                            "Spec publish failed {} times — entering Degraded",
                            self.state.spec_degradation.failures()
                        );
                        self.set_mode(SystemMode::Degraded);
                        self.sync_status();
                    }
                }
            }
            self.state.health.spec_publish_failures = self.state.spec_degradation.failures();

            // 3. SAMPLE(bus) + FEED (no decode, no infer)
            self.do_sample_and_feed(&node)
        } else {
            false
        };

        // 4. COMPOSITES
        self.do_composites();

        // 5. PUBLISH (Zenoh)
        self.publish_events().await;

        self.process_commands();
        self.apply_partial_config();
        self.cycle_cleanup();
        had_work
    }

    // ── Cycle phases ─────────────────────────────────────────────

    fn do_composites(&mut self) {
        for rule in &mut self.domain.composites {
            let triggered = rule.condition.evaluate(self.domain.ctx.timer_registry());
            if !triggered {
                if rule.emitted && rule.cooldown.tick() {
                    rule.emitted = false;
                }
                continue;
            }
            if rule.emitted {
                continue;
            }
            rule.emitted = true;
            rule.cooldown.activate();

            let detail = format!("composite '{}' triggered", rule.code);
            self.domain.ctx.emit(vec![crate::states::SceneEvent::Alert {
                severity: rule.severity.clone(),
                code: rule.code.clone(),
                detail: Some(detail),
                shadow: false,
            }]);
        }
    }

    fn do_evaluate(&mut self) -> Option<DagEntry> {
        self.domain.tree.next_eligible_node(&self.domain.ctx)
    }

    /// SAMPLE from the bus + FEED the FSM tree.
    /// Replaces the old do_sample + do_decode_infer_feed pipeline.
    fn do_sample_and_feed(&mut self, node: &DagEntry) -> bool {
        self.infra.result_reader.drain();

        let Some(result) = self
            .infra
            .result_reader
            .read(&node.request.key.stream_id, &node.request.key.model_id)
        else {
            return false;
        };

        // Mark stream as having fresh perception results
        self.domain
            .ctx
            .mark_result_fresh(&node.request.key.stream_id);

        self.domain.ctx.update_detections(&result.bboxes);
        let events = self.domain.tree.feed(
            node.fsm_id,
            &node.guard_id,
            Some(&result),
            &mut self.domain.ctx,
        );
        self.domain.ctx.emit(events);
        self.domain.ctx.record_execution(&node.request.key);
        true
    }
}
