//! Micro-benchmarks for mana-brain-core hot paths.
//!
//! Run with:
//! ```bash
//! cargo bench -p mana-brain-core
//! ```

use criterion::{black_box, criterion_group, criterion_main, Criterion};
use mana_brain_core::bridge::{ResultReader, SpecPublisher};
use mana_brain_core::config::{RoiDef, RoiKind};
use mana_brain_core::states::spatial;
use mana_brain_core::states::timers::{
    self, CompositeCondition, TimerCondition, TimerDef, TimerId, TimerKind, TimerRegistry,
    TimerScope,
};
use mana_brain_core::states::{BBox, PerceptionResult, SceneContext};
use mana_brain_core::Capabilities;

// ── LRU cache lookup ───────────────────────────────────────────

fn bench_result_reader_lookup(c: &mut Criterion) {
    let mut reader = ResultReader::new(None);

    c.bench_function("result_reader_cache_miss", |b| {
        b.iter(|| {
            black_box(reader.read(black_box("main"), black_box("yolo11n_detect_320")));
        })
    });
}

// ── Spatial math ────────────────────────────────────────────────

fn bench_spatial_aabb_overlap(c: &mut Criterion) {
    let bbox = BBox {
        x: 100,
        y: 100,
        w: 80,
        h: 200,
        conf: 0.9,
    };
    let roi = RoiDef {
        id: "bed_0".into(),
        camera: "main".into(),
        kind: RoiKind::Bed,
        x: 50,
        y: 50,
        w: 200,
        h: 300,
        polygon: None,
    };

    c.bench_function("spatial_aabb_overlap", |b| {
        b.iter(|| {
            black_box(spatial::aabb_overlap(
                black_box(&bbox),
                black_box(&roi.as_bbox()),
            ))
        })
    });
}

fn bench_spatial_point_in_polygon(c: &mut Criterion) {
    let polygon: &[[u32; 2]] = &[[200, 100], [300, 200], [200, 300], [100, 200]];

    c.bench_function("spatial_point_in_polygon", |b| {
        b.iter(|| {
            black_box(spatial::point_in_polygon(
                black_box(150.0),
                black_box(190.0),
                black_box(polygon),
            ))
        })
    });
}

// ── Timer evaluation ────────────────────────────────────────────

fn bench_timer_registry_evaluate(c: &mut Criterion) {
    let mut registry = TimerRegistry::new();
    let always_true: TimerCondition = |_| true;
    let ctx = SceneContext::new(Capabilities::default());

    for i in 0..10 {
        let id = TimerId {
            scope: TimerScope::Scene,
            name: format!("t{i}"),
        };
        let kind = match i % 4 {
            0 => TimerKind::Duration,
            1 => TimerKind::Ton { threshold_ticks: 3 },
            2 => TimerKind::Tof { threshold_ticks: 3 },
            _ => TimerKind::Tp {
                pulse_width_ticks: 5,
            },
        };
        registry.register(TimerDef {
            id,
            kind,
            condition: always_true,
        });
    }

    c.bench_function("timer_registry_evaluate_10_timers", |b| {
        b.iter(|| {
            registry.evaluate(black_box(&ctx));
        })
    });
}

// ── Composite condition evaluation ──────────────────────────────

fn bench_composite_evaluate(c: &mut Criterion) {
    let mut registry = TimerRegistry::new();
    let always_true: TimerCondition = |_| true;
    let ctx = SceneContext::new(Capabilities::default());

    let id = TimerId {
        scope: TimerScope::Scene,
        name: "t0".into(),
    };
    registry.register(TimerDef {
        id: id.clone(),
        kind: TimerKind::Duration,
        condition: always_true,
    });
    registry.evaluate(&ctx);
    registry.evaluate(&ctx);

    let composite = CompositeCondition::All(vec![
        CompositeCondition::TimerAtLeast {
            id: id.clone(),
            ticks: 2,
        },
        CompositeCondition::Timer(id.clone()),
    ]);

    c.bench_function("composite_all_2_conditions", |b| {
        b.iter(|| {
            black_box(composite.evaluate(black_box(&registry)));
        })
    });
}

criterion_group!(
    benches,
    bench_result_reader_lookup,
    bench_spatial_aabb_overlap,
    bench_spatial_point_in_polygon,
    bench_timer_registry_evaluate,
    bench_composite_evaluate,
);
criterion_main!(benches);
