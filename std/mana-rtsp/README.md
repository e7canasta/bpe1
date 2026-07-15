# mana-rtsp

**RTSP video source infrastructure** — decode, session management, and reconnect logic for RTSP cameras.

## What's in here

| Module | Purpose |
|--------|---------|
| `config` | `VideoCodec`, `Decode`, `Transport` enums + `RtspSourceConfig` |
| `rtsp` | `RtspSource` facade implementing `FrameDecoder` |
| `rtsp::session` | DESCRIBE/SETUP/PLAY + frame pump loop |
| `rtsp::supervisor` | Background thread with jittered exponential backoff reconnect |
| `rtsp::slot` | Lock-free producer/consumer handoff (generation counter + `Notify`) |
| `rtsp::decode` | `VideoDecoder` trait + software/vaapi backends |
| `rtsp::h264` | Annex-B IDR detection |
| `rtsp::error_window` | Sliding-window error rate for transient/fatal classification |

## Dependencies

```
mana-video → retina → ffmpeg-next → tokio → tracing → serde
```

Zero deps on `mana-bus`, `mana-pulse`, or `mana-component`. This crate is pure RTSP decode infrastructure — the consumer (e.g. `mana-ingest`) wires it to the bus and observability layer.

## Build

```bash
cargo build -p mana-rtsp
cargo build -p mana-rtsp --features vaapi
cargo test -p mana-rtsp
cargo run -p mana-rtsp --example rtsp_probe -- rtsp://localhost:8554/stream
cargo doc -p mana-rtsp --open
```
