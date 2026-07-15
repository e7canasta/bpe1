//! mana-types — Wire format contracts for the Mana platform.
//!
//! Every struct in this crate is `#[repr(C)]`, `bytemuck::Pod`, and
//! `bytemuck::Zeroable`. They travel through iceoryx2 shared memory as
//! raw bytes with zero serialization overhead.
//!
//! # ABI Stability
//!
//! Changing field order, adding/removing fields, or changing field types
//! is a **MAJOR version bump** and requires an RFC approved by two subsystem
//! maintainers. Every struct has a compile-time `size_of` assert to catch
//! accidental layout changes.
//!
//! # Clock Convention
//!
//! All `timestamp_ns: i64` fields carry wall-clock time (`CLOCK_REALTIME`)
//! in nanoseconds since the Unix epoch (1970-01-01T00:00:00Z). This is the
//! clock returned by `std::time::SystemTime::now()` on Linux.
//!
//! **Why CLOCK_REALTIME (not CLOCK_MONOTONIC)?** Multi-process pipelines
//! across different hosts need a shared temporal reference for event
//! correlation (e.g., "did the clinical event at camera-1 happen before
//! or after the nurse entered at camera-2?"). Monotonic clocks would drift
//! apart across reboots and machines.
//!
//! **Caveat:** `CLOCK_REALTIME` is subject to NTP adjustments and leap
//! seconds — it can jump backward by milliseconds during an NTP slew. So
//! `timestamp_ns` is the right clock for *what time did this happen* (forensics,
//! recording, cross-machine correlation) but the wrong one for *how long did
//! this take* and *what order did these occur in*.
//!
//! **Boot-monotonic companion (BC-009).** For durations and ordering, wire
//! types that originate timing now also carry a boot-monotonic stamp from
//! [`now_mono_boot_ns`] (`CLOCK_MONOTONIC`, raw via `clock_gettime`) — e.g.
//! [`frame::RawFrameV1::capture_mono_ns`]. Unlike `std::time::Instant`, its
//! epoch is the boot, so it is comparable **across processes on the same box**
//! (the deployment unit — ADR-015), which is exactly what e2e latency,
//! staleness, and multi-stream fusion need. It never steps under NTP. Measure
//! intervals with [`elapsed_us_mono`]; keep `timestamp_ns` for the wall-clock
//! questions above. The two clocks are kept side by side, never one instead of
//! the other.
//!
//! **Future:** `CLOCK_TAI` / PTP (IEEE 1588) if the pipeline ever needs
//! nanosecond-accurate clock sync *across machines* (out of scope while the
//! deployment unit is a single edge box).
//!
//! # Safety
//!
//! All types are Plain Old Data (POD): no pointers, no fat pointers,
//! no vtables, no custom `Drop`. All fields are primitives or fixed-size
//! arrays of primitives. This guarantees zero-copy transfer through
//! iceoryx2 shared memory.
//!
//! The crate aims for `no_std` compatibility (optional `std` feature for
//! `libc` clock functions). Currently compiles with `no_std` when `std`
//! feature is disabled but requires ~19 `#[cfg(feature = "std")]` gates
//! on `std::` / `Vec` / `vec!` references across stable/ and staging/
//! modules — tracked as a deferred item.
//!
//! # Types
//!
//! ## `stable/` — Public uapi contract (see ADR-001)
//!
//! Changing layout = MAJOR + RFC. These types are the platform's permanent ABI.
//!
//! | Module | Key types | Purpose |
//! |---|---|---|
//! | [`stable::frame`] | `RawFrameV1` | Video frame header — published by ingest |
//! | [`stable::detection`] | `DetectionV1`, `DetectionBatchV1` | Bounding box detections (max 128) |
//! | [`stable::pose`] | `PoseV1`, `PoseBatchV1` | COCO-17 keypoints (max 32 poses) |
//! | [`stable::segmentation`] | `SegmentV1`, `SegmentationBatchV1` | Instance masks (RLE/CompactMask) |
//! | [`stable::entity`] | `EntityV1`, `EntityBatchV1` | Tracked entities (HeaderTail wire, max 16) |
//! | [`stable::tracked_detection`] | `TrackedDetectionV1` | Tracker-internal per-track output (no wire channel) |
//! | [`stable::scene_msg`] | `SceneMsgV1`, `SceneEntityV1`, `EntityRole` | Spatial scene state |
//! | [`stable::event`] | `SceneEventV1`, `SceneEventType` | Clinical events (PatientInBed, FallDetected, ...) |
//! | [`stable::health`] | `HeartbeatV1` | Liveness heartbeat (hang detection) |
//! | [`stable::pulse`] | `PulseSnapshotV1`, `HistogramSnapshotV1` | Self-describing telemetry snapshot |
//! | [`stable::roi`] | `RoiConfigV1`, `ZoneV1` | Region-of-interest configuration |
//! | [`stable::roi_cmd`] | `RoiCommandV1` | Live ROI command (calib → inference hot-update) |
//! | [`stable::alarm`] | `AlarmV1`, `AlarmSeverity`, `alarm::code` | Safety-significant alarm events (published on `/Alarm`) — first type promoted from staging (2026-07-11) |
//! | [`stable::bbox`] | `BboxV1` | Shared bounding-box utilities |
//!
//! ## `staging/` — Clinical domain in active evolution (see ADR-001)
//!
//! Same wire discipline but layout changes allowed in MINOR releases.
//! Consume only within the workspace.
//!
//! | Module | Key types | Purpose |
//! |---|---|---|
//! | [`staging::bed_event`] | `BedEventV1`, `BedEventKind`, `BedSubstate` | Bed-monitoring state transitions and posture events |
//! | [`staging::body`] | `BodyPartV1`, `BodyBatchV1`, `PartId`, `Provenance` | Body-part primitives (head, torso, limbs) for body-plane estimation |
//! | [`staging::clinical_signal`] | `ClinicalSignalV1`, `SignalKind`, `Provenance` | Semantic signals between perceptors and workflow |
//! | [`staging::clinical_state`] | `ClinicalStateV1` | High-level clinical state of the room/patient |

