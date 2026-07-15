//! mana-pulse/src/publisher.rs — Background thread that snapshots and
//! publishes PulseSnapshotV1 on /Pulse every ~1 second, plus a watchdog that
//! aborts the process on sustained deadlock.
//!
//! # Mechanism / policy split
//!
//! This module is the **mechanism** layer: raw [`AtomicBool`] statics
//! (SHUTDOWN, RECONFIGURE, SNAPSHOT), the [`spawn`] loop, and watchdog. It
//! knows **how** to publish, stop, reconfigure, and abort on deadlock — but
//! it does not know **when**.
//!
//! [`lifecycle`](super::lifecycle) is the **policy** façade: `init()` decides
//! *when* to spawn the publisher, `shutdown()` decides *when* to flip the
//! shutdown flag, and `PulseHandle` decides the drop-time flush order. End-user
//! code (and `mana_component::run`) calls the lifecycle functions; they
//! delegate to the mechanism here.
//!
//! Both modules define the same symbols (`is_shutdown_requested`, etc.)
//! because:
//!   - `publisher` functions are the **mechanism** — called internally by the
//!     publish loop and watchdog. All are `pub(crate)` so they are accessible
//!     from `lifecycle` (same crate) but never leaked to external crates.
//!   - `lifecycle` functions are the **policy** façade — the only public API.
//!     Callers import from `mana_pulse::` (or `lifecycle::`), never from
//!     `publisher::` directly.
//!
//! The duplication is intentional — it keeps the mechanism usable from both
//! the internal loop/watchdog and the lifecycle façade without introducing
//! a circular dependency. The `pub(crate)` visibility on all publisher
//! functions enforces that external crates can only reach them through the
//! curated re-exports in `lib.rs`.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::snapshot::snapshot;
use mana_bus::{current_node, SlicePublisher};
use mana_types::pulse::{PulseSnapshotV1, PULSE_CURRENT_SCHEMA_VERSION};

const THREAD_PUBLISHER: &str = "pulse-publisher";
const THREAD_WATCHDOG: &str = "pulse-watchdog";

/// Lifecycle seam: a supervisor (policy) flips this to stop the publisher
/// after its current cycle. A daemon killed by signal simply never sets it.
static SHUTDOWN: AtomicBool = AtomicBool::new(false);

/// Signals the component to reload its configuration from disk.
/// Set by the ctl-cmd thread when a RECONFIGURE command for this
/// component arrives on the /CtlCommand topic (see mana_component::run).
static RECONFIGURE: AtomicBool = AtomicBool::new(false);

/// Requests the component to write internal state to disk.
/// Set by the ctl-cmd thread when a SNAPSHOT command for this component
/// arrives on the /CtlCommand topic. The component writes the snapshot
/// and clears the flag.
static SNAPSHOT: AtomicBool = AtomicBool::new(false);

/// Monotonic epoch shared by the publisher heartbeat and the watchdog. Set once
/// in [`spawn`] so both threads measure against the same zero.
static PUBLISHER_EPOCH: OnceLock<Instant> = OnceLock::new();

/// Nanoseconds (since [`PUBLISHER_EPOCH`]) of the publisher's last completed
/// iteration — a *timestamp*, not a toggle. The watchdog compares it against the
/// elapsed time so a momentarily slow-but-alive publisher near the threshold is
/// never mistaken for a deadlock (the old boolean toggle was flaky there).
static PUBLISHER_LAST_NS: AtomicU64 = AtomicU64::new(0);

/// Default watchdog timeout in seconds. Override with `set_watchdog_timeout_secs()`.
static WATCHDOG_TIMEOUT_SECS: AtomicU32 = AtomicU32::new(5);

/// Maximum consecutive missed intervals before the watchdog aborts the process.
/// Defaults to 3 (so a busy CPU stall under ~15s is tolerated).
/// Override with [`set_max_missed_intervals`] for components with longer cycles.
static MAX_MISSED_INTERVALS: AtomicU32 = AtomicU32::new(3);

/// Publisher cycles that were skipped because the previous iteration took
/// longer than the 1s interval. Diagnostic: expose via [`publisher_skipped_cycles`].
static PUBLISHER_SKIPPED_CYCLES: AtomicU64 = AtomicU64::new(0);

/// Set the watchdog timeout. Call once after `init()` before the main loop.
/// A value of 0 keeps the default (5s).
pub(crate) fn set_watchdog_timeout_secs(secs: u32) {
    if secs > 0 {
        WATCHDOG_TIMEOUT_SECS.store(secs, Ordering::Release);
    }
}

/// Set the maximum consecutive missed intervals before the watchdog fires.
///
/// Default is 3 (≈15s with the default 5s timeout). Components with long
/// loops (model loads, soak cycles) should bump this so transient CPU
/// starvation doesn't trigger a spurious abort. A value of 0 keeps the default.
pub(crate) fn set_max_missed_intervals(n: u32) {
    if n > 0 {
        MAX_MISSED_INTERVALS.store(n, Ordering::Release);
    }
}

