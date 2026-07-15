# mana-pulse v0.1.0

System observability: counters, histograms, readiness, watchdog, wire-ABI
guard. Publishes `/Pulse` every 1s. Analogous to Linux `/proc/stat`.

## What it does

One call to `init()` and your component gets:
- Atomic counters and histograms published on the bus every second
- A deadlock watchdog that aborts the process if the publisher stalls
- Wire-ABI skew detection at startup (catches mismatched builds)
- A `Tick` guard that makes liveness + readiness impossible to forget

```

Componente (ingest, clinical, etc.)
  │  counter("ingest.frames").inc()     ← escribe en atómicos del Registry
  │  tick.produced()                    ← escribe en atómicos del Readiness
  ▼
mana_pulse::publisher_thread            ← 1Hz: lee atómicos, arma PulseSnapshotV1
  │
  │  let mut sample = publisher.loan_slice(...)?;   ← mana_bus::SlicePublisher<PulseSnapshotV1>
  │  sample.send()?;
  ▼
mana_bus                                ← zero-copy shared memory (iceoryx2)
  │
  ▼
mana_pulse::collect_snapshots()         ← subscribe + validate + dedup
  │
  ▼
mana_supervisor / mana-node             ← decide política de alerta

```



## Quickstart

```rust
use mana_pulse;

fn main() {
    let _pulse = mana_pulse::init("my-component", "mana/Pulse");
    let frames = mana_pulse::counter("myapp.frames");

    loop {
        let mut tick = mana_pulse::Tick::begin();
        // ... do work ...
        frames.inc();
        tick.produced();  // ← without this, supervisor sees ready=0
        // tick drops here → main_loop_ping() fires unconditionally
    }
}
```

## Core concepts

### init() is the single startup seam
```rust
let handle = mana_pulse::init("my-component", "mana/Pulse");
// 1. Checks wire-ABI (pulse + alarm schema versions match the launcher)
// 2. Cleans up dead nodes (orphaned SHM segments)
// 3. Initializes the global metric registry
// 4. Spawns publisher thread (→ /Pulse every 1s)
// 5. Spawns watchdog thread (→ abort on deadlock)
// 6. Spawns reaper thread (→ cleanup dead nodes every 60s)
```
Store the returned `PulseHandle` in `main()`. When it drops, the
publisher flushes a final snapshot before exiting.

### counter() / histogram() — register once, use everywhere
```rust
let frames = mana_pulse::counter("ingest.frames");  // idempotent
let latency = mana_pulse::histogram("ingest.decode_us");
frames.inc();
latency.observe(1_200);
```
The first call registers the metric in the global registry. Subsequent
calls with the same label return the same handle. If `init()` was not
called, returns a detached handle that works locally but never appears
on `/Pulse`.

### Tick guard — liveness + readiness, impossible to forget
```rust
let mut tick = mana_pulse::Tick::begin();  // produced=false
// ... do work ...
tick.produced();  // call only if iteration published fresh output
// tick drops → main_loop_ping() ALWAYS fires
//              → mark_produced() fires if produced() was called
```
The `Drop` implementation guarantees liveness fires even on early
return, `?`, or panic. Readiness defaults to `false` (fail-safe).

### Watchdog — abort on sustained deadlock
If the publisher thread deadlocks inside iceoryx2's `loan()` (SHM lock),
the watchdog detects 3 consecutive missed intervals (~15s default) and
calls `std::process::abort()` with forensic diagnostics (stack maps,
backtrace) to stderr.

Tune it:
```rust
mana_pulse::set_watchdog_timeout_secs(10);  // default 5s
mana_pulse::set_max_missed_intervals(5);     // default 3 → ~50s tolerance
```

### Readiness is a freshness window, not a flag
`mark_produced()` sets a timestamp. `snapshot()` reports `ready=1` as
long as a `mark_produced()` happened within the window (default 5s).
This means a bursty component that publishes once per frame and idles
between publishes stays ready — no false not-ready escalations.

## Configuration

### init() parameters

```rust
let handle = mana_pulse::init("my-component", "mana/Pulse");
//                            ^-- source_id     ^-- pulse_service
```
`source_id` is truncated to 31 bytes + NUL (the wire `source_id` field is 32 bytes).
`pulse_service` is the bus prefix — the publisher writes to `{prefix}/Pulse`.

### Environment variables (set by mana-launch)

The following are checked at `init()` time for wire-ABI skew detection:

| Variable | Purpose |
|----------|---------|
| `MANA_LAUNCH_PULSE_SCHEMA_VERSION` | Expected pulse schema version |
| `MANA_LAUNCH_PULSE_SIZE` | Expected `size_of::<PulseSnapshotV1>()` |
| `MANA_LAUNCH_ALARM_SCHEMA_VERSION` | Expected alarm schema version |
| `MANA_LAUNCH_ALARM_SIZE` | Expected `size_of::<AlarmV1>()` |

