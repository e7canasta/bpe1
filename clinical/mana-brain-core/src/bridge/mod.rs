pub mod result_reader;
pub mod spec_publisher;

use crate::states::PerceptionResult;

/// Abstraction over the data-plane source of perception results.
///
/// In production, this is [`ResultReader`] — reading from mana-bus (iceoryx2)
/// or a mock MPSC channel. In tests, a [`MockPerceptionSource`] injects
/// pre-cooked results without any bus infrastructure.
pub trait PerceptionSource {
    /// Drain all pending results from the transport into the local cache.
    fn drain(&mut self);

    /// Read the latest perception result for a (stream_id, model_id) pair.
    fn read(&mut self, stream_id: &str, model_id: &str) -> Option<PerceptionResult>;

    /// Whether the last `drain()` call received at least one result.
    /// Used by the data-plane heartbeat to detect mana-vision silence.
    fn drained_any(&self) -> bool;
}

pub use result_reader::ResultReader;
pub use spec_publisher::SpecPublisher;

/// Pre-loaded perception source for integration tests.
///
/// Results are injected via [`MockPerceptionSource::inject`] and
/// read by the superloop's `do_sample_and_feed`.  The `drained_any`
/// flag is set explicitly to simulate data-plane presence/absence.
#[cfg(test)]
pub struct MockPerceptionSource {
    results: std::collections::HashMap<String, PerceptionResult>,
    pub drained_any: bool,
}

#[cfg(test)]
impl MockPerceptionSource {
    pub fn new() -> Self {
        Self {
            results: std::collections::HashMap::new(),
            drained_any: false,
        }
    }

    pub fn inject(&mut self, stream_id: &str, model_id: &str, result: PerceptionResult) {
        let key = format!("{}/{}", stream_id, model_id);
        self.results.insert(key, result);
    }
}

#[cfg(test)]
impl PerceptionSource for MockPerceptionSource {
    fn drain(&mut self) { /* pre-loaded — no transport to drain */
    }
    fn read(&mut self, stream_id: &str, model_id: &str) -> Option<PerceptionResult> {
        let key = format!("{}/{}", stream_id, model_id);
        self.results.get(&key).cloned()
    }
    fn drained_any(&self) -> bool {
        self.drained_any
    }
}
