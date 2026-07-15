#![forbid(unsafe_code)]
//! mana-scene — single-scene brain distro.
//!
//! Assembles SceneEngine + Bridge and runs the superloop:
//! drain commands → evaluate → publish DAG → sample → feed → publish events → yield.
//!
//! This is the reference distro. Room-specific distros (room-scene, hallway-scene)
//! add their own FSMs and configs on top.

use mana_brain_eldercare::RoomOccupancy;
use mana_brain_engine::{FsmTree, SceneEngine, SceneState};
use mana_fsm::fsm::FsmId;
use std::time::{Duration, Instant};

mod bridge;
mod fake_bridge;
#[cfg(test)]
mod replay_tests;
mod scene_app;
mod stories;

use fake_bridge::FakeBridge;
use scene_app::SceneApp;

fn main() {
    println!("mana-scene — single-scene brain");

    // Build FSM tree from config (hardcoded for the reference distro)
    let mut tree = FsmTree::<SceneState>::new();
    let room = RoomOccupancy::new(
        FsmId(0),
        300, // poll every 300ms (demo: fast loop)
        "person_detect",
        "camera_main",
        Duration::from_millis(900), // 3 empty ticks → room empty
        Duration::from_millis(600), // 3 ticks in bed → resident identified
        None,                       // no bed ROI (occupancy only)
    );
    tree.set_root(Box::new(room));

    let engine = SceneEngine::new(tree);
    let mut app = SceneApp::new(engine);
    let mut bridge = FakeBridge::new();

    let tick_duration = Duration::from_millis(200);
    let mut tick = 0u64;

    // Demo: occupancy pattern — empty, person enters, stays, leaves, all cycles
    let pattern: &[(u32, f32, f32, f32, f32)] = &[
        // ── Phase 1: room empty ──────────────────────────────
        (0, 0.0, 0.0, 0.0, 0.0),
        (0, 0.0, 0.0, 0.0, 0.0),
        (0, 0.0, 0.0, 0.0, 0.0),
        // ── Phase 2: person enters ────────────────────────────
        (1, 100.0, 100.0, 50.0, 80.0),
        (1, 110.0, 90.0, 50.0, 80.0),
        (1, 120.0, 100.0, 50.0, 80.0),
        (1, 115.0, 95.0, 50.0, 80.0),
        (1, 110.0, 100.0, 50.0, 80.0),
        // ── Phase 3: person leaves — debounce → empty ────────
        (0, 0.0, 0.0, 0.0, 0.0),
        (0, 0.0, 0.0, 0.0, 0.0),
        (0, 0.0, 0.0, 0.0, 0.0),
        (0, 0.0, 0.0, 0.0, 0.0),
        (0, 0.0, 0.0, 0.0, 0.0),
        (0, 0.0, 0.0, 0.0, 0.0),
        (0, 0.0, 0.0, 0.0, 0.0),
        // ── Phase 4: person returns ───────────────────────────
        (1, 100.0, 100.0, 50.0, 80.0),
        (1, 105.0, 95.0, 50.0, 80.0),
        (1, 100.0, 100.0, 50.0, 80.0),
        (1, 100.0, 100.0, 50.0, 80.0),
        (1, 100.0, 100.0, 50.0, 80.0),
        (1, 100.0, 100.0, 50.0, 80.0),
        // ── Phase 5: person leaves ────────────────────────────
        (0, 0.0, 0.0, 0.0, 0.0),
        (0, 0.0, 0.0, 0.0, 0.0),
        (0, 0.0, 0.0, 0.0, 0.0),
        (0, 0.0, 0.0, 0.0, 0.0),
        (0, 0.0, 0.0, 0.0, 0.0),
        (0, 0.0, 0.0, 0.0, 0.0),
        (0, 0.0, 0.0, 0.0, 0.0),
    ];

    let start = Instant::now();

    for &(count, bx, by, bw, bh) in pattern {
        tick += 1;
        let now = start.elapsed();

        // Inject detection
        let mut det = mana_fsm::perception::PerceptionResult::default();
        if count > 0 {
            det.bboxes.push(mana_fsm::types::BBox {
                x: bx as u32,
                y: by as u32,
                w: bw as u32,
                h: bh as u32,
                conf: 0.95,
            });
        }
        bridge.inject_detection("camera_main", "person_detect", det);

        app.tick(&mut bridge, now);

        // Print events published this tick
        for event in bridge.drained_events() {
            match &event {
                mana_fsm::events::SceneEvent::StateChange { fsm, from, to } => {
                    println!("  [{tick:03}] {fsm}: {from} → {to}");
                }
                mana_fsm::events::SceneEvent::Alert { code, severity, .. } => {
                    println!("  [{tick:03}] ALERT [{severity}] {code}");
                }
                _ => {}
            }
        }

        // Print DAG size
        let dags = bridge.published_dags();
        if let Some(dag) = dags.last() {
            let entry_count = dag.len();
            let entries: Vec<String> = dag
                .iter()
                .map(|e| format!("{}/{}", e.request.key.model_id, e.request.key.stream_id))
                .collect();
            if !entries.is_empty() {
                println!("    DAG[{entry_count}]: {}", entries.join(", "));
            }
        }

        std::thread::sleep(tick_duration);
    }

    println!(
        "mana-scene — demo complete ({tick} ticks, {:.1}s)",
        start.elapsed().as_secs_f64()
    );
}
