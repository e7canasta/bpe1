//! FsmTreeBuilder — domain-level construction of the FSM tree.
//!
//! Extracted from [`super::BrainService`] to separate **domain construction**
//! from **application orchestration** (Fowler's Separation of Concerns).
//!
//! The builder takes a [`ServiceConfig`] and produces a fully wired
//! [`FsmTree`] + timer registration + composite rules.

use crate::config::{RoiKind, ServiceConfig};
use crate::states::bed::BedState;
use crate::states::rails::BedRails;
use crate::states::resident::ResidentActivity;
use crate::states::room::RoomOccupancy;
use crate::states::timers::{self, well_known, CompositeCondition, TimerDef, TimerKind};
use crate::states::tree::FsmTree;
use crate::states::{FsmId, SceneContext, StateMachine};

use super::{CompositeRule, Cooldown};

/// Populate zones from config ROIs (kernel infrastructure, always active).
pub(crate) fn populate_zones(config: &ServiceConfig, ctx: &mut SceneContext) {
    let bed_roi = config.rois.iter().find(|r| r.kind == RoiKind::Bed).cloned();

    for roi in &config.rois {
        let kind = match roi.kind {
            RoiKind::Bed => crate::states::context::ZoneKind::Bed,
            RoiKind::Entry => crate::states::context::ZoneKind::Entry,
            RoiKind::Bathroom => crate::states::context::ZoneKind::Bathroom,
            RoiKind::Chair => crate::states::context::ZoneKind::Chair,
            RoiKind::Walkway => crate::states::context::ZoneKind::Walkway,
            RoiKind::Rail => crate::states::context::ZoneKind::Rail,
            RoiKind::Custom | _ => crate::states::context::ZoneKind::Custom,
        };
        let bed_id = if roi.kind == RoiKind::Rail {
            bed_roi.as_ref().map(|b| b.id.clone())
        } else {
            None
        };
        ctx.add_zone(crate::states::context::Zone {
            id: roi.id.clone(),
            kind,
            roi: roi.clone(),
            bed_id,
        });
    }
    if let Some(ref roi) = bed_roi {
        ctx.ensure_bed(&roi.id, Some(roi.clone()));
    }
}

/// Build the full FSM tree from config, populate zones, and register timers.
pub(crate) fn build_fsm_tree(config: &ServiceConfig, ctx: &mut SceneContext) -> FsmTree {
    populate_zones(config, ctx);

    let mut tree = FsmTree::new();
    let mut next_id = 0u32;
    let mut id = || {
        let i = next_id;
        next_id += 1;
        FsmId(i)
    };
    let bed_roi = config.rois.iter().find(|r| r.kind == RoiKind::Bed).cloned();

    let mut room = RoomOccupancy::new(
        id(),
        config.fsm.empty_timeout_ticks,
        &config.fsm.models.person_detect,
        &config.fsm.streams.room_occupancy,
        crate::states::GuardPolicy::Periodic(std::time::Duration::from_millis(
            config.fsm.person_detect_interval_ms,
        )),
    );

    let mut resident = ResidentActivity::new(
        id(),
        bed_roi.clone(),
        config.fsm.fall_confirm_ticks,
        &config.fsm.models.pose,
        &config.fsm.streams.resident_activity,
    );

    if let Some(ref roi) = bed_roi {
        let mut bed = BedState::new(
            id(),
            roi.id.clone(),
            Some(roi.clone()),
            config.fsm.edge_alert_ticks,
        );
        bed.set_active(true);

        let rail_rois: Vec<_> = config
            .rois
            .iter()
            .filter(|r| r.kind == RoiKind::Rail)
            .cloned()
            .collect();
        if !rail_rois.is_empty() {
            let mut rails = BedRails::new(
                id(),
                roi.id.clone(),
                &rail_rois,
                &config.fsm.models.bed_rails,
                &config.fsm.streams.bed_rails,
                300, // rails_grace_ticks default (config field TBD)
            );
            rails.set_active(true);
            bed.add_child(Box::new(rails));
        }

        resident.add_child(Box::new(bed));
    }

    room.add_child(Box::new(resident));
    tree.set_root(Box::new(room));
    tree
}

/// Build the standard composite alert rules.
pub(crate) fn build_composites() -> Vec<CompositeRule> {
    vec![
        CompositeRule {
            condition: CompositeCondition::All(vec![
                CompositeCondition::TimerAtLeast {
                    id: well_known::edge_duration(),
                    ticks: 180,
                },
                CompositeCondition::Timer(well_known::is_night()),
            ]),
            code: "BED_EXIT_IMMINENT".into(),
            severity: "critical".into(),
            emitted: false,
            cooldown: Cooldown::new(5),
        },
        CompositeRule {
            condition: CompositeCondition::TimerAtLeast {
                id: well_known::stillness_duration(),
                ticks: 600,
            },
            code: "STILLNESS_ALERT".into(),
            severity: "warning".into(),
            emitted: false,
            cooldown: Cooldown::new(10),
        },
        CompositeRule {
            condition: CompositeCondition::TimerAtLeast {
                id: well_known::restlessness_duration(),
                ticks: 300,
            },
            code: "RESTLESSNESS_ALERT".into(),
            severity: "info".into(),
            emitted: false,
            cooldown: Cooldown::new(10),
        },
        CompositeRule {
            condition: CompositeCondition::TimerAtLeast {
                id: well_known::empty_duration(),
                ticks: 10,
            },
            code: "BED_VACATED".into(),
            severity: "info".into(),
            emitted: false,
            cooldown: Cooldown::new(20),
        },
    ]
}

/// Register the standard clinical timers used by composite rules and FSMs.
pub(crate) fn register_standard_timers(ctx: &mut SceneContext) {
    let reg = ctx.timer_registry_mut();

    reg.register(TimerDef {
        id: well_known::is_night(),
        kind: TimerKind::Duration,
        condition: timers::conditions::is_night,
    });
    reg.register(TimerDef {
        id: well_known::on_floor_duration(),
        kind: TimerKind::Duration,
        condition: timers::conditions::is_on_floor,
    });
    reg.register(TimerDef {
        id: well_known::standing_duration(),
        kind: TimerKind::Duration,
        condition: timers::conditions::is_standing,
    });
    reg.register(TimerDef {
        id: well_known::lying_duration(),
        kind: TimerKind::Duration,
        condition: timers::conditions::is_lying,
    });
    reg.register(TimerDef {
        id: well_known::occupied_duration(),
        kind: TimerKind::Duration,
        condition: timers::conditions::bed_occupied,
    });
    reg.register(TimerDef {
        id: well_known::edge_duration(),
        kind: TimerKind::Duration,
        condition: timers::conditions::resident_at_edge,
    });
    reg.register(TimerDef {
        id: well_known::empty_duration(),
        kind: TimerKind::Duration,
        condition: timers::conditions::room_empty,
    });
    reg.register(TimerDef {
        id: well_known::resident_present_duration(),
        kind: TimerKind::Duration,
        condition: timers::conditions::resident_present,
    });
    reg.register(TimerDef {
        id: well_known::stillness_duration(),
        kind: TimerKind::Duration,
        condition: timers::conditions::is_sleeping,
    });
    reg.register(TimerDef {
        id: well_known::restlessness_duration(),
        kind: TimerKind::Duration,
        condition: timers::conditions::is_restless,
    });
}