#![cfg_attr(not(feature = "std"), no_std)]
// Unsafe is allowed ONLY for impl Send+Sync on #[repr(C)] POD types.
// Each block must have a // SAFETY: comment. New unsafe requires review.
// For SHM wire types, use the centralized unsafe_impl_shm_send! macro
// (below) instead of hand-writing unsafe blocks (ADR-001, kernel audit).
#![deny(unsafe_code)]

/// Centralized unsafe block for SHM wire-type safety traits.
///
/// Every `#[repr(C)]` wire type that travels over iceoryx2 SHM must satisfy:
/// - `bytemuck::Pod` — all bit patterns are valid
/// - `iceoryx2::ZeroCopySend` — safe for shared-memory placement
///
/// This macro is the **single audit point** for the two unsafe impls.
/// When a type's layout changes (MAJOR for `stable/`, MINOR for `staging/`),
/// the audit is here, not scattered across 16 source files. Use it instead
/// of hand-writing `unsafe impl Pod` / `unsafe impl ZeroCopySend`.
///
/// # Usage
///
/// For types that derive `Zeroable` (structs with `#[derive(Zeroable)]`):
/// ```ignore
/// unsafe_impl_shm_send!(DetectionV1);       // ZeroCopySend only
/// unsafe_impl_shm_send!(AlarmV1, pod);      // Pod + ZeroCopySend
/// ```
/// For types that need manual Zeroable+Pod (enums, unions, padding):
/// ```ignore
/// unsafe_impl_shm_send!(SignalKind, pod_zeroable);   // Zeroable + Pod + ZeroCopySend
/// ```
/// For union-containing wire structs that need Send+Sync:
/// ```ignore
/// unsafe_impl_shm_send!(SceneEventV1, send_sync);    // Send + Sync (union types)
/// ```
#[macro_export]
macro_rules! unsafe_impl_shm_send {
    ($type:ty) => {
        $crate::unsafe_impl_shm_send!(@zcs $type);
    };
    ($type:ty, pod) => {
        $crate::unsafe_impl_shm_send!(@pod $type);
        $crate::unsafe_impl_shm_send!(@zcs $type);
    };
    ($type:ty, pod_zeroable) => {
        $crate::unsafe_impl_shm_send!(@zeroable $type);
        $crate::unsafe_impl_shm_send!(@pod $type);
        $crate::unsafe_impl_shm_send!(@zcs $type);
    };
    ($type:ty, send_sync) => {
        $crate::unsafe_impl_shm_send!(@send_sync $type);
    };
    (@zeroable $type:ty) => {
        #[allow(unsafe_code)]
        // SAFETY: Zero representation is valid for this repr(C/enum/union)
        // type — all-bit-zero maps to a valid variant or union layout.
        // Centralized audit point per ADR-001.
        unsafe impl ::bytemuck::Zeroable for $type {}
    };
    (@pod $type:ty) => {
        #[allow(unsafe_code)]
        // SAFETY: repr(C) with only primitive fields / fixed-size arrays of
        // primitives. No pointers, no alloc, no interior mutability. All bit
        // patterns are valid. Centralized audit point — see ADR-001.
        unsafe impl ::bytemuck::Pod for $type {}
    };
    (@zcs $type:ty) => {
        #[cfg(feature = "iceoryx2")]
        #[allow(unsafe_code)]
        // SAFETY: repr(C) with only primitive fields / fixed-size arrays of
        // primitives. No pointers, no alloc, no interior mutability. Safe
        // for iceoryx2 shared-memory placement. Centralized audit per ADR-001.
        unsafe impl ::iceoryx2_bb_elementary_traits::zero_copy_send::ZeroCopySend for $type {}
    };
    (@send_sync $type:ty) => {
        #[allow(unsafe_code)]
        // SAFETY: repr(C) Pod type with no pointers, no alloc, no interior
        // mutability. Trivially Send+Sync. Manual impl needed because unions
        // and union-containing types don't auto-derive these traits.
        unsafe impl ::core::marker::Send for $type {}
        #[allow(unsafe_code)]
        unsafe impl ::core::marker::Sync for $type {}
    };
}

