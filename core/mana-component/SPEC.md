# mana-component v0.1.0

Canonical component loop. Implement the `ManaComponent` trait, call `run()`.
You get observability, lifecycle, and graceful shutdown — no boilerplate.

## What it does

Every Mana process implements `ManaComponent` with three hooks:
`configure()` (parse config), `init()` (setup), `tick()` (one iteration).

Call `mana_component::run::<MyComponent>()` and the framework handles:
pulse init, SIGTERM, Tick guard, reconfigure, snapshot requests, and
final snapshot flush on exit.

## Quickstart

```rust
use mana_component::ManaComponent;

struct MyComponent { frames: mana_pulse::CounterHandle }

impl ManaComponent for MyComponent {
    const NAME: &'static str = "my-component";

    type Config = ();  // no config needed

    fn configure() -> anyhow::Result<((), String)> {
        Ok(((), "mana/Pulse".into()))
    }

    fn init(_node: &iceoryx2::node::Node<ipc::Service>, _config: ()) -> anyhow::Result<Self> {
        Ok(Self { frames: mana_pulse::counter("my.frames") })
    }

    fn tick(&mut self) -> anyhow::Result<bool> {
        let output = do_work();
        self.frames.inc();
        Ok(output.is_some())  // true → produced, false → idle
    }
}

fn main() -> anyhow::Result<()> {
    mana_component::run::<MyComponent>()
}
```

## Core concepts

### Three hooks, one life cycle

```
1. configure()  → parse CLI args, load config TOML, return (Config, bus_prefix)
                 This is the only hook allowed to fail before the component exists.
2. init(node, config)  → create publishers/subscribers, register pulse metrics.
                          Called after pulse is running and the node is created.
3. tick(&mut self) → Result<bool>  → one unit of work.
                                      true = produced fresh output (readiness)
                                      false = idle tick (no input available)
```

### The component owns its name
```rust
const NAME: &'static str = "ingest-cam4";
```
Used as `source_id` in `/Pulse` heartbeats. Displayed in `mana-node list`.
Supervisors key health state by this name. Must be stable across releases.

### tick() return value drives readiness
```rust
fn tick(&mut self) -> anyhow::Result<bool> {
    match self.source.next_frame() {
        Ok(frame) => { self.publish(frame); Ok(true) }
        Err(_) => Ok(false)  // no frame available — idle tick
    }
}
```
`true` = `Tick::produced()` fires, supervisor sees `ready=1`.
`false` = idle tick, liveness still fires (ping), but no readiness signal.

### configure() returns the bus prefix
```rust
fn configure() -> Result<(Self::Config, String)> {
    let args = parse_cli()?;
    let config: MyConfig = toml::from_str(&fs::read_to_string(&args.config)?)?;
    Ok((config, args.bus_prefix))  // e.g. "mana/Pulse"
}
```
The bus prefix determines the `/Pulse` service name.

## Internal design

If you're working ON mana-component, this section is for you.

### The `run()` loop

```text
run::<C>()
 ├─ C::configure()                         parse CLI + load TOML
 │   → (config, bus_prefix)
 ├─ install_signal_handlers()              SIGTERM/SIGINT → graceful_shutdown()
 ├─ mana_pulse::init(C::NAME, bus_prefix)  wire-ABI guard, registry, threads
 ├─ let node = mana_bus::current_node()    lazy OnceLock on first call
 ├─ C::init(&node, config)                 create publishers, register metrics
 │
 ├─ loop {
 │    if is_shutdown_requested() { break }
 │    if is_reconfigure_requested() {
 │        config = C::configure()?;        reload from disk
 │        clear_reconfigure();
 │    }
 │
 │    let tick = Tick::begin();
 │    match C::tick() {
 │        Ok(true)  → tick.produced()     readiness = true
 │        Ok(false) → (nothing)           idle tick, only liveness fires
 │        Err(e)    → tracing::error!     iteration failed, not fatal
 │    }
 │    // tick drops → main_loop_ping() always fires
 │ }
 │
 └─ // _pulse drops here → flush final snapshot → join threads → exit
```

### Handler integration

`graceful_shutdown()` sets the SHUTDOWN flag in `mana_pulse::publisher`.
The component's next `tick()` call skips work and the loop exits.
`PulseHandle` drops after the loop, flushing the final snapshot.