If these are set (by `mana-launch`) and don't match the compiled values,
`init()` logs a `tracing::error!` and fires a `WIRE_ABI_SKEW` alarm on
`/Alarm`. If unset (standalone / dev), `init()` logs the ABI fingerprint
and continues — no skew check, no alarm.

### Runtime tuning (call after init)

```rust
mana_pulse::set_watchdog_timeout_secs(10);   // default 5s, 0 keeps default
mana_pulse::set_max_missed_intervals(5);      // default 3, 0 keeps default
mana_pulse::set_main_loop_timeout_secs(30);   // liveness window, default 5s
mana_pulse::set_readiness_timeout_secs(15);   // readiness window, default 5s
```

**Watchdog timing**: the watchdog fires after `timeout * missed_intervals`
seconds of sustained deadlock (default 5s × 3 = 15s). Bump both for
components with long cycles (model loads, soak tests).

**Freshness windows**: `set_main_loop_timeout_secs` controls how long
the loop can go without pinging before `ready=0`. `set_readiness_timeout_secs`
controls how long since last `mark_produced()` before `ready=0`.
Components with 30s compute cycles need both bumped.

## Internal design

If you're working ON mana-pulse (not just using it), this section is for you.

### Module map

```
lib.rs          thin facade — re-exports curated from submodules
metric.rs       re-export shim: pub use mana_metrics::{Counter, ...}
registry.rs     global Registry (counters by label, FNV keying, snapshots)
readiness.rs    global READINESS static + Tick guard + free functions
snapshot.rs     snapshot() → PulseSnapshotV1 (joins registry + readiness)
lifecycle.rs    policy facade: init(), shutdown(), reconfigure wrappers
publisher.rs    mechanism: publish loop, watchdog, SHUTDOWN/atomix statics
collect.rs      consumer: subscribe to /Pulse, dedup by source_id
```

### Data flow (hot path)

```
counter("label").inc()
  → CounterHandle::inc()            single Relaxed atomic (~10 ns)
  → NO mutex, NO registry access after first registration

Every 1s (publisher thread):
  snapshot()                        lock registry briefly, read atomics
  → READINESS.is_ready() → u8       freshness-window liveness + production
  → PulseSnapshotV1 { .. }          POD struct, bytemuck-compatible
  → publisher.loan_slice()          iceoryx2 SHM borrow
  → sample.send()                   atomically visible to subscribers
```

### init() startup sequence

```
init(source_id, pulse_service)
 ├─ verify_wire_abi("pulse", ...)       env var check against launcher schema
 ├─ verify_wire_abi("alarm", ...)       same for alarm schema
 ├─ cleanup_dead_nodes()                reclaim orphaned SHM from crashes
 ├─ source_id_to_nul_terminated()       truncate to 31 bytes + NUL
 ├─ REGISTRY.set(Registry::new(sid))    OnceLock — panics if called twice
 ├─ publisher::spawn(prefix)            spawns 2 threads (pub + watchdog)
 └─ spawn_reap_thread()                 spawns 1 thread (periodic cleanup)
→ PulseHandle { pub_thread, wd_thread, reap_thread }
```

### Mechanism/policy split

`publisher.rs` is the **mechanism** — all functions are `pub(crate)`:
- Raw `AtomicBool` statics: SHUTDOWN, RECONFIGURE, SNAPSHOT
- `spawn()`: creates publisher + watchdog threads
- `run()`: the 1Hz publish loop
- The watchdog thread (aborts on sustained deadlock)

`lifecycle.rs` is the **policy** façade — all functions are `pub`:
- `init()` decides WHEN to call `spawn()`, after wire-ABI guard + cleanup
- `shutdown()`/`request_reconfigure()` decide WHEN to flip flags
- `PulseHandle` decides Drop order (flush publisher before joining watchdog)

Both export overlapping functions (`is_shutdown_requested`, etc.):
- publisher versions are `pub(crate)` — called by internal loop + watchdog
- lifecycle versions are `pub` — re-exported at crate root for end users
- No circular dependency: lifecycle calls publisher, publisher never calls lifecycle

### Watchdog design

```
Watchdog thread:
  loop {
      sleep(timeout_secs)               // default 5s
      read PUBLISHER_LAST_NS            // last time publisher started a cycle
      if stale: missed += 1
      else: missed = 0; continue
      if missed >= MAX_MISSED_INTERVALS // default 3 → ~15s tolerance
          dump_crash_diagnostics()      // /proc/self/maps + backtrace to stderr
          std::process::abort()         // deadlocked publisher can't unwind
  }
```

`PUBLISHER_LAST_NS` is set at the TOP of each publisher iteration, BEFORE
`loan()`/`send()`. If the publisher deadlocks inside iceoryx2's SHM lock,
the timestamp stops advancing. The watchdog detects sustained staleness
(not a single CPU stall — 3 consecutive intervals required).

### Tick guard

