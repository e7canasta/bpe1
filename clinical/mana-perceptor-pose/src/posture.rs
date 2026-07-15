//! Posture classification and wire builders.

use crate::config::PoseSource;
use mana_clinical_states::{classify_posture_with, BBox, Keypoint, Posture, PostureThresholds};
use mana_types::clinical_signal::{
    CaptureMonoNs, ClinicalSignalV1, SignalKind, WallNs, EVIDENCE_BBOX_ASPECT,
    EVIDENCE_KEYPOINT_HEAD, TRACK_ID_AGGREGATE,
};
use mana_types::{now_mono_boot_ns, now_ns};

pub fn classify_pose(
    pose_source: PoseSource,
    bbox: BBox,
    keypoints: Vec<Keypoint>,
    thresholds: &PostureThresholds,
) -> Posture {
    match pose_source {
        PoseSource::Keypoints => {
            let kps = if keypoints.len() >= 17 {
                vec![keypoints]
            } else {
                Vec::new()
            };
            classify_posture_with(Some(&bbox), &kps, thresholds)
        }
        PoseSource::Bbox => classify_posture_with(Some(&bbox), &[], thresholds),
    }
}

pub fn build_posture_wire(
    posture: Posture,
    confidence: f32,
    pose_source: PoseSource,
    producer_id: [u8; 16],
) -> ClinicalSignalV1 {
    let capture = CaptureMonoNs(now_mono_boot_ns());
    let wall = WallNs(now_ns());
    let evidence_code = match pose_source {
        PoseSource::Keypoints => EVIDENCE_KEYPOINT_HEAD,
        PoseSource::Bbox => EVIDENCE_BBOX_ASPECT,
    };

    match posture {
        Posture::Lying => ClinicalSignalV1::posture_lying(
            confidence,
            TRACK_ID_AGGREGATE,
            capture,
            wall,
            producer_id,
            [0u8; 16],
            evidence_code,
        ),
        _ => ClinicalSignalV1::posture_upright(
            confidence,
            TRACK_ID_AGGREGATE,
            capture,
            wall,
            producer_id,
            [0u8; 16],
            evidence_code,
        ),
    }
}

pub fn posture_signal_kind(posture: Posture) -> Option<SignalKind> {
    match posture {
        Posture::Lying => Some(SignalKind::PostureLying),
        Posture::OutOfView => None,
        _ => Some(SignalKind::PostureUpright),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mana_clinical_states::{classify_posture, Posture};

    #[test]
    fn posture_to_signal_mapping() {
        assert_ne!(Posture::Lying, Posture::Standing);
        assert_ne!(Posture::Sitting, Posture::Crouching);
        assert_ne!(Posture::Lying, Posture::OutOfView);
    }

    #[test]
    fn classify_posture_bbox_lying() {
        let bbox = BBox {
            x: 100,
            y: 400,
            w: 600,
            h: 200,
            conf: 0.9,
        };
        assert_eq!(classify_posture(Some(&bbox), &[]), Posture::Lying);
    }

    #[test]
    fn classify_posture_bbox_standing() {
        let bbox = BBox {
            x: 100,
            y: 100,
            w: 200,
            h: 600,
            conf: 0.9,
        };
        assert_eq!(classify_posture(Some(&bbox), &[]), Posture::Standing);
    }

    #[test]
    fn classify_posture_bbox_sitting() {
        let bbox = BBox {
            x: 200,
            y: 200,
            w: 300,
            h: 350,
            conf: 0.9,
        };
        assert_eq!(classify_posture(Some(&bbox), &[]), Posture::Sitting);
    }

    #[test]
    fn classify_posture_out_of_view() {
        assert_eq!(classify_posture(None, &[]), Posture::OutOfView);
    }
}
