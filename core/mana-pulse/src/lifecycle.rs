//! mana-pulse/src/lifecycle.rs — Process lifecycle: init, shutdown, reconfigure.
//!
//! # Mechanism / policy split
//!
//! This module is the **policy** façade over [`publisher`](super::publisher).
//! `init()` wires up the global registry and spawns the publisher + watchdog
//! threads; `PulseHandle` owns those threads and flushes a final snapshot on
//! drop. The shutdown / reconfigure / watchdog / snapshot functions are the
//! public face of the control signals whose mechanism lives in `publisher`.
//!
//! End-user code calls `init()`, `shutdown()`, `is_shutdown_requested()`, etc.
//! through this module — it never needs to import `publisher` directly.
//! `publisher` exports the same symbols so the publish loop and watchdog can
//! call them without depending on `lifecycle` (avoiding a circular dependency).
//! See `publisher` module docs for the full rationale.

use std::sync::Mutex;
use std::thread::JoinHandle;

use crate::publisher;
use crate::registry::{Registry, REGISTRY};
use mana_types::alarm::{
    alarm_wire_abi, code as alarm_code, AlarmSeverity, AlarmV1, ALARM_CURRENT_SCHEMA_VERSION,
    ALARM_WIRE_SIZE,
};
use mana_types::pulse::{pulse_wire_abi, PULSE_CURRENT_SCHEMA_VERSION, PULSE_WIRE_SIZE};

const THREAD_REAP: &str = "pulse-reap";

/// Lifecycle handle returned by [`init()`].
///
/// Owns the background publisher and watchdog threads. When dropped,
/// signals the publisher to stop, then joins both threads to flush
/// the final snapshot before the process exits.
///
/// Store this handle in `main()` for the lifetime of the process:
///
/// ```no_run
/// let _pulse = mana_pulse::init("my-node", "mana/Pulse");
/// ```
///
/// Dropping the handle prematurely stops pulse publication.
#[must_use = "PulseHandle stops the publisher on drop — store it in main()"]
pub struct PulseHandle {
    publisher_thread: Option<JoinHandle<()>>,
    watchdog_thread: Option<JoinHandle<()>>,
    reap_thread: Option<JoinHandle<()>>,
}

impl Drop for PulseHandle {
    fn drop(&mut self) {
        publisher::request_shutdown();
        // Join publisher to flush the final snapshot (max 1s wait).
        if let Some(h) = self.publisher_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.watchdog_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.reap_thread.take() {
            let _ = h.join();
        }
    }
}

// ── Startup helpers (called by init) ────────────────────────

/// Verify that the wire-ABI of `kind` (`"pulse"` or `"alarm"`) matches
/// the launcher's compiled schema version.
///
/// mana-launch sets env vars like `MANA_LAUNCH_PULSE_SCHEMA_VERSION` on
/// every child. If this binary was built from a different source revision,
/// the versions diverge — a wire-ABI skew that produces `SizeMismatch` at
/// runtime. This check catches it at startup so the operator sees it in
/// the log immediately, not at the first receive.
#[allow(clippy::too_many_arguments)]
fn verify_wire_abi(
    source_id: &str,
    pulse_service: &str,
    kind: &str,
    my_version: &str,
    my_size: usize,
    my_abi: impl std::fmt::Display,
    launch_version_env: &str,
    launch_size_env: &str,
) {
    let launch_version = std::env::var(launch_version_env).unwrap_or_default();
    if launch_version.is_empty() {
        tracing::info!(
            abi = %my_abi,
            "{kind} wire ABI (standalone — no launcher to match)"
        );
    } else if launch_version != my_version {
        let launch_size = std::env::var(launch_size_env).unwrap_or_default();
        tracing::error!(
            target: "alarm",
            launch_version,
            my_version,
            launch_size,
            my_size,
            my_abi = %my_abi,
            "WIRE-ABI SKEW: this binary ({my_abi}) differs from mana-launch's \
             compiled {kind} (v{launch_version}, {launch_size}B). Rebuild ALL \
             components and relaunch with --force-clean."
        );
        fire_skew_alarm(
            source_id,
            pulse_service,
            kind,
            &launch_version,
            my_version,
            &launch_size,
            my_size,
        );
    } else {
        tracing::info!(abi = %my_abi, "{kind} wire ABI verified — matched launcher");
    }
}

