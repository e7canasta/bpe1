// mana-component — Managed component lifecycle contract
// ============================================================
//
// The contract every long-running, synchronous pipeline stage of Mana
// implements. A component defines four things — how to configure, how to
// build state, how to do one unit of work, and (optionally) how to shut
// down / enter a safe state — and `run()` owns everything else:
//
//   - tracing + pulse init (keyed by `NAME`, prefix from config)
//   - the iceoryx2 node singleton
//   - SIGTERM/SIGINT → graceful shutdown
//   - the per-iteration safety invariants (watchdog ping + readiness),
//     enforced via [`mana_pulse::Tick`] so a component *cannot* go
//     watchdog-blind or silently mask a stall.
//
// This is the "convention as code". Before this was wired, every binary
// hand-rolled the same loop and had to *remember* to call
// `set_ready()` / `main_loop_ping()` — a latent fail-operational bug in a
// clinical system. Now the framework holds those invariants.
//
// # Scope: synchronous poll components
//
// `run::<C>()` drives a synchronous `tick()`. This fits the pure
// transform stages (track, scene-spatial, scene-clinical, world).
//
// Two component shapes are deliberately NOT driven by `run()` and own
// their own loop — but still enforce the same invariants directly via
// [`mana_pulse::Tick`]:
//
//   - **ingest** — the sensor driver. Async I/O (RTSP/file decode) over a
//     tokio runtime; like a kernel IRQ/DMA path, it owns its loop.
//   - **inference** — the engine superloop lives in `mana-runtime`,
//     driving borrowed `Driver` + `Dialect` trait objects.
//
// # Quick start (synchronous component)
//
// ```ignore
// use mana_component::ManaComponent;
// use anyhow::Result;
//
// struct MyComponent { /* publishers, subscribers, state */ }
//
// impl ManaComponent for MyComponent {
//     const NAME: &'static str = "my-component";
//     type Config = MyConfig;
//
//     fn configure() -> Result<(MyConfig, String)> {
//         let args = Args::parse();
//         let cfg = MyConfig::from_file(&args.config)?;
//         let prefix = cfg.bus.service_prefix.clone();
//         Ok((cfg, prefix))
//     }
//
//     fn init(node: &iceoryx2::node::Node<ipc::Service>, cfg: MyConfig) -> Result<Self> {
//         // create publishers/subscribers + register counters here
//         Ok(Self { ... })
//     }
//
//     fn tick(&mut self) -> Result<bool> {
//         // receive → process → publish; return true iff fresh output produced
//         Ok(true)
//     }
// }
//
// fn main() -> Result<()> {
//     mana_component::run::<MyComponent>()
// }
// ```

#![deny(unsafe_code)]

pub mod graceful_shutdown;

use anyhow::Result;
use iceoryx2::service::ipc;
use mana_types::ctl::{CtlCommandV1, CtlReplyV1};
use mana_types::pulse::PulseSnapshotV1;

// ── Warm activation mode (ADR-016 D2 — the emission plane) ──────
//
// A component can be warm-deactivated (CtlCommand DEACTIVATE): alive,
// pulsing, intentionally doing no work. mana-attention drives this per
// clinical state; the ACK from this process is what feeds its
// `assumed_active` tracking (D-027).
mod warm {
    use std::sync::atomic::{AtomicBool, Ordering};

    /// `true` at boot: a freshly spawned component is ACTIVE. The fail-open
    /// direction — a restart never silences monitoring by default; attention
    /// reconciles it down if the clinical policy says so.
    static WARM_ACTIVE: AtomicBool = AtomicBool::new(true);

    /// Is this component warm-active (processing + emitting)?
    pub fn warm_active() -> bool {
        WARM_ACTIVE.load(Ordering::Relaxed)
    }

    pub(crate) fn set_warm_active(on: bool) {
        WARM_ACTIVE.store(on, Ordering::Relaxed);
    }
}
pub use warm::warm_active;

/// Decision half of the ctl-cmd thread (decision/execution split): what one
/// `CtlCommandV1` means for this component. Pure — testable without a bus.
#[derive(Debug, PartialEq, Eq)]
enum CtlAction {
    /// Addressed to some other component.
    NotMine,
    Reconfigure,
    Snapshot,
    Activate,
    Deactivate,
    /// Lifecycle command owned by the supervisor (RESTART/STOP/SHUTDOWN/
    /// PAUSE/RESUME) — the component stays silent; the CtlListener acts and
    /// replies. Replying here too would race two replies per request_id.
    Supervisor,
    /// Command byte this binary does not know (version skew or corruption).
    /// Made visible via counter + warn; deliberately NOT NACK'd — a newer
    /// supervisor-owned command would otherwise collect a NACK from every
    /// old component alongside the real owner's ACK.
    Unknown(u8),
}

