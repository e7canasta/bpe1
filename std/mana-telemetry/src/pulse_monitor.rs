//! heartbeat subscriber

use anyhow::Result;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use mana_bus::SliceSubscriber;
use mana_types::pulse::PulseSnapshotV1;
use mana_utils::source_id_to_str;

use crate::KILL_REAP_TIMEOUT;
use crate::POLL_INTERVAL;

/// Lock a mutex, recovering its data if a previous holder panicked.
///
/// A poisoned heartbeat map is far better read-through than treated as "no
/// data" (which would falsely declare every node dead). The contents are a
/// plain `HashMap`; a panic cannot leave it structurally inconsistent.
fn lock_recover<'a, T>(m: &'a Mutex<T>, what: &str) -> MutexGuard<'a, T> {
    m.lock().unwrap_or_else(|poisoned| {
        tracing::debug!(
            map = what,
            "pulse monitor: mutex was poisoned, recovering inner data"
        );
        poisoned.into_inner()
    })
}

/// Subscribes to {prefix}/Pulse on a background thread.
/// Tracks the last wall-clock instant each source_id posted a snapshot
/// AND the latest readiness flag (alive vs producing-fresh-data).
///
/// # iceoryx2 open / open_or_create convention
///
/// Publishers always use `open_or_create()` — they are the authority, creating
/// the service if it doesn't exist.
///
/// Subscribers have two patterns:
///   - **Pipeline components** (mana-track, mana-scene-*, mana-bag record):
///     use `open_or_create()` so they can start before their publishers and
///     wait for data. The supervisor handles ordering; `open()` would cause
///     spurious startup failures during ordered boots.
///   - **Diagnostic-only tools** (mana-node, mana-topic, mana-ctl):
///     use `open()` — they should fail fast when the service doesn't exist
///     because "nothing to observe" is the correct user-facing error, not a
///     silent hang. `mana_pulse::collect_snapshots()` uses `open()` for this
///     reason.
///
/// PulseMonitor is special: it starts BEFORE children, so it uses
/// `open_or_create()` to create the `/Pulse` service early. Children's
/// pulse publishers also use `open_or_create()` and reuse the same
/// service. Both patterns are intentional and consistent.
pub struct PulseMonitor {
    /// source_id → last-seen instant
    last_seen: Arc<Mutex<HashMap<String, Instant>>>,
    /// source_id → last readiness flag (true = producing fresh data)
    ///
    /// Grows with each new source_id but is bounded in practice by the
    /// deployment size (O(10) nodes). No explicit pruning — source_ids
    /// are stable for the lifetime of a supervised pipeline.
    last_ready: Arc<Mutex<HashMap<String, bool>>>,
    /// Last instant the worker successfully received ANY pulse sample.
    ///
    /// This is the monitor's OWN liveness signal, independent of any
    /// individual component. If this goes stale the monitor cannot
    /// assess ANY component's health — the watchdog MUST NOT kill
    /// children when the observer itself is blind (a broken observer
    /// reporting "no pulse" is not the same as a child being dead).
    /// `None` until the first successful receive.
    last_receive: Arc<Mutex<Option<Instant>>>,
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
    /// Consecutive ticks where the monitor itself saw no data (blind).
    /// Reset on any successful receive. Shared with supervisor for alarm
    /// throttling — the watchdog reads and writes this; the worker only
    /// resets it on a fresh pulse.
    pub blind_ticks: u64,
}

