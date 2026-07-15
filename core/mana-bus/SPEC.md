# mana-bus v0.1.0

Zero-copy shared memory transport. Typed publishers and subscribers
over iceoryx2.

## What it does

Lets you publish fixed-size POD structs on named services (`/Pulse`,
`/Alarm`) and subscribe to them — all zero-copy, all typed. Wraps
iceoryx2's C API with safe Rust types.

## Quickstart

```rust
use mana_bus::{current_node, SlicePublisher};
use mana_types::pulse::PulseSnapshotV1;

let node = current_node();
let publisher = SlicePublisher::for_type::<PulseSnapshotV1>(
    node,
    "mana/Pulse",
    16,  // slack
)?;

let snap = PulseSnapshotV1 { .. };
let bytes = bytemuck::bytes_of(&snap);
let mut sample = publisher.loan_slice(bytes.len())?;
sample.payload_mut().copy_from_slice(bytes);
sample.send()?;
```

## Core concepts

### Everything is typed on a POD struct
`SlicePublisher::for_type::<T>()` and `SliceSubscriber::for_type::<T>()`
are generic over any `T: Pod`. The type's `size_of` determines the
buffer layout. No serialization format, no schema registry — the Rust
type IS the wire format.

### Publisher loans a slice, you fill it, you send it
```rust
let mut sample = publisher.loan_slice(N)?;  // borrow SHM buffer
sample.payload_mut().copy_from_slice(bytes); // write your data
sample.send()?;                              // publish atomically
```
Zero copy: the `loan_slice` gives you a mutable reference into the
shared memory segment. `send()` makes it visible to subscribers.

### Subscriber opens — never creates
```rust
// Wrong: creates a service if none exists.
// Right: opens for reading only.
let sub = SliceSubscriber::for_type_open::<PulseSnapshotV1>(
    node,
    "mana/Pulse"
)?;
match sub {
    Some(s) => { /* read snapshots */ }
    None => println!("no publisher running"),
}
```
Diagnostic tools use `for_type_open`. They never create phantom services.

### validate_wire — single source of truth for bounds
```rust
let snap: &PulseSnapshotV1 = mana_bus::validate_wire(payload)?;
```
Checks `payload.len() >= size_of::<T>()` and alignment before casting.
Both producer and consumer use the same function — can't disagree on
bounds.

### Dead node cleanup is explicit
```rust
let report = mana_bus::cleanup_dead_nodes();
// report.cleaned, report.failed
```
Call this at startup to reclaim orphaned SHM segments from crashed
processes. `mana_pulse::init()` does this automatically.

## Configuration

**No `init()` required.** Everything is lazy on first use via `OnceLock`.
Call `current_node()` and the bus sets itself up from `mana.toml`.

### Host-level capacity: BusCaps

Read from the `[bus]` section of your `mana.toml`:

```toml
[bus]
max_publishers = 24
max_subscribers = 16
max_nodes = 32
```

Config file lookup order:
1. `$MANA_CONFIG` env var (absolute path)
2. `./config/mana.toml` (project-local, for `dist/` layout)
3. `/etc/mana/mana.toml` (global host config)

If no config file is found, falls back to hardcoded defaults (24/16/32).

```rust
let caps = mana_bus::bus_caps();
assert!(caps.max_publishers >= 24);
```

### Per-topic QoS: QosProfile

Tune buffer sizes and concurrency limits per logical topic:

```rust
use mana_bus::QosProfile;

let profile = QosProfile {
    history_size: Some(8),
    subscriber_max_buffer_size: Some(64),
    ..QosProfile::DEFAULT
};
profile.validate("Detection")?;
```

In `mana.toml`, add a `[qos]` section:

```toml
[qos.defaults]
history_size = 4

[qos.topics.Detection]
history_size = 8
subscriber_max_buffer_size = 16
```

Resolve per-topic overrides at runtime:

