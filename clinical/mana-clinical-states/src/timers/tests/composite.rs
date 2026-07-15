//! CompositeCondition evaluation — Boolean operators over timers.
//!
//! Tests each combinator (Timer, TimerAtLeast, All, Any, Not)
//! against a registry with known timer state.

use crate::timers::{CompositeCondition, TimerDef, TimerId, TimerKind, TimerRegistry, TimerScope};

#[test]
fn composite_timer_unregistered_is_false() {
    let reg = TimerRegistry::new();
    let unregistered = CompositeCondition::Timer(TimerId {
        scope: TimerScope::Scene,
        name: "missing".into(),
    });
    assert!(!unregistered.evaluate(&reg));
}

#[test]
fn composite_timer_at_least() {
    let mut reg = TimerRegistry::new();
    let id = TimerId {
        scope: TimerScope::Scene,
        name: "t".into(),
    };
    let ctx = crate::SceneContext::new(Default::default());
    reg.register(TimerDef {
        id: id.clone(),
        kind: TimerKind::Duration,
        condition: |_| true,
    });
    let cond = CompositeCondition::TimerAtLeast {
        id: id.clone(),
        ticks: 3,
    };
    assert!(!cond.evaluate(&reg));
    reg.evaluate(&ctx);
    reg.evaluate(&ctx);
    reg.evaluate(&ctx);
    assert!(cond.evaluate(&reg));
}

#[test]
fn composite_all() {
    let mut reg = TimerRegistry::new();
    let id_a = TimerId {
        scope: TimerScope::Scene,
        name: "a".into(),
    };
    let ctx = crate::SceneContext::new(Default::default());
    reg.register(TimerDef {
        id: id_a.clone(),
        kind: TimerKind::Duration,
        condition: |_| true,
    });
    reg.register(TimerDef {
        id: TimerId {
            scope: TimerScope::Scene,
            name: "a2".into(),
        },
        kind: TimerKind::Ton { threshold_ticks: 1 },
        condition: |_| true,
    });
    reg.evaluate(&ctx);
    assert!(CompositeCondition::All(vec![
        CompositeCondition::Timer(id_a.clone()),
        CompositeCondition::TimerAtLeast {
            id: id_a.clone(),
            ticks: 1
        },
    ])
    .evaluate(&reg));
}

#[test]
fn composite_any() {
    let mut reg = TimerRegistry::new();
    let id = TimerId {
        scope: TimerScope::Bed("bed_0".into()),
        name: "edge_duration".into(),
    };
    let ctx = crate::SceneContext::new(Default::default());
    reg.register(TimerDef {
        id: id.clone(),
        kind: TimerKind::Duration,
        condition: |_| true,
    });
    reg.evaluate(&ctx);
    let true_cond = CompositeCondition::TimerAtLeast {
        id: id.clone(),
        ticks: 1,
    };
    let false_cond = CompositeCondition::TimerAtLeast {
        id: id.clone(),
        ticks: 999,
    };
    assert!(CompositeCondition::Any(vec![true_cond, false_cond.clone()]).evaluate(&reg));
    assert!(CompositeCondition::Not(Box::new(false_cond)).evaluate(&reg));
}

#[test]
fn composite_not() {
    let reg = TimerRegistry::new();
    let id = TimerId {
        scope: TimerScope::Scene,
        name: "missing".into(),
    };
    assert!(CompositeCondition::Not(Box::new(CompositeCondition::Timer(id))).evaluate(&reg));
}