/// Number of publisher cycles dropped because the previous iteration overran
/// the 1s tick. Diagnostic for operators: a non-zero trend means the publish
/// loop is saturating.
pub(crate) fn publisher_skipped_cycles() -> u64 {
    PUBLISHER_SKIPPED_CYCLES.load(Ordering::Relaxed)
}

/// Request the pulse publisher thread to stop after its current cycle.
pub(crate) fn request_shutdown() {
    SHUTDOWN.store(true, Ordering::Release);
}

pub(crate) fn is_shutting_down() -> bool {
    SHUTDOWN.load(Ordering::Acquire)
}

/// Returns true if [`crate::shutdown`] has been called.
///
/// Components should check this at the top of each tick and gracefully
/// exit: flush state → shutdown publishers → exit process. The signal
/// handler (see `mana_component::graceful_shutdown`) calls `shutdown()`
/// on SIGTERM/SIGINT.
///
/// Delegates to `is_shutting_down()` (single source of truth) so the two
/// can never diverge on ordering or semantics.
pub(crate) fn is_shutdown_requested() -> bool {
    is_shutting_down()
}

/// Signal the component to reload its TOML config from disk.
/// Called by the ctl-cmd thread (see mana_component::run).
/// The component's main loop checks this flag and calls its reload routine.
pub(crate) fn request_reconfigure() {
    RECONFIGURE.store(true, Ordering::Release);
}

/// Returns true if [`request_reconfigure`] has been called
/// (e.g. by the ctl-cmd thread responding to `mana-ctl reconfigure`).
/// The component should clear the flag after reload succeeds (or fails
/// — clearing prevents retry storms).
pub(crate) fn is_reconfigure_requested() -> bool {
    RECONFIGURE.load(Ordering::Acquire)
}

/// Clear the reconfigure flag after a reload attempt (success or failure).
/// Prevents retry storms if the TOML is invalid.
pub(crate) fn clear_reconfigure() {
    RECONFIGURE.store(false, Ordering::Release);
}

/// Request a state snapshot from the component.
/// The component's main loop writes its internal state to a well-known path
/// and then calls [`clear_snapshot_request`].
pub(crate) fn request_snapshot() {
    SNAPSHOT.store(true, Ordering::Release);
}

/// Returns true if a state snapshot has been requested.
pub(crate) fn is_snapshot_requested() -> bool {
    SNAPSHOT.load(Ordering::Acquire)
}

/// Clear the snapshot request flag after writing the snapshot.
pub(crate) fn clear_snapshot_request() {
    SNAPSHOT.store(false, Ordering::Release);
}

/// Dump forensic diagnostics to stderr before abort().
///
/// The watchdog fires when the publisher thread is deadlocked inside iceoryx2's
/// SHM loan(). At that point tracing may not flush, so we write directly to
/// stderr with unconditional `eprintln!`. The output includes process maps
/// (for the frozen stack range) and a backtrace to aid post-mortem analysis.
fn dump_crash_diagnostics(timeout: u32, max_missed: u32, missed: u32, last_ns: u64, now_ns: u64) {
    eprintln!("\n=== PULSE WATCHDOG CRASH ===");
    eprintln!(
        "watchdog timeout={}s  max_missed_intervals={}  consecutive_missed={}",
        timeout, max_missed, missed
    );
    eprintln!(
        "last_publisher_ns={}  now_ns={}  staleness_ns={}",
        last_ns,
        now_ns,
        now_ns.saturating_sub(last_ns)
    );

    // /proc/self/maps — shows where the deadlocked thread is frozen.
    if let Ok(maps) = std::fs::read_to_string("/proc/self/maps") {
        eprintln!("\n--- /proc/self/maps ---");
        eprintln!("{maps}");
    } else {
        eprintln!("\n/proc/self/maps: unreadable");
    }

    // Backtrace via std::backtrace. The deadlocked thread won't show a frame,
    // but the watchdog's own frame helps identify the abort site in post-mortem.
    eprintln!("{}", std::backtrace::Backtrace::force_capture());

    eprintln!("=== END CRASH DIAGNOSTICS ===\n");
}