```rust
let qos: mana_bus::QosConfig = toml::from_str(&config_str)?;
let profile = qos.profile_for("Detection");
// profile.history_size == Some(8) (topic override wins)
// profile.subscriber_max_buffer_size == Some(16)
```

### Custom node builder

```rust
let node = mana_bus::current_node_with(|b| b.history_size(16));
// First caller wins — subsequent calls return the same node.
```

### Inspecting the resolved config

```rust
let cfg = mana_bus::system_config();
// The iceoryx2 Config built from BusCaps.
// Deliberately NOT iceoryx2's Config::global_config() —
// does not read iceoryx2.toml.
```

## Internal design

If you're working ON mana-bus, this section is for you.

### Module map

```
lib.rs          public re-exports + QOS_SKEW_COUNT counter
node.rs         Node singleton (OnceLock), current_node(), cleanup_dead_nodes()
publisher.rs    SlicePublisher<T> — loan/send over iceoryx2
subscriber.rs   SliceSubscriber<T>, validate_wire<T>, ValidatedSample
sysconfig.rs    BusCaps, system_config(), bus_caps(), config file loading
qos.rs          QosProfile, QosConfig, overlay/validate/profile_for
topic.rs        Topic<T>, ServiceKind, known_topic_names
```

### Lazy initialization

No `init()` function. Three `OnceLock` statics initialized on first use:

```
current_node()
  └─ NODE: OnceLock<Node>        → first call creates the iceoryx2 node

system_config()
  └─ CFG: OnceLock<Config>      → built from BusCaps, cached

bus_caps()
  └─ CAPS: OnceLock<BusCaps>    → read from mana.toml or hardcoded defaults
```

First-caller-wins: `current_node()` and `current_node_with()` share the
same `OnceLock`. The second call ignores its arguments.

### Config loading chain

```
bus_caps()
  ├─ if serde enabled: try TOML deserialize from:
  │   1. $MANA_CONFIG (absolute path)
  │   2. ./config/mana.toml
  │   3. /etc/mana/mana.toml
  │   → extract [bus] section → BusCaps
  └─ if serde disabled OR no file found:
     → BusCaps::default()  (24 publishers, 16 subscribers, 32 nodes)
```

`system_config()` builds an iceoryx2 `Config` from `Config::default()`
with `[bus]` caps overlaid. Deliberately NOT `Config::global_config()`
— does not read `iceoryx2.toml`.

### QosProfile resolution

```
QosConfig::profile_for("Detection")
  ├─ start with qos.defaults   (QosFields — stream-wide)
  └─ overlay qos.topics["Detection"]  (per-topic override wins)
  → QosProfile { history_size: Some(8), ... }
```

`overlay()` merges two profiles: per-topic values win, stream-wide
defaults fill the gaps, `None` means "inherit from below".

### Publisher loan/send lifecycle

```
SlicePublisher::for_type::<T>(node, service, slack)
  → opens or creates iceoryx2 service named "service"
  → typed on T: Pod (zero-copy safe)

publisher.loan_slice(N)
  → iceoryx2 allocates SHM buffer of size N
  → returns Sample with &mut [u8] payload

sample.send()
  → atomically delivers payload to all subscribers
  → returns SHM buffer to pool
```

The `slack` parameter controls how many buffers iceoryx2 pre-allocates
for the publisher. Higher slack = more memory, less chance of loan failure
when consumers are slow.

### Subscriber validation

```
subscriber.receive() → Option<Sample>
validate_wire::<T>(sample.payload()) → Result<&T>
  ├─ check payload.len() >= size_of::<T>()
  └─ check alignment matches T
  → cast &[u8] to &T via bytemuck
```

`validate_wire` is the single source of truth for bounds/alignment.
Both producer and consumer derive from the same `T: Pod` — they can't
disagree on wire format.

### Identity
```rust
current_node() -> &'static Node<ipc::Service>
current_node_with(configure: impl FnOnce(&mut NodeBuilder) -> &mut NodeBuilder) -> &'static Node
```

