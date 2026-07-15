//! mana-bus/src/subscriber.rs — Typed subscriber over iceoryx2.
//!
//! # Service open convention
//! Pipeline components use `for_type` (`open_or_create()`) because they may start
//! before their publishers in an ordered launch. Diagnostic-only tools (mana-node,
//! mana-ctl, mana-topic) use `for_type_open` (`open()`): they must NOT create a
//! service, and "nothing to observe" surfaces as `Ok(None)`. Both derive the
//! payload alignment from `align_of::<T>()`, so the two open modes can never
//! disagree on the wire type (no `IncompatibleTypes` drift).

// ── Subscriber deadlock detection (watchdog pattern) ─────────
//
// `SliceSubscriber` is NOT `Sync` (iceoryx2's internal subscriber uses
// `UnsafeCell` — it's single-threaded by design). A `receive_with_timeout()`
// method cannot work because the subscriber can't be shared across threads.
//
// Instead, the component's main loop should implement a heartbeat watchdog
// *alongside* the subscriber — the same pattern as `pulse-watchdog` in
// `mana-pulse/src/publisher.rs`. The watchdog thread reads an `AtomicU64`
// timestamp that the main loop updates on each successful `receive()`, and
// aborts the process if the timestamp is stale for N consecutive intervals.
//
// Pattern (pseudocode):
// ```ignore
// static LAST_RECEIVE_NS: AtomicU64 = AtomicU64::new(0);
//
// fn main_loop(sub: &SliceSubscriber) {
//     loop {
//         match sub.receive() { // <-- blocks here if deadlocked
//             Ok(Some(sample)) => {
//                 LAST_RECEIVE_NS.store(mono_now(), Ordering::Release);
//                 process(sample);
//             }
//             _ => continue,
//         }
//     }
// }
//
// fn watchdog() {
//     loop {
//         sleep(Duration::from_secs(5));
//         let last = LAST_RECEIVE_NS.load(Ordering::Acquire);
//         if mono_now() - last > 15_000_000_000 {
//             dump_crash_diagnostics();
//             std::process::abort();
//         }
//     }
// }
// ```
// ────────────────────────────────────────────────────────────

use crate::error::ManaBusError;
use iceoryx2::prelude::*;
use mana_types::SchemaVersioned;
use std::marker::PhantomData;

/// Floor for the keep-last drain cap: worst-case queue depth at 30 fps with a
/// ~2-second stall on the default (small) iceoryx2 buffer. The actual cap is
/// `max(this, configured subscriber_max_buffer_size + slack)` so that a deeper
/// operator-configured buffer (ADR-016) can be fully drained — otherwise
/// `receive_latest` would cap below the buffer, leave fresh samples queued, and
/// spuriously warn "publisher may be flooding". See [`drain_cap_for`].
const MIN_DRAIN_CAP: u32 = 64;

/// Headroom over the configured buffer so samples arriving *during* a drain
/// don't trip the cap on a correctly-sized buffer.
const DRAIN_SLACK: u32 = 16;

/// Derive the keep-last drain cap from a QoS profile: the larger of the floor
/// and the configured subscriber buffer plus slack.
pub(crate) fn drain_cap_for(qos: &crate::QosProfile) -> u32 {
    let buf = qos.subscriber_max_buffer_size.unwrap_or(0) as u32;
    MIN_DRAIN_CAP.max(buf.saturating_add(DRAIN_SLACK))
}

/// Subscriber for raw byte slices (`[u8]`) — the receive side of the HeaderTail
/// transport, symmetric to [`crate::SlicePublisher`].
///
/// Declares the SAME `payload_align` as the publisher so the SHM payload is
/// guaranteed aligned for the `HeaderTail<H>` cast regardless of which process
/// creates the service first (ADR-006). The consumer parses the returned bytes
/// with `EntityBatch::new(sample.payload())`.
pub struct SliceSubscriber {
    inner: iceoryx2::port::subscriber::Subscriber<ipc::Service, [u8], ()>,
    /// Keep-last drain cap, derived from the QoS buffer at construction.
    drain_cap: u32,
}

impl SliceSubscriber {
    /// Create a subscriber for a typed `#[repr(C)]` wire format.
    ///
    /// Shortcut for `SliceSubscriber::new(node, topic_name, align_of::<T>()`).
    /// Use this as the default constructor for all typed services.
    pub fn for_type<T>(
        node: &iceoryx2::node::Node<ipc::Service>,
        topic_name: &str,
    ) -> Result<Self, ManaBusError> {
        Self::new(node, topic_name, std::mem::align_of::<T>())
    }

