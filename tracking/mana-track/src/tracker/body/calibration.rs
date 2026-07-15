//! mana-track/src/tracker/body/calibration.rs — calibration drift detector (C3)
//!
//! Detects runtime camera displacement (bump, rotation, ROI shift) by
//! monitoring body part positions relative to the configured bed zone.
//!
//! Principle: calibration drift causes ALL estimated body parts to shift
//! in the same direction. Patient movement changes relative positions.
//! We track two independent signals — head-to-headboard and torso-center
//! distances — and trigger only when both deviate consistently.
//!
//! Design:
//!   - EMA-smooth head-to-headboard and torso-center-to-bed-center distances.
//!   - Baseline captured during warmup (first K frames with Measured parts).
//!   - After warmup, compare EMA values to baseline. If both exceed drift
//!     threshold simultaneously for M consecutive frames → degraded.
//!   - M-of-N confirmation prevents false positives from transient occlusion.
//!   - Once degraded, stays degraded until reset (or process restart).
//!   - Pinned to one track — other tracks are ignored. If the monitored
//!     track disappears, pinning resets and a new track is picked up.
//!
//! Signals:
//!   - `body.calibration_drift` pulse counter (inc on first detection)
//!   - `tracing::warn!(target: "alarm")` — visible in logs, triggers alarms
//!
//! Architecture:
//!   - CalibrationDriftDetector is an optional member of BodyEstimators
//!     (same pattern as MhpEstimator — builder method, Option field).
//!   - evaluate() is called inside estimate_all() after all parts computed.
//!   - Pure observer — reads parts, never modifies them.

use mana_types::staging::body::BodyPartV1;

use super::bed_zone::BedZone;

/// Configuration for the calibration drift detector.
#[derive(Debug, Clone)]
pub struct CalibrationDriftConfig {
    /// EMA smoothing factor in (0.0, 1.0]. Higher = more weight to recent frames.
    pub ema_alpha: f32,
    /// Normalised drift threshold in [0,1] coords (e.g. 0.03 = 3 % of frame dimension).
    /// When both EMA signals deviate from baseline by more than this, a drift
    /// frame is counted.
    pub drift_threshold: f32,
    /// Number of consecutive drift frames required to trigger degradation.
    pub confirm_count: u8,
    /// Number of frames with Measured head + torso needed to capture baseline.
    pub warmup_frames: u16,
}

impl Default for CalibrationDriftConfig {
    fn default() -> Self {
        Self {
            ema_alpha: 0.1,
            drift_threshold: 0.03,
            confirm_count: 30,
            warmup_frames: 60,
        }
    }
}

/// Runtime calibration drift detector.
///
/// Monitors body part positions across frames and emits degradation
/// when the configured bed zone no longer matches the camera's real
/// field of view.
#[derive(Debug, Clone)]
pub struct CalibrationDriftDetector {
    bed_zone: BedZone,
    config: CalibrationDriftConfig,

    /// EMA of signed head-to-headboard distance (positive = toward headboard).
    head_dist_ema: f32,
    /// EMA of signed torso-center-to-bed-center distance along bed axis.
    torso_dist_ema: f32,
    /// Whether the EMA has been seeded with the first measurement.
    ema_seeded: bool,
    /// Track ID being monitored. Pinned to the first track seen so the
    /// detector doesn't mix head positions from different tracks.
    monitoring_track_id: Option<u64>,
    /// Number of consecutive evaluations where the monitored track
    /// was NOT Measured (lost provenance, wrong track, or no data).
    /// When this exceeds warmup_frames, the pinning resets.
    monitored_missed: u16,
    /// Number of frames processed with Measured head + torso.
    warmup_count: u16,
    /// Baseline head distance captured at end of warmup.
    head_baseline: f32,
    /// Baseline torso distance captured at end of warmup.
    torso_baseline: f32,
    /// Consecutive frames where both signals exceeded threshold.
    drift_consecutive: u8,
    /// True once degradation confirmed — latches until reset.
    pub degraded: bool,
}

impl CalibrationDriftDetector {
    pub fn new(bed_zone: &BedZone, config: CalibrationDriftConfig) -> Self {
        Self {
            bed_zone: bed_zone.clone(),
            config,
            head_dist_ema: 0.0,
            torso_dist_ema: 0.0,
            ema_seeded: false,
            monitoring_track_id: None,
            monitored_missed: 0,
            warmup_count: 0,
            head_baseline: 0.0,
            torso_baseline: 0.0,
            drift_consecutive: 0,
            degraded: false,
        }
    }

    /// Reset all state so the detector can pin to a new track.
    fn reset(&mut self) {
        self.head_dist_ema = 0.0;
        self.torso_dist_ema = 0.0;
        self.ema_seeded = false;
        self.monitoring_track_id = None;
        self.monitored_missed = 0;
        self.warmup_count = 0;
        self.head_baseline = 0.0;
        self.torso_baseline = 0.0;
        self.drift_consecutive = 0;
    }

