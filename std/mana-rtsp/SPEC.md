# mana-rtsp v0.1.0

RTSP stream decode: session management, H.264 software decode, VAAPI
hardware acceleration, per-stream health tracking.

## What it does

Opens RTSP connections to IP cameras, manages decode sessions, and
produces decoded frames via `mana_video::FrameDecoder`. Supports
software (FFmpeg) and hardware (VAAPI) decode backends.

## Quickstart

```rust
use mana_rtsp::{RtspSource, RtspSourceConfig, VideoCodec, Decode, Transport};

let config = RtspSourceConfig {
    url: "rtsp://192.168.1.100:554/stream".into(),
    video_codec: VideoCodec::H264,
    decode: Decode::Software,
    transport: Transport::Tcp,
};
let mut source = RtspSource::open(config)?;

loop {
    let frame = source.next_frame()?;
    // frame.width, frame.height, frame.data (NV12 pixels)
    process(&frame);
}
```

## Core concepts

### One RtspSource = one camera
`RtspSource::open()` connects to the RTSP URL, negotiates the codec,
and spawns a background decode thread. `next_frame()` blocks until a
decoded frame is available.

### Config decides codec + transport + backend
```rust
pub struct RtspSourceConfig {
    pub url: String,              // rtsp://...
    pub video_codec: VideoCodec,  // H264 | H265
    pub decode: Decode,           // Software | Vaapi
    pub transport: Transport,     // Tcp | Udp
}
```
These four fields are always decided together per camera. No partial
config — either all present or `open()` fails.

### Decode backends implement FrameDecoder
Both the software and VAAPI paths implement `mana_video::FrameDecoder`.
The trait is the boundary: everything above `mana-rtsp` only sees
`next_frame() -> DecodedFrame`, regardless of decode backend.

### Per-session health is public, not published
```rust
source.frames_dropped();   // incremented on decode failure
source.reclaim_pixels();   // VAAPI surface reclaim diagnostic
```
These are getters. The component wrapping `mana-rtsp` (typically
`mana-ingest`) publishes them via `mana_pulse::counter()`.

## API reference

### Opening and reading
```rust
RtspSource::open(config: RtspSourceConfig) -> anyhow::Result<Self>
source.next_frame() -> anyhow::Result<DecodedFrame>
```

### Diagnostics
```rust
source.frames_dropped() -> u64       // monotonic, per-session
source.reclaim_pixels() -> u64       // VAAPI diagnostic
```

### Config types
```rust
enum VideoCodec { H264, H265 }
enum Decode { Software, Vaapi }
enum Transport { Tcp, Udp }
```

### Internal modules (for diagnostics/debugging)
```rust
mod session;     // RTSP session lifecycle
mod supervisor;  // decode health tracking (per-stream)
mod slot;        // frame slot for producer/consumer handoff
mod decode;      // decode backend dispatch
mod h264;        // H.264-specific helpers
mod vaapi;       // VAAPI FFI (contains unsafe blocks)
```

## Patterns

### Periodic health check with diagnostics
```rust
let mut source = RtspSource::open(config)?;
loop {
    let frame = source.next_frame()?;
    publish(frame);
    // Check health every 100 frames
    if frame_count % 100 == 0 {
        tracing::info!(dropped = source.frames_dropped(), "rtsp health");
    }
}
```

### Using both software and hardware backends on the same host
```rust
// Camera 1: software decode
let sw = RtspSource::open(RtspSourceConfig {
    decode: Decode::Software, ..
})?;

// Camera 2: VAAPI (shared /dev/dri/renderD128)
let hw = RtspSource::open(RtspSourceConfig {
    decode: Decode::Vaapi, ..
})?;

// Each source runs its own decode thread. No shared state.
```

## What goes in your Cargo.toml

```toml
[dependencies]
mana-rtsp = { path = "crates/std/mana-rtsp" }
```

Transitive: `mana-video`, `mana-types`, `ffmpeg-next`, `retina`, `url`.

No iceoryx2. No mana-pulse. No mana-bus. This crate is pure ingest.

## Integration example: wrapped by mana-ingest

```rust
use mana_rtsp::{RtspSource, RtspSourceConfig, VideoCodec, Decode, Transport};
use mana_pulse;

let _pulse = mana_pulse::init("ingest-cam4", "mana/Pulse");
let frames_in = mana_pulse::counter("ingest.frames");
let dropped = mana_pulse::counter("ingest.dropped");

let config = RtspSourceConfig {
    url: config_url,
    video_codec: VideoCodec::H264,
    decode: Decode::Vaapi,
    transport: Transport::Tcp,
};
let mut source = RtspSource::open(config)?;

loop {
    let mut tick = mana_pulse::Tick::begin();
    if mana_pulse::is_shutdown_requested() { break; }

    match source.next_frame() {
        Ok(frame) => {
            publish_on_bus(frame);
            frames_in.inc();
            tick.produced();
        }
        Err(e) => {
            tracing::warn!(error = %e, "decode error");
            dropped.inc();
        }
    }
}
```