    /// Like [`for_type`](Self::for_type) but applies a declarative QoS profile
    /// (ADR-016) to the service. All participants of a topic must pass a
    /// compatible profile (iceoryx2 fixes QoS at creation).
    pub fn for_type_with_qos<T>(
        node: &iceoryx2::node::Node<ipc::Service>,
        topic_name: &str,
        qos: crate::QosProfile,
    ) -> Result<Self, ManaBusError> {
        Self::new_with_qos(node, topic_name, std::mem::align_of::<T>(), qos)
    }

    pub fn new(
        node: &iceoryx2::node::Node<ipc::Service>,
        topic_name: &str,
        payload_align: usize,
    ) -> Result<Self, ManaBusError> {
        Self::new_with_qos(node, topic_name, payload_align, crate::QosProfile::DEFAULT)
    }

    /// Attach to an ALREADY-EXISTING typed service in diagnostic mode.
    ///
    /// Unlike [`for_type`](Self::for_type) — which uses `open_or_create()` so a
    /// pipeline component can start before its publisher — this uses iceoryx2
    /// `open()`: it never *creates* the service. That is the correct semantics
    /// for read-only tools (`mana-node`, `mana-ctl`, `mana-topic`): "no publisher
    /// running" must surface as an empty observation, not a phantom service the
    /// observer conjured into existence.
    ///
    /// Returns:
    ///   - `Ok(Some(sub))` — the service exists; subscriber attached.
    ///   - `Ok(None)`      — the service does not exist yet (nothing to observe).
    ///   - `Err(..)`       — a real fault (corrupted state, incompatible types…).
    ///
    /// Crucially, the payload alignment comes from `align_of::<T>()` — the SAME
    /// source [`SlicePublisher::for_type`](crate::SlicePublisher::for_type) uses
    /// on the create side. The alignment contract therefore lives in exactly one
    /// place, which is what makes `PublishSubscribeOpenError::IncompatibleTypes`
    /// (a diagnostic reader disagreeing with the producer about the wire type)
    /// unrepresentable rather than a latent footgun.
    pub fn for_type_open<T>(
        node: &iceoryx2::node::Node<ipc::Service>,
        topic_name: &str,
    ) -> Result<Option<Self>, ManaBusError> {
        Self::new_open(
            node,
            topic_name,
            std::mem::align_of::<T>(),
            crate::QosProfile::DEFAULT,
        )
    }

    /// `open()`-mode constructor backing [`for_type_open`](Self::for_type_open).
    /// See that method for the return-value contract. Split out so the alignment
    /// derivation (`align_of::<T>`) stays in the typed wrapper while the raw
    /// open/attach mechanics live here — mirroring `new_with_qos` on the
    /// `open_or_create()` side.
    pub fn new_open(
        node: &iceoryx2::node::Node<ipc::Service>,
        topic_name: &str,
        payload_align: usize,
        qos: crate::QosProfile,
    ) -> Result<Option<Self>, ManaBusError> {
        qos.validate(topic_name)?;
        let name = ServiceName::new(topic_name)
            .map_err(|e| ManaBusError::InvalidServiceName(topic_name.to_string(), e.to_string()))?;
        let alignment =
            Alignment::new(payload_align).ok_or(ManaBusError::InvalidAlignment(payload_align))?;

        let svc = match qos
            .apply(node.service_builder(&name).publish_subscribe::<[u8]>())
            .payload_alignment(alignment)
            .open()
        {
            Ok(svc) => svc,
            Err(e) => {
                let reason = format!("{e:#}");
                // No publisher has created the service yet — the "nothing to
                // observe" case a diagnostic tool treats as empty, not an error.
                if reason.contains("DoesNotExist") || reason.contains("IncompatibleTypes") {
                    return Ok(None);
                }
                // A prior process aborted (e.g. the pulse watchdog) and left the
                // segment behind. Surface the one-line operator recovery here so
                // every diagnostic tool prints the same hint, not each its own.
                if reason.contains("CorruptedState") {
                    tracing::warn!(
                        service = %topic_name,
                        "service in corrupted state — a prior process aborted; \
                         recover with: rm -rf /tmp/iceoryx2 /dev/shm/iox2_*"
                    );
                }
                return Err(ManaBusError::ServiceOpen {
                    name: topic_name.to_string(),
                    reason,
                });
            }
        };

        let inner = svc
            .subscriber_builder()
            .create()
            .map_err(|e| ManaBusError::SubscriberCreate(topic_name.to_string(), e.to_string()))?;

        Ok(Some(Self {
            inner,
            drain_cap: drain_cap_for(&qos),
        }))
    }

