//! Fail-visible degradation emitter
//! ===============================================
//!
//! SafetyHandle owns the /Health/degraded publisher lifecycle. It spawns
//! a background thread that owns the iceoryx2 publisher (which is !Sync —
//! it contains UnsafeCell types). emit() sends a DegradedV1 over an mpsc
//! channel; the background thread serializes and publishes with explicit
//! reliable QoS.
//!
//! This crate is intentionally separate from mana-pulse and mana-component:
//! it depends only on mana-bus + mana-types and can be used from any crate
//! in the alarm path without pulling in the engine stack.
//!
//! Architecture:
//!   SafetyHandle::new(source_id, prefix) → spawns publisher thread
//!   handle.emit(reason, severity, detail) → fire-and-forget
//!   handle.shutdown() / Drop → joins the thread
//!
//! Composability: multiple SafetyHandles can coexist in the same process,
//! each with its own source_id. This is the canonical pattern for
//! multi-tenant processes where several components share an address space.
//!
//! Safety class: C (IEC 62304) — if this crate fails, degradation signals
//! are lost, masking system failures from operators.

#![forbid(unsafe_code)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use mana_bus::{QosProfile, SlicePublisher};
use mana_types::degraded::DegradedV1;

// ── Severity re-export ────────────────────────────────────

/// Severity levels for degradation signals published on `/Health/degraded`.
///
/// Mirrors the IEC 62304 severity classification for software items
/// in a medical device context.
pub mod severity {
    /// Informational: non-safety-affecting condition.
    pub const INFO: u8 = 0;
    /// Degraded: safety function reduced but still available.
    pub const DEGRADED: u8 = 1;
    /// Critical: safety function lost — operator MUST intervene.
    pub const CRITICAL: u8 = 2;
}

// ── Reason codes re-export ────────────────────────────────

pub use mana_types::degraded::reason;

// ── Internal message ──────────────────────────────────────

struct Message {
    reason: u32,
    severity: u8,
    detail: String,
}

// ── QoS profile for /Health/degraded ──────────────────────
//
// Small history so a late-joining consumer (recorder, dashboard) sees the most
// recent degradation state. The default (no profile) is also acceptable — this
// is a belt-and-suspenders setting.

fn degraded_qos() -> QosProfile {
    QosProfile {
        history_size: Some(3),
        ..QosProfile::DEFAULT
    }
}

// ── SafetyHandle ──────────────────────────────────────────

/// Owns the lifecycle of a /Health/degraded publisher. Spawned by
/// [`SafetyHandle::new()`] and shut down via [`shutdown()`](SafetyHandle::shutdown())
/// or `Drop`.
///
/// The inner state is a channel `Sender` + a `JoinHandle` for the
/// background publisher thread. `emit()` sends on the channel; the
/// thread dequeues and publishes with reliable QoS.
///
/// For CRITICAL severity, a dedicated slot (`last_critical`) holds the
/// most recent CRITICAL message. When the channel is full, CRITICAL
/// messages overwrite this slot instead of being silently dropped. The
/// publisher thread drains the slot immediately after each channel recv
/// — guaranteeing that under backpressure (tormenta de degradaciones),
/// the last CRITICAL always reaches the bus. This closes F2.
///
/// # Invariants
///
/// - **`connected` transitions `true → false` exactly once** (monotonic). It
///   is never reset to `true`. A caller observing `is_alive() == false` knows
///   the publisher thread is permanently dead — no recovery path exists.
/// - **The Acquire/Release pair on `connected` is mandatory.** `is_alive()`
///   uses `Acquire`; the publisher thread's `Guard` and `emit()`'s
///   `Disconnected` path use `Release`. Changing either `Ordering` without
///   changing the other breaks the happens-before relationship between the
///   thread exit and the caller's observation.
/// - **`shutdown()` and `Drop` are idempotent.** Calling `shutdown()` twice
///   or dropping a shut-down handle must not panic or double-join. This is
///   enforced by `Option::take()` on the `JoinHandle`.
pub struct SafetyHandle {
    sender: Option<SyncSender<Message>>,
    thread: Option<JoinHandle<()>>,
    last_critical: Option<Arc<Mutex<Option<Message>>>>,
    /// Set to `false` when the publisher thread dies (receiver disconnected).
    /// Consumers read this via [`is_alive()`](SafetyHandle::is_alive) to detect
    /// silent degradation signal loss — a dead publisher means all subsequent
    /// `emit()` calls are no-ops. The flag is never reset (once dead, stays dead).
    connected: Arc<AtomicBool>,
}