/// Best-effort one-shot WIRE-ABI skew alarm publish.
///
/// If the iceoryx2 node or /Alarm publisher is unavailable (e.g. during
/// startup before the bus initializes), the alarm cannot be sent. The
/// ABI mismatch is already logged at `tracing::error!` level — this
/// function is a best-effort enrichment. Fallback is logged so operators
/// know the alarm channel itself is unreachable.
fn fire_skew_alarm(
    source_id: &str,
    pulse_service: &str,
    skew_kind: &str,
    launch_version: &str,
    my_version: &str,
    launch_size: &str,
    my_size: usize,
) {
    let prefix = pulse_service
        .strip_suffix("/Pulse")
        .expect("pulse_service must end with /Pulse");
    let alarm_topic = mana_bus::Topic::<AlarmV1>::service(prefix)
        .name()
        .to_string();
    let pub_ = match mana_bus::SlicePublisher::for_type::<AlarmV1>(
        mana_bus::current_node(),
        &alarm_topic,
        0,
    ) {
        Ok(p) => p,
        Err(e) => {
            tracing::error!(
                error = %e,
                alarm_topic = %alarm_topic,
                "WIRE-ABI SKEW alarm could not be published — /Alarm channel unreachable"
            );
            return;
        }
    };
    let alarm = AlarmV1::new(
        0, // one-shot — no sequence counter
        source_id,
        AlarmSeverity::Critical,
        alarm_code::WIRE_ABI_SKEW,
        &format!(
            "WIRE-ABI SKEW ({skew_kind}): compiled v{my_version} ({my_size}B) != launcher v{launch_version} ({launch_size}B)"
        ),
    );
    let bytes = bytemuck::bytes_of(&alarm);
    if let Ok(mut sample) = pub_.loan_slice(bytes.len()) {
        sample.payload_mut().copy_from_slice(bytes);
        let _ = sample.send();
    }
}

/// Truncate `source_id` to 31 bytes, NUL-terminated at byte 31.
///
/// PulseSnapshotV1 carries source_id as `[u8; 32]` with the invariant
/// that byte 31 is always `\0` — a reader doing `strlen` never runs off
/// the field.
fn source_id_to_nul_terminated(source_id: &str) -> [u8; 32] {
    let mut sid = [0u8; 32];
    let len = source_id.len().min(31);
    sid[..len].copy_from_slice(&source_id.as_bytes()[..len]);
    if source_id.len() > 31 {
        tracing::warn!(%source_id, "pulse source_id truncated to 31 bytes (+ NUL)");
    }
    sid
}

/// Spawn the periodic dead-node reaper thread.
///
/// Every 60s, reclaims iceoryx2 resources left behind by nodes that died
/// ungracefully (crash / SIGKILL / watchdog abort). Only confirmed-dead
/// nodes are reaped — never a live peer's.
fn spawn_reap_thread() -> JoinHandle<()> {
    std::thread::Builder::new()
        .name(THREAD_REAP.into())
        .spawn(|| {
            while !publisher::is_shutting_down() {
                std::thread::sleep(std::time::Duration::from_secs(60));
                if publisher::is_shutting_down() {
                    break;
                }
                let report = mana_bus::cleanup_dead_nodes();
                if report.cleaned > 0 || report.failed > 0 {
                    tracing::info!(
                        cleaned = report.cleaned,
                        failed = report.failed,
                        "periodic reap: reclaimed stale iceoryx2 resources"
                    );
                }
            }
        })
        .expect("spawn pulse reap thread")
}

// ── Public API ───────────────────────────────────────────────