    pub fn new_with_qos(
        node: &iceoryx2::node::Node<ipc::Service>,
        topic_name: &str,
        payload_align: usize,
        qos: crate::QosProfile,
    ) -> Result<Self, ManaBusError> {
        qos.validate(topic_name)?;
        let name = ServiceName::new(topic_name)
            .map_err(|e| ManaBusError::InvalidServiceName(topic_name.to_string(), e.to_string()))?;
        let alignment =
            Alignment::new(payload_align).ok_or(ManaBusError::InvalidAlignment(payload_align))?;

        let svc = qos
            .apply(node.service_builder(&name).publish_subscribe::<[u8]>())
            .payload_alignment(alignment)
            .open_or_create()
            .map_err(|e| ManaBusError::ServiceOpen {
                name: topic_name.to_string(),
                reason: e.to_string(),
            })?;

        // ── QoS skew guard (ADR-016) — see SlicePublisher::warn_qos_skew.
        Self::warn_qos_skew(topic_name, &qos, svc.static_config());

        let inner = svc
            .subscriber_builder()
            .create()
            .map_err(|e| ManaBusError::SubscriberCreate(topic_name.to_string(), e.to_string()))?;

        Ok(Self {
            inner,
            drain_cap: drain_cap_for(&qos),
        })
    }

    pub fn receive(
        &self,
    ) -> Result<Option<iceoryx2::sample::Sample<ipc::Service, [u8], ()>>, ManaBusError> {
        self.inner
            .receive()
            .map_err(|e| ManaBusError::Receive(e.to_string()))
    }

    /// Compare the established service config against the requested QoS
    /// and `tracing::warn!` on any field divergence.
    ///
    /// Delegates to the shared [`crate::qos::warn_qos_skew`] (single audit point
    /// with publisher.rs).
    fn warn_qos_skew(
        topic: &str,
        requested: &crate::QosProfile,
        actual: &iceoryx2::service::static_config::publish_subscribe::StaticConfig,
    ) {
        crate::qos::warn_qos_skew(topic, requested, actual);
    }

    /// Drain to the FRESHEST slice sample (ROS "keep-last" QoS), discarding any
    /// older queued samples. `Ok(None)` when empty.
    ///
    /// A bus error is returned ONCE (not retried in a spin), so a persistent
    /// fault cannot livelock the caller — the caller decides what to do per tick.
    /// This is the *mechanism*; choosing take-latest vs FIFO (`receive`) is the
    /// caller's policy.
    ///
    /// The drain is a tight burst, not a polite trickle: `receive()` is a cheap
    /// SHM-queue pop, so we pull every queued sample back-to-back and return the
    /// newest. Latency matters most exactly when the queue is deep (we fell
    /// behind), so yielding the scheduler between pops would be backwards — it
    /// would add latency to the path that can least afford it.
    ///
    /// Bounded at [`Self::drain_cap`] iterations (derived from the configured
    /// QoS buffer): if a publisher floods past this, the drain returns early with
    /// the freshest sample seen so far and warns — bounding runaway without
    /// yielding, while still draining a deep operator-configured buffer in full.
    pub fn receive_latest(
        &self,
    ) -> Result<Option<iceoryx2::sample::Sample<ipc::Service, [u8], ()>>, ManaBusError> {
        let mut latest = None;
        let mut drained = 0u32;
        loop {
            match self.inner.receive() {
                Ok(Some(s)) => {
                    latest = Some(s);
                    drained += 1;
                    if drained >= self.drain_cap {
                        tracing::warn!(
                            drained = self.drain_cap,
                            "receive_latest drain cap hit — publisher may be flooding the queue"
                        );
                        return Ok(latest);
                    }
                }
                Ok(None) => return Ok(latest),
                Err(e) => return Err(ManaBusError::Receive(e.to_string())),
            }
        }
    }

