# mana-metrics v0.1.0

Zero-dependency metrics primitives: counters, histograms, readiness.

## What it does

Atomic counters. Atomic histograms (sum/count/min/max). A freshness-based
readiness state machine. All pure `std`. No bus, no pulse, no iceoryx2.

## Quickstart

```rust
use mana_metrics::{Counter, Histogram, Readiness};

let frames = Counter::new("myapp.frames").into_handle();
frames.inc();
frames.add(10);
assert_eq!(frames.get(), 11);
assert_eq!(frames.label(), "myapp.frames");

let latency = Histogram::new("myapp.latency_us").into_handle();
latency.observe(1_200);
latency.observe(800);
assert_eq!(latency.count(), 2);
assert_eq!(latency.sum(), 2_000);
assert_eq!(latency.min(), 800);
assert_eq!(latency.max(), 1_200);

let r = Readiness::new();
assert!(r.is_ready());  // pre-loop — reports ready
r.main_loop_ping();
r.mark_produced();
assert!(r.is_ready());  // alive + producing
```

## Core concepts

### CounterHandle is an Arc, not a global
You create a `Counter`, convert it to a `CounterHandle` with `into_handle()`,
and clone the handle wherever you need it. The underlying `AtomicU64` is
shared. `inc()` is a single `Relaxed` atomic — ~10 ns.

### Histogram min starts at u64::MAX
An unobserved histogram reports `min() == u64::MAX`. The first observation
sets the real minimum. This lets you distinguish "never observed" from
"observed a genuine 0". Always check `count() > 0` before displaying
min/max to users.

### Readiness is a freshness window, not a flag
`is_ready()` returns true if BOTH `main_loop_ping()` and `mark_produced()`
happened within their respective windows (default 5s each). This is
oscillation-immune: a bursty component that publishes once per frame but
idles between publishes stays ready.

## API reference

### Creating metrics

```rust
let c = Counter::new("label");
let h: CounterHandle = c.into_handle();   // consume, get shared handle

let h = Histogram::new("label");
let hh: HistogramHandle = h.into_handle();
```

### Writing (hot path — Relaxed atomics)

```rust
handle.inc();                    // increment by 1
handle.add(n);                   // increment by n
histogram.observe(value_ns);     // record observation
```

### Reading

```rust
handle.get();                    // current value
handle.label();                  // &'static str
histogram.count();
histogram.sum();
histogram.min();                 // u64::MAX if unobserved
histogram.max();                 // 0 if unobserved
histogram.label();
```

### Readiness

```rust
let r = Readiness::new();        // 5s windows
r.main_loop_ping();              // "my loop is running"
r.mark_produced();               // "I published output"
r.is_ready();                    // both signals fresh
r.set_main_loop_timeout_secs(10);
r.set_readiness_timeout_secs(15);
```

### Lock-free atomic helpers

```rust
use mana_metrics::histogram::{atomic_fetch_min_relaxed, atomic_fetch_max_relaxed};
atomic_fetch_min_relaxed(&some_atomic, candidate);
```

## Patterns

### Track decode latency and frame count locally

```rust
use mana_metrics::{Counter, Histogram};

struct MyDecoder {
    frames: CounterHandle,
    decode_us: HistogramHandle,
}

impl MyDecoder {
    fn new() -> Self {
        Self {
            frames: Counter::new("decoder.frames").into_handle(),
            decode_us: Histogram::new("decoder.us").into_handle(),
        }
    }

    fn decode(&mut self, data: &[u8]) -> Vec<u8> {
        let start = std::time::Instant::now();
        let result = self.do_decode(data);
        self.frames.inc();
        self.decode_us.observe(start.elapsed().as_micros() as u64);
        result
    }
}
```

### Use readiness in a custom loop

```rust
let r = Readiness::new();
r.set_main_loop_timeout_secs(30);  // long compute cycles

loop {
    let work_done = do_expensive_computation();
    r.main_loop_ping();
    if work_done {
        r.mark_produced();
    }
    // downstream checks r.is_ready() to detect stalls
}
```

### Clone handles for multi-threaded access

```rust
let counter = Counter::new("shared").into_handle();
let c2 = counter.clone();
std::thread::spawn(move || { c2.inc(); });
counter.inc();
// both threads write to the same AtomicU64
```

## What goes in your Cargo.toml

```toml
[dependencies]
mana-metrics = { path = "crates/std/mana-metrics" }
```

That's it. Zero transitive Mana dependencies. `mana-metrics` only depends on `std`.

## Integration with mana-pulse

`mana-metrics` is the mechanism. `mana-pulse` layers policy on top:

```rust
// mana-pulse wraps mana-metrics with a global registry:
let _pulse = mana_pulse::init("my-component", "mana/Pulse");
let frames = mana_pulse::counter("myapp.frames");  // → CounterHandle
frames.inc();
// Now appears on /Pulse. If you skip init(), the handle works locally.
```
