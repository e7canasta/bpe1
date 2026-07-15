//! mana-rtsp/src/rtsp/session.rs — RTSP session lifecycle + frame pump
//! =======================================================================
//! `run` drives one full RTSP session: it establishes the connection
//! (DESCRIBE/SETUP/PLAY) and then pumps demuxed frames through the decode
//! pipeline until the stream ends, a stop is requested, or the error rate
//! exceeds the threshold.
//!
//! Errors are classified [`SessionError::Transient`] (reconnect with backoff)
//! vs [`SessionError::Fatal`] (misconfiguration/environment — stop and surface
//! to the consumer). Most failures are network hiccups → transient by default;
//! only clear misconfigurations (bad URL, missing codec stream, missing HW) are
//! fatal so the supervisor doesn't retry them forever.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context;

use super::decode::DecodePipeline;
use super::error_window::ErrorWindow;
use super::h264::contains_idr;
use super::slot::RtspSlot;
use crate::config::RtspSourceConfig;
use crate::config::VideoCodec;

/// Outcome of a single RTSP session attempt.
pub(crate) enum SessionError {
    /// Recoverable — the supervisor reconnects with backoff.
    Transient(anyhow::Error),
    /// Unrecoverable (misconfiguration/environment) — the supervisor stops
    /// retrying and surfaces the error to the consumer.
    Fatal(anyhow::Error),
}

/// Default classification: anything not explicitly marked fatal is transient.
impl From<anyhow::Error> for SessionError {
    fn from(e: anyhow::Error) -> Self {
        Self::Transient(e)
    }
}

/// Mark a fallible step as fatal (won't be fixed by retrying).
trait Fatal<T> {
    fn fatal(self) -> Result<T, SessionError>;
}

impl<T> Fatal<T> for anyhow::Result<T> {
    fn fatal(self) -> Result<T, SessionError> {
        self.map_err(SessionError::Fatal)
    }
}

/// Run one RTSP session to completion (graceful end or stop signal).
pub(crate) async fn run(
    cfg: &RtspSourceConfig,
    slot: &RtspSlot,
    stop_flag: &AtomicBool,
) -> Result<(), SessionError> {
    let (demuxed, session_group) = establish(cfg, slot).await?;

    // pixel_format is validated at config load; treat a failure here as fatal
    // (broken invariant) rather than silently substituting RGB8.
    let (_pf, ff_pixel) = mana_video::format::parse_pixel_format(&cfg.pixel_format).fatal()?;
    // A missing codec or unavailable VA-API device won't appear by retrying.
    // H.265 fails here with a clear message until a VideoDecoder backend lands.
    let pipeline =
        DecodePipeline::new(cfg.decode, cfg.codec, ff_pixel, cfg.width, cfg.height).fatal()?;

    pump(demuxed, cfg, pipeline, slot, stop_flag).await?;

    let _ = tokio::time::timeout(Duration::from_secs(5), session_group.await_teardown()).await;
    Ok(())
}

/// Connect to the camera and return the demuxed stream plus the session group
/// (kept for graceful teardown).
async fn establish(
    cfg: &RtspSourceConfig,
    slot: &RtspSlot,
) -> Result<(retina::client::Demuxed, Arc<retina::client::SessionGroup>), SessionError> {
    use retina::client::{
        Credentials, PlayOptions, Session, SessionGroup, SessionOptions, SetupOptions,
    };
    use retina::codec::FrameFormat;

    ffmpeg_next::init().context("ffmpeg init")?;

    // A malformed URI is a configuration error — retrying won't fix it.
    let url = url::Url::parse(&cfg.uri)
        .context("invalid RTSP URL")
        .fatal()?;

    let creds = match (&cfg.username, &cfg.password) {
        (Some(u), p) => Some(Credentials {
            username: u.clone(),
            password: p.clone().unwrap_or_default(),
        }),
        _ => None,
    };

    let rtsp_transport = match cfg.transport {
        crate::config::Transport::Tcp => {
            retina::client::Transport::Tcp(retina::client::TcpTransportOptions::default())
        }
        crate::config::Transport::Udp => {
            retina::client::Transport::Udp(retina::client::UdpTransportOptions::default())
        }
    };

    let session_group = Arc::new(SessionGroup::default());

    let mut session = Session::describe(
        url,
        SessionOptions::default()
            .creds(creds)
            .session_group(Arc::clone(&session_group))
            .user_agent("mana-vision RTSP".to_owned()),
    )
    .await
    .context("RTSP DESCRIBE failed")?;

    let want = cfg.codec.sdp_encoding_name();
    // No matching stream in the SDP is a configuration/camera mismatch — fatal.
    let video_i = session
        .streams()
        .iter()
        .position(|s| s.media() == "video" && s.encoding_name().eq_ignore_ascii_case(want))
        .with_context(|| {
            format!(
                "no {} video stream found (SDP encoding_name={want})",
                cfg.codec.label()
            )
        })
        .fatal()?;

    if let Some(fps) = session.streams()[video_i].framerate() {
        // Sanity-check: valid camera FPS lives in [0.1, 120].
        // Values outside this range are almost certainly garbage from
        // a malformed SDP — treat as "unset" so the main loop caps at max_fps.
        if (0.1..=120.0).contains(&fps) {
            slot.store_fps(fps);
        } else {
            tracing::warn!(fps, "RTSP SDP reports implausible framerate — ignoring");
        }
    }

    session
        .setup(
            video_i,
            SetupOptions::default()
                .transport(rtsp_transport)
                .frame_format(FrameFormat::SIMPLE),
        )
        .await
        .context("RTSP SETUP failed")?;

    let demuxed = session
        .play(PlayOptions::default())
        .await
        .context("RTSP PLAY failed")?
        .demuxed()
        .context("demux failed")?;

    Ok((demuxed, session_group))
}

