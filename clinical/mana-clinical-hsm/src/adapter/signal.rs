//! Signal-source adapter — carrier latchboard → `SceneContext` (R2 EPIC-C).

use core::time::Duration;

use mana_clinical_engine::{MAX_CARRIER_KINDS, MAX_PERSON_COUNT_WIRE};
use mana_clinical_states::{
    context::{PhaseOfDay, TimeOfDay},
    BBox, Location, Posture, SceneContext,
};
use mana_types::clinical_signal::{ClinicalSignalV1, SignalKind, POSTURE_LYING, POSTURE_UPRIGHT};

/// Populate a `SceneContext` from filtered carrier signals. Returns the resident
/// posture set this tick, so the engine can carry it as `last_posture` into the
/// next tick (posture hold across brief carrier gaps — see below).
///
/// `last_posture` is the posture held from the previous tick.
/// `bed_exit_stimulus` is `true` when the exit-detector emitted a `BedExit`
/// stimulus this tick (it confirmed `PostureLying` absent > its timeout).
pub fn populate_context_from_signals(
    ctx: &mut SceneContext,
    carriers: &[Option<ClinicalSignalV1>; MAX_CARRIER_KINDS],
    last_posture: Posture,
    bed_exit_stimulus: bool,
    now: Duration,
) -> Posture {
    ctx.mark_tick(now);

    let mut newest_wall_ns: i64 = 0;
    for carrier in carriers.iter().flatten() {
        newest_wall_ns = newest_wall_ns.max(carrier.wall_ns.0);
    }
    if newest_wall_ns > 0 {
        let total_secs = (newest_wall_ns as u64) / 1_000_000_000;
        let hour_of_day = ((total_secs / 3600) % 24) as u32;
        ctx.set_time_of_day(TimeOfDay::from_hour(hour_of_day));
        ctx.set_phase_of_day(PhaseOfDay::from_hour(hour_of_day));
    }

    let person_count = carriers
        .get(SignalKind::Occupancy.to_u16() as usize)
        .and_then(|s| s.as_ref())
        .and_then(|s| s.occupancy_data())
        .map(|d| d.count.min(MAX_PERSON_COUNT_WIRE))
        .unwrap_or(0);

    if person_count > 0 {
        let dummy = BBox {
            x: 0,
            y: 0,
            w: u16::MAX as u32,
            h: u16::MAX as u32,
            conf: 0.0,
        };
        let bboxes: Vec<BBox> = (0..person_count).map(|_| dummy).collect();
        ctx.update_detections(&bboxes);
    } else {
        ctx.update_detections(&[]);
    }

    let lying = carriers
        .get(SignalKind::PostureLying.to_u16() as usize)
        .and_then(|s| s.as_ref())
        .and_then(|s| s.posture_data());

    let upright = carriers
        .get(SignalKind::PostureUpright.to_u16() as usize)
        .and_then(|s| s.as_ref())
        .and_then(|s| s.posture_data());

    let posture_opt = match (lying, upright) {
        (Some(l), Some(u)) => {
            let lying_ts = carriers[SignalKind::PostureLying.to_u16() as usize]
                .as_ref()
                .map(|s| s.wall_ns.0)
                .unwrap_or(0);
            let upright_ts = carriers[SignalKind::PostureUpright.to_u16() as usize]
                .as_ref()
                .map(|s| s.wall_ns.0)
                .unwrap_or(0);
            if upright_ts >= lying_ts {
                Some((u.state, Posture::Standing))
            } else {
                Some((l.state, Posture::Lying))
            }
        }
        (Some(l), None) => Some((l.state, Posture::Lying)),
        (None, Some(u)) => Some((u.state, Posture::Standing)),
        (None, None) => None,
    };

    // Resolve the resident posture for THIS tick. The key clinical rule is the
    // gap handling: `update_detections` (called above) rebuilds the resident every
    // tick with a default posture, and `resident_posture()` defaults to `OutOfView`
    // — so if we did nothing on a tick without a posture carrier, the FSM would see
    // OutOfView and fire a FALSE bed-exit on *any* brief posture dropout (the
    // patient leaning forward and occluding their torso, keypoints lost for a frame
    // or two — the norm at a foot-of-bed camera). We must always set posture
    // deliberately:
    let posture = if let Some((state_byte, fallback)) = posture_opt {
        // Fresh carrier → trust it (and it becomes the new held posture).
        match state_byte {
            POSTURE_LYING => Posture::Lying,
            POSTURE_UPRIGHT => Posture::Sitting,
            _ => fallback,
        }
    } else if person_count == 0 {
        // Nobody present → OutOfView is correct (room empty / left).
        Posture::OutOfView
    } else if bed_exit_stimulus {
        // Patient present, no fresh posture, and the exit-detector INDEPENDENTLY
        // confirmed lying absent > its timeout → escalate to exit. This is the
        // fail-safe: a patient who genuinely got up while posture detection was
        // down. `OutOfView` is a universal exit in the bed FSM.
        Posture::OutOfView
    } else {
        // Patient present, brief posture gap, NO exit confirmation → HOLD the last
        // known posture. This is what stops the false bed-exit on transient dropout
        // — the carrier ladder resumes when posture recovers; only a *confirmed*
        // (stimulus) or *sustained* loss escalates. Never over-alert on a blink.
        last_posture
    };
    ctx.set_resident_state(posture, Location::Unknown);
    posture
}
