# mana-video v0.1.0

Frame decode contract, pixel format utilities, and zero-alloc buffer pool.

## What it does

Defines the `FrameDecoder` trait — every video source implements it.
Provides `BufferPool` (reuse `Vec<u8>` allocations across frames) and
pixel format helpers (`parse_pixel_format`, `pack_frame_into`).

## Quickstart

```rust
use mana_video::buffer_pool::BufferPool;

let pool = BufferPool::new(4);
let mut buf = pool.acquire();
buf.extend_from_slice(frame_data);
// ... ship buf to consumer ...
pool.release(buf);
// Next acquire() reuses the Vec capacity — zero alloc after warm-up.
```

## Core concepts

### FrameDecoder is the extension point
```rust
pub trait FrameDecoder {
    fn decode(&mut self) -> anyhow::Result<DecodedFrame>;
    fn pixel_format(&self) -> PixelFormat;
}
```
Implement this trait to add a new video source. `mana-rtsp` implements
it for RTSP streams. A future `mana-csi` would implement it for MIPI.

### BufferPool eliminates alloc churn
Decode threads acquire a buffer, fill it, ship it. The consumer releases
it back. After the first N frames (where N = pool capacity), `acquire()`
reuses existing `Vec` capacity — zero malloc.

```rust
let pool = BufferPool::new(2);
for _ in 0..100 {
    let mut buf = pool.acquire();
    // ... fill buf ...
    pool.release(buf);
}
// Frames 3..100 reuse the same two Vec allocations.
```

### pack_frame_into handles stride
Cameras often pad rows (`stride > width * bytes_per_pixel`).
`pack_frame_into` copies only the valid pixels into a contiguous
destination, skipping padding bytes.

## API reference

### FrameDecoder trait
```rust
pub trait FrameDecoder {
    fn decode(&mut self) -> anyhow::Result<DecodedFrame>;
    fn pixel_format(&self) -> PixelFormat;
}

pub struct DecodedFrame {
    pub data: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub pixel_format: PixelFormat,
}
```

### BufferPool
```rust
BufferPool::new(max_buffers: usize) -> Self
pool.acquire() -> Vec<u8>     // reuse or allocate
pool.release(buf: Vec<u8>)    // return to pool
```

### Pixel format utilities
```rust
parse_pixel_format(name: &str) -> Option<PixelFormat>
pack_frame_into(dst: &mut [u8], frame: &DecodedFrame)
```

## Patterns

### Implement FrameDecoder for a file source
```rust
struct FileDecoder { reader: BufReader<File>, fmt: PixelFormat }
impl FrameDecoder for FileDecoder {
    fn decode(&mut self) -> anyhow::Result<DecodedFrame> { ... }
    fn pixel_format(&self) -> PixelFormat { self.fmt }
}
```

### Use BufferPool with a decode thread
```rust
let pool = BufferPool::new(2);
loop {
    let mut buf = pool.acquire();
    let frame = decoder.decode()?;
    buf.clear();
    buf.extend_from_slice(&frame.data);
    publish(frame.width, frame.height, &buf);
    pool.release(buf);
}
```

## What goes in your Cargo.toml

```toml
[dependencies]
mana-video = { path = "crates/std/mana-video" }
```

Transitive: `mana-types`, `ffmpeg-next`.

## Integration example: consumed by mana-rtsp

```rust
use mana_video::{FrameDecoder, DecodedFrame, PixelFormat};
use mana_video::buffer_pool::BufferPool;

// mana-rtsp implements FrameDecoder for RTSP streams:
struct RtspDecoder { session: Session, pool: BufferPool, ... }
impl FrameDecoder for RtspDecoder {
    fn decode(&mut self) -> anyhow::Result<DecodedFrame> {
        let mut buf = self.pool.acquire();
        // ... read from RTSP session, decode H.264 ...
        Ok(DecodedFrame { data: buf, ... })
    }
    fn pixel_format(&self) -> PixelFormat { PixelFormat::NV12 }
}
```