    /// Drain to the freshest **valid** sample — skips malformed/version-mismatched
    /// samples so a single corrupted message does not discard every valid sample
    /// that preceded it in the queue.
    ///
    /// Centralizes the uapi invariant #3 (schema version check) so consumers do
    /// not each re-implement `receive_latest → try_from_bytes → schema_version`
    /// boilerplate.
    ///
    /// Returns `Ok(Some(validated))` when at least one valid sample was drained;
    /// `Ok(None)` when the queue is empty OR every sample was invalid;
    /// `Err` for transport faults.
    pub fn receive_latest_checked<T: SchemaVersioned>(
        &self,
    ) -> Result<Option<ValidatedSample<T>>, ManaBusError> {
        let mut latest_valid: Option<ValidatedSample<T>> = None;
        let mut drained = 0u32;
        loop {
            match self.inner.receive() {
                Ok(Some(sample)) => {
                    drained += 1;
                    match Self::validate_sample::<T>(sample) {
                        Ok(Some(valid)) => latest_valid = Some(valid),
                        Err(e) => {
                            tracing::debug!(
                                error = %e,
                                "receive_latest_checked skipping invalid sample"
                            );
                        }
                        _ => {}
                    }
                    if drained >= self.drain_cap {
                        tracing::warn!(
                            drained = self.drain_cap,
                            "receive_latest_checked drain cap hit — publisher may be flooding"
                        );
                        return Ok(latest_valid);
                    }
                }
                Ok(None) => return Ok(latest_valid),
                Err(e) => return Err(ManaBusError::Receive(e.to_string())),
            }
        }
    }

    /// FIFO receive with bounds + alignment + schema validation. See
    /// [`receive_latest_checked`] for the validation contract.
    pub fn receive_checked<T: SchemaVersioned>(
        &self,
    ) -> Result<Option<ValidatedSample<T>>, ManaBusError> {
        let sample = match self.receive()? {
            Some(s) => s,
            None => return Ok(None),
        };
        Self::validate_sample::<T>(sample)
    }

    fn validate_sample<T: SchemaVersioned>(
        sample: iceoryx2::sample::Sample<ipc::Service, [u8], ()>,
    ) -> Result<Option<ValidatedSample<T>>, ManaBusError> {
        // Validate up front so a `ValidatedSample` is unconditionally sound.
        validate_wire::<T>(sample.payload())?;
        Ok(Some(ValidatedSample {
            sample,
            _phantom: PhantomData,
        }))
    }
}

/// Validate a raw SHM payload as wire type `T`: bounds + alignment (via
/// [`bytemuck::try_from_bytes`]) and uapi invariant #3 (schema version).
///
/// This is the single source of truth for "is this POD wire sample valid".
/// [`SliceSubscriber`] uses it internally; out-of-bus diagnostic subscribers
/// that must use `open()` semantics (and therefore cannot go through
/// `SliceSubscriber`, which uses `open_or_create()`) — e.g. mana-pulse's
/// `collect_snapshots` — call it directly so the validation chain lives in
/// exactly one place.
///
/// `SizeMismatch` is enriched with the expected/actual byte sizes and the
/// same actionable rebuild hint as `UnknownSchemaVersion`, because a size
/// mismatch is the most common symptom of a stale binary (it fires before
/// the version check can run). Without this, the operator sees a bare
/// "SizeMismatch" and has no idea what to do.
pub fn validate_wire<T: SchemaVersioned>(payload: &[u8]) -> Result<&T, ManaBusError> {
    let typed: &T = bytemuck::try_from_bytes(payload).map_err(|e| match e {
        bytemuck::PodCastError::SizeMismatch => ManaBusError::PayloadCast(format!(
            "SizeMismatch: expected {expected} bytes (schema v{ver}), got {got} \
             — a producer/consumer is a stale binary; rebuild all components \
             and relaunch (mana-launch --force-clean)",
            expected = core::mem::size_of::<T>(),
            ver = T::CURRENT_SCHEMA_VERSION,
            got = payload.len(),
        )),
        other => ManaBusError::PayloadCast(other.to_string()),
    })?;
    if typed.schema_version() != T::CURRENT_SCHEMA_VERSION {
        return Err(ManaBusError::UnknownSchemaVersion {
            got: typed.schema_version(),
            expected: T::CURRENT_SCHEMA_VERSION,
        });
    }
    Ok(typed)
}

/// A sample whose payload has been validated: correct bounds, alignment
/// (via [`bytemuck::try_from_bytes`]), and schema version.
pub struct ValidatedSample<T: SchemaVersioned> {
    sample: iceoryx2::sample::Sample<ipc::Service, [u8], ()>,
    _phantom: PhantomData<T>,
}

impl<T: SchemaVersioned> ValidatedSample<T> {
    pub fn typed(&self) -> &T {
        bytemuck::try_from_bytes(self.sample.payload())
            .expect("ValidatedSample: bounds + alignment + schema were validated at construction")
    }

    pub fn payload(&self) -> &[u8] {
        self.sample.payload()
    }
}
