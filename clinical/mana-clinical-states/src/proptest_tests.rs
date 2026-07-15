//! Property-based tests for FSM components.
//!
//! These tests use `proptest` to generate random inputs and verify
//! invariants of the state machine system.

#[cfg(test)]
mod tests {
    use crate::capabilities_types::Capabilities;
    use crate::{BBox, PerceptionResult, SceneContext};
    use proptest::prelude::*;

    prop_compose! {
        fn arb_bbox()(
            x in 0u32..1920,
            y in 0u32..1080,
            w in 1u32..500,
            h in 1u32..500,
            conf in 0.0f32..1.0,
        ) -> BBox {
            BBox { x, y, w, h, conf }
        }
    }

    proptest! {
        #[test]
        fn bbox_invariants_hold(bbox in arb_bbox()) {
            assert!(bbox.w > 0);
            assert!(bbox.h > 0);
            assert!((0.0..=1.0).contains(&bbox.conf));
        }

        #[test]
        fn scene_context_new_never_panics(
            has_bed in any::<bool>(),
            has_entry in any::<bool>(),
            has_bathroom in any::<bool>(),
        ) {
            let caps = Capabilities {
                has_bed_roi: has_bed,
                has_entry_roi: has_entry,
                has_bathroom_roi: has_bathroom,
                has_rail_rois: false,
            };
            let _ctx = SceneContext::new(caps);
        }

        #[test]
        fn scene_context_person_count(initial in 0u32..10, updated in 0u32..10) {
            let caps = Capabilities::default();
            let mut ctx = SceneContext::new(caps);
            ctx.set_person_count(initial);
            assert_eq!(ctx.person_count(), initial);
            ctx.set_person_count(updated);
            assert_eq!(ctx.person_count(), updated);
        }

        #[test]
        fn event_buffer_drain_clears(count in 0usize..10) {
            use crate::SceneEvent;
            let caps = Capabilities::default();
            let mut ctx = SceneContext::new(caps);
            for i in 0..count {
                ctx.emit(vec![SceneEvent::StateChange {
                    fsm: format!("fsm_{i}"),
                    from: "a".into(),
                    to: "b".into(),
                }]);
            }
            let drained = ctx.drain_events();
            assert_eq!(drained.len(), count);
            let after = ctx.drain_events();
            assert!(after.is_empty());
        }
    }

    #[test]
    fn perception_result_default_idempotent() {
        let r1 = PerceptionResult::default();
        let r2 = PerceptionResult::default();
        assert_eq!(r1.bboxes.len(), r2.bboxes.len());
    }
}