/// Trait for wire types that carry a schema version field.
///
/// Enables centralized bounds + alignment + schema validation via
/// [`mana_bus::SliceSubscriber::receive_latest_checked`].
///
/// Every `#[repr(C)]` publishable type that has a `schema_version` field
/// SHOULD implement this trait. The trait is the uapi contract: consumers
/// use the trait method, not the raw field, so a future layout change
/// (e.g. `u32` → `u16`) is encapsulated behind one impl.
pub trait SchemaVersioned: bytemuck::Pod {
    /// The schema version this binary was compiled against.
    const CURRENT_SCHEMA_VERSION: u32;
    /// Returns the schema version embedded in this wire message.
    fn schema_version(&self) -> u32;
}

/// Nanoseconds since the Unix epoch (1970-01-01T00:00:00Z), safe for the
/// wire-format `timestamp_ns: i64` fields.
///
/// Uses `i64::try_from(u128)` instead of `as i64` to document the
/// truncation contract — `u128` nanosecond values fit in `i64` until
/// June 2262, well past the expected lifetime of this wire format.
///
/// Returns `0` if the system clock is before the Unix epoch (pathological:
/// broken RTC, fuzzing, VM clock skew). Callers that require distinct
/// handling for this case should use `SystemTime` directly.
#[cfg(feature = "std")]
pub fn now_ns() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_nanos()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Monotonic nanosecond clock for ordering and duration measurement.
///
/// Unlike [`now_ns`] (wall-clock, which can jump backwards on an NTP step or a
/// corrected RTC), this is backed by a process-start `Instant` epoch and never
/// goes backwards. Use it for event ordering, latency measurement, and anything
/// that must stay correct across clock adjustments.
///
/// The epoch is per-process, so values are only comparable within the same
/// process — they are NOT a wall-clock timestamp and must not be put on the wire
/// as one.
#[cfg(feature = "std")]
pub fn now_mono_ns() -> u64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    EPOCH.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

/// Boot-monotonic nanosecond clock — `CLOCK_MONOTONIC`, raw, via `clock_gettime`.
///
/// Unlike [`now_mono_ns`] (whose epoch is a per-process `std::time::Instant`),
/// this reads the kernel's system-wide monotonic clock, whose epoch is the
/// **boot**. That makes two readings comparable **across processes on the same
/// machine and boot** — exactly what `std::time::Instant` cannot give you, and
/// what wire-format duration/ordering needs (BC-009).
///
/// Properties vs the wall clock ([`now_ns`]):
/// - Never steps backwards or jumps (immune to NTP corrections / leap seconds).
/// - NOT a wall-clock timestamp: the value is "ns since this boot", meaningless
///   across reboots or machines. Put it on the wire **alongside**, never instead
///   of, the wall clock — the wall clock stays the ground truth for forensics,
///   recording (`mana-bag`), and cross-machine correlation.
///
/// Use it for: end-to-end latency, staleness/age, event ordering, and
/// multi-stream fusion (all streams on one box share this clock).
#[cfg(feature = "std")]
pub fn now_mono_boot_ns() -> i64 {
    // SAFETY: clock_gettime writes a timespec we fully initialise; CLOCK_MONOTONIC
    // is always available on Linux. A non-zero return (cannot happen for a valid
    // clock id + writable timespec) leaves the zeroed value, yielding 0 — handled
    // by callers as "no monotonic info" rather than UB.
    #[allow(unsafe_code)]
    let ts = unsafe {
        let mut ts = core::mem::MaybeUninit::<libc::timespec>::zeroed();
        if libc::clock_gettime(libc::CLOCK_MONOTONIC, ts.as_mut_ptr()) != 0 {
            return 0;
        }
        ts.assume_init()
    };
    (ts.tv_sec as i64)
        .saturating_mul(1_000_000_000)
        .saturating_add(ts.tv_nsec as i64)
}

