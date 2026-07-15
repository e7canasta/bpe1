//! Standard clinical condition predicates.
//!
//! Verifies each condition function in `timers::conditions` returns
//! the expected result for known SceneContext states.

use crate::timers::conditions;
use crate::timers::well_known;
use crate::SceneContext;

// ── Room occupancy ──

#[test]
fn condition_room_empty() {
    let ctx = make_ctx(0);
    assert!(conditions::room_empty(&ctx));
}

#[test]
fn condition_room_empty_with_people() {
    let ctx = make_ctx(1);
    assert!(!conditions::room_empty(&ctx));
}

#[test]
fn condition_resident_present_one() {
    let ctx = make_ctx(1);
    assert!(conditions::resident_present(&ctx));
}

#[test]
fn condition_resident_present_none() {
    let ctx = make_ctx(0);
    assert!(!conditions::resident_present(&ctx));
}

#[test]
fn condition_multiple() {
    let ctx = make_ctx(3);
    assert!(conditions::multiple_persons(&ctx));
}

// ── Well-known IDs ──

#[test]
fn well_known_ids_are_distinct() {
    let ids = [
        well_known::on_floor_duration(),
        well_known::standing_duration(),
        well_known::empty_duration(),
        well_known::edge_duration(),
        well_known::stillness_duration(),
    ];
    for i in 0..ids.len() {
        for j in (i + 1)..ids.len() {
            assert_ne!(
                ids[i], ids[j],
                "ids {i} ({:?}) and {j} ({:?}) should differ",
                ids[i], ids[j]
            );
        }
    }
}

// ── Helpers ──

fn make_ctx(person_count: u32) -> SceneContext {
    let mut ctx = SceneContext::new(Default::default());
    if person_count > 0 {
        ctx.set_person_count(person_count);
    }
    ctx
}
