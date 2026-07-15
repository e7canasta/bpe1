// mana-bus/tests/integration.rs — Integration tests for pub/sub lifecycle.
//
// Tests cover late-join (subscriber starts first) and reconnect (publisher
// crashes and comes back). These require iceoryx2 IPC infrastructure
// (`/dev/shm` access) and are gated behind a runtime probe. When iceoryx2
// is not available (e.g. CI without privileged containers), the tests skip
// gracefully rather than failing.
//
// All tests use `#[ignore]` by default because iceoryx2's global
// cleanup between tests can leave stale segments. Run with:
//   cargo test --package mana-bus --test integration -- --ignored

use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use mana_bus::{current_node, QosProfile, SlicePublisher, SliceSubscriber};
use mana_types::health::HeartbeatV1;

/// Unique suffix so two concurrent runs don't collide on service names.
fn unique_topic(base: &str) -> String {
    let pid = std::process::id();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("integration/{base}/{pid}/{now}")
}

/// Tell whether iceoryx2 can operate on this machine.
fn iceoryx2_available() -> bool {
    let probe_topic = unique_topic("probe");
    let node = current_node();
    let probe_qos = QosProfile {
        max_publishers: Some(1),
        max_subscribers: Some(1),
        ..QosProfile::DEFAULT
    };
    SlicePublisher::new_with_qos(node, &probe_topic, 8, None, probe_qos).is_ok()
}

/// HeartbeatV1 is a minimal 16-byte wire type — ideal for integration payloads.
fn make_heartbeat(seq: u64) -> HeartbeatV1 {
    HeartbeatV1 {
        frame_id: seq,
        timestamp_ns: 0,
    }
}

#[ignore = "requires iceoryx2 IPC (/dev/shm)"]
#[test]
fn late_join_subscriber_gets_messages_after_publisher_joins() {
    let avail = iceoryx2_available();
    if !avail {
        eprintln!("SKIP late_join: iceoryx2 not available");
        return;
    }

    let topic = unique_topic("late_join");
    let node = current_node();

    let qos = QosProfile {
        history_size: Some(4),
        max_publishers: Some(1),
        max_subscribers: Some(1),
        ..QosProfile::DEFAULT
    };

    let sub = SliceSubscriber::new_with_qos(node, &topic, 8, qos)
        .unwrap_or_else(|e| panic!("late_join subscriber create: {e}"));

    let first_recv = sub
        .receive()
        .unwrap_or_else(|e| panic!("late_join receive: {e}"));
    assert!(
        first_recv.is_none(),
        "topic should be empty before publisher joins"
    );

    let (tx_ready, rx_ready) = mpsc::channel();
    let topic_clone = topic.clone();

    let pub_thread = thread::spawn(move || {
        rx_ready.recv_timeout(Duration::from_secs(5)).unwrap();

        let pub_node = current_node();
        let publisher = SlicePublisher::new_with_qos(pub_node, &topic_clone, 8, None, qos)
            .unwrap_or_else(|e| panic!("late_join publisher create: {e}"));

        let hb = make_heartbeat(42);
        let bytes = bytemuck::bytes_of(&hb);
        let mut sample = publisher
            .loan_slice(bytes.len())
            .unwrap_or_else(|e| panic!("late_join publisher loan: {e}"));
        sample.payload_mut().copy_from_slice(bytes);
        sample
            .send()
            .unwrap_or_else(|e| panic!("late_join publisher send: {e}"));
    });

    tx_ready.send(()).unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut got_message = false;
    while Instant::now() < deadline {
        let msg = sub
            .receive()
            .unwrap_or_else(|e| panic!("late_join receive loop: {e}"));
        if let Some(sample) = msg {
            let hb: &HeartbeatV1 = bytemuck::from_bytes(sample.payload());
            if hb.frame_id == 42 {
                got_message = true;
                break;
            }
        }
        thread::sleep(Duration::from_millis(50));
    }

    pub_thread.join().unwrap();

    assert!(
        got_message,
        "subscriber should receive heartbeat frame_id=42 from late-joined publisher"
    );
}

