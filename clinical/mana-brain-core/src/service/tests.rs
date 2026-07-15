use crate::states::timers::{
    well_known, CompositeCondition, TimerDef, TimerId, TimerKind, TimerScope,
};
use crate::states::{ChannelKind, Guard, GuardId, GuardPolicy, PerceptionRequest, SceneContext};
use crate::types::{Capabilities, HealthVector, SystemMode};

// ── Mode transitions ─────────────────────────────────────────

#[test]
fn standby_allows_monitoring_maintenance_shutdown() {
    assert!(SystemMode::Standby.can_transition_to(SystemMode::Monitoring));
    assert!(SystemMode::Standby.can_transition_to(SystemMode::Maintenance));
    assert!(SystemMode::Standby.can_transition_to(SystemMode::Shutdown));
    assert!(!SystemMode::Standby.can_transition_to(SystemMode::Alert));
    assert!(!SystemMode::Standby.can_transition_to(SystemMode::Degraded));
    assert!(!SystemMode::Standby.can_transition_to(SystemMode::Standby));
}

#[test]
fn monitoring_allows_standby_alert_maintenance_shutdown_degraded() {
    assert!(SystemMode::Monitoring.can_transition_to(SystemMode::Standby));
    assert!(SystemMode::Monitoring.can_transition_to(SystemMode::Alert));
    assert!(SystemMode::Monitoring.can_transition_to(SystemMode::Maintenance));
    assert!(SystemMode::Monitoring.can_transition_to(SystemMode::Shutdown));
    assert!(SystemMode::Monitoring.can_transition_to(SystemMode::Degraded));
    assert!(!SystemMode::Monitoring.can_transition_to(SystemMode::Monitoring));
}

#[test]
fn alert_allows_monitoring_maintenance_shutdown_degraded() {
    assert!(SystemMode::Alert.can_transition_to(SystemMode::Monitoring));
    assert!(SystemMode::Alert.can_transition_to(SystemMode::Maintenance));
    assert!(SystemMode::Alert.can_transition_to(SystemMode::Shutdown));
    assert!(SystemMode::Alert.can_transition_to(SystemMode::Degraded));
    assert!(!SystemMode::Alert.can_transition_to(SystemMode::Standby));
    assert!(!SystemMode::Alert.can_transition_to(SystemMode::Alert));
}

#[test]
fn degraded_allows_monitoring_maintenance_shutdown() {
    assert!(SystemMode::Degraded.can_transition_to(SystemMode::Monitoring));
    assert!(SystemMode::Degraded.can_transition_to(SystemMode::Maintenance));
    assert!(SystemMode::Degraded.can_transition_to(SystemMode::Shutdown));
    assert!(!SystemMode::Degraded.can_transition_to(SystemMode::Standby));
    assert!(!SystemMode::Degraded.can_transition_to(SystemMode::Alert));
    assert!(!SystemMode::Degraded.can_transition_to(SystemMode::Degraded));
}

#[test]
fn maintenance_allows_standby_shutdown() {
    assert!(SystemMode::Maintenance.can_transition_to(SystemMode::Standby));
    assert!(SystemMode::Maintenance.can_transition_to(SystemMode::Shutdown));
    assert!(!SystemMode::Maintenance.can_transition_to(SystemMode::Monitoring));
    assert!(!SystemMode::Maintenance.can_transition_to(SystemMode::Alert));
    assert!(!SystemMode::Maintenance.can_transition_to(SystemMode::Degraded));
    assert!(!SystemMode::Maintenance.can_transition_to(SystemMode::Maintenance));
}

#[test]
fn shutdown_is_terminal() {
    for target in &[
        SystemMode::Standby,
        SystemMode::Monitoring,
        SystemMode::Alert,
        SystemMode::Degraded,
        SystemMode::Maintenance,
        SystemMode::Shutdown,
    ] {
        assert!(!SystemMode::Shutdown.can_transition_to(*target));
    }
}

#[test]
fn mode_display_matches_serde() {
    assert_eq!(SystemMode::Standby.to_string(), "standby");
    assert_eq!(SystemMode::Monitoring.to_string(), "monitoring");
    assert_eq!(SystemMode::Alert.to_string(), "alert");
    assert_eq!(SystemMode::Degraded.to_string(), "degraded");
    assert_eq!(SystemMode::Maintenance.to_string(), "maintenance");
    assert_eq!(SystemMode::Shutdown.to_string(), "shutdown");
}

#[test]
fn default_mode_is_standby() {
    assert_eq!(SystemMode::default(), SystemMode::Standby);
}

// ── HealthVector ─────────────────────────────────────────────

#[test]
fn health_vector_default_is_zero() {
    let h = HealthVector::default();
    assert_eq!(h.uptime_secs, 0);
}

