# mana-metrics

Zero-dependency metrics primitives for the Mana OS — counters, histograms,
and a freshness-based readiness state machine.

**Zero agency dependencies.** No bus, no pulse, no iceoryx2, no mana-types.
Just `std`. Any crate can use these for local metric tracking.

## Architecture

```text
Counter::new("label").into_handle()
  └─ CounterHandle::inc() → single Relaxed atomic (~10 ns)

Histogram::new("label").into_handle()
  └─ HistogramHandle::observe(value) → sum/count/min/max atomics

Readiness::new()
  ├─ main_loop_ping()     → liveness signal
  ├─ mark_produced()      → readiness signal
  └─ is_ready() → bool    → freshness-window AND of both
```

## Public API

| Module      | Purpose                        | Key items                                              |
|-------------|--------------------------------|--------------------------------------------------------|
| `counter`   | Monotonic atomic counter       | `Counter`, `CounterHandle`                              |
| `histogram` | Sum / count / min / max        | `Histogram`, `HistogramHandle`, `atomic_fetch_min_relaxed`, `atomic_fetch_max_relaxed` |
| `readiness` | Freshness-based liveness + production | `Readiness`                                    |

## Quickstart

```rust
use mana_metrics::{Counter, Histogram, Readiness};

let frames = Counter::new("frames").into_handle();
frames.inc();
assert_eq!(frames.get(), 1);

let latency = Histogram::new("decode_us").into_handle();
latency.observe(1_200);

let r = Readiness::new();
r.main_loop_ping();
r.mark_produced();
assert!(r.is_ready());
```

## Relationship to mana-pulse

`mana-metrics` provides the **mechanism** (counter values, histogram bounds,
freshness logic). `mana-pulse` layers **policy** (global registry, FNV-keyed
wire snapshot, background publisher, watchdog, wire-ABI guards) on top.

## Build & Test

```bash
cargo test -p mana-metrics
cargo clippy -p mana-metrics
cargo doc -p mana-metrics --open
```

See `examples/metrics_demo.rs` for a runnable demo.
