# mana-telemetry — Supervisor telemetry primitives

Background threads that monitor component health and publish alarms without
blocking the supervisor's async event loop.

## What it owns

| Symbol | Role |
|--------|------|
| `PulseMonitor` | Subscribes to `{prefix}/Pulse`, tracks liveness + readiness per source_id |
| `AlarmSink` | Fire-and-forget alarm queue — enqueue alarms without blocking the health tick |
| `KILL_REAP_TIMEOUT` | 5 s thread-join timeout (Drop safety net) |
| `POLL_INTERVAL` | 200 ms spin-loop sleep when no pulse/alarm available |

`AlarmPublisher` (the background thread owning the iceoryx2 publisher) is
`pub(crate)` — external consumers interact exclusively through `AlarmSink`.

## Invariant

Dependencies: `{mana-bus, mana-types, mana-utils, anyhow, tracing, bytemuck, tokio(sync)}`.
Zero engine policy — no restart logic, no health-check orchestration, no node state.
This crate owns the bytes-on-the-wire: subscribing to pulse snapshots and pushing
alarm samples. The engine owns when and why.

## Design

```
┌─ health tick ──────────────────────────────────────────────┐
│                                                             │
│  self.pulse.is_alive(src, timeout)  ─── PulseMonitor        │
│  self.pulse.is_ready(src)           ─── (background thread) │
│  self.pulse.is_monitor_alive(to)    ─── SliceSubscriber     │
│                                                             │
│  self.alarms.publish(src, sev, n, msg) ─── AlarmSink        │
│    └─ AlarmPublisher.send(alarm)          └─ (background)   │
│       └─ tokio::mpsc ──▶ SlicePublisher  ──▶ iceoryx2      │
│                                                             │
└─────────────────────────────────────────────────────────────┘
```

Both threads use the same Drop pattern: stop flag → mpsc channel → join within
`KILL_REAP_TIMEOUT`, abandon the thread if it doesn't.

## Quick start

```toml
[dependencies]
mana-telemetry = { path = "../mana-telemetry" }
```

```rust
use mana_telemetry::{PulseMonitor, AlarmSink};

let pulse = PulseMonitor::new("visiona/room-1");
let alarms = AlarmSink::new("visiona/room-1");

// In your health tick (1 Hz):
if !pulse.is_alive("mana-perceptor-occupancy", timeout) {
    alarms.publish("occupancy", AlarmSeverity::Error,
        alarm_code::COMPONENT_DEAD,
        "no pulse within timeout");
}

// On shutdown — Drop joins background threads within KILL_REAP_TIMEOUT
drop(alarms);
drop(pulse);
```

## Lifecycle pattern

Both `PulseMonitor` and `AlarmSink` own background threads with the same
lifecycle contract:

1. **Construct** — blocks briefly (one iceoryx2 service open), then spawns
   a thread with a `SliceSubscriber`/`SlicePublisher`.
2. **Poll** — the engine calls `pulse.is_alive(src, timeout)` or
   `alarms.publish(...)` on every health tick. These are non-blocking:
   `AlarmSink` pushes into an mpsc channel; `PulseMonitor` reads a
   lock-free snapshot.
3. **Shutdown** — `Drop` sets an atomic stop flag, waits for the thread to
   join within `KILL_REAP_TIMEOUT` (5 s). If the thread is stuck in an
   iceoryx2 blocking receive, it's abandoned — the OS reaps it on process
   exit. This is intentionally fail-safe: a stuck telemetry thread never
   blocks the supervisor's graceful shutdown.