```
Tick::begin()     → produced = false
tick.produced()   → produced = true
Drop {
    if produced { mark_produced() }   // readiness: "I published fresh output"
    main_loop_ping()                  // liveness: "my loop is running"
}
```

Liveness ALWAYS fires on Drop (even on panic/early return/`?`).
Readiness ONLY fires if `produced()` was called (fail-safe: forget = ready=0).

### Timestamp monotonicity

`snapshot()` applies weak monotonicity to `timestamp_ns`:
```
prev = LAST_TIMESTAMP_NS.load(Acquire)
timestamp_ns = max(now_ns, prev.saturating_add(1))
LAST_TIMESTAMP_NS.store(timestamp_ns, Release)
```
Single-threaded (publisher owns this), so no CAS needed. Wall clock jumps
backwards → timestamp flatlines (operator investigates). Sequence field
provides strict monotonic ordering for audit.

### Lifecycle
```rust
init(source_id: &str, pulse_service: &str) -> PulseHandle
shutdown()
is_shutdown_requested() -> bool
request_reconfigure()
is_reconfigure_requested() -> bool
clear_reconfigure()
request_snapshot()
is_snapshot_requested() -> bool
clear_snapshot_request()
```

### Metrics
```rust
counter(label: &'static str) -> CounterHandle
histogram(label: &'static str) -> HistogramHandle
// Re-exports: Counter, CounterHandle, Histogram, HistogramHandle (from mana-metrics)
```

### Tick + readiness
```rust
Tick::begin() -> Tick
tick.produced()
mark_produced()
main_loop_ping()
set_main_loop_timeout_secs(secs: u32)
set_readiness_timeout_secs(secs: u32)
```

### Watchdog tuning
```rust
set_watchdog_timeout_secs(secs: u32)     // default 5s, 0 keeps default
set_max_missed_intervals(n: u32)         // default 3, 0 keeps default
```

### Diagnostics (not on wire — getter API)
```rust
counters_over_capacity() -> u64       // counters dropped (MAX_PULSE_COUNTERS exceeded)
histograms_over_capacity() -> u64     // histograms dropped
publisher_skipped_cycles() -> u64     // heartbeat overruns
```

### Consumer side
```rust
collect_snapshots(prefix: &str, duration: Duration)
    -> anyhow::Result<BTreeMap<String, (PulseSnapshotV1, Instant)>>
```

## Patterns

### The canonical component loop (with shutdown + reconfigure)
```rust
let _pulse = mana_pulse::init("my-component", "mana/Pulse");
let frames = mana_pulse::counter("my.frames");
let latency = mana_pulse::histogram("my.decode_us");

loop {
    if mana_pulse::is_shutdown_requested() { break; }
    if mana_pulse::is_reconfigure_requested() {
        reload_config();
        mana_pulse::clear_reconfigure();
    }

    let mut tick = mana_pulse::Tick::begin();
    let start = std::time::Instant::now();

    let output = do_work();

    latency.observe(start.elapsed().as_micros() as u64);
    if output.is_some() {
        frames.inc();
        tick.produced();
    }
}
```

### Component with long cycles (model load, soak)
```rust
mana_pulse::init("my-model", "mana/Pulse");
mana_pulse::set_watchdog_timeout_secs(30);
mana_pulse::set_max_missed_intervals(5);  // 30*5 = 150s tolerance
```

### Metric registered before init (degrade, don't crash)
```rust
// Safe: returns detached handle, works locally, never on /Pulse
let counter = mana_pulse::counter("startup.frames");
counter.inc();

// Later:
let _pulse = mana_pulse::init("my-app", "mana/Pulse");
// counter already exists — subsequent counter("startup.frames") returns the same handle
// But it's detached, so it still won't appear on /Pulse.
// Fix: register after init() for /Pulse visibility.
```

### Read diagnostics without parsing /Pulse
```rust
if mana_pulse::counters_over_capacity() > 0 {
    tracing::error!("counters dropped — raise MAX_PULSE_COUNTERS and rebuild");
}
if mana_pulse::publisher_skipped_cycles() > 0 {
    tracing::warn!("publisher loop saturating");
}
```

## What goes in your Cargo.toml

```toml
[dependencies]
mana-pulse = { path = "crates/core/mana-pulse" }
```

Transitive: `mana-metrics`, `mana-types`, `mana-bus`, `mana-utils`,
`iceoryx2`, `bytemuck`, `tracing`.

## Integration example: the mana-supervisor consuming pulse data

```rust
use mana_pulse;
use std::time::Duration;

let snapshots = mana_pulse::collect_snapshots(
    "mana/Pulse",
    Duration::from_secs(3),
)?;

for (source_id, (snap, _when)) in snapshots {
    let ready = snap.ready != 0;
    let frames = snap.counter("ingest.frames").unwrap_or(0);
    println!("{source_id}: ready={ready}, frames={frames}");
}
```