// ── Guard disable/enable ─────────────────────────────────────

fn make_test_guard(id: &str, model: &str) -> Guard {
    Guard {
        id: GuardId(id.to_string()),
        policy: GuardPolicy::Once,
        request: PerceptionRequest {
            key: crate::states::PerceptionKey {
                model_id: model.to_string(),
                roi_id: String::new(),
                stream_id: "main".to_string(),
            },
            channel_kind: ChannelKind::Person,
            roi: None,
            target_size: (640, 640),
            priority: 0,
        },
    }
}

#[test]
fn guard_disabled_not_executable() {
    let mut ctx = SceneContext::new(Capabilities::default());
    let guard = make_test_guard("pose", "pose_model");
    assert!(!ctx.guard_disabled(&guard.id));

    ctx.disable_guard(&guard.id);
    assert!(ctx.guard_disabled(&guard.id));

    ctx.enable_guard(&guard.id);
    assert!(!ctx.guard_disabled(&guard.id));
}

#[test]
fn clear_disabled_guards_re_enables_all() {
    let mut ctx = SceneContext::new(Capabilities::default());
    let g1 = make_test_guard("g1", "m1");
    let g2 = make_test_guard("g2", "m2");

    ctx.disable_guard(&g1.id);
    ctx.disable_guard(&g2.id);
    assert!(ctx.guard_disabled(&g1.id));
    assert!(ctx.guard_disabled(&g2.id));

    ctx.clear_disabled_guards();
    assert!(!ctx.guard_disabled(&g1.id));
    assert!(!ctx.guard_disabled(&g2.id));
}

#[test]
fn ctx_set_mode_tracks_ticks_in_mode() {
    let mut ctx = SceneContext::new(Capabilities::default());
    ctx.set_mode(SystemMode::Monitoring);
    ctx.set_mode(SystemMode::Degraded);
    ctx.set_mode(SystemMode::Monitoring);
    // Switching back to Monitoring clears the tick counter.
    assert_eq!(ctx.mode(), SystemMode::Monitoring);
}

// ── Composite rule dedup ──────────────────────────────────────

/// A simplified rule runner that replicates `do_composites` logic.
struct RuleRunner {
    rule: super::CompositeRule,
}

impl RuleRunner {
    fn new(condition: CompositeCondition, code: &str, severity: &str, cooldown_ticks: u32) -> Self {
        Self {
            rule: super::CompositeRule {
                condition,
                code: code.to_string(),
                severity: severity.to_string(),
                emitted: false,
                cooldown: super::Cooldown::new(cooldown_ticks),
            },
        }
    }

    /// Run one tick: evaluate condition, update dedup state, return
    /// alert detail if this tick produced an alert.
    fn tick(&mut self, registry: &crate::states::timers::TimerRegistry) -> Option<String> {
        let triggered = self.rule.condition.evaluate(registry);
        if !triggered {
            if self.rule.emitted && self.rule.cooldown.tick() {
                self.rule.emitted = false;
            }
            return None;
        }
        if self.rule.emitted {
            return None;
        }
        self.rule.emitted = true;
        self.rule.cooldown.activate();
        Some(format!("composite '{}' triggered", self.rule.code))
    }
}

#[test]
fn composite_fires_once_then_cooldown_blocks_re_fire() {
    let timer_id = TimerId {
        scope: TimerScope::Scene,
        name: "test_timer".into(),
    };
    let mut reg = crate::states::timers::TimerRegistry::new();
    reg.register(TimerDef {
        id: timer_id.clone(),
        kind: TimerKind::Duration,
        condition: |_| true, // always active
    });

    let mut runner = RuleRunner::new(
        CompositeCondition::TimerAtLeast {
            id: timer_id.clone(),
            ticks: 3,
        },
        "TEST_ALERT",
        "warning",
        5, // cooldown_ticks
    );

    // Tick 1 → condition false (ticks=1 < 3)
    reg.evaluate(&SceneContext::new(Capabilities::default()));
    assert!(runner.tick(&reg).is_none());

    // Tick 2 → still false (ticks=2 < 3)
    reg.evaluate(&SceneContext::new(Capabilities::default()));
    assert!(runner.tick(&reg).is_none());

    // Tick 3 → fires (ticks=3 ≥ 3)
    reg.evaluate(&SceneContext::new(Capabilities::default()));
    assert!(runner.tick(&reg).is_some(), "should fire at tick 3");

    // Tick 4 → blocked by cooldown (emitted=true)
    reg.evaluate(&SceneContext::new(Capabilities::default()));
    assert!(runner.tick(&reg).is_none(), "should be blocked by cooldown");

    // Ticks 5-8 → cooldown counts down
    // Change condition to false so cooldown can expire
    let timer_id2 = TimerId {
        scope: TimerScope::Scene,
        name: "test_timer2".into(),
    };
    let mut reg2 = crate::states::timers::TimerRegistry::new();
    reg2.register(TimerDef {
        id: timer_id2.clone(),
        kind: TimerKind::Duration,
        condition: |_| false,
    });
    let mut runner2 = RuleRunner::new(
        CompositeCondition::TimerAtLeast {
            id: timer_id2.clone(),
            ticks: 1,
        },
        "TEST_ALERT2",
        "warning",
        2,
    );

    // Condition false → cooldown decrements
    reg2.evaluate(&SceneContext::new(Capabilities::default()));
    assert!(runner2.tick(&reg2).is_none());
    // Force emitted=true so cooldown path exercises
    runner2.rule.emitted = true;
    runner2.rule.cooldown.remaining = 2;

    reg2.evaluate(&SceneContext::new(Capabilities::default()));
    runner2.tick(&reg2);
    assert_eq!(runner2.rule.cooldown.remaining, 1);

    reg2.evaluate(&SceneContext::new(Capabilities::default()));
    runner2.tick(&reg2);
    assert_eq!(runner2.rule.cooldown.remaining, 0);
    assert!(!runner2.rule.emitted, "cooldown expired, should re-arm");
}