### Why configure/init/tick and not a single run()

The three-phase lifecycle separates concerns:
- `configure()`: pure config parsing — no side effects, no init. Can be
  called again on reconfigure without restarting.
- `init()`: setup that needs the bus and pulse running. Register metrics
  here so registration order is stable (consumers decode by index).
- `tick()`: pure work function. Returns `bool` instead of mutating a
  context — the framework owns the Tick guard, not the component.

### Why a trait and not a macro

A trait with three associated items (`NAME`, `Config`, and three fns) is
simpler to debug, document, and test than a `run_component!` macro.
Generic `run::<C>()` monomorphizes to one copy per component type —
negligible binary size impact.

### Trait
```rust
pub trait ManaComponent: Sized {
    const NAME: &'static str;
    type Config;

    fn configure() -> anyhow::Result<(Self::Config, String)>;
    fn init(node: &iceoryx2::node::Node<ipc::Service>, config: Self::Config) -> anyhow::Result<Self>;
    fn tick(&mut self) -> anyhow::Result<bool>;
}
```

### Entry point
```rust
pub fn run<C: ManaComponent>() -> anyhow::Result<()>;
```

## Patterns

### Component with TOML config
```rust
struct IngestComponent { source: RtspSource, frames: CounterHandle }

impl ManaComponent for IngestComponent {
    const NAME: &'static str = "ingest";
    type Config = IngestConfig;

    fn configure() -> anyhow::Result<(IngestConfig, String)> {
        let config: IngestConfig = toml::from_str(&fs::read_to_string("ingest.toml")?)?;
        Ok((config, "mana/Pulse".into()))
    }

    fn init(node: &Node, config: IngestConfig) -> anyhow::Result<Self> {
        let source = RtspSource::open(config.rtsp)?;
        Ok(Self {
            source,
            frames: mana_pulse::counter("ingest.frames"),
        })
    }

    fn tick(&mut self) -> anyhow::Result<bool> {
        match self.source.next_frame() {
            Ok(frame) => {
                publish(frame);
                self.frames.inc();
                Ok(true)
            }
            Err(_) => Ok(false),
        }
    }
}
```

### Component with no config
```rust
impl ManaComponent for StatelessComponent {
    const NAME: &'static str = "stateless";
    type Config = ();

    fn configure() -> anyhow::Result<((), String)> {
        Ok(((), "mana/Pulse".into()))
    }

    fn init(_node: &Node, _config: ()) -> anyhow::Result<Self> {
        Ok(Self)
    }

    fn tick(&mut self) -> anyhow::Result<bool> {
        Ok(true)  // always producing
    }
}
```

### Async component (don't use mana_component::run)
```rust
// For tokio-based components, manage the loop yourself:
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let _pulse = mana_pulse::init("async-component", "mana/Pulse");
    let frames = mana_pulse::counter("my.frames");

    loop {
        if mana_pulse::is_shutdown_requested() { break; }
        let mut tick = mana_pulse::Tick::begin();
        let output = async_source.next().await?;
        frames.inc();
        tick.produced();
    }
    Ok(())
}
```

## What goes in your Cargo.toml

```toml
[dependencies]
mana-component = { path = "crates/core/mana-component" }
```

Transitive: `mana-pulse`, `mana-bus`, `mana-types`, `iceoryx2`.

## Integration example: the full component lifecycle

```rust
use mana_component::ManaComponent;

struct MyComponent;

impl ManaComponent for MyComponent {
    const NAME: &'static str = "my-component";
    type Config = ();

    fn configure() -> anyhow::Result<((), String)> {
        Ok(((), "mana/Pulse".into()))
    }

    fn init(_node: &iceoryx2::node::Node<ipc::Service>, _config: ()) -> anyhow::Result<Self> {
        Ok(Self)
    }

    fn tick(&mut self) -> anyhow::Result<bool> {
        Ok(true)  // produced fresh output
    }
}

fn main() -> anyhow::Result<()> {
    // This single call handles:
    // - pulse init + wire-ABI check
    // - SIGTERM handler
    // - Tick guard every iteration
    // - Final pulse flush on exit
    mana_component::run::<MyComponent>()
}
```
