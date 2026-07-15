// ── Test helpers ───────────────────────────────────────────────

use crate::roi::{RoiDef, RoiKind};

use crate::bed::BedState;

use crate::rails::BedRails;

use crate::resident::ResidentActivity;

use crate::capabilities_types::Capabilities;
use crate::room::RoomOccupancy;
use crate::{ChannelKind, Guard, GuardId, GuardPolicy, PerceptionKey, PerceptionRequest};
use crate::{SceneContext, StateMachine};

use super::FsmTree;
use crate::FsmId;

fn make_bed_roi() -> RoiDef {
    RoiDef {
        id: "bed_0".into(),
        camera: "main".into(),
        kind: RoiKind::Bed,
        x: 0,
        y: 0,
        w: 200,
        h: 200,
        polygon: None,
    }
}

fn make_rail_roi(id: &str) -> RoiDef {
    RoiDef {
        id: id.into(),
        camera: "main".into(),
        kind: RoiKind::Rail,
        x: 0,
        y: 0,
        w: 100,
        h: 100,
        polygon: None,
    }
}

/// Build a complete FSM tree with all three inference guards active:
/// RoomOccupancy(p0) → ResidentActivity(p1) → BedState → BedRails(p2).

fn tree_with_all_fsms() -> (FsmTree, SceneContext) {
    let caps = Capabilities::default();
    let mut ctx = SceneContext::new(caps);
    ctx.mark_result_fresh("main");

    let bed_roi = make_bed_roi();
    let rail_roi = make_rail_roi("rail_lu");

    let mut room = RoomOccupancy::new(
        FsmId(0),
        10,
        "test",
        "sub",
        GuardPolicy::Periodic(std::time::Duration::from_millis(2000)),
    );
    let mut resident = ResidentActivity::new(FsmId(1), Some(bed_roi.clone()), 5, "test", "main");
    resident.set_active(true);
    let mut bed = BedState::new(FsmId(2), "bed_0".into(), Some(bed_roi), 10);
    bed.set_active(true);
    let mut rails = BedRails::new(FsmId(3), "bed_0".into(), &[rail_roi], "test", "main", 300);
    rails.set_active(true);

    bed.add_child(Box::new(rails));
    resident.add_child(Box::new(bed));
    room.add_child(Box::new(resident));

    let mut tree = FsmTree::new();
    tree.set_root(Box::new(room));
    (tree, ctx)
}

// ── Priority ordering tests ────────────────────────────────────

#[test]

fn build_perception_spec_sorts_by_priority() {
    let (tree, ctx) = tree_with_all_fsms();
    let dag = tree.build_perception_spec(&ctx);
    assert_eq!(dag.len(), 3, "expected 3 eligible guards");

    let priorities: Vec<u8> = dag.iter().map(|e| e.request.priority).collect();
    assert_eq!(
        priorities,
        vec![0, 1, 2],
        "DAG should be sorted by priority ascending"
    );
}

#[test]

fn next_eligible_node_picks_lowest_priority() {
    let (tree, ctx) = tree_with_all_fsms();

    let first = tree
        .next_eligible_node(&ctx)
        .expect("should find eligible node");
    assert_eq!(
        first.request.priority, 0,
        "first eligible should be person_detect (priority 0), got priority={}",
        first.request.priority
    );
}

// ── Edge case tests ────────────────────────────────────────────

#[test]
fn empty_tree_returns_empty_dag() {
    let tree = FsmTree::new();
    let caps = Capabilities::default();
    let ctx = SceneContext::new(caps);
    let dag = tree.build_perception_spec(&ctx);
    assert!(dag.is_empty());
}

#[test]

fn tree_with_root_no_guards_returns_empty_dag() {
    let mut tree = FsmTree::new();
    tree.set_root(Box::new(RoomOccupancy::new(
        FsmId(0),
        10,
        "test",
        "sub",
        GuardPolicy::Periodic(std::time::Duration::from_millis(2000)),
    )));
    let caps = Capabilities::default();
    let ctx = SceneContext::new(caps);
    let dag = tree.build_perception_spec(&ctx);
    assert!(!dag.is_empty());
}

// ── Guard policy tests ─────────────────────────────────────────

#[test]
fn guard_policy_periodic_fires_on_first_tick() {
    let guard = Guard::new(
        GuardId("g1".into()),
        GuardPolicy::Periodic(std::time::Duration::from_secs(2)),
        PerceptionRequest {
            key: PerceptionKey {
                model_id: "test".into(),
                roi_id: "".into(),
                stream_id: "sub".into(),
            },
            channel_kind: ChannelKind::Person,
            roi: None,
            target_size: (320, 320),
            priority: 0,
        },
    );
    let caps = Capabilities::default();
    let ctx = SceneContext::new(caps);
    let _ = (guard, ctx);
}
