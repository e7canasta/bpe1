//! mana-rtsp/src/rtsp/supervisor.rs — Background thread + reconnect loop
//! =======================================================================
//! `connect` spawns the background thread that owns the (!Send) retina session.
//! The thread runs its own current-thread tokio runtime, supervises the RTSP
//! session, and reconnects transient failures with jittered exponential backoff.
//! Fatal failures (misconfiguration) stop the thread and surface the error to the
//! consumer. ADR-004: panic = "abort" — panics terminate the process; the
//! supervisor restarts the component.
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use super::session::{self, SessionError};
use super::slot::{RtspConnection, RtspSlot};
use crate::config::RtspSourceConfig;

/// Jittered exponential backoff capped at `max_s` seconds. Starts at 1s and
/// doubles after each failed attempt; [`reset`] returns to 1s after a clean run.
///
/// Each instance owns a **persistent** PRNG stream (`rng`), seeded distinctly
/// per backoff. Reseeding from the wall clock on every draw (the previous
/// design) would hand identical jitter to cameras that drop in the same clock
/// tick — exactly the simultaneous-NVR-drop case the jitter exists to spread —
/// so the stream must be per-instance and advance, not be re-derived from time.
struct Backoff {
    current_s: u64,
    max_s: u64,
    rng: u64,
}

impl Backoff {
    fn new(max_s: u64) -> Self {
        Self {
            current_s: 1,
            max_s: max_s.max(1),
            rng: seed_rng(),
        }
    }

    fn reset(&mut self) {
        self.current_s = 1;
    }

    /// Equal-jitter delay: half the window fixed, half random in `[0, window/2]`,
    /// then double the window (capped) for the next attempt. Jitter
    /// de-synchronises reconnects when many cameras drop at once, avoiding a
    /// thundering herd against the NVR/switch on recovery.
    fn next_delay(&mut self) -> Duration {
        let window_ms = self.current_s.saturating_mul(1000);
        let half = window_ms / 2;
        let delay_ms = half + self.jitter_below(half + 1);
        self.current_s = (self.current_s * 2).min(self.max_s);
        Duration::from_millis(delay_ms)
    }

    /// Advance this instance's PRNG and return a value in `[0, span)`.
    fn jitter_below(&mut self, span: u64) -> u64 {
        if span == 0 {
            return 0;
        }
        next_u64(&mut self.rng) % span
    }
}

/// SplitMix64 step: advance `state` and return the mixed output. Cheap,
/// dependency-free; adequate for backoff jitter (NOT security-sensitive).
fn next_u64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Seed a fresh PRNG stream. A process-wide counter mixed into the seed
/// guarantees **distinct** streams across concurrent `Backoff::new()` calls
/// even at an identical wall-clock reading — the property that actually spreads
/// a simultaneous multi-camera reconnect.
fn seed_rng() -> u64 {
    static SEED_COUNTER: AtomicU64 = AtomicU64::new(0);
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let n = SEED_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut s = t ^ n.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    // One step to decorrelate adjacent seeds into well-separated streams.
    next_u64(&mut s);
    s
}

/// Spawn the background RTSP thread and return handles for the shared slot,
/// thread join, and stop signal.
pub(crate) fn connect(cfg: &RtspSourceConfig) -> RtspConnection {
    // pixel_format is validated at config load (IngestConfig::validate); a parse
    // failure here is a broken invariant, not user error.
    let pf = mana_video::format::parse_pixel_format(&cfg.pixel_format)
        .map(|(pf, _)| pf)
        .expect("pixel_format validated at config load");

    let slot = Arc::new(RtspSlot::new(pf));

    let slot_bg = Arc::clone(&slot);
    let config = cfg.clone();
    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_flag_bg = Arc::clone(&stop_flag);

    let handle = std::thread::Builder::new()
        .name("rtsp-reconnect".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("build tokio runtime for rtsp thread");
            rt.block_on(async move {
                let mut backoff = Backoff::new(config.reconnect_backoff_max_secs);
                loop {
                    match session::run(&config, &slot_bg, &stop_flag_bg).await {
                        Ok(()) => {
                            tracing::warn!(uri = %config.uri, "RTSP stream ended — reconnecting");
                            backoff.reset();
                        }
                        Err(SessionError::Fatal(e)) => {
                            let msg = format!("RTSP fatal error (not retrying): {e:#}");
                            tracing::error!(uri = %config.uri, "{msg}");
                            slot_bg.set_error(msg);
                            break;
                        }
                        Err(SessionError::Transient(e)) => {
                            tracing::error!(error = %e, uri = %config.uri, "RTSP stream failed — reconnecting");
                        }
                    }

                    if stop_flag_bg.load(Ordering::Acquire) {
                        break;
                    }

                    let delay = backoff.next_delay();
                    tracing::debug!(delay_ms = delay.as_millis() as u64, uri = %config.uri, "RTSP backoff");
                    tokio::time::sleep(delay).await;
                }

                slot_bg.alive.store(false, Ordering::Release);
                slot_bg.notify.notify_one();
            });
        })
    .expect("spawn rtsp reconnect thread");

    RtspConnection {
        slot,
        thread: handle,
        stop_flag,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_stays_within_window_and_caps() {
        let mut b = Backoff::new(30);
        // 1s window → delay in [500ms, 1000ms].
        let d = b.next_delay();
        assert!(d >= Duration::from_millis(500) && d <= Duration::from_millis(1000));
        // Doubles each attempt; never exceeds the 30s cap window.
        for _ in 0..20 {
            let d = b.next_delay();
            assert!(d <= Duration::from_secs(30));
        }
        assert_eq!(b.current_s, 30);
    }

    #[test]
    fn backoff_reset_returns_to_one() {
        let mut b = Backoff::new(30);
        for _ in 0..5 {
            b.next_delay();
        }
        b.reset();
        let d = b.next_delay();
        assert!(d <= Duration::from_millis(1000));
    }

    #[test]
    fn jitter_below_is_bounded() {
        let mut b = Backoff::new(30);
        assert_eq!(b.jitter_below(0), 0);
        for _ in 0..100 {
            assert!(b.jitter_below(10) < 10);
        }
    }

    #[test]
    fn concurrent_backoffs_get_distinct_jitter_streams() {
        // Two backoffs created back-to-back (the simultaneous-NVR-drop case)
        // must not produce identical jitter sequences. With time-reseeding this
        // failed when both fell in the same clock tick; the per-instance stream
        // + process counter fixes it.
        let mut a = Backoff::new(30);
        let mut b = Backoff::new(30);
        let seq_a: Vec<u64> = (0..16).map(|_| a.jitter_below(1_000_000)).collect();
        let seq_b: Vec<u64> = (0..16).map(|_| b.jitter_below(1_000_000)).collect();
        assert_ne!(
            seq_a, seq_b,
            "distinct instances must yield distinct streams"
        );
    }
}
