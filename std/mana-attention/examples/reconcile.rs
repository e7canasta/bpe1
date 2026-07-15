//! Synthetic reconciliation demo — no iceoryx2, no bus, just the algorithm.
//!
//! Run:
//!   cargo run --example reconcile
//!
//! Shows: clinical state → desired set, reconcile delta with assumed_active
//! (D-027), command lifecycle, fail-open (C2.4).

use mana_attention::{parse_policy_toml, AttentionEngine};
use mana_types::clinical_state::ClinicalState;

fn main() {
    let policy_toml = r#"
[policy]
idle = ["occupancy", "pose"]
monitoring = ["occupancy", "pose", "edge", "exit"]
exit_attempt = ["occupancy", "pose", "edge", "exit", "head-edge"]
empty = ["occupancy"]
"#;
    let policy = parse_policy_toml(policy_toml).expect("valid policy TOML");
    let mut engine = AttentionEngine::new(policy);

    // ── state → desired set ──────────────────────────────────────

    let scenario = [
        (ClinicalState::Idle, "idle"),
        (ClinicalState::Monitoring, "monitoring"),
        (ClinicalState::Empty, "empty"),
    ];

    println!("=== state → desired ===");
    for (state, label) in &scenario {
        engine.update_clinical_state(Some(*state as u8));
        let desired = engine.compute_desired();
        let mut v: Vec<&String> = desired.iter().collect();
        v.sort();
        println!("{label:>12} → {v:?}");
    }

    // ── reconcile delta (D-027: assumed_active) ──────────────────

    println!("\n=== reconciliation ===");

    let desired: std::collections::HashSet<String> =
        ["occupancy".into(), "pose".into()].into_iter().collect();

    let (to_activate, to_deactivate) = engine.reconcile_delta(&desired);
    println!("desired=[occupancy, pose] → activate={to_activate:?}  deactivate={to_deactivate:?}",);
    assert!(
        !to_activate.is_empty(),
        "cold engine: all desired need ACTIVATE"
    );

    // ── D-027: ACTIVATE ACK → assumed_active ─────────────────────

    use mana_types::ctl::CtlCommandV1;
    if let Some(prepared) = engine.enqueue_command("occupancy", CtlCommandV1::ACTIVATE) {
        let rid = prepared.request_id();
        println!(
            "  ACTIVATE occupancy  request_id={rid}  cmd={:?}",
            prepared.wire()
        );
        engine.confirm_command(prepared);
        let ack = mana_types::ctl::CtlReplyV1::ack(rid);
        let target = engine.process_reply(&ack);
        println!("  ACK  → target={target:?}  (now in assumed_active)");
    }

    // same for pose
    if let Some(prepared) = engine.enqueue_command("pose", CtlCommandV1::ACTIVATE) {
        let rid = prepared.request_id();
        engine.confirm_command(prepared);
        engine.process_reply(&mana_types::ctl::CtlReplyV1::ack(rid));
    }

    let (to_a, to_d) = engine.reconcile_delta(&desired);
    println!("after ACKs → activate={to_a:?}  deactivate={to_d:?}");
    assert!(to_a.is_empty(), "both ACK'd → no more ACTIVATE needed");

    // D-027 key scenario: warm-deactivated perceptor pulses Ready but
    // is NOT in assumed_active → no DEACTIVATE loop
    let reduced: std::collections::HashSet<String> = ["occupancy".into()].into_iter().collect();
    let (to_a, to_d) = engine.reconcile_delta(&reduced);
    println!("desired=[occupancy] → activate={to_a:?}  deactivate={to_d:?}");
    assert!(
        to_d.contains("pose"),
        "pose in assumed_active but not desired → DEACTIVATE"
    );
    assert!(to_a.is_empty());

    // Simulate DEACTIVATE ACK → pose removed from assumed_active
    if let Some(prepared) = engine.enqueue_command("pose", CtlCommandV1::DEACTIVATE) {
        let rid = prepared.request_id();
        engine.confirm_command(prepared);
        engine.process_reply(&mana_types::ctl::CtlReplyV1::ack(rid));
    }
    let (to_a, to_d) = engine.reconcile_delta(&reduced);
    println!("after DEACTIVATE ACK → activate={to_a:?}  deactivate={to_d:?}");
    assert!(
        to_d.is_empty(),
        "pose removed from assumed_active → no DEACTIVATE loop (D-027)"
    );

    // ── fail-open: state absent (C2.4) ───────────────────────────

    println!("\n=== fail-open: state absent (C2.4) ===");
    engine.update_clinical_state(None);
    let fallback = engine.compute_desired();
    let mut v: Vec<&String> = fallback.iter().collect();
    v.sort();
    println!("no state → desired={v:?}  (all known perceptores)");
    assert_eq!(fallback.len(), 5); // all 5 perceptores
    println!("  => fail-open confirmed");

    // ── full tick cycle ──────────────────────────────────────────

    println!("\n=== full tick ===");
    engine.set_state_ttl_ms(60_000);
    engine.update_clinical_state(Some(ClinicalState::Monitoring as u8));
    let result = engine.tick();
    println!(
        "committed={}  activate={result:?}  deactivate={result:?}",
        result.committed,
        result = result.to_activate,
    );
    println!("desired={:?}", result.current_desired,);
}
