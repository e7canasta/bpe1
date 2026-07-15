# mana-types v0.1.0

Wire schemas and uapi constants. The single source of truth for every
struct that travels on the bus.

## What it does

Defines `PulseSnapshotV1` (observability wire format), `AlarmV1`
(alarm wire format), geometry types, and shared hash functions
(`label_key`, `lane_key`). Every crate that sends or receives data
on the bus depends on this crate for the struct definitions.

## Quickstart

```rust
use mana_types::pulse::{PulseSnapshotV1, label_key, PULSE_CURRENT_SCHEMA_VERSION};

let key = label_key("ingest.frames");
assert_ne!(key, 0);

// PulseSnapshotV1 is POD — zero-copy safe:
let snap = PulseSnapshotV1 { .. };
let bytes: &[u8] = bytemuck::bytes_of(&snap);
let roundtrip: &PulseSnapshotV1 = bytemuck::from_bytes(bytes);
```

## Core concepts

### Wire structs are POD — bytemuck compatible
Every struct that travels on the bus derives `Pod` and `Zeroable`.
No pointers, no `Vec`, no `String`. Fixed-size arrays only. This is
what makes zero-copy shared memory possible.

```rust
#[derive(Pod, Zeroable, Clone, Copy)]
#[repr(C)]
pub struct PulseSnapshotV1 {
    pub timestamp_ns: i64,
    pub sequence: u64,
    pub source_id: [u8; 32],
    pub schema_version: u32,
    pub counter_count: u8,
    pub histogram_count: u8,
    pub ready: u8,
    pub _pad: [u8; 4],
    pub counters: [u64; MAX_PULSE_COUNTERS],
    pub keys: [u64; MAX_PULSE_COUNTERS],
    pub histograms: [HistogramSnapshotV1; MAX_PULSE_HISTOGRAMS],
    pub histogram_keys: [u64; MAX_PULSE_HISTOGRAMS],
    pub _trailing_pad: [u8; 8],
}
```

### FNV-1a-64 hashing ties metrics to wire slots
`label_key("ingest.frames")` returns a `u64` hash. The pulse registry
stores this in `PulseSnapshotV1::keys[i]` so consumers can find a
counter by label without linear search.

Same hash family as `lane_key()` — routing and content checksums are
cryptographically related, making the data lineage auditable.

### Schema versions prevent wire-ABI skew
```rust
pub const PULSE_CURRENT_SCHEMA_VERSION: u32 = 5;
```
Compiled into every binary. At startup, `mana_pulse::init()` compares
this against `MANA_LAUNCH_PULSE_SCHEMA_VERSION` (set by mana-launch).
Mismatch = alarm. Rebuild everything.

## API reference

### Pulse (observability)
```rust
pub struct PulseSnapshotV1 { .. }
pub struct HistogramSnapshotV1 { pub sum: u64, pub count: u64, pub min: u64, pub max: u64 }
pub const PULSE_CURRENT_SCHEMA_VERSION: u32;
pub const PULSE_WIRE_SIZE: usize;
pub const MAX_PULSE_COUNTERS: usize;     // 255
pub const MAX_PULSE_HISTOGRAMS: usize;   // 255
pub fn pulse_wire_abi() -> impl Display; // human-readable ABI fingerprint

// Consumer helpers:
impl PulseSnapshotV1 {
    pub fn counter(&self, label: &str) -> Option<u64>;
    pub fn histogram(&self, label: &str) -> Option<&HistogramSnapshotV1>;
}
```

### Hashing
```rust
pub const fn label_key(label: &str) -> u64;   // FNV-1a-64
pub const fn lane_key(stream_id: &str) -> u64; // same family
```

### Time utilities (wall clock + monotonic)
```rust
pub fn now_ns() -> i64;                              // SystemTime, wall clock
pub fn now_mono_ns() -> u64;                         // Instant, monotonic
pub fn now_mono_boot_ns() -> i64;                    // monotonic since boot
pub fn elapsed_us_since(timestamp_ns: i64) -> Option<u64>;    // wall clock diff
pub fn elapsed_us_mono(capture_mono_ns: i64) -> Option<u64>;  // monotonic diff
```
`now_ns()` returns nanos since UNIX epoch (can jump backwards on NTP step).
`now_mono_ns()` uses `Instant` — strictly monotonic, suitable for elapsed
measurements. The `elapsed_*` helpers return `None` if the timestamp is in
the future or overflows u64.

### Ready state
```rust
pub enum PulseReady { Ready, NotReady }
impl From<PulseReady> for u8;
```

### Alarm
```rust
pub struct AlarmV1 { .. }
pub const ALARM_CURRENT_SCHEMA_VERSION: u32;
pub const ALARM_WIRE_SIZE: usize;
pub fn alarm_wire_abi() -> impl Display;
pub mod alarm {
    pub mod code;                    // WIRE_ABI_SKEW, etc.
    pub enum AlarmSeverity { .. }
}
```

### Geometry / spatial types
(Used by `mana-video`, `mana-geometry`, tracking crates.)

## Patterns

### Look up a counter by label in a snapshot
```rust
let snap: PulseSnapshotV1 = get_snapshot();
if let Some(frames) = snap.counter("ingest.frames") {
    println!("frames ingested: {frames}");
}
```

### Derive your own wire struct
```rust
use bytemuck::{Pod, Zeroable};

#[derive(Pod, Zeroable, Clone, Copy)]
#[repr(C)]
pub struct MyWireV1 {
    pub header: u32,
    pub payload: [u8; 1024],
    pub _pad: [u8; 4],
}
```

### Check schema version before interpreting bytes
```rust
let snap: &PulseSnapshotV1 = mana_bus::validate_wire(payload)?;
if snap.schema_version != PULSE_CURRENT_SCHEMA_VERSION {
    tracing::warn!("schema mismatch — ignoring snapshot");
    return;
}
// safe to interpret
```

## What goes in your Cargo.toml

```toml
[dependencies]
mana-types = { path = "crates/core/mana-types" }
```

Transitive: `bytemuck`, `iceoryx2-bb-elementary-traits`. No other Mana crates.

`mana-types` is the ONLY crate depended on by BOTH std crates (video, rtsp)
and core crates (bus, pulse, component). It has zero Mana dependencies itself.

## Integration example: used by mana-pulse to publish a snapshot

```rust
use mana_types::pulse::{PulseSnapshotV1, PULSE_CURRENT_SCHEMA_VERSION, PulseReady};

fn build_snapshot() -> PulseSnapshotV1 {
    PulseSnapshotV1 {
        timestamp_ns: now_ns(),
        sequence: next_seq(),
        source_id: my_source_id,
        schema_version: PULSE_CURRENT_SCHEMA_VERSION,
        ready: PulseReady::Ready.into(),
        ..Default::default()
    }
}
```