/// Spawn the publisher and watchdog threads. Returns their JoinHandles so
/// the PulseHandle can join them on drop (flushing the final snapshot).
pub(crate) fn spawn(pulse_service: String) -> (JoinHandle<()>, JoinHandle<()>) {
    // Establish the shared monotonic epoch before either thread reads it.
    let epoch = *PUBLISHER_EPOCH.get_or_init(Instant::now);

    let svc = pulse_service.clone();
    let pub_handle = std::thread::Builder::new()
        .name(THREAD_PUBLISHER.into())
        .spawn(move || {
            if let Err(e) = run(&svc, epoch) {
                tracing::error!(error = %e, "pulse publisher thread exited");
            }
        })
        .expect("spawn pulse publisher thread");

    // Watchdog: if the publisher thread deadlocks inside iceoryx2's
    // publisher.loan() (which holds an SHM lock), the process must exit.
    //
    // We use abort() rather than a graceful exit because:
    //   1. The publisher thread is already deadlocked — graceful shutdown
    //      (setting SHUTDOWN and joining) would never complete.
    //   2. panic!() unwinds stacks and runs Drop, but a deadlocked thread
    //      won't unwind — we'd hang in join().
    //   3. abort() is the only guaranteed path to terminate a deadlocked
    //      thread on all platforms.
    //
    // TRADE-OFF: abort() bypasses iceoryx2 destructors, which may leave the
    // service in CorruptedState in /dev/shm. This is now self-healing: the
    // mana-launch supervisor reclaims the dead node's orphaned segments
    // (mana_bus::cleanup_dead_nodes) before relaunching it — no operator step.
    //
    // TRIPWIRE (D-024): multi-stream deployments on the same node MUST use
    // distinct service_prefix values so one stream's abort doesn't poison
    // another's services. This is enforced by mana-launch's config validation,
    // not by this crate — a component has no visibility into peer streams.
    let wd_handle = std::thread::Builder::new()
        .name(THREAD_WATCHDOG.into())
        .spawn(move || {
            // Require several CONSECUTIVE missed intervals before aborting.
            //
            // A single missed beat is almost always CPU starvation (e.g. the
            // decoder running flat out) rather than a deadlock. Aborting a
            // healthy node for scheduling jitter is a self-inflicted outage, so
            // we only fire on *sustained* lack of progress: a true iceoryx2
            // deadlock never recovers, so it trips this reliably, while a
            // transient stall lets `missed` reset to zero on the next beat.
            let mut missed: u32 = 0;

            // MEMORY ORDERING: SHUTDOWN.store(Release) in Drop → this Acquire
            // load establishes a happens-before edge on ARM/aarch64 where
            // Relaxed would be insufficient. Prevents the watchdog from missing
            // a shutdown request indefinitely. (No `unsafe` here — this is an
            // ordering rationale, not a soundness claim.)
            while !SHUTDOWN.load(Ordering::Acquire) {
                let timeout = WATCHDOG_TIMEOUT_SECS.load(Ordering::Acquire).max(1);
                std::thread::sleep(Duration::from_secs(timeout as u64));

                let last = PUBLISHER_LAST_NS.load(Ordering::Acquire);
                let now = epoch.elapsed().as_nanos() as u64;
                let stale = now.saturating_sub(last) > timeout as u64 * 1_000_000_000;

                if stale {
                    missed += 1;
                } else {
                    missed = 0;
                    continue;
                }

                let max_missed = MAX_MISSED_INTERVALS.load(Ordering::Acquire).max(1);
                if missed >= max_missed {
                    dump_crash_diagnostics(timeout, max_missed, missed, last, now);
                    std::process::abort();
                }
            }
        })
        .expect("spawn pulse watchdog thread");

    (pub_handle, wd_handle)
}

fn run(pulse_service: &str, epoch: Instant) -> anyhow::Result<()> {
    let node = current_node();
    // `/Pulse` is a fan-in: every component in the stream heartbeats to this one
    // service. Its `max_publishers` is NOT set here — it is inherited from the
    // node's Config (mana.toml `[bus] max_publishers`, see mana_bus::system_config),
    // so the cap is one host-wide knob rather than magic scattered per service.
    let publisher = SlicePublisher::for_type::<PulseSnapshotV1>(
        node,
        pulse_service,
        16, // slack
    )
    .map_err(|e| anyhow::anyhow!("{e}"))?;

    tracing::info!(
        service = %pulse_service,
        schema = PULSE_CURRENT_SCHEMA_VERSION,
        payload_bytes = core::mem::size_of::<PulseSnapshotV1>(),
        "pulse publisher started — publishing every 1s"
    );

    let interval = Duration::from_secs(1);
    let mut next = Instant::now() + interval;

    while !SHUTDOWN.load(Ordering::Acquire) {
        // Heartbeat: record the start of this iteration. If we then deadlock in
        // loan()/send() below, this timestamp stops advancing and the watchdog
        // detects sustained staleness.
        PUBLISHER_LAST_NS.store(epoch.elapsed().as_nanos() as u64, Ordering::Release);

        let snap = snapshot();
        let snap_bytes: &[u8] = bytemuck::bytes_of(&snap);

        match publisher.loan_slice(snap_bytes.len()) {
            Ok(mut sample) => {
                sample.payload_mut().copy_from_slice(snap_bytes);
                if let Err(e) = sample.send() {
                    tracing::warn!("pulse publish error: {e:#}");
                }
            }
            Err(e) => {
                tracing::warn!("pulse loan error: {e:#}");
            }
        }

        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        }
        next += interval;
        if next < Instant::now() {
            PUBLISHER_SKIPPED_CYCLES.fetch_add(1, Ordering::Relaxed);
            next = Instant::now() + interval;
        }
    }

    tracing::info!("pulse publisher stopped");
    Ok(())
}
