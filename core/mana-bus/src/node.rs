//! mana-bus/src/node.rs — Per-process iceoryx2 node singleton.

use iceoryx2::prelude::*;
use std::sync::OnceLock;

static NODE: OnceLock<iceoryx2::node::Node<ipc::Service>> = OnceLock::new();

/// Returns the per-process iceoryx2 node, creating it on first call.
///
/// Pure: creating the node has no side effects on shared bus state, so this is
/// safe for read-only diagnostic tools (`mana-ctl`, `mana-node`, `mana-topic`).
/// Dead-node resource recovery is *not* done here — it is a component-startup
/// concern owned by [`mana_pulse::init`] (which only components call), so an
/// observer never mutates the bus as a side effect of connecting.
///
/// Panics if the underlying iceoryx2 shared-memory infrastructure
/// cannot be initialized — the process cannot function without IPC.
pub fn current_node() -> &'static iceoryx2::node::Node<ipc::Service> {
    NODE.get_or_init(|| {
        NodeBuilder::new()
            .config(crate::system_config())
            .create::<ipc::Service>()
            .expect("failed to create iceoryx2 IPC node — is the iceoryx2 daemon running?")
    })
}

/// Returns the per-process iceoryx2 node, creating it with the given
/// configuration on first call.
///
/// Use this in the process entry-point (before any publisher/subscriber)
/// to set global QoS parameters like `history_size`, `max_publishers`,
/// or `subscriber_max_buffer_size`. The first caller's config wins —
/// subsequent calls to `current_node()` or `current_node_with()` return
/// the already-created node unchanged.
///
/// # Example
///
/// ```ignore
/// // In main.rs, before creating any publishers:
/// let node = mana_bus::current_node_with(|b| b.max_publishers(2).history_size(1));
/// ```
pub fn current_node_with(
    configure: impl FnOnce(&mut NodeBuilder) -> &mut NodeBuilder,
) -> &'static iceoryx2::node::Node<ipc::Service> {
    NODE.get_or_init(|| {
        // Start from the host bus caps (mana.toml `[bus]`) so a caller that only
        // tweaks history/name still gets the platform-wide participant caps.
        let mut builder = NodeBuilder::new().config(crate::system_config());
        configure(&mut builder);
        builder
            .create::<ipc::Service>()
            .expect("failed to create iceoryx2 IPC node — is the iceoryx2 daemon running?")
    })
}

/// Number of dead-node resource cleanups performed by [`cleanup_dead_nodes`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CleanupReport {
    /// Dead nodes whose stale shared-memory resources were reclaimed.
    pub cleaned: usize,
    /// Dead nodes that could not be cleaned (e.g. insufficient permissions).
    pub failed: usize,
}

/// Reclaim the shared-memory resources of *dead* nodes — processes that
/// crashed or were `SIGKILL`ed without a graceful shutdown, leaving stale
/// `/dev/shm/iox2_*` segments and registry entries behind. On the next launch
/// those orphans surface as `ServiceInCorruptedState`.
///
/// Unlike a blanket `rm -rf /dev/shm/iox2_*`, this is **safe to run while other
/// pipelines are live**: iceoryx2 only reclaims resources of nodes whose owning
/// process its monitoring has confirmed dead — never those of a live process.
/// That makes it suitable to run unconditionally at supervisor startup.
///
/// # TOCTOU caveat (kernel staff)
///
/// The liveness check and the `unlink(2)` are not atomic. Between "PID 1234 is
/// dead" and removing its segment, PID 1234 could be recycled by a new process.
/// On Linux the PID space wraps at `/proc/sys/kernel/pid_max` (default 32768),
/// so this is extremely unlikely in practice given the microsecond gap between
/// check and cleanup. A `pidfd`-based approach (`pidfd_open(2)`) would make the
/// check fully race-free, but iceoryx2 does not yet expose pidfd handles.
/// This is noted for future hardening — not a current risk for clinical
/// deployments where PID churn is low.
pub fn cleanup_dead_nodes() -> CleanupReport {
    // Same Config the nodes are built from (crate::system_config), so cleanup
    // scans the identical service domain — not iceoryx2's global default.
    let state = iceoryx2::node::Node::<ipc::Service>::cleanup_dead_nodes(crate::system_config());
    CleanupReport {
        cleaned: state.cleanups,
        failed: state.failed_cleanups,
    }
}