#[ignore = "requires iceoryx2 IPC (/dev/shm)"]
#[test]
fn reconnect_subscriber_recovers_after_publisher_restart() {
    let avail = iceoryx2_available();
    if !avail {
        eprintln!("SKIP reconnect: iceoryx2 not available");
        return;
    }

    let topic = unique_topic("reconnect");
    let node = current_node();

    let qos = QosProfile {
        history_size: Some(4),
        max_publishers: Some(1),
        max_subscribers: Some(1),
        ..QosProfile::DEFAULT
    };

    let sub = SliceSubscriber::new_with_qos(node, &topic, 8, qos)
        .unwrap_or_else(|e| panic!("reconnect subscriber create: {e}"));

    {
        let pub1 = SlicePublisher::new_with_qos(node, &topic, 8, None, qos)
            .unwrap_or_else(|e| panic!("reconnect publisher #1 create: {e}"));
        let hb = make_heartbeat(1);
        let bytes = bytemuck::bytes_of(&hb);
        let mut sample = pub1
            .loan_slice(bytes.len())
            .unwrap_or_else(|e| panic!("reconnect publisher #1 loan: {e}"));
        sample.payload_mut().copy_from_slice(bytes);
        sample
            .send()
            .unwrap_or_else(|e| panic!("reconnect publisher #1 send: {e}"));
    }

    thread::sleep(Duration::from_millis(200));
    let msg1 = sub
        .receive()
        .unwrap_or_else(|e| panic!("reconnect subscriber receive: {e}"));
    assert!(
        msg1.is_some(),
        "subscriber should get message from publisher #1"
    );
    let sample1 = msg1.unwrap();
    let hb1: &HeartbeatV1 = bytemuck::from_bytes(sample1.payload());
    assert_eq!(hb1.frame_id, 1);

    let empty = sub
        .receive()
        .unwrap_or_else(|e| panic!("reconnect receive after crash: {e}"));
    assert!(
        empty.is_none(),
        "subscriber should see empty topic after publisher crash"
    );

    let pub2 = SlicePublisher::new_with_qos(node, &topic, 8, None, qos)
        .unwrap_or_else(|e| panic!("reconnect publisher #2 create: {e}"));
    let hb2 = make_heartbeat(2);
    let bytes2 = bytemuck::bytes_of(&hb2);
    let mut sample2 = pub2
        .loan_slice(bytes2.len())
        .unwrap_or_else(|e| panic!("reconnect publisher #2 loan: {e}"));
    sample2.payload_mut().copy_from_slice(bytes2);
    sample2
        .send()
        .unwrap_or_else(|e| panic!("reconnect publisher #2 send: {e}"));

    thread::sleep(Duration::from_millis(200));
    let msg2 = sub
        .receive()
        .unwrap_or_else(|e| panic!("reconnect receive after restart: {e}"));
    assert!(
        msg2.is_some(),
        "subscriber should get message from publisher #2 after restart"
    );
    let sample2 = msg2.unwrap();
    let hb2_back: &HeartbeatV1 = bytemuck::from_bytes(sample2.payload());
    assert_eq!(
        hb2_back.frame_id, 2,
        "subscriber should receive heartbeat frame_id=2 from restarted publisher"
    );
}

#[ignore = "requires iceoryx2 IPC (/dev/shm)"]
#[test]
fn qos_skew_counter_increments_on_mismatch() {
    let avail = iceoryx2_available();
    if !avail {
        eprintln!("SKIP qos_skew_counter: iceoryx2 not available");
        return;
    }

    let topic = unique_topic("qos_skew");
    let node = current_node();

    let qos_creator = QosProfile {
        history_size: Some(1),
        max_publishers: Some(2),
        max_subscribers: Some(1),
        ..QosProfile::DEFAULT
    };
    let _pub1 = SlicePublisher::new_with_qos(node, &topic, 8, None, qos_creator)
        .unwrap_or_else(|e| panic!("qos_skew publisher #1 create: {e}"));

    let before = mana_bus::qos_skew_count();

    let qos_sub = QosProfile {
        history_size: Some(1),
        max_publishers: Some(3),
        max_subscribers: Some(1),
        ..QosProfile::DEFAULT
    };
    let _sub = SliceSubscriber::new_with_qos(node, &topic, 8, qos_sub)
        .unwrap_or_else(|e| panic!("qos_skew subscriber create: {e}"));

    let after = mana_bus::qos_skew_count();
    assert!(
        after > before,
        "QOS_SKEW_COUNT should increment on max_publishers mismatch (before={before}, after={after})"
    );
}