    /// Evaluate the 6 body parts for calibration drift.
    ///
    /// Called after all parts are estimated but before publishing.
    /// Pinned to the first track_id seen — ignores other tracks so
    /// the EMA doesn't average across different people's positions.
    /// If the monitored track disappears, resets and pins a new one.
    /// Returns true if drift was just detected this frame (for pulse counting).
    pub fn evaluate(
        &mut self,
        parts: &[BodyPartV1; 6],
        track_id: u64,
        track_age_frames: u32,
    ) -> bool {
        use mana_types::staging::body::{PartId, Provenance};
        if self.degraded {
            return false;
        }

        // ── Wrong track — reset drift chain, skip. ──────
        if let Some(monitored) = self.monitoring_track_id {
            if track_id != monitored {
                self.monitored_missed += 1;
                self.drift_consecutive = 0;
                if self.monitored_missed >= self.config.warmup_frames {
                    self.reset();
                }
                return false;
            }
        }

        let head = &parts[PartId::Head as usize];
        let torso = &parts[PartId::Torso as usize];

        // ── Non-Measured — reset drift chain, skip. ─────
        if head.provenance != Provenance::Measured.to_u8()
            || torso.provenance != Provenance::Measured.to_u8()
        {
            self.monitored_missed += 1;
            self.drift_consecutive = 0;
            if self.monitored_missed >= self.config.warmup_frames {
                self.reset();
            }
            return false;
        }

        // ── Monitored track present with Measured parts. ─
        self.monitored_missed = 0;

        // Compute signed distance from head to headboard along bed axis.
        let (hd_dx, hd_dy) = self.bed_zone.toward_headboard();
        let head_pt = head.point_xy().expect("Head part must use Point primitive");
        let head_dist = Self::signed_distance_along_bed_axis(
            head_pt,
            (self.bed_zone.cabecera.x, self.bed_zone.cabecera.y),
            (hd_dx, hd_dy),
        );

        // Compute signed distance from torso center to bed center along bed axis.
        let bed_cx = (self.bed_zone.cabecera.x + self.bed_zone.pies.x) * 0.5;
        let bed_cy = (self.bed_zone.cabecera.y + self.bed_zone.pies.y) * 0.5;
        let torso_cxcy = torso
            .bbox_cxcywh()
            .map(|b| (b.0, b.1))
            .unwrap_or((bed_cx, bed_cy));
        let torso_dist = Self::signed_distance_along_bed_axis(
            (torso_cxcy.0, torso_cxcy.1),
            (bed_cx, bed_cy),
            (hd_dx, hd_dy),
        );

        // EMA update. Seed with first measurement so the EMA starts at the
        // true value (no convergence period from 0). Pin track on first seed.
        let a = self.config.ema_alpha;
        if !self.ema_seeded {
            self.head_dist_ema = head_dist;
            self.torso_dist_ema = torso_dist;
            self.ema_seeded = true;
            self.monitoring_track_id = Some(track_id);
        } else {
            self.head_dist_ema = a * head_dist + (1.0 - a) * self.head_dist_ema;
            self.torso_dist_ema = a * torso_dist + (1.0 - a) * self.torso_dist_ema;
        }

        // Warmup phase — capture baseline once enough Measured frames seen.
        // Uses the raw distance (not EMA) so baseline is a true snapshot,
        // not a partially-converged rolling average.
        if self.warmup_count < self.config.warmup_frames {
            self.warmup_count += 1;
            if self.warmup_count == self.config.warmup_frames {
                self.head_baseline = head_dist;
                self.torso_baseline = torso_dist;
                return false;
            }
        }

        // Don't evaluate on very new tracks — Kalman hasn't converged.
        if track_age_frames < self.config.warmup_frames as u32 {
            return false;
        }

        // Drift detection: both signals must deviate from baseline
        // by more than threshold in the same direction.
        let head_drift = (self.head_dist_ema - self.head_baseline).abs();
        let torso_drift = (self.torso_dist_ema - self.torso_baseline).abs();
        let same_direction = (self.head_dist_ema - self.head_baseline).signum()
            == (self.torso_dist_ema - self.torso_baseline).signum();

        if head_drift > self.config.drift_threshold
            && torso_drift > self.config.drift_threshold
            && same_direction
        {
            self.drift_consecutive = self.drift_consecutive.saturating_add(1);
        } else {
            self.drift_consecutive = 0;
        }

        if self.drift_consecutive >= self.config.confirm_count && !self.degraded {
            self.degraded = true;
            return true;
        }
        false
    }

    /// Signed distance from a point to a reference along the bed axis.
    ///
    /// Positive = point is toward the headboard from ref_pt. Uses dot product
    /// with the bed direction vector — rotation-invariant.
    fn signed_distance_along_bed_axis(
        pt: (f32, f32),
        ref_pt: (f32, f32),
        bed_dir: (f32, f32),
    ) -> f32 {
        (pt.0 - ref_pt.0) * bed_dir.0 + (pt.1 - ref_pt.1) * bed_dir.1
    }

    /// Access baseline head distance.
    pub fn head_baseline(&self) -> f32 {
        self.head_baseline
    }

    /// Access baseline torso distance.
    pub fn torso_baseline(&self) -> f32 {
        self.torso_baseline
    }

    /// Access current head EMA.
    pub fn head_ema(&self) -> f32 {
        self.head_dist_ema
    }

    /// Access current torso EMA.
    pub fn torso_ema(&self) -> f32 {
        self.torso_dist_ema
    }
}
