//! mana-bus/src/publisher.rs — Typed publisher over iceoryx2.

use crate::error::ManaBusError;
use iceoryx2::prelude::*;

/// Publisher for raw byte slices (`[u8]`) — used for HeaderTail transport.
pub struct SlicePublisher {
    inner: iceoryx2::port::publisher::Publisher<ipc::Service, [u8], ()>,
}

impl SlicePublisher {
    /// Create a publisher that sends a typed value plus a variable-length tail.
    ///
    /// Shortcut for `SlicePublisher::new(node, topic, align_of::<T>(), Some(size_of::<T>() + tail_bytes))`.
    /// `tail_bytes` is the maximum additional payload beyond the fixed header
    /// (e.g. frame pixels, entity masks). Use this as the default constructor
    /// for all typed `#[repr(C)]` services.
    pub fn for_type<T>(
        node: &iceoryx2::node::Node<ipc::Service>,
        topic_name: &str,
        tail_bytes: usize,
    ) -> Result<Self, ManaBusError> {
        Self::new(
            node,
            topic_name,
            std::mem::align_of::<T>(),
            Some(std::mem::size_of::<T>() + tail_bytes),
        )
    }

    /// Like [`for_type`](Self::for_type) but applies a declarative QoS profile
    /// (ADR-016). All participants of a topic must pass a compatible profile.
    pub fn for_type_with_qos<T>(
        node: &iceoryx2::node::Node<ipc::Service>,
        topic_name: &str,
        tail_bytes: usize,
        qos: crate::QosProfile,
    ) -> Result<Self, ManaBusError> {
        Self::new_with_qos(
            node,
            topic_name,
            std::mem::align_of::<T>(),
            Some(std::mem::size_of::<T>() + tail_bytes),
            qos,
        )
    }

    /// `max_slice_len` is an optional hint for the SHM chunk size. Pass
    /// `None` to use the default (smallest); pass `Some(n)` to pre-allocate
    /// for the known worst-case payload. This avoids a run-time grow
    /// operation on the first large loan.
    pub fn new(
        node: &iceoryx2::node::Node<ipc::Service>,
        topic_name: &str,
        payload_align: usize,
        max_slice_len: Option<usize>,
    ) -> Result<Self, ManaBusError> {
        Self::new_with_qos(
            node,
            topic_name,
            payload_align,
            max_slice_len,
            crate::QosProfile::DEFAULT,
        )
    }

    /// Like [`new`](Self::new) but applies a declarative QoS profile (ADR-016) to
    /// the service. All participants of a topic must pass a compatible profile
    /// (iceoryx2 fixes QoS at creation).
    pub fn new_with_qos(
        node: &iceoryx2::node::Node<ipc::Service>,
        topic_name: &str,
        payload_align: usize,
        max_slice_len: Option<usize>,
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

        // ── QoS skew guard (ADR-016): warn if the established service
        // config diverges from what we requested.  open_or_create() silently
        // adopts the first-creator's config; subsequent participants inherit
        // it without validation.  This log catches the mismatch so the
        // operator sees it in the startup log rather than diagnosing
        // silent data loss at 3am.  The guard is a warning, not an error:
        // a component that joins an existing service is still useful
        // (it can publish frames/detections), just with different QoS
        // than expected.  But the warning is LOUD so it gets investigated.
        Self::warn_qos_skew(topic_name, &qos, svc.static_config());

        let mut builder = svc.publisher_builder();
        if let Some(len) = max_slice_len {
            builder = builder.initial_max_slice_len(len);
        }
        let inner = builder
            .create()
            .map_err(|e| ManaBusError::PublisherCreate(topic_name.to_string(), e.to_string()))?;

        Ok(Self { inner })
    }

    pub fn loan_slice(
        &self,
        len: usize,
    ) -> Result<iceoryx2::sample_mut::SampleMut<ipc::Service, [u8], ()>, ManaBusError> {
        self.inner
            .loan_slice(len)
            .map_err(|e| ManaBusError::Loan(e.to_string()))
    }

    /// Compare the established service config against the requested QoS
    /// and `tracing::warn!` on any field divergence.  A mismatch means
    /// `open_or_create()` silently adopted a prior creator's config
    /// instead of ours — the operator needs to know QoS isn't what they
    /// configured.
    ///
    /// Delegates to the shared [`crate::qos::warn_qos_skew`] so the counter
    /// and checking logic have a single audit point for both publisher and
    /// subscriber paths.
    fn warn_qos_skew(
        topic: &str,
        requested: &crate::QosProfile,
        actual: &iceoryx2::service::static_config::publish_subscribe::StaticConfig,
    ) {
        crate::qos::warn_qos_skew(topic, requested, actual);
    }
}