/// Plausible upper bound for an end-to-end pipeline latency: 1 hour in ns.
/// A measured delta outside `[0, this]` is a clock anomaly, not real latency.
pub const MAX_PLAUSIBLE_LATENCY_NS: i64 = 3_600_000_000_000;

/// Size of the model fingerprint field in bytes (SHA-256 hash).
/// Used by `DetectionBatchV1`, `PoseBatchV1`, `SegmentationBatchV1` (BC-012).
pub const FINGERPRINT_BYTES: usize = 32;

/// Default tracker confidence floor — detections below this threshold are
/// discarded by `mana-track`. `mana-viz` uses the same value to render ghost
/// boxes (detections that exist but won't become tracks). Keep in sync with
/// `TrackerParams::confidence_floor` default.
pub const TRACKER_DEFAULT_CONFIDENCE_FLOOR: f32 = 0.3;

/// Microseconds elapsed from a wire `timestamp_ns` ([`now_ns`], `CLOCK_REALTIME`)
/// to now — **hardened against the wall clock stepping** (NTP correction, leap
/// second, RTC fix).
///
/// End-to-end latency is inherently cross-process, so it can't use the
/// per-process [`now_mono_ns`] epoch; it must diff two wall-clock readings. A
/// clock step between producer and consumer then yields a negative delta (folds
/// to a false `0` under `saturating_sub`) or an implausible spike (poisons the
/// p99). Returns `None` for any delta outside `[0, MAX_PLAUSIBLE_LATENCY_NS]` so
/// the caller can count it as an anomaly instead of recording garbage in a
/// latency histogram. This is the right fix until a boot-monotonic wire
/// timestamp lands (a wire BC — see `10-breaking-changes.md`).
#[cfg(feature = "std")]
pub fn elapsed_us_since(timestamp_ns: i64) -> Option<u64> {
    let delta = now_ns().checked_sub(timestamp_ns)?;
    if (0..=MAX_PLAUSIBLE_LATENCY_NS).contains(&delta) {
        Some((delta / 1000) as u64)
    } else {
        None
    }
}

/// Microseconds elapsed from a boot-monotonic capture stamp ([`now_mono_boot_ns`])
/// to now — the clock-step-proof counterpart of [`elapsed_us_since`].
///
/// Because both readings come from `CLOCK_MONOTONIC` on the same box, an NTP
/// step can never produce a false `0` or a spurious spike here — so this is the
/// correct primitive for cross-process e2e latency and staleness in a
/// single-machine pipeline (ADR-015). The `[0, MAX_PLAUSIBLE_LATENCY_NS]` guard
/// remains, but now only fires for a genuinely foreign stamp (e.g. replaying a
/// `mana-bag` recorded on a *different* boot, whose monotonic epoch differs),
/// which the caller should count as an anomaly rather than record as latency.
///
/// # Safe-default contract (staleness consumers)
///
/// This function was NOT designed as an age-in-seconds clock — it is a *latency*
/// measurement with a 1-hour plausibility window. For staleness gating (the
/// clinical engine's `filter_stale_carriers`, the stale-stimulus guard in
/// `tick_inner_signals`), the contract is:
///
/// - `Some(age_us)` → age is measurable: compare against the stale threshold.
/// - `None` → age cannot be determined (stamp is too old, from another boot,
///   or in the future). **Treat as stale** — if you can't confirm freshness,
///   don't trust the signal. This mirrors `filter_stale_carriers`.
///
/// Every consumer that uses this function for staleness MUST follow this
/// safe-default rule. A consumer that treats `None` as "fresh" creates a
/// silent false-positive path (zombie signal feeds the FSM).
///
/// The correct filter expression is:
/// ```
/// # use mana_types::elapsed_us_mono;
/// # struct S { capture_mono_ns: (i64,) }
/// # let s = S { capture_mono_ns: (mana_types::now_mono_boot_ns(),) };
/// # let threshold: u64 = 5_000_000;
/// // stale  = capture_mono_ns != 0 AND NOT (elapsed_us_mono(mono) < threshold)
/// //        = is_none_or(|age| age >= threshold)
/// assert!(!(s.capture_mono_ns.0 != 0
///     && elapsed_us_mono(s.capture_mono_ns.0).is_none_or(|age| age >= threshold)));
/// ```
#[cfg(feature = "std")]
pub fn elapsed_us_mono(capture_mono_ns: i64) -> Option<u64> {
    let delta = now_mono_boot_ns().checked_sub(capture_mono_ns)?;
    if (0..=MAX_PLAUSIBLE_LATENCY_NS).contains(&delta) {
        Some((delta / 1000) as u64)
    } else {
        None
    }
}