/// Initialize the observability subsystem.
///
/// Must be called once at process startup, before any `counter()` or
/// `histogram()` calls. Spawns a background thread that publishes
/// `PulseSnapshotV1` on `/Pulse` every second.
///
/// Returns a [`PulseHandle`] — store it in `main()` (it stops the
/// publisher thread when dropped).
///
/// Panics if called more than once (the publisher thread is spawned exactly once).
pub fn init(source_id: &str, pulse_service: &str) -> PulseHandle {
    // ── Wire-ABI skew guards ───────────────────────────
    // Caught at startup so the operator sees the mismatch in the log
    // immediately, not at the first receive.
    verify_wire_abi(
        source_id,
        pulse_service,
        "pulse",
        &PULSE_CURRENT_SCHEMA_VERSION.to_string(),
        PULSE_WIRE_SIZE,
        pulse_wire_abi(),
        "MANA_LAUNCH_PULSE_SCHEMA_VERSION",
        "MANA_LAUNCH_PULSE_SIZE",
    );
    verify_wire_abi(
        source_id,
        pulse_service,
        "alarm",
        &ALARM_CURRENT_SCHEMA_VERSION.to_string(),
        ALARM_WIRE_SIZE,
        alarm_wire_abi(),
        "MANA_LAUNCH_ALARM_SCHEMA_VERSION",
        "MANA_LAUNCH_ALARM_SIZE",
    );

    // ── Self-heal dead nodes ───────────────────────────
    // Reclaim resources of nodes that died ungracefully in a previous
    // incarnation of this component, which would otherwise cause
    // ServiceInCorruptedState when the pulse publisher opens its
    // service. Only confirmed-dead nodes are reaped — never a live
    // peer's. Lives here (the component-startup seam) rather than in
    // mana_bus::current_node, so read-only diagnostic tools — which
    // never call init() — don't mutate bus state as a side effect.
    let report = mana_bus::cleanup_dead_nodes();
    if report.cleaned > 0 || report.failed > 0 {
        tracing::info!(
            source_id,
            cleaned = report.cleaned,
            failed = report.failed,
            "reclaimed stale iceoryx2 resources from dead nodes at startup"
        );
    }

    // ── Registry init ──────────────────────────────────
    let sid = source_id_to_nul_terminated(source_id);
    REGISTRY
        .set(Mutex::new(Registry::new(sid)))
        .expect("mana_pulse::init() called more than once");

    // ── Background threads ─────────────────────────────
    let (pub_handle, wd_handle) = publisher::spawn(pulse_service.to_string());
    let reap_handle = spawn_reap_thread();

    PulseHandle {
        publisher_thread: Some(pub_handle),
        watchdog_thread: Some(wd_handle),
        reap_thread: Some(reap_handle),
    }
}

/// Stop the background pulse publisher after its current cycle.
///
/// The lifecycle seam for a supervised shutdown (mechanism). The supervisor
/// decides *when* (policy); a daemon terminated by signal never calls this.
pub fn shutdown() {
    publisher::request_shutdown();
}

/// Returns true if [`shutdown`] has been called (e.g. by a signal handler).
///
/// Main loops should check this at the top of each iteration and break
/// cleanly: final snapshot → shutdown publishers → exit.
pub fn is_shutdown_requested() -> bool {
    publisher::is_shutdown_requested()
}

/// Signal the component to reload its TOML config from disk.
///
/// Called by the ctl-cmd thread when a RECONFIGURE command for this
/// component arrives on the /CtlCommand topic (see mana_component::run).
/// The component's main loop checks [`is_reconfigure_requested`] and calls
/// its reload routine (e.g. re-reading the config file and replacing state).
/// After reload, call [`clear_reconfigure`] to reset the flag.
pub fn request_reconfigure() {
    publisher::request_reconfigure();
}

/// Returns true if a reconfigure has been requested.
pub fn is_reconfigure_requested() -> bool {
    publisher::is_reconfigure_requested()
}

/// Clear the reconfigure flag after a reload attempt.
/// Call this after both successful and failed reloads to prevent retry storms.
pub fn clear_reconfigure() {
    publisher::clear_reconfigure();
}

/// Request a state snapshot from the component.
///
/// Called by the ctl-cmd thread when a SNAPSHOT command for this component
/// arrives on the /CtlCommand topic. The component writes its state to disk
/// and calls [`clear_snapshot_request`].
pub fn request_snapshot() {
    publisher::request_snapshot();
}

/// Returns true if a state snapshot has been requested.
pub fn is_snapshot_requested() -> bool {
    publisher::is_snapshot_requested()
}

/// Clear the snapshot request flag after writing the snapshot.
pub fn clear_snapshot_request() {
    publisher::clear_snapshot_request();
}

/// Set the watchdog timeout in seconds. The watchdog aborts the process if
/// the pulse publisher thread stops pinging for longer than this duration.
/// Call after `init()` — default is 5s. A value of 0 keeps the default.
pub fn set_watchdog_timeout_secs(secs: u32) {
    publisher::set_watchdog_timeout_secs(secs);
}

/// Set the max consecutive missed intervals before the watchdog fires.
///
/// Default 3 (≈15s with default timeout). Bump for components with long
/// cycles (model loads, soak loops). A value of 0 keeps the default.
pub fn set_max_missed_intervals(n: u32) {
    publisher::set_max_missed_intervals(n);
}

/// Number of publisher cycles dropped because the 1s heartbeat overran.
///
/// Non-zero trend means the publish loop is saturating. Operators can alert
/// on this independently of the /Pulse snapshot.
pub fn publisher_skipped_cycles() -> u64 {
    publisher::publisher_skipped_cycles()
}
