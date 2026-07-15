# mana-registry — Canonical topic registry + static validation

Single source of truth for the mana topic model: config types, DAG-based
launch ordering, and pre-flight checks. Zero runtime dependencies — no
iceoryx2, no tokio, no bus.

## Why this crate exists

Every component in mana depends on configuration types (`LaunchConfig`,
`ComponentSpec`, `LifecycleConfig`). Every launcher needs to know in what
order to start components (topological sort). Every deploy needs
pre-flight validation (wiring, zones, cadence). This crate provides all
three with one dependency.

## Modules

| Module | Role | Key exports |
|--------|------|-------------|
| [`config`] | Parse launch TOML — flat or multi-stream, includes, groups | `LaunchConfig`, `ComponentSpec`, `NormalizedStream`, `LifecycleConfig` |
| [`topology`] | Parse `topics.toml`, compute topological launch order (Kahn) | `TopicEntry`, `topological_order`, `parse_registry`, `registry_path` |
| [`check`] | Static pre-flight validation — wiring, zones, cadence, env, attention | `CheckResult`, `run_all_checks` |

## Quick start

```rust
use mana_registry::{LaunchConfig, topological_order};

let cfg = LaunchConfig::from_file("dist/share/mana/launch/demo_minimal.toml")?;
let streams = cfg.normalized_streams();
for stream in &streams {
    let levels = topological_order(&stream.id, &stream.components, &registry)?;
    for (level, keys) in levels.iter().enumerate() {
        println!("level {level}: {:?}", keys);
    }
}
```

Run the example to see it in action:

```bash
cargo run --example inspect_topology
```

## Types reference

### `LaunchConfig`

Top-level TOML deserialization. Supports:
- **Single-stream** (legacy `[stream]` + `[components]`)
- **Multi-stream** (`[[streams]]` arrays with independent bus prefixes)
- **Groups** (`[[group]]` — named component sets with `order`
  overrides)
- **Includes** (`[[include]]` — merge external TOML, max depth 8)

### `NormalizedStream`

The resolved form of one stream after includes, group flattening, and
default-merging. Each stream has its own `bus_prefix`, `components` map,
and `lifecycle` config. This is what `topological_order()` consumes.

### `ComponentSpec`

One component in a launch TOML. Every field is optional with defaults:

| Field | Type | Default | Meaning |
|-------|------|---------|---------|
| `binary` | String | — | Binary name (must exist in `$PATH`) |
| `enabled` | bool | `true` | Whether to launch this component |
| `order` | u32 | — | Explicit ordering hint (0 = first) |
| `args` | `[String]` | `[]` | CLI arguments appended after `--config` |
| `consumes` | `[String]` | `[]` | Topics this component subscribes to |
| `publishes` | `[String]` | `[]` | Topics this component publishes |
| `section` | String | — | Named `[section]` in the TOML injected as `--config` content |
| `params` | table | — | Component-specific parameters under `[section]` |
| `cadence_hz` | f64 | — | Maximum expected cadence (validated by check) |
| `source_id` | u32 | — | Camera source identifier (0–N) |

### `topological_order()`

Kahn's algorithm over the topic DAG. Publishers must start before their
subscribers. Returns `Vec<Vec<String>>` — each inner vec is a set of
component keys that can launch concurrently (no data dependencies
between them). Runtime subscribers (`subscribers_runtime` in
`topics.toml`) are excluded from ordering — they handle late-join.

### `TopicEntry`

One row from `topics.toml`:

```rust
pub struct TopicEntry {
    pub name: String,
    pub publishers: Vec<String>,
    pub subscribers: Vec<String>,          // hard edges (ordering)
    pub subscribers_runtime: Vec<String>,  // soft edges (late-join)
    pub required: bool,
}
```

### `check::run_all_checks()`

Runs all 8 static validation checks against a parsed `LaunchConfig`:

1. **Streams** — duplicate bus_prefix, empty components
2. **Wiring** — every subscriber has a publisher
3. **Zones** — all referenced zone types are defined
4. **Cadence** — dwell time vs frame rate consistency
5. **Environment** — no hardcoded IPs, no `/tmp` paths
6. **Watcher** — external channel timeouts in valid range
7. **Expects-external** — every external channel has a publisher or runtime subscriber
8. **Attention** — no deaf states in the attention policy

Returns `CheckResult { errors, diagnostics }`. `has_errors()` gates the
launch; diagnostics are always informational.

## Design invariants

- **Zero runtime deps.** No iceoryx2, no tokio, no bus. Compiles on any
  host. Can run in CI, in a container build, or on a developer laptop
  without the mana runtime.
- **Config-es-política.** Every unit is physical (milliseconds, Hz), never
  frames. The TOML is the single source of truth.
- **Fail-visible.** Validation errors are human-readable strings
  identifying the stream, component, and the specific violation. No
  opaque codes or numeric IDs.
- **`deny_unknown_fields`** on every `#[derive(Deserialize)]` struct.
  A typo in a TOML key fails at parse time with the field name, not
  silently ignored.