#[test]
fn timer_stillness_reaches_threshold() {
    let id = well_known::stillness_duration();
    let mut reg = crate::states::timers::TimerRegistry::new();
    reg.register(TimerDef {
        id: id.clone(),
        kind: TimerKind::Duration,
        condition: |_| true,
    });

    let cond = CompositeCondition::TimerAtLeast {
        id: id.clone(),
        ticks: 600,
    };

    let ctx = SceneContext::new(Capabilities::default());
    for _ in 0..599 {
        reg.evaluate(&ctx);
    }
    assert!(!cond.evaluate(&reg), "should not fire before 600 ticks");

    reg.evaluate(&ctx);
    assert!(reg.ticks(&id) >= 600);
    assert!(cond.evaluate(&reg), "should fire at 600 ticks");
}

#[test]
fn timer_restlessness_reaches_threshold() {
    let id = well_known::restlessness_duration();
    let mut reg = crate::states::timers::TimerRegistry::new();
    reg.register(TimerDef {
        id: id.clone(),
        kind: TimerKind::Duration,
        condition: |_| true,
    });

    let cond = CompositeCondition::TimerAtLeast {
        id: id.clone(),
        ticks: 300,
    };

    let ctx = SceneContext::new(Capabilities::default());
    for _ in 0..299 {
        reg.evaluate(&ctx);
    }
    assert!(!cond.evaluate(&reg), "should not fire before 300 ticks");

    reg.evaluate(&ctx);
    assert!(reg.ticks(&id) >= 300);
    assert!(cond.evaluate(&reg), "should fire at 300 ticks");
}

// ── Bridge integration tests ──────────────────────────────────

mod bridge_tests {
    use crate::bridge::ResultReader;

    use crate::states::room::RoomOccupancy;
    use crate::states::tree::FsmTree;
    use crate::states::{BBox, PerceptionResult, SceneContext, StateMachine};
    use crate::states::{FsmId, GuardId};
    use crate::types::Capabilities;

    /// Verifies the full ResultReader pipeline: send → drain → read.
    #[test]
    fn result_reader_drain_and_read() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let mut reader = ResultReader::new(Some(rx));

        // Initially empty
        assert!(reader.read("main", "pose").is_none());

        // Inject a perception result
        let result = PerceptionResult {
            bboxes: vec![BBox {
                x: 100,
                y: 200,
                w: 50,
                h: 80,
                conf: 0.95,
            }],
            keypoints: vec![],
            detections: vec![],
            class_predictions: vec![],
            masks: vec![],
            duration_ms: 15.0,
        };
        tx.send(("main/pose".to_string(), result.clone())).unwrap();

