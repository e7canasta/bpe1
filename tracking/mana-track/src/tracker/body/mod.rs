//! mana-track/src/tracker/body/mod.rs — body state estimator layer
//!
//! The body estimator enriches Entity state with stable geometric primitives
//! per body part (Head, Torso, Hands, Feet), each with provenance, confidence,
//! and per-part Kalman tracking.
//!
//! Architecture:
//!   - Pure functions compute positions from keypoints + mask + bed geometry.
//!   - Impure functions update per-part Kalman state in Track<K>.
//!   - The BodyEstimators bundle orchestrates the estimation DAG.
//!
//! Module layout follows the Erlang gen_server model: each estimator is its
//! own file with internal state, a handle_message entry point (estimate),
//! pure decision functions (tier 1/2/3 logic), and impure state-update
//! functions (Kalman predict/update).
//!
//! Shared constants —───────────────────────────────────────────────────────
//!
/// Fixed head size in normalised coords for the point Kalman.
///
/// 0.08 × 1920 ≈ 154 px — typical human head width at ~2 m with a standard
/// 90° HFOV lens. 0.10 × 1080 = 108 px height. Normalised to frame dimensions
/// so the Kalman operates in unit-invariant space regardless of resolution.
///
/// These are only consumed by `KalmanFilter::new(w, h)`. The in-tree
/// `BboxKalman` ignores them (centre-only filter). `SignalKalman` uses them
/// for centre↔top-left conversion when the `signal-primitives` feature is on.
/// In practice the head Kalman is point-only; these dimensions act as
/// a conservative prior for the Kalman measurement model.
pub(super) const HEAD_W: f32 = 0.08;
pub(super) const HEAD_H: f32 = 0.10;

/// Number of body parts in the estimation pipeline.
pub(super) const PART_COUNT: usize = 6;

/// Shared Kalman dt computation — i64 → f64 → clamp → f32.
///
/// Avoids precision loss from direct i64→f32 cast for nanosecond deltas
/// larger than ~16 ms. Clamps to `max_dt_secs` so a stream gap doesn't
/// blow up the Kalman extrapolation.
#[inline]
pub(super) fn compute_dt(ts_ns: i64, last_ns: i64, max_dt_secs: f32) -> f32 {
    ((ts_ns.saturating_sub(last_ns)) as f64 / 1e9)
        .max(0.0)
        .min(max_dt_secs as f64) as f32
}

/// Shared exponential confidence decay with sentinel guard.
///
/// Returns 0.0 if `base` is non-finite, `age_ms` is the sentinel (`u32::MAX`),
/// or exceeds `max_interpolation_ms`. Otherwise computes `base * exp(-rate * age_s)`
/// with a floor at 1e-9 to preserve the sentinel meaning of 0.0.
#[inline]
pub(super) fn decayed_confidence(
    base: f32,
    age_ms: u32,
    max_interpolation_ms: u32,
    conf_decay_per_sec: f32,
) -> f32 {
    if !base.is_finite() {
        return 0.0;
    }
    if age_ms >= max_interpolation_ms || age_ms == u32::MAX {
        return 0.0;
    }
    let age_s = age_ms as f32 / 1000.0;
    let decayed = base * (-conf_decay_per_sec * age_s).exp();
    decayed.max(1e-9).clamp(0.0, 1.0)
}

pub mod bed_zone;
pub mod bundle;
pub mod calibration;
pub mod head;
pub mod limb;
pub mod mhp;
pub mod torso;

#[cfg(test)]
mod tests;

// Re-exports — consumers outside `body/` use these paths:
//   crate::tracker::body::HeadEstimator
//   crate::tracker::body::LimbEstimator
//   etc.
pub use bed_zone::BedZone;
pub use bundle::BodyEstimators;
pub use calibration::{CalibrationDriftConfig, CalibrationDriftDetector};
pub use head::{HeadConfig, HeadEstimator};
pub use limb::{LimbConfig, LimbEstimator, LimbId, LimbKalmanParams, Tier3Strategy};
pub use mhp::{MhpConfig, MhpEstimator};
pub use torso::{TorsoConfig, TorsoEstimator};