fn classify_ctl(cmd: &CtlCommandV1, my_name: &str) -> CtlAction {
    if cmd.target_name_str() != my_name {
        return CtlAction::NotMine;
    }
    match cmd.command {
        CtlCommandV1::RECONFIGURE => CtlAction::Reconfigure,
        CtlCommandV1::SNAPSHOT => CtlAction::Snapshot,
        CtlCommandV1::ACTIVATE => CtlAction::Activate,
        CtlCommandV1::DEACTIVATE => CtlAction::Deactivate,
        CtlCommandV1::RESTART
        | CtlCommandV1::STOP
        | CtlCommandV1::SHUTDOWN
        | CtlCommandV1::PAUSE
        | CtlCommandV1::RESUME => CtlAction::Supervisor,
        other => CtlAction::Unknown(other),
    }
}

// ── Trait ────────────────────────────────────────────────────

/// Contract for a lifecycle-managed synchronous pipeline component.
///
/// Implement this on your component struct and call [`run`] from `main()`.
/// The runtime ([`run`]) provides config-aware pulse init, the iceoryx2
/// node, signal handling, and the enforced per-iteration safety invariants
/// (watchdog ping + readiness) — see the module docs.
// NOTE: no `Send`/`'static` bound — the component owns iceoryx2 ports
// (publishers/subscribers) which are `!Send`. A component is created and
// driven entirely on the thread that calls `run()`; it never crosses a
// thread boundary.
pub trait ManaComponent: Sized {
    /// Unique, stable name for observability.
    ///
    /// Used as `source_id` in `/Pulse` heartbeats and as the display name
    /// in `mana-node list` / `mana-ctl status`. Supervisors key health
    /// state by this name — it must be stable across releases.
    const NAME: &'static str;

    /// Parsed configuration for this component.
    type Config;

    /// Parse CLI args + load configuration.
    ///
    /// Returns the parsed config and the **bus service prefix** (used to
    /// derive the `/Pulse` service name). Runs before pulse/node init —
    /// this is the only hook allowed to fail before the component exists.
    fn configure() -> Result<(Self::Config, String)>;

    /// Create publishers, subscribers, and initial component state.
    ///
    /// Called once after pulse is running and the node is created. Register
    /// counters/histograms here via `mana_pulse::counter()` /
    /// `mana_pulse::histogram()` — registration order must be stable
    /// (consumers decode by index).
    fn init(node: &iceoryx2::node::Node<ipc::Service>, config: Self::Config) -> Result<Self>;

    /// Process one unit of work.
    ///
    /// Return `Ok(true)` iff fresh output was produced this tick (sets
    /// readiness `true`). Return `Ok(false)` for an idle tick (no input
    /// available) — [`run`] sleeps briefly to avoid busy-waiting. Return
    /// `Err(...)` for a non-fatal error — [`run`] logs and continues; the
    /// readiness flag stays `false` for that iteration. The process only
    /// exits on an error returned from [`run`] itself.
    ///
    /// Components that hot-reconfigure should check
    /// [`mana_pulse::is_reconfigure_requested`] here and re-apply their
    /// own config (reconfigure semantics are component policy).
    fn tick(&mut self) -> Result<bool>;

    /// Graceful shutdown — flush state, close connections.
    ///
    /// Called by [`run`] on SIGTERM/SIGINT, after [`enter_safe_state`].
    /// Default: no-op.
    fn shutdown(&mut self) -> Result<()> {
        Ok(())
    }

    /// Enter a safe state on the way down.
    ///
    /// Called by [`run`] before [`shutdown`]. A component should stop
    /// emitting potentially-stale output here rather than letting the last
    /// batch linger (e.g. the tracker stops coasting, inference marks its
    /// last batch stale). Default: no-op.
    fn enter_safe_state(&mut self) {}
}

// ── Runtime ──────────────────────────────────────────────────