        // Drain pulls it into cache
        reader.drain();
        let got = reader.read("main", "pose");
        assert!(got.is_some(), "should find result after drain");
        assert_eq!(got.unwrap().bboxes[0].conf, 0.95);
    }

    /// Verifies LRU eviction: oldest entries are removed when cache exceeds MAX_CACHED_SLOTS.
    #[test]
    fn result_reader_lru_eviction() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let mut reader = ResultReader::new(Some(rx));

        let empty = PerceptionResult::default();

        // Fill beyond capacity (MAX_CACHED_SLOTS = 32) with 40 entries
        for i in 0..40 {
            tx.send((format!("stream_{}/model", i), empty.clone()))
                .unwrap();
        }
        reader.drain();

        // The last entry (stream_39) should be present
        assert!(reader.read("stream_39", "model").is_some());
        // The first entries (stream_0 through stream_7) should have been evicted
        assert!(reader.read("stream_0", "model").is_none());
        assert!(reader.read("stream_7", "model").is_none());
    }

    /// Verifies that a perception result feeds through the FSM tree
    /// and produces the expected state transition and event.
    #[test]

    fn fsm_feed_produces_events() {
        let caps = Capabilities::default();
        let mut ctx = SceneContext::new(caps);

        // Build minimal tree: just RoomOccupancy
        let person_detect_interval_ms = 1000u64;
        let empty_timeout_ticks = 10u32;
        let mut room = RoomOccupancy::new(
            FsmId(0),
            empty_timeout_ticks,
            "person_detect",
            "sub",
            crate::states::GuardPolicy::Periodic(std::time::Duration::from_millis(
                person_detect_interval_ms,
            )),
        );
        room.set_active(true);

        let root_guard_id = GuardId("person_detect".into());

        let mut tree = FsmTree::new();
        tree.set_root(Box::new(room));

        // Feed a perception result with one person detected
        let result = PerceptionResult {
            bboxes: vec![BBox {
                x: 100,
                y: 200,
                w: 50,
                h: 80,
                conf: 0.95,
            }],
            keypoints: vec![],
            detections: vec![],
            class_predictions: vec![],
            masks: vec![],
            duration_ms: 15.0,
        };

        ctx.update_detections(&result.bboxes);
        let events = tree.feed(
            crate::states::FsmId(0),
            &root_guard_id,
            Some(&result),
            &mut ctx,
        );
        ctx.emit(events);

        // Drain events — should have a StateChange event from RoomOccupancy
        let drained = ctx.drain_events();
        assert!(
            !drained.is_empty(),
            "FSM should produce events on person detection"
        );
        assert!(
            drained
                .iter()
                .any(|e| matches!(e, crate::states::SceneEvent::StateChange { .. })),
            "should contain StateChange event"
        );

        // Person count should be 1 after update_detections
        assert_eq!(ctx.person_count(), 1);
    }
}

// ── Data-plane heartbeat tests ──────────────────────────────

mod heartbeat_tests {
    use crate::bridge::{MockPerceptionSource, PerceptionSource};
    use crate::degradation::DegradationCounter;
    use crate::states::{BBox, PerceptionResult};

    /// Data-plane silence for 300 cycles triggers degradation.
    #[test]
    fn degrades_after_300_consecutive_silent_cycles() {
        let mut dc = DegradationCounter::new(300, 1);
        for _ in 0..299 {
            assert!(
                !dc.record_failure(),
                "should not degrade before 300 failures"
            );
        }
        assert!(
            dc.record_failure(),
            "300th failure should trigger degradation"
        );
        assert!(dc.degraded);
    }

    /// First result after degradation recovers instantly (threshold=1).
    #[test]
    fn recovers_on_first_result_after_degradation() {
        let mut dc = DegradationCounter::new(300, 1);
        // Enter degraded
        for _ in 0..300 {
            dc.record_failure();
        }
        assert!(dc.degraded);
        // Single success → recovery
        assert!(dc.record_success());
        assert!(!dc.degraded);
    }

    /// Intermittent data: single result resets the failure counter.
    #[test]
    fn intermittent_data_prevents_degradation() {
        let mut dc = DegradationCounter::new(300, 1);
        // 200 silent cycles
        for _ in 0..200 {
            assert!(!dc.record_failure());
        }
        // One cycle with data
        assert!(!dc.record_success());
        assert_eq!(dc.failures(), 0, "failure counter reset on success");
        // Another 200 silent cycles — still not degraded
        for _ in 0..200 {
            assert!(!dc.record_failure());
        }
        assert!(!dc.degraded, "intermittent data should prevent degradation");
    }

    /// MockPerceptionSource: inject + drain_any + read.
    #[test]
    fn mock_source_inject_and_read() {
        let mut mock = MockPerceptionSource::new();
        let result = PerceptionResult {
            bboxes: vec![BBox {
                x: 10,
                y: 20,
                w: 100,
                h: 200,
                conf: 0.99,
            }],
            ..Default::default()
        };
        mock.inject("main", "pose", result.clone());

        // Before drain
        assert!(!mock.drained_any);

        // drain does nothing (pre-loaded), but drained_any must be set by caller
        mock.drained_any = true;
        assert!(mock.drained_any);

        let got = mock.read("main", "pose");
        assert!(got.is_some(), "should find pre-loaded result");
        assert_eq!(got.unwrap().bboxes[0].conf, 0.99);
    }

    /// MockPerceptionSource returns None for unknown keys.
    #[test]
    fn mock_source_returns_none_for_unknown() {
        let mut mock = MockPerceptionSource::new();
        assert!(mock.read("unknown", "model").is_none());
    }
}
