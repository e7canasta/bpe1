//! background alarm publication

use mana_types::alarm::{AlarmSeverity, AlarmV1};

use super::alarm_publisher::AlarmPublisher;

/// Owns the alarm-publisher thread and sequence counter. The supervisor
/// holds one of these per stream; `publish()` enqueues an alarm on the
/// background channel without blocking the health tick.
pub struct AlarmSink {
    pub publisher: Option<AlarmPublisher>,
    seq: u64,
}

impl AlarmSink {
    pub fn new(bus_prefix: &str) -> Self {
        Self {
            publisher: AlarmPublisher::new(bus_prefix),
            seq: 0,
        }
    }

    /// Enqueue an alarm. No-op if the publisher failed to open (alarms
    /// still appear in logs). Returns the assigned sequence number.
    pub fn publish(&mut self, source_id: &str, severity: AlarmSeverity, code: u32, message: &str) {
        let Some(ref alarm_pub) = self.publisher else {
            return;
        };
        let seq = self.seq;
        self.seq = self.seq.wrapping_add(1);
        let alarm = AlarmV1::new(seq, source_id, severity, code, message);
        alarm_pub.send(alarm);
    }
}
