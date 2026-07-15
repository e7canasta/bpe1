//! FSM tree builder — topology from TOML monitoring policy.

use core::time::Duration;

use mana_clinical_states::{
    bed::BedState,
    rails::BedRails,
    roi::{RoiDef, RoiKind},
    room::RoomOccupancy,
    tree::FsmTree,
    FsmId, GuardPolicy, StateMachine,
};

use crate::config::{self, MonitoringConfig};

/// Build the FSM tree from monitoring policy.
pub(crate) fn build_tree(monitoring: &MonitoringConfig, stream_id: &str) -> FsmTree {
    let guard_policy = match monitoring.room.guard_policy {
        config::GuardPolicyType::Periodic => {
            GuardPolicy::Periodic(Duration::from_millis(monitoring.room.detect_interval_ms))
        }
        config::GuardPolicyType::OnResult => GuardPolicy::OnResult,
    };
    let mut room_fsm = RoomOccupancy::new(
        FsmId(0),
        monitoring.room.empty_timeout_ticks,
        &monitoring.room.model_id,
        stream_id,
        guard_policy,
    );

    if let Some(ref bed_cfg) = monitoring.bed {
        let bed_roi = bed_cfg.to_roi_def(stream_id);
        let mut bed = BedState::new(FsmId(1), "bed_0".into(), bed_roi, bed_cfg.edge_alert_ticks);
        bed.set_active(false);

        if let Some(ref rails_cfg) = bed_cfg.rails {
            let rail_rois: Vec<RoiDef> = rails_cfg
                .rois
                .iter()
                .map(|r| RoiDef {
                    id: r.id.clone(),
                    camera: stream_id.into(),
                    kind: RoiKind::Rail,
                    x: r.x,
                    y: r.y,
                    w: r.w,
                    h: r.h,
                    polygon: None,
                })
                .collect();
            let mut rails_fsm = BedRails::new(
                FsmId(2),
                "bed_0".into(),
                &rail_rois,
                &rails_cfg.model_id,
                stream_id,
                rails_cfg.grace_ticks,
            );
            rails_fsm.set_active(true);
            bed.add_child(Box::new(rails_fsm));
        }

        room_fsm.add_child(Box::new(bed));
    }

    let mut tree = FsmTree::new();
    tree.set_root(Box::new(room_fsm));
    tree
}

#[cfg(test)]
mod tests {
    use super::*;
    use mana_clinical_states::FsmId;

    #[test]
    fn rails_config_builds_bed_rails_in_tree() {
        let toml: toml::Value = toml::from_str(
            r#"
            [monitoring.bed]
            roi = { x = 50, y = 300, w = 300, h = 200 }

            [monitoring.bed.rails]
            model_id = "bed_rail_n_224"

            [[monitoring.bed.rails.rois]]
            id = "rail_lu"
            x = 50
            y = 50
            w = 100
            h = 100

            [[monitoring.bed.rails.rois]]
            id = "rail_ru"
            x = 350
            y = 50
            w = 100
            h = 100
            "#,
        )
        .unwrap();
        let cfg = config::HsmConfig::from_toml_value(&toml).unwrap();
        let tree = build_tree(&cfg.monitoring, &cfg.stream_id);

        let root = tree.root_fsm().expect("tree should have root");
        assert_eq!(root.name(), "room_occupancy");
        assert_eq!(root.id(), FsmId(0));

        let children = root.children();
        assert_eq!(
            children.len(),
            1,
            "RoomOccupancy should have BedState child"
        );
        let bed = &children[0];
        assert_eq!(bed.name(), "bed");
        assert_eq!(bed.id(), FsmId(1));

        let bed_children = bed.children();
        assert_eq!(bed_children.len(), 1, "BedState should have BedRails child");
        let rails = &bed_children[0];
        assert_eq!(rails.name(), "bed_rails");
        assert_eq!(rails.id(), FsmId(2));
    }

    #[test]
    fn without_rails_bed_has_no_children() {
        let toml: toml::Value = toml::from_str(
            r#"
            [monitoring.bed]
            roi = { x = 50, y = 300, w = 300, h = 200 }
            "#,
        )
        .unwrap();
        let cfg = config::HsmConfig::from_toml_value(&toml).unwrap();
        let tree = build_tree(&cfg.monitoring, &cfg.stream_id);

        let root = tree.root_fsm().expect("tree should have root");
        let children = root.children();
        assert_eq!(
            children.len(),
            1,
            "RoomOccupancy should have BedState child"
        );
        let bed = &children[0];
        assert_eq!(
            bed.children().len(),
            0,
            "BedState should have no children without rails config"
        );
    }
}
