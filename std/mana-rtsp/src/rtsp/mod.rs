//! mana-rtsp/src/rtsp/ — RTSP source via retina + ffmpeg decode
//! =======================================================================
//! Architecture: A background thread owns the retina Session (which is !Send)
//! and runs its own tokio current-thread runtime. Decoded frames are placed in
//! a shared slot that the main thread reads via async Notify.
//!
//! Module layout:
//!   slot          — RtspSlot producer/consumer handoff + FrameSink trait
//!   supervisor    — connect(): background thread, reconnect/backoff, panic
//!   session       — establish() + pump(): one RTSP session lifecycle
//!   decode        — VideoDecoder backends (software/vaapi) + scale pipeline
//!   h264          — Annex-B IDR detection (H.264 only)
//!   error_window  — sliding-window error rate
//!
//! This module exposes the `RtspSource` facade implementing `FrameDecoder`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use mana_types::frame::PixelFormat;
use mana_video::{DecodedFrame, FrameDecoderError};

use crate::config::RtspSourceConfig;
use slot::RtspSlot;

pub mod decode;
mod error_window;
pub mod h264;
mod session;
mod slot;
mod supervisor;

/// Sliding-window observation count for decode/stream errors before reconnect.
pub const DECODE_ERROR_WINDOW: usize = 128;
/// Error count that must be *exceeded* to trip reconnect.
pub const DECODE_ERROR_THRESHOLD: u32 = 25;
/// Seconds without a frame before consumer `next_frame` times out.
pub const FRAME_NOTIFY_TIMEOUT_SECS: u64 = 30;
/// Default consumer notify timeout.
pub const FRAME_NOTIFY_TIMEOUT: Duration = Duration::from_secs(FRAME_NOTIFY_TIMEOUT_SECS);
/// Cap for jittered exponential reconnect backoff (seconds).
pub const RECONNECT_BACKOFF_MAX_SECS: u64 = 30;

/// RTSP video source implementing [`FrameDecoder`](mana_video::FrameDecoder).
///
/// Created via [`RtspSource::new`] with an [`RtspSourceConfig`]. Spawns a
/// background thread that owns the `!Send` retina session and decodes frames
/// into a shared slot. The main thread reads frames from the slot via async
/// `Notify` — no lock contention in the hot path.
///
/// # Lifecycle
///
/// ```text
/// RtspSource::new(cfg)
///   └─ supervisor::connect(cfg) → spawns reconnect thread
///        └─ session::run() → DESCRIBE / SETUP / PLAY / pump
///             └─ pump: demux → decode → pack → slot
///
/// consumer calls next_frame().await  ←─ reads from slot via Notify
/// consumer calls reclaim_pixels(buf) ←─ returns buffer to pool
/// ```
///
/// On [`Drop`], signals the background thread to stop and joins it.
pub struct RtspSource {
    pub(crate) slot: Arc<RtspSlot>,
    stop_flag: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    last_generation: u64,
    width: u32,
    height: u32,
    pixel_format: PixelFormat,
    notify_timeout: Duration,
}

impl Drop for RtspSource {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        self.slot.notify.notify_one();
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl RtspSource {
    pub fn new(cfg: &RtspSourceConfig) -> Self {
        // pixel_format is validated at config load (IngestConfig::validate), so
        // a parse failure here is a broken invariant, not user error.
        let pf = mana_video::format::parse_pixel_format(&cfg.pixel_format)
            .map(|(pf, _)| pf)
            .expect("pixel_format validated at config load");

        let conn = supervisor::connect(cfg);
        let notify_timeout = Duration::from_secs(cfg.notify_timeout_secs.max(1));

        Self {
            slot: conn.slot,
            stop_flag: conn.stop_flag,
            thread: Some(conn.thread),
            last_generation: 0,
            width: cfg.width,
            height: cfg.height,
            pixel_format: pf,
            notify_timeout,
        }
    }
}

impl mana_video::FrameDecoder for RtspSource {
    async fn next_frame(&mut self) -> Result<DecodedFrame, FrameDecoderError> {
        loop {
            if let Some(err) = slot::lock_recover(&self.slot.error, "error").take() {
                return Err(FrameDecoderError::Rtsp(err));
            }
            if !self.slot.alive.load(Ordering::Acquire) {
                return Err(FrameDecoderError::EndOfStream);
            }

            let gen = self.slot.generation.load(Ordering::Acquire);
            if gen > self.last_generation {
                let mut guard = slot::lock_recover(&self.slot.data, "data");
                if let Some((header, pixels)) = guard.take() {
                    self.last_generation = gen;
                    return Ok(DecodedFrame { header, pixels });
                }
            }

            match tokio::time::timeout(self.notify_timeout, self.slot.notify.notified()).await {
                Ok(()) => {}
                Err(_elapsed) => {
                    return Err(FrameDecoderError::Rtsp(format!(
                        "connection timeout — no frame received for {}s",
                        self.notify_timeout.as_secs()
                    )));
                }
            }
        }
    }

    fn width(&self) -> u32 {
        self.width
    }
    fn height(&self) -> u32 {
        self.height
    }
    fn pixel_format(&self) -> PixelFormat {
        self.pixel_format
    }
    fn fps(&self) -> u32 {
        self.slot.load_fps()
    }
}

impl RtspSource {
    /// Return a frame's pixel buffer to the RTSP slot's pool for reuse.
    pub fn reclaim_pixels(&mut self, pixels: Vec<u8>) {
        self.slot.buf_pool.release(pixels);
    }

    /// Frames produced but overwritten before the consumer read them —
    /// the producer outpaced the consumer (backpressure / starved main loop).
    pub fn frames_dropped(&self) -> u64 {
        self.slot.frames_dropped.load(Ordering::Relaxed)
    }
}
