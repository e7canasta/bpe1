//! mana-rtsp — RTSP video source infrastructure
//! ================================================
//! Decode, session management, and reconnect logic for RTSP cameras.
//! Implements [`mana_video::FrameDecoder`] via [`rtsp::RtspSource`].
//!
//! # Architecture
//!
//! ```text
//!  RtspSource::new(cfg)                     consumer calls next_frame().await
//!        │                                          ▲
//!        ▼                                          │
//!  ┌─────────────────────────────────┐    ┌────────────────────┐
//!  │ background thread (reconnect)   │    │  main thread       │
//!  │  session::run()                 │    │  reads from slot   │
//!  │   ├─ DESCRIBE / SETUP / PLAY    │───▶│  via async Notify  │
//!  │   ├─ demux → decode → pack      │    └────────────────────┘
//!  │   └─ store → slot               │
//!  └─────────────────────────────────┘
//! ```
//!
//! # Public API
//!
//! | Module | Purpose | Key types |
//! |--------|---------|-----------|
//! | [`config`] | Codec, decode backend, transport enums | `VideoCodec`, `Decode`, `Transport` |
//! | [`rtsp`] | RTSP source facade + public utilities | `RtspSource`, `contains_idr()` |
//! | [`rtsp::decode`] | Video decoder backends | `VideoDecoder` trait |
//! | [`rtsp::h264`] | H.264 Annex-B bitstream inspection | `contains_idr()` |
//!
//! Internal modules (`session`, `supervisor`, `slot`, `error_window`) are
//! sealed — consumers interact exclusively through [`RtspSource`].
//!
//! # Quick example
//!
//! ```ignore
//! use mana_rtsp::{RtspSourceConfig, Transport, Decode, VideoCodec};
//! use mana_video::FrameDecoder;
//!
//! let cfg = RtspSourceConfig {
//!     uri: "rtsp://camera:554/stream".into(),
//!     width: 1920, height: 1080,
//!     pixel_format: "RGB8".into(),
//!     transport: Transport::Tcp,
//!     decode: Decode::Software,
//!     codec: VideoCodec::H264,
//!     iframes_only: false,
//!     username: None,
//!     password: None,
//!     error_window_size: 128,
//!     error_window_threshold: 25,
//!     notify_timeout_secs: 30,
//!     reconnect_backoff_max_secs: 30,
//! };
//! let mut src = RtspSource::new(&cfg);
//! let frame = src.next_frame().await?;
//! ```
//!
//! For probing a camera URL without decoding: `cargo run -p mana-rtsp --example rtsp_probe`.
//! For a full ingest pipeline (publish to iceoryx2), see `mana-ingest`.
//!
//! # Dependencies
//!
//! `mana-video` → `retina` → `ffmpeg-next` → `tokio` → `tracing` → `serde`.
//! Zero deps on `mana-bus`, `mana-pulse`, or `mana-component`.

pub mod config;
pub mod rtsp;

pub use config::{Decode, RtspSourceConfig, Transport, VideoCodec};