impl SafetyHandle {
    /// Create a new safety emitter and spawn the background publisher
    /// thread for `{prefix}/Health/degraded`. Returns an error if the
    /// iceoryx2 publisher cannot be created.
    ///
    /// # Arguments
    /// * `source_id` — component name (max 31 bytes, truncated)
    /// * `prefix` — bus prefix (e.g. `"mana"`)
    pub fn new(source_id: &str, prefix: &str) -> anyhow::Result<Self> {
        let mut sid = [0u8; 32];
        let src = source_id.as_bytes();
        let len = src.len().min(31);
        sid[..len].copy_from_slice(&src[..len]);

        let (tx, rx) = mpsc::sync_channel::<Message>(64);
        let critical_slot = Arc::new(Mutex::new(None::<Message>));
        let connected = Arc::new(AtomicBool::new(true));

        let pfx = prefix.to_string();
        let slot = Arc::clone(&critical_slot);
        let alive = Arc::clone(&connected);
        let handle = thread::Builder::new()
            .name("mana-safety".into())
            .spawn(move || publisher_loop(pfx, sid, rx, slot, alive))
            .map_err(|e| anyhow::anyhow!("mana-safety: thread spawn failed: {e}"))?;

        tracing::info!(%source_id, %prefix, "mana-safety: SafetyHandle created");
        Ok(Self {
            sender: Some(tx),
            thread: Some(handle),
            last_critical: Some(critical_slot),
            connected,
        })
    }

    /// Emit a degradation signal on `{prefix}/Health/degraded`.
    ///
    /// Fire-and-forget — if the publisher thread has died, traces an
    /// error and returns silently. Callable from any thread.
    pub fn emit(&self, reason: u32, severity: u8, detail: &str) {
        let tx = match &self.sender {
            Some(s) => s,
            None => {
                tracing::warn!("mana-safety: emit on shut-down handle — signal lost");
                return;
            }
        };

        let msg = Message {
            reason,
            severity,
            detail: detail.to_string(),
        };

        match tx.try_send(msg) {
            Ok(()) => {}
            Err(TrySendError::Full(msg)) => {
                if severity == severity::CRITICAL {
                    // Dedicated slot: CRITICAL messages are never silently
                    // dropped. When the channel is full (backpressure from a
                    // storm of INFO/DEGRADED), overwrite the last_critical
                    // slot. The publisher thread drains this slot after every
                    // channel recv, guaranteeing the last CRITICAL always
                    // reaches the bus.
                    //
                    // Poison recovery: if the publisher thread panicked while
                    // holding the lock, recover the guard — a poisoned mutex
                    // in the safety path is exactly when you need the signal most.
                    if let Some(ref slot) = self.last_critical {
                        let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
                        *guard = Some(msg);
                    }
                    tracing::warn!(
                        reason,
                        severity,
                        "mana-safety: channel full — CRITICAL stored in dedicated slot"
                    );
                } else {
                    tracing::warn!(
                        reason,
                        severity,
                        "mana-safety: channel full (backpressure) — degradation signal dropped. \
                         Consider increasing channel capacity or investigating backpressure."
                    );
                }
            }
            Err(TrySendError::Disconnected(_)) => {
                self.connected.store(false, Ordering::Release);
                tracing::error!(
                    reason,
                    severity,
                    "mana-safety: publisher thread has died — FAIL-VISIBLE CRITICAL \
                     (all subsequent emit() calls are silent no-ops)"
                );
            }
        }
    }

    /// Returns `false` if the publisher thread has died (receiver disconnected)
    /// and all subsequent `emit()` calls are silent no-ops. Use this in the
    /// component's safe-state report so the operator knows degradation signals
    /// are no longer reaching the bus.
    pub fn is_alive(&self) -> bool {
        self.connected.load(Ordering::Acquire)
    }

