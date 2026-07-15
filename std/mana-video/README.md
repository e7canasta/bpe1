# mana-video

**Video decoding commons** — shared by `mana-rtsp`, `mana-ingest`, and `mana-bag`.

## What's in here

| Module | Purpose |
|--------|---------|
| `FrameDecoder` trait | Contract for all video frame sources |
| `BufferPool` | Reusable `Vec<u8>` pool to eliminate per-frame alloc churn |
| `format` | `parse_pixel_format` (TOML → ffmpeg) + `pack_frame_into` (stride strip) |
| `raw` | `RawFrameReader` — reads pre-decoded `.raw` files from disk |

## Dependencies

```
mana-types → ffmpeg-next → tracing → tokio
```

Zero deps on `mana-bus`, `mana-pulse`, `mana-component`, or `mana-rtsp`. This crate is the bottom of the video dependency stack — it depends on `mana-types` (uapi) and ffmpeg, nothing else from the Mana workspace.

## Build

```bash
cargo build -p mana-video
cargo test -p mana-video
cargo run -p mana-video --example pack_stride
cargo doc -p mana-video --open
```
