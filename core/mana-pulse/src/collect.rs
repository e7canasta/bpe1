//! mana-pulse/src/collect.rs — Consumer side: subscribe to /Pulse and collect
//! the latest snapshot per source_id.
//!
//! This is the only consumer-facing code in the crate (everything else is the
//! producer). Isolating it here keeps the subscriber dependencies — iceoryx2,
//! bytemuck deserialization, `mana_utils::source_id_to_str` — out of the hot
//! producer path. `source_id_to_str` is a display helper that converts the
//! 32-byte `source_id` field to a printable `&str`; it lives in `mana-utils`
//! (not `mana-types`) because it is a general-purpose string utility, not a
//! uapi-stable type contract.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use mana_bus::{SliceSubscriber, Topic};
use mana_types::pulse::PulseSnapshotV1;

/// Subscribe to `{prefix}/Pulse` for `duration` and collect the latest
/// snapshot per source_id. Returns a BTreeMap keyed by source_id string.
///
/// Used by `mana-node` and `mana-ctl` — the shared subscribe-collect-dedup
/// pattern extracted from their individual implementations.
///
/// Callers handle Ctrl-C themselves — this function runs for the full duration.
pub fn collect_snapshots(
    prefix: &str,
    duration: Duration,
) -> anyhow::Result<BTreeMap<String, (PulseSnapshotV1, Instant)>> {
    // Canonical service name + payload alignment both derive from
    // `PulseSnapshotV1` — the SAME source the publisher uses — so this observer
    // can never disagree with the producer about the wire type (ADR: one
    // contract, all participants derive from it). `for_type_open` uses `open()`:
    // if no producer is running the service does not exist and we report "no
    // nodes" rather than conjuring a phantom service into being.
    let topic = Topic::<PulseSnapshotV1>::service(prefix);
    let node = mana_bus::current_node();
    let sub = match SliceSubscriber::for_type_open::<PulseSnapshotV1>(node, topic.name())? {
        Some(sub) => sub,
        None => return Ok(BTreeMap::new()), // no publisher yet → nothing running
    };

    let mut latest: BTreeMap<String, (PulseSnapshotV1, Instant)> = BTreeMap::new();
    // De-duplicate validation warnings: a single misbehaving producer (stale
    // schema, truncated payload) would otherwise flood the log at receive rate.
    // Warn once per distinct fault signature. Capped at 16 entries so a producer
    // with unbounded variability (e.g. corrupted source_id embedded in error)
    // never grows this set without bound. Beyond the cap new signatures are
    // silently dropped — the error itself is still ignored and the sample
    // skipped, it just won't get its own unique warning.
    let mut warned: Vec<String> = Vec::with_capacity(16);
    let deadline = Instant::now() + duration;

    while Instant::now() < deadline {
        match sub.receive() {
            Ok(Some(sample)) => {
                // Single source of truth for bounds + alignment + schema
                // (uapi invariant #3) lives in `mana_bus::validate_wire`.
                let snap = match mana_bus::validate_wire::<PulseSnapshotV1>(sample.payload()) {
                    Ok(s) => *s,
                    Err(e) => {
                        let sig = e.to_string();
                        if !warned.contains(&sig) {
                            if warned.len() < 16 {
                                warned.push(sig.clone());
                            }
                            tracing::warn!(
                                error = %sig,
                                len = sample.payload().len(),
                                "ignoring invalid pulse snapshot (identical warnings suppressed)"
                            );
                        }
                        continue;
                    }
                };
                let name = mana_utils::source_id_to_str(&snap.source_id).to_string();
                latest.insert(name, (snap, Instant::now()));
            }
            Ok(None) => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => {
                tracing::warn!(error = %e, "pulse receive error");
                break;
            }
        }
    }

    Ok(latest)
}