### Configuration
```rust
bus_caps() -> &'static BusCaps
system_config() -> &'static Config

// BusCaps — host-level capacity from mana.toml [bus]
pub struct BusCaps {
    pub max_publishers: usize,
    pub max_subscribers: usize,
    pub max_nodes: usize,
}

// QosProfile — per-topic tuning (buffer size, concurrency)
pub struct QosProfile {
    pub history_size: Option<usize>,
    pub subscriber_max_buffer_size: Option<usize>,
    pub max_publishers: Option<usize>,
    pub max_subscribers: Option<usize>,
}
impl QosProfile {
    pub const DEFAULT: Self;
    pub fn overlay(self, other: Self) -> Self;
    pub fn validate(&self, topic: &str) -> Result<()>;
}

// QosConfig — deserializable [qos] TOML section
#[cfg(feature = "serde")]
pub struct QosConfig { .. }
impl QosConfig {
    pub fn profile_for(&self, logical_topic: &str) -> QosProfile;
}
```

### Service naming
```rust
Topic::<T>::service(prefix: &str) -> Topic<T>
topic.name() -> &str
pub enum ServiceKind { .. }
pub fn known_topic_names() -> &'static [&'static str]
```
```rust
SlicePublisher::for_type<T: Pod>(node: Node, service: &str, slack: usize) -> Result<Self>
publisher.loan_slice(len: usize) -> Result<Sample<'_>>
sample.payload_mut() -> &mut [u8]
sample.send() -> Result<()>
```

### Subscribing
```rust
SliceSubscriber::for_type_open<T: Pod>(node: Node, service: &str) -> Result<Option<Self>>
subscriber.receive() -> Result<Option<Sample<'_>>>
sample.payload() -> &[u8]
```

### Service naming
```rust
Topic::<T>::service(prefix: &str) -> Topic<T>
topic.name() -> &str
```

### Validation
```rust
validate_wire<T: Pod>(payload: &[u8]) -> Result<&T>
// Returns Err if payload is too short or misaligned.
```

### Self-healing
```rust
cleanup_dead_nodes() -> CleanupReport
// CleanupReport { pub cleaned: usize, pub failed: usize }
```

## Patterns

### Publish every 1s (heartbeat pattern)
```rust
let publisher = SlicePublisher::for_type::<PulseSnapshotV1>(node, "/Pulse", 16)?;
loop {
    let snap = build_snapshot();
    let bytes = bytemuck::bytes_of(&snap);
    let mut sample = publisher.loan_slice(bytes.len())?;
    sample.payload_mut().copy_from_slice(bytes);
    sample.send()?;
    std::thread::sleep(Duration::from_secs(1));
}
```

### Subscribe and collect latest per source
```rust
let sub = SliceSubscriber::for_type_open::<PulseSnapshotV1>(node, "/Pulse")?
    .expect("no /Pulse publisher");
loop {
    if let Ok(Some(sample)) = sub.receive() {
        let snap: &PulseSnapshotV1 = validate_wire(sample.payload())?;
        // dedup by snap.source_id, keep latest
    }
}
```

## What goes in your Cargo.toml

```toml
[dependencies]
mana-bus = { path = "crates/core/mana-bus" }
```

Transitive: `mana-types`, `iceoryx2`, `bytemuck`.

## Integration example: the publisher inside mana-pulse

```rust
use mana_bus::{current_node, SlicePublisher};
use mana_types::pulse::{PulseSnapshotV1, PULSE_CURRENT_SCHEMA_VERSION};

fn publish_loop(service: &str) -> anyhow::Result<()> {
    let publisher = SlicePublisher::for_type::<PulseSnapshotV1>(
        current_node(), service, 16,
    )?;
    loop {
        let snap = mana_pulse::snapshot();
        let bytes = bytemuck::bytes_of(&snap);
        match publisher.loan_slice(bytes.len()) {
            Ok(mut sample) => {
                sample.payload_mut().copy_from_slice(bytes);
                sample.send()?;
            }
            Err(e) => tracing::warn!("pulse loan error: {e}"),
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}
```
