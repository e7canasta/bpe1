//! mana-metrics demo — standalone counters, histograms, and readiness.
//!
//! ```bash
//! cargo run -p mana-metrics --example metrics_demo
//! ```
//!
//! Uses **zero external dependencies** (no iceoryx2, no bus, no pulse).
//! These primitives are pure mechanism — any crate can use them for local
//! metric tracking without pulling in the observability subsystem.

use mana_metrics::{Counter, Histogram, Readiness};

fn main() {
    println!("╔══════════════════════════════════════════════╗");
    println!("║  mana-metrics — zero-dependency primitives   ║");
    println!("╚══════════════════════════════════════════════╝\n");

    // ── Counter ─────────────────────────────────────────
    let frames = Counter::new("demo.frames").into_handle();
    frames.inc();
    frames.add(4);
    assert_eq!(frames.get(), 5);
    println!(
        "counter  label='{}'  value={}",
        frames.label(),
        frames.get()
    );

    // ── Histogram ───────────────────────────────────────
    let latency = Histogram::new("demo.latency_us").into_handle();
    latency.observe(800);
    latency.observe(1_200);
    latency.observe(950);
    assert_eq!(latency.count(), 3);
    assert_eq!(latency.sum(), 2_950);
    assert_eq!(latency.min(), 800);
    assert_eq!(latency.max(), 1_200);
    println!(
        "histo    label='{}'  count={}  sum={}  min={}  max={}",
        latency.label(),
        latency.count(),
        latency.sum(),
        latency.min(),
        latency.max()
    );

    // ── Readiness (freshness state machine) ─────────────
    let r = Readiness::new();
    println!("\nreadiness:");
    assert!(r.is_ready());
    println!("  before any ping: ready={} (pre-loop grace)", r.is_ready());

    r.main_loop_ping();
    r.mark_produced();
    assert!(r.is_ready());
    println!("  after ping + produce: ready={}", r.is_ready());

    // Tune thresholds per component:
    r.set_main_loop_timeout_secs(10);
    r.set_readiness_timeout_secs(15);
    println!("  thresholds tunable per component (10s / 15s here)");

    println!("\nOK — metrics_demo complete");
}
