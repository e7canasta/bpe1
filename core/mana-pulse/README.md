# mana-pulse

System observability for the Mana OS — analogous to Linux `/proc/stat`.
Raw counters and histograms, zero interpretation. Sinks (`mana-supervisor`,
`mana-recorder`, dashboards) subscribe to `/Pulse` and decide policy.

## Architecture

```text
init("my-source", "/Pulse")
  └─ spawns PulsePublisher thread → publishes /Pulse every 1s

counter("frames.ingested").inc()   ← single Relaxed atomic op (~10 ns)
histogram("rtsp.decode_us").observe(1234)  ← sum/count/min/max atomics

Tick guard
  └─ on Drop: main_loop_ping() (liveness) + mark_produced() (readiness, if produced)
```

## Public API

| Module     | Purpose                                    | Key items                                             |
|------------|--------------------------------------------|-------------------------------------------------------|
| `metric`   | Counter / Histogram primitives             | `Counter`, `Histogram`, `CounterHandle`, `HistogramHandle` |
| `registry` | Producer-side registration                 | `counter()`, `histogram()`, `counters_over_capacity()`, `histograms_over_capacity()` |
| `readiness`| Liveness state machine + Tick guard        | `Tick::begin()`, `mark_produced()`                     |
| `lifecycle`| Process lifecycle (init/shutdown/reconfig/snapshot) | `init()`, `shutdown()`, `PulseHandle`, `is_shutdown_requested()`, `request_reconfigure()`, `request_snapshot()`, `set_watchdog_timeout_secs()`, `set_max_missed_intervals()`, `publisher_skipped_cycles()` |
| `snapshot` | Assembles wire `PulseSnapshotV1`           | `snapshot()`                                           |
| `publisher`| Background publish + watchdog threads      | (internal)                                             |
| `collect`  | Consumer side: subscribe + dedup           | `collect_snapshots()`                                  |

## Quickstart

```rust
let pulse_service = "mana/pulse".to_string();
let _handle = mana_pulse::init("my-component", &pulse_service);
let frames = mana_pulse::counter("my.frames");

loop {
    let mut tick = mana_pulse::Tick::begin();
    // ... do work ...
    frames.inc();
    tick.produced();
}
```

Metrics registered before `init()` return *detached* handles — local-only,
never published. Observability degrades, the node does not crash.

## Dependencies

- `mana-types` + `mana-bus` + `iceoryx2` — wire format and bus transport
- `mana-utils` — `source_id_to_str` (consumer path only)
- `tracing` — diagnostics
- `bytemuck` — zero-copy POD serialization

## Build & Test

```bash
cargo test -p mana-pulse
cargo clippy -p mana-pulse
cargo doc -p mana-pulse --open
```

See `examples/counter_demo.rs` for a runnable demo.