    /// Shut down the safety subsystem. Drops the channel sender, causing
    /// the background publisher thread to exit. Blocks until the thread
    /// joins. Subsequent `emit()` calls become no-ops.
    pub fn shutdown(&mut self) {
        // Drop sender first — closes the channel, unblocks recv().
        self.sender = None;

        if let Some(handle) = self.thread.take() {
            // Wait up to 2 s for the thread to drain and exit. If it's stuck
            // (e.g., iceoryx2 send blocks), don't block the caller's shutdown
            // indefinitely — a crate whose job is to report failures must not
            // itself become a failure point on shutdown.
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            loop {
                if handle.is_finished() {
                    let _ = handle.join();
                    tracing::info!("mana-safety: publisher thread joined");
                    break;
                }
                if std::time::Instant::now() >= deadline {
                    tracing::warn!(
                        "mana-safety: publisher thread did not exit within 2 s — \
                         abandoning join (thread may linger until process exit)"
                    );
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

impl Drop for SafetyHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// ── Background publisher thread ───────────────────────────

fn publisher_loop(
    prefix: String,
    source_id: [u8; 32],
    rx: mpsc::Receiver<Message>,
    last_critical: Arc<Mutex<Option<Message>>>,
    connected: Arc<AtomicBool>,
) {
    // Signal death when this function returns for any reason — the publisher
    // thread exiting means DegradedV1 signals will no longer reach the bus.
    // The `connected` guard surfaces this to callers via `is_alive()`.
    struct Guard(Arc<AtomicBool>);
    impl Drop for Guard {
        fn drop(&mut self) {
            self.0.store(false, Ordering::Release);
        }
    }
    let _guard = Guard(connected);
    let topic = format!("{prefix}/Health/degraded");

    let publisher = match SlicePublisher::for_type_with_qos::<DegradedV1>(
        mana_bus::current_node(),
        &topic,
        0,
        degraded_qos(),
    ) {
        Ok(p) => p,
        Err(e) => {
            tracing::error!(%topic, "mana-safety: cannot create publisher: {e}");
            return;
        }
    };

    tracing::info!(?prefix, %topic, "mana-safety: publisher ready (reliable, history=3)");

    while let Ok(msg) = rx.recv() {
        publish_one(&publisher, &source_id, &msg);
        // Drain the dedicated CRITICAL slot: under backpressure the most
        // recent CRITICAL overwrites this slot and bypasses the channel.
        // Publish it after each normal recv so CRITICAL is never lost.
        // Poison recovery: if the sender panicked with the lock held,
        // recover the guard and publish anyway.
        let mut guard = last_critical.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(critical) = guard.take() {
            publish_one(&publisher, &source_id, &critical);
        }
    }

    tracing::info!("mana-safety: publisher thread exiting (channel closed)");
}

fn publish_one(publisher: &SlicePublisher, source_id: &[u8; 32], msg: &Message) {
    let sig = DegradedV1::new(
        std::str::from_utf8(source_id)
            .unwrap_or("<invalid>")
            .trim_end_matches('\0'),
        msg.reason,
        msg.severity,
        &msg.detail,
    );

    let bytes = bytemuck::bytes_of(&sig);
    match publisher.loan_slice(bytes.len()) {
        Ok(mut sample) => {
            sample.payload_mut().copy_from_slice(bytes);
            if let Err(e) = sample.send() {
                tracing::warn!("mana-safety: publish failed: {e}");
            } else {
                tracing::info!(
                    reason = msg.reason,
                    severity = msg.severity,
                    detail = %msg.detail,
                    "mana-safety: emitted",
                );
            }
        }
        Err(e) => {
            tracing::warn!("mana-safety: loan failed: {e}");
        }
    }
}

// ── Tests ─────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn severity_constants() {
        assert_eq!(severity::INFO, 0);
        assert_eq!(severity::DEGRADED, 1);
        assert_eq!(severity::CRITICAL, 2);
    }

    #[test]
    fn reason_constants_match() {
        assert_eq!(reason::STALE_SIGNAL, 1);
        assert_eq!(reason::DRAIN_OVERFLOW, 2);
        assert_eq!(reason::NOT_READY, 8);
    }

    #[test]
    fn handle_creation_may_connect() {
        // Connectivity depends on whether iceoryx2 RouDi is running.
        // We only test that new() does not panic — it returns Ok or Err
        // depending on the environment.
        let result = SafetyHandle::new("test-component", "mana");
        // Clean up if it succeeded.
        if let Ok(mut h) = result {
            h.shutdown();
        }
    }

    #[test]
    fn handle_shutdown_is_idempotent() {
        let result = SafetyHandle::new("test", "mana");
        if let Ok(mut h) = result {
            h.shutdown();
            h.shutdown(); // second call is noop
        }
    }

    #[test]
    fn emit_on_shutdown_handle_is_noop() {
        // Should not panic even with None sender.
        let handle = SafetyHandle {
            sender: None,
            thread: None,
            last_critical: None,
            connected: Arc::new(AtomicBool::new(false)),
        };
        handle.emit(reason::NOT_READY, severity::DEGRADED, "offline test");
        assert!(
            !handle.is_alive(),
            "a shutdown handle must report not-alive so emit_safety() counts the loss"
        );
    }

    #[test]
    fn handle_drops_cleanly() {
        let result = SafetyHandle::new("test-component", "mana");
        // Drop at end of scope — should join thread cleanly.
        if let Ok(handle) = result {
            drop(handle);
        }
    }
}