/// Drive the standard synchronous component lifecycle.
///
/// Sequence: install signal handlers → [`ManaComponent::configure`] →
/// pulse init (prefix from config) → node → [`ManaComponent::init`] →
/// loop of [`ManaComponent::tick`] guarded by [`mana_pulse::Tick`] →
/// on shutdown: [`ManaComponent::enter_safe_state`] →
/// [`ManaComponent::shutdown`].
///
/// # Tracing
///
/// Initializes a `tracing_subscriber` via `try_init()` — if the process
/// already installed one, that is kept (no panic).
pub fn run<C: ManaComponent>() -> Result<()> {
    // Best-effort: keep any subscriber the binary installed itself.
    let _ = tracing_subscriber::fmt::try_init();

    // SIGTERM/SIGINT → graceful shutdown.
    graceful_shutdown::install_handlers();
    // Clear any reconfigure latch left over from a previous incarnation.
    mana_pulse::clear_reconfigure();
    mana_pulse::clear_snapshot_request();

    let (config, prefix) = C::configure()?;

    // The launch supervisor derives a component's pulse source_id from its
    // binary name and the watchdog matches heartbeats by it. If C::NAME diverges
    // from the binary file name, the supervisor never sees this node's pulse and
    // kills it as "no pulse for 30s". Warn loudly — non-fatal, since standalone
    // runs outside mana-launch are legitimate.
    if let Some(stem) = std::env::current_exe()
        .ok()
        .as_deref()
        .and_then(|p| p.file_stem())
        .and_then(|s| s.to_str())
    {
        if stem != C::NAME {
            tracing::warn!(
                component = C::NAME,
                binary = %stem,
                "ManaComponent::NAME != binary name — under mana-launch the watchdog matches \
                 pulse by the binary-derived source_id and will kill this node as 'no pulse'. \
                 Set NAME to the binary name, or an explicit source_id in the launch file."
            );
        }
    }

    let pulse_service = mana_bus::Topic::<PulseSnapshotV1>::service(&prefix)
        .name()
        .to_string();
    let _pulse = mana_pulse::init(C::NAME, &pulse_service);

    let node = mana_bus::current_node();
    let mut comp = C::init(node, config)?;

    // ── Control-plane command subscriber ─────────────────────
    // Spawn a background thread that subscribes to the iceoryx2 CtlCommand
    // topic. RECONFIGURE/SNAPSHOT become the AtomicBool request flags the
    // component's tick() polls (the CtlListener ACKs those on delivery).
    // ACTIVATE/DEACTIVATE flip the warm mode and are ACK'd HERE — the ACK
    // is a mode confirmation from the component itself, which is exactly
    // what attention's `assumed_active` needs (D-027). No POSIX signals.
    {
        let cmd_service = format!("{prefix}/CtlCommand");
        let rpy_service = format!("{prefix}/CtlReply");
        let source_id = C::NAME.to_string();
        let h = std::thread::Builder::new()
            .name("ctl-cmd".into())
            .spawn(move || {
                let node = mana_bus::current_node();
                let sub = match mana_bus::SliceSubscriber::for_type::<CtlCommandV1>(node, &cmd_service) {
                    Ok(s) => s,
                    Err(e) => {
                        tracing::warn!(error = %e, service = %cmd_service, "ctl-cmd thread: cannot open subscriber — reconfigure/snapshot/activate will not work");
                        return;
                    }
                };
                // Reply publisher for ACTIVATE/DEACTIVATE ACKs. Failure is
                // non-fatal: mode changes still apply, but attention will see
                // timeouts — visible in its `attention.timeouts` counter.
                let rpy_pub = mana_bus::SlicePublisher::new_with_qos(
                    node,
                    &rpy_service,
                    std::mem::align_of::<CtlReplyV1>(),
                    Some(std::mem::size_of::<CtlReplyV1>()),
                    Default::default(),
                )
                .map_err(|e| {
                    tracing::error!(error = %e, service = %rpy_service, "ctl-cmd thread: cannot open CtlReply publisher — ACTIVATE/DEACTIVATE will not be ACK'd");
                })
                .ok();
                let ctl_unknown = mana_pulse::counter("component.ctl_unknown");
                let send_ack = |request_id: u64| {
                    let Some(p) = rpy_pub.as_ref() else { return };
                    let reply = CtlReplyV1::ack(request_id);
                    match p.loan_slice(std::mem::size_of::<CtlReplyV1>()) {
                        Ok(mut s) => {
                            s.payload_mut().copy_from_slice(bytemuck::bytes_of(&reply));
                            if let Err(e) = s.send() {
                                tracing::warn!(error = %e, request_id, "ctl-cmd thread: failed to send ACK");
                            }
                        }
                        Err(e) => {
                            tracing::warn!(error = %e, request_id, "ctl-cmd thread: failed to loan ACK slice");
                        }
                    }
                };
                // Spawned threads own their iceoryx2 ports; we let them
                // outlive the main loop and drop naturally on process exit.
                let _sub = sub;
                let sub_ref = &_sub; // re-borrow helper for the loop
                loop {
                    if mana_pulse::is_shutdown_requested() {
                        break;
                    }
                    match sub_ref.receive() {
                        Ok(Some(sample)) => {
                            let cmd = match bytemuck::try_from_bytes::<CtlCommandV1>(sample.payload()) {
                                Ok(c) => c,
                                Err(_) => continue,
                            };
                            match classify_ctl(cmd, &source_id) {
                                CtlAction::NotMine | CtlAction::Supervisor => {}
                                CtlAction::Reconfigure => mana_pulse::request_reconfigure(),
                                CtlAction::Snapshot => mana_pulse::request_snapshot(),
                                CtlAction::Activate => {
                                    warm::set_warm_active(true);
                                    tracing::info!(
                                        component = %source_id,
                                        request_id = cmd.request_id,
                                        "warm ACTIVATE — resuming processing"
                                    );
                                    send_ack(cmd.request_id);
                                }
                                CtlAction::Deactivate => {
                                    warm::set_warm_active(false);
                                    tracing::info!(
                                        component = %source_id,
                                        request_id = cmd.request_id,
                                        "warm DEACTIVATE — idling (alive, pulsing, no processing)"
                                    );
                                    send_ack(cmd.request_id);
                                }
                                CtlAction::Unknown(byte) => {
                                    ctl_unknown.inc();
                                    if ctl_unknown.get().is_power_of_two() {
                                        tracing::warn!(
                                            component = %source_id,
                                            command = byte,
                                            count = ctl_unknown.get(),
                                            "unknown ctl command byte — version skew? \
                                             (counter: component.ctl_unknown)"
                                        );
                                    }
                                }
                            }
                        }
                        Ok(None) => std::thread::sleep(std::time::Duration::from_millis(100)),
                        Err(e) => {
                            tracing::warn!(error = %e, "ctl-cmd thread: receive error — stopping");
                            break;
                        }
                    }
                }
            });
        match h {
            Ok(_) => {}
            Err(e) => {
                tracing::warn!(error = %e, "ctl-cmd thread: spawn failed — reconfigure/snapshot/activate will not work");
            }
        }
    }

    tracing::info!(
        component = C::NAME,
        prefix = %prefix,
        "component started — entering main loop"
    );

    // Count of consecutive failing ticks. A lone transient fault retries with
    // no added latency; a *persistent* fault (e.g. malformed input every tick)
    // must not become a 100% CPU spin or a log flood on a 24/7 clinical box.
    let mut consecutive_errors: u32 = 0;

    loop {
        if mana_pulse::is_shutdown_requested() {
            tracing::info!(
                component = C::NAME,
                "shutdown requested — entering safe state"
            );
            comp.enter_safe_state();
            if let Err(e) = comp.shutdown() {
                tracing::error!(error = %e, component = C::NAME, "shutdown hook failed");
            }
            tracing::info!(component = C::NAME, "shutdown complete");
            return Ok(());
        }

        if !warm::warm_active() {
            // Warm-deactivated (ADR-016 D2): alive, pulsing, intentionally
            // idle. Readiness stays TRUE — deactivation is a commanded
            // healthy state, not a fault (D-027: Ready is liveness, never
            // activation mode; the supervisor must not see this as illness).
            // Undrained inputs are safe: mana-bus forces
            // enable_safe_overflow, so a paused consumer can never block a
            // publisher (invariant 5 — the dataplane never waits on us).
            let mut tick = mana_pulse::Tick::begin();
            tick.produced();
            drop(tick);
            std::thread::sleep(std::time::Duration::from_millis(25));
            continue;
        }

        // The guard enforces the per-iteration invariants on every exit
        // path: on Drop it pings the watchdog and publishes readiness
        // (false unless `produced()` was called this tick).
        let mut tick = mana_pulse::Tick::begin();
        match comp.tick() {
            Ok(true) => {
                tick.produced();
                consecutive_errors = 0;
            }
            Ok(false) => {
                // Idle tick — drop the guard (ping + ready=false) before
                // sleeping so liveness is reported promptly, then back off
                // to avoid a 100% CPU spin while upstream is down.
                drop(tick);
                consecutive_errors = 0;
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(e) => {
                consecutive_errors = consecutive_errors.saturating_add(1);
                // Sample the log: every error for the first few, then decimate to
                // powers of two so a sustained fault leaves ~log2(n) lines, not n.
                if consecutive_errors <= 3 || consecutive_errors.is_power_of_two() {
                    tracing::error!(
                        error = %e,
                        component = C::NAME,
                        consecutive = consecutive_errors,
                        "tick error — continuing (component self-recovers next tick)"
                    );
                }
                // Drop the guard first (ready=false + ping), then back off. The
                // first error retries immediately so a transient fault adds no
                // latency; sustained errors back off exponentially, capped at
                // 500 ms, to bound CPU and log rate.
                drop(tick);
                if consecutive_errors >= 2 {
                    let shift = (consecutive_errors - 2).min(7);
                    let backoff_ms = (5u64 << shift).min(500);
                    std::thread::sleep(std::time::Duration::from_millis(backoff_ms));
                }
            }
        }
    }
}

// ── Tests ────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    struct Dummy;
    impl ManaComponent for Dummy {
        const NAME: &'static str = "dummy";
        type Config = ();
        fn configure() -> Result<((), String)> {
            Ok(((), "mana".to_string()))
        }
        fn init(_node: &iceoryx2::node::Node<ipc::Service>, _cfg: ()) -> Result<Self> {
            Ok(Dummy)
        }
        fn tick(&mut self) -> Result<bool> {
            Ok(true)
        }
    }

    #[test]
    fn trait_is_object_safe_enough_to_compile() {
        // Compile-time: Dummy satisfies the contract with only the
        // four required hooks (shutdown/enter_safe_state defaulted).
        assert_eq!(Dummy::NAME, "dummy");
    }

    #[test]
    fn classify_ctl_component_owned_commands() {
        let cmd = CtlCommandV1::new(1, CtlCommandV1::ACTIVATE, "pose");
        assert_eq!(classify_ctl(&cmd, "pose"), CtlAction::Activate);
        let cmd = CtlCommandV1::new(2, CtlCommandV1::DEACTIVATE, "pose");
        assert_eq!(classify_ctl(&cmd, "pose"), CtlAction::Deactivate);
        let cmd = CtlCommandV1::new(3, CtlCommandV1::RECONFIGURE, "pose");
        assert_eq!(classify_ctl(&cmd, "pose"), CtlAction::Reconfigure);
        let cmd = CtlCommandV1::new(4, CtlCommandV1::SNAPSHOT, "pose");
        assert_eq!(classify_ctl(&cmd, "pose"), CtlAction::Snapshot);
    }

    #[test]
    fn classify_ctl_supervisor_owned_stays_silent() {
        // RESTART targeted at us is the supervisor's to act and reply —
        // classifying it as ours would race two replies per request_id.
        for byte in [
            CtlCommandV1::RESTART,
            CtlCommandV1::STOP,
            CtlCommandV1::SHUTDOWN,
            CtlCommandV1::PAUSE,
            CtlCommandV1::RESUME,
        ] {
            let cmd = CtlCommandV1::new(5, byte, "pose");
            assert_eq!(classify_ctl(&cmd, "pose"), CtlAction::Supervisor);
        }
    }

    #[test]
    fn classify_ctl_not_mine_and_unknown() {
        let cmd = CtlCommandV1::new(6, CtlCommandV1::ACTIVATE, "occupancy");
        assert_eq!(classify_ctl(&cmd, "pose"), CtlAction::NotMine);
        let cmd = CtlCommandV1::new(7, 200, "pose");
        assert_eq!(classify_ctl(&cmd, "pose"), CtlAction::Unknown(200));
    }

    #[test]
    fn warm_mode_flag_roundtrip() {
        // Boot default is ACTIVE (fail-open: a restart never silences
        // monitoring by default).
        assert!(warm::warm_active());
        warm::set_warm_active(false);
        assert!(!warm::warm_active());
        warm::set_warm_active(true);
        assert!(warm::warm_active());
    }
}