pub mod stable;
pub mod staging;

// Backward-compatible re-exports (ADR-001).
// Existing code that uses `mana_types::frame::RawFrameV1` etc. continues to compile.
// New code SHOULD use `mana_types::stable::frame::RawFrameV1` or
// `mana_types::stable::alarm::AlarmV1` to signal intent.
pub use self::stable::alarm;
pub use self::stable::attention;
pub use self::stable::bbox;
pub use self::stable::ctl;
pub use self::stable::detection;
pub use self::stable::entity;
pub use self::stable::event;
pub use self::stable::frame;
pub use self::stable::health;
pub use self::stable::pose;
pub use self::stable::pulse;
pub use self::stable::roi;
pub use self::stable::roi_cmd;
pub use self::stable::scene_msg;
pub use self::stable::segmentation;
pub use self::stable::tracked_detection;
pub use self::stable::world_event;
pub use self::staging::bed_event;
pub use self::staging::body;
pub use self::staging::clinical_signal;
pub use self::staging::clinical_state;
pub use self::staging::degraded;

#[cfg(all(test, feature = "std"))]
mod proptest;

#[cfg(all(test, feature = "std"))]
mod clock_tests {
    use super::*;

    #[test]
    fn mono_boot_is_positive_and_non_decreasing() {
        let a = now_mono_boot_ns();
        let b = now_mono_boot_ns();
        assert!(a > 0, "CLOCK_MONOTONIC should be well past 0 ns since boot");
        assert!(
            b >= a,
            "monotonic clock must never go backwards ({b} < {a})"
        );
    }

    #[test]
    fn elapsed_us_mono_recent_is_some_and_small() {
        // A capture stamp ~1 ms in the past yields a small, present latency.
        let cap = now_mono_boot_ns() - 1_000_000;
        let us = elapsed_us_mono(cap).expect("recent mono stamp is plausible");
        assert!(us < 60_000_000, "≈1ms should not read as minutes ({us}us)");
    }

    #[test]
    fn elapsed_us_mono_future_stamp_is_none() {
        // A stamp ahead of now (foreign boot / corrupt) is an anomaly, not a 0.
        let cap = now_mono_boot_ns() + 10_000_000_000;
        assert_eq!(elapsed_us_mono(cap), None);
    }

    #[test]
    fn elapsed_us_mono_implausibly_old_is_none() {
        // A stamp from a different boot reads as an implausibly large delta.
        let cap = now_mono_boot_ns() - (MAX_PLAUSIBLE_LATENCY_NS + 1);
        assert_eq!(elapsed_us_mono(cap), None);
    }

    #[test]
    fn elapsed_us_recent_is_some_and_small() {
        // A timestamp ~1 ms in the past yields a small, present latency.
        let ts = now_ns() - 1_000_000;
        let us = elapsed_us_since(ts).expect("recent timestamp is plausible");
        assert!(us < 60_000_000, "≈1ms should not read as minutes ({us}us)");
    }

    #[test]
    fn elapsed_us_future_timestamp_is_none() {
        // Producer clock ahead of consumer (backward step on the reader): the
        // delta is negative → anomaly, not a false 0.
        let ts = now_ns() + 10_000_000_000;
        assert_eq!(elapsed_us_since(ts), None);
    }

    #[test]
    fn elapsed_us_implausibly_old_is_none() {
        // A forward clock jump inflates the delta past the plausible bound.
        let ts = now_ns() - (MAX_PLAUSIBLE_LATENCY_NS + 1);
        assert_eq!(elapsed_us_since(ts), None);
    }
}