impl PulseMonitor {
    pub fn new(service_prefix: &str) -> Result<Self> {
        let last_seen = Arc::new(Mutex::new(HashMap::new()));
        let last_ready = Arc::new(Mutex::new(HashMap::new()));
        let last_receive = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));

        let pulse_service = format!("{service_prefix}/Pulse");
        let last_seen_clone = last_seen.clone();
        let last_ready_clone = last_ready.clone();
        let last_receive_clone = last_receive.clone();
        let stop_clone = stop.clone();

        let worker = std::thread::Builder::new()
            .name("pulse-monitor".into())
            .spawn(move || {
                let node = mana_bus::current_node();

                let sub = match SliceSubscriber::for_type::<PulseSnapshotV1>(node, &pulse_service) {
                    Ok(s) => s,
                    Err(e) => {
                        tracing::warn!(error = %e, service = %pulse_service, "pulse monitor: failed to subscribe");
                        return;
                    }
                };

                tracing::info!(service = %pulse_service, "pulse monitor: subscribed");

                let mut error_streak: u32 = 0;

                while !stop_clone.load(Ordering::Acquire) {
                    match sub.receive_checked::<PulseSnapshotV1>() {
                        Ok(Some(validated)) => {
                            error_streak = 0;
                            let snap = *validated.typed();
                            let sid = source_id_to_str(&snap.source_id).to_string();
                            let now = Instant::now();
                            let ready = snap.ready_state().is_ready();
                            // Hold both data maps under lock simultaneously so the
                            // supervisor never observes a source_id that is "alive"
                            // (in last_seen) but whose readiness has not yet been
                            // written (in last_ready). Always acquire in the same
                            // order to avoid deadlock.
                            {
                                let mut seen = lock_recover(&last_seen_clone, "last_seen");
                                let mut ready_map = lock_recover(&last_ready_clone, "last_ready");
                                seen.insert(sid.clone(), now);
                                ready_map.insert(sid, ready);
                            }
                            *lock_recover(&last_receive_clone, "last_receive") = Some(now);
                        }
                        Ok(None) => {
                            std::thread::sleep(POLL_INTERVAL);
                        }
                        Err(e) => {
                            // NEVER break — a single bad sample must not blind
                            // the supervisor. A stale producer (SizeMismatch),
                            // a corrupt sample, or an iceoryx2 hiccup should be
                            // logged and skipped, not fatal. The monitor stays
                            // alive so the watchdog can distinguish "monitor
                            // broken" from "component dead" via last_receive.
                            error_streak = error_streak.saturating_add(1);
                            if error_streak == 1 || error_streak.is_power_of_two() {
                                tracing::warn!(
                                    error = %e,
                                    error_streak,
                                    "pulse monitor: receive error — skipping sample \
                                     (monitor stays alive; if this persists the watchdog \
                                     will alarm MONITOR-BLIND, not kill children)"
                                );
                            }
                            std::thread::sleep(POLL_INTERVAL);
                        }
                    }
                }
            })?;

        Ok(Self {
            last_seen,
            last_ready,
            last_receive,
            stop,
            worker: Some(worker),
            blind_ticks: 0,
        })
    }

    /// Check whether a source_id has published within the given timeout.
    /// Returns true if the source was seen recently.
    pub fn is_alive(&self, source_id: &str, timeout: Duration) -> bool {
        lock_recover(&self.last_seen, "last_seen")
            .get(source_id)
            .map(|instant| instant.elapsed() < timeout)
            .unwrap_or(false)
    }

    /// Check whether the monitor itself is receiving pulses at all.
    ///
    /// Returns true if the worker has received at least one pulse and the
    /// last successful receive is within `timeout`. Returns false if the
    /// worker has never received (startup / all-samples-erroring) or the
    /// last receive is stale — in either case the monitor's per-component
    /// observations are unreliable and the watchdog MUST NOT kill children.
    pub fn is_monitor_alive(&self, timeout: Duration) -> bool {
        lock_recover(&self.last_receive, "last_receive")
            .map(|instant| instant.elapsed() < timeout)
            .unwrap_or(false)
    }

    /// Check whether a source_id last reported ready (producing fresh data).
    /// Returns true if the source has published and its `ready` flag was set.
    pub fn is_ready(&self, source_id: &str) -> bool {
        lock_recover(&self.last_ready, "last_ready")
            .get(source_id)
            .copied()
            .unwrap_or(false)
    }
}

impl Drop for PulseMonitor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(worker.join());
            });
            match rx.recv_timeout(KILL_REAP_TIMEOUT) {
                Ok(_) => tracing::debug!("pulse monitor worker joined cleanly"),
                Err(_) => tracing::error!(
                    "pulse monitor worker did not join within {:?} — abandoning thread",
                    KILL_REAP_TIMEOUT
                ),
            }
        }
    }
}
