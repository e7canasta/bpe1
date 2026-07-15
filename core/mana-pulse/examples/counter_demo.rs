//! mana-pulse counter demo — the complete observability cycle.
//!
//! ```bash
//! cargo run -p mana-pulse --example counter_demo
//! ```
//!
//! Demonstrates three tiers of the pulse API:
//!   1. Detached counters/histograms — work without init(), never on /Pulse
//!   2. The Tick guard — liveness + readiness with fail-safe Drop
//!   3. Full pipeline (commented) — init() + counter() + snapshot() → /Pulse
//!
//! This example runs without iceoryx2 (detached handles path). Production code
//! adds `init("my-source", "mana/Pulse")` before metric registration.

use mana_pulse::{counter, histogram, Tick};

fn main() {
    // ── Tier 1: detached counter & histogram ────────────────────
    let frames = counter("demo.frames");
    let decode_us = histogram("demo.rtsp_decode_us");
    let publish_us = histogram("demo.publish_us");

    println!("╔══════════════════════════════════════════════╗");
    println!("║  mana-pulse counter_demo — detached mode     ║");
    println!("║  (no init(), metrics stay local-only)        ║");
    println!("╚══════════════════════════════════════════════╝\n");

    // ── Tier 2: Tick guard ──────────────────────────────────────
    println!("Simulating 5 loop iterations...\n");

    for i in 0..5u64 {
        if i == 2 {
            // Simulate SIGTERM — break cleanly after shutdown requested.
            println!("[SIGTERM simulated] shutting down...");
            break;
        }

        let mut tick = Tick::begin();

        // Simulated decode work
        frames.inc();
        let decode_ns = 800 + (i * 250); // 0.8 → 1.8 µs
        decode_us.observe(decode_ns);

        // Simulated publish work
        let publish_ns = 500 + (i * 100);
        publish_us.observe(publish_ns);

        tick.produced(); // ← without this, supervisor sees ready=0

        println!(
            "  tick {i}: frame {frame}, decode {decode_ns} ns, publish {publish_ns} ns  ✓",
            i = i,
            frame = frames.get(),
            decode_ns = decode_ns,
            publish_ns = publish_ns,
        );
    }

    // ── Report ─────────────────────────────────────────────────
    let total = frames.get();
    let avg_decode = decode_us.label(); // just demonstrates label() accessor

    println!(
        "\n─── Results ───\n\
         total frames:       {total}\n\
         decode histogram:   {label}\n\
           (detached — not published to /Pulse)\n",
        total = total,
        label = avg_decode,
    );

    // ── Tier 3: full pipeline (requires iceoryx2) ───────────────
    //
    // Production code:
    //
    //   let _handle = mana_pulse::init("my-component", "mana/Pulse");
    //   let frames   = mana_pulse::counter("demo.frames");
    //   let decode   = mana_pulse::histogram("demo.rtsp_decode_us");
    //
    //   loop {
    //       let mut tick = mana_pulse::Tick::begin();
    //       // ... decode+ publish ...
    //       tick.produced();
    //       // snapshot() is called automatically by the publisher thread
    //   }
    //
    // Consumer side (mana-ctl / mana-node):
    //
    //   let snapshots = mana_pulse::collect_snapshots(
    //       "mana/Pulse",
    //       std::time::Duration::from_secs(2),
    //   )?;
    //   for (source_id, (snap, when)) in snapshots {
    //       println!("{source_id}: sequence={}", snap.sequence);
    //   }

    println!("OK — counter_demo complete (detached mode)");
}
