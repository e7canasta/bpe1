//! PLC function-block behaviour tests — Duration, Ton, Tof, Tp.
//!
//! These tests verify that each timer kind matches its IEC 61131-3
//! specification: accumulation on true, reset on false, threshold
//! gating, edge-triggered pulses.

use crate::timers::{TimerCondition, TimerDef, TimerId, TimerKind, TimerRegistry, TimerScope};
use crate::SceneContext;
use std::sync::atomic::{AtomicBool, Ordering};

static COND_FLAG: AtomicBool = AtomicBool::new(false);

// ── Duration ──

#[test]
fn duration_accumulates_while_true() {
    let mut reg = TimerRegistry::new();
    let id = TimerId {
        scope: TimerScope::Scene,
        name: "d".into(),
    };
    let ctx = SceneContext::new(Default::default());
    let always_true: TimerCondition = |_| true;
    reg.register(TimerDef {
        id: id.clone(),
        kind: TimerKind::Duration,
        condition: always_true,
    });
    reg.evaluate(&ctx);
    assert_eq!(reg.ticks(&id), 1);
    reg.evaluate(&ctx);
    assert_eq!(reg.ticks(&id), 2);
}

#[test]
fn duration_resets_when_condition_false() {
    let mut reg = TimerRegistry::new();
    let id = TimerId {
        scope: TimerScope::Scene,
        name: "d".into(),
    };
    let ctx = SceneContext::new(Default::default());
    fn cond(_: &SceneContext) -> bool {
        COND_FLAG.load(Ordering::Relaxed)
    }
    reg.register(TimerDef {
        id: id.clone(),
        kind: TimerKind::Duration,
        condition: cond,
    });
    COND_FLAG.store(true, Ordering::Relaxed);
    reg.evaluate(&ctx);
    assert_eq!(reg.ticks(&id), 1);
    COND_FLAG.store(false, Ordering::Relaxed);
    reg.evaluate(&ctx);
    assert_eq!(reg.ticks(&id), 0);
    COND_FLAG.store(true, Ordering::Relaxed);
    reg.evaluate(&ctx);
    assert_eq!(reg.ticks(&id), 1);
}

// ── Ton (on-delay) ──

#[test]
fn ton_output_false_before_threshold() {
    let mut reg = TimerRegistry::new();
    let id = TimerId {
        scope: TimerScope::Scene,
        name: "t".into(),
    };
    let ctx = SceneContext::new(Default::default());
    reg.register(TimerDef {
        id: id.clone(),
        kind: TimerKind::Ton { threshold_ticks: 3 },
        condition: |_| true,
    });
    reg.evaluate(&ctx);
    assert!(!reg.output(&id));
    reg.evaluate(&ctx);
    assert!(!reg.output(&id));
}

#[test]
fn ton_output_true_after_threshold() {
    let mut reg = TimerRegistry::new();
    let id = TimerId {
        scope: TimerScope::Scene,
        name: "t".into(),
    };
    let ctx = SceneContext::new(Default::default());
    reg.register(TimerDef {
        id: id.clone(),
        kind: TimerKind::Ton { threshold_ticks: 3 },
        condition: |_| true,
    });
    reg.evaluate(&ctx);
    reg.evaluate(&ctx);
    reg.evaluate(&ctx);
    assert!(reg.output(&id));
}