/// Pump demuxed frames through the decode pipeline until the stream ends or a
/// stop is requested. Returns `Err(Transient)` when the sliding error window
/// trips (the supervisor reconnects).
async fn pump(
    mut demuxed: retina::client::Demuxed,
    cfg: &RtspSourceConfig,
    mut pipeline: DecodePipeline,
    slot: &RtspSlot,
    stop_flag: &AtomicBool,
) -> Result<(), SessionError> {
    use futures::StreamExt;
    use retina::codec::CodecItem;

    let mut frame_count: u64 = 0;
    let mut err_window = ErrorWindow::new(cfg.error_window_size, cfg.error_window_threshold);
    // The decoder needs parameter sets before it can produce frames.
    // Until the first keyframe arrives, every packet may fail with
    // "non-existing PPS" — skip those errors so the window doesn't
    // trigger a reconnect before the stream even warms up.
    let mut warmup = true;

    loop {
        tokio::select! {
            item = demuxed.next() => {
                match item {
                    Some(Ok(CodecItem::VideoFrame(f))) => {
                        frame_count += 1;
                        let data = f.into_data();

                        // IDR scanner is Annex-B H.264-only; skip filter for H.265
                        // until an HEVC keyframe detector exists.
                        if cfg.iframes_only
                            && cfg.codec == VideoCodec::H264
                            && !contains_idr(&data)
                        {
                            continue;
                        }

                        let t0 = Instant::now();
                        let res = pipeline.feed(&data, frame_count, slot);
                        let decode_us = t0.elapsed().as_micros();
                        if decode_us > 50_000 {
                            tracing::debug!(decode_us, "slow decode detected");
                        }

                        if let Err(e) = res {
                            tracing::warn!(error = %e, "RTSP decode");
                            if !warmup && err_window.record(true) {
                                return Err(SessionError::Transient(anyhow::anyhow!(
                                    "too many decode errors in sliding window"
                                )));
                            }
                        } else {
                            warmup = false;
                            err_window.record(false);
                        }
                    }
                    Some(Ok(_)) => {} // skip non-video
                    Some(Err(e)) => {
                        let err_str = format!("{e}");
                        // A wrong-SSRC error means the server renegotiated or
                        // restarted the stream — it is a persistent state change,
                        // not a transient glitch. No amount of retrying individual
                        // packets will fix it; reconnect the full RTSP session
                        // immediately instead of accumulating ErrorWindow ticks.
                        if err_str.contains("wrong ssrc") {
                            tracing::warn!(
                                error = %err_str,
                                "RTSP SSRC changed (server renegotiated) — reconnecting immediately"
                            );
                            return Err(SessionError::Transient(anyhow::anyhow!(
                                "RTSP SSRC changed — reconnecting: {err_str}"
                            )));
                        }
                        tracing::warn!(error = %err_str, "RTSP stream error");
                        if err_window.record(true) {
                            return Err(SessionError::Transient(anyhow::anyhow!(
                                "RTSP stream errors exceeded threshold: {e}"
                            )));
                        }
                    }
                    None => {
                        break;
                    }
                }
            }
            _ = tokio::time::sleep(Duration::from_millis(200)) => {
                if stop_flag.load(Ordering::Acquire) {
                    tracing::info!("RTSP thread received stop signal");
                    break;
                }
            }
        }
    }

    Ok(())
}
