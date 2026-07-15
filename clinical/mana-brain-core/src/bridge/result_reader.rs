use super::PerceptionSource;
use crate::states::PerceptionResult;
use std::collections::HashMap;

const MAX_CACHED_SLOTS: usize = 32;
const MAX_SLOT_KEY_LEN: usize = 128;

/// Reads perception results from mana-bus data plane.
pub struct ResultReader {
    rx: Option<tokio::sync::mpsc::UnboundedReceiver<(String, PerceptionResult)>>,
    cache: HashMap<String, PerceptionResult>,
    insertion_order: Vec<String>,
    /// Whether the most recent `drain()` received at least one result.
    drained_any: bool,
}

impl ResultReader {
    #[must_use]
    pub fn new(
        rx: Option<tokio::sync::mpsc::UnboundedReceiver<(String, PerceptionResult)>>,
    ) -> Self {
        Self {
            rx,
            cache: HashMap::new(),
            insertion_order: Vec::new(),
            drained_any: false,
        }
    }

    pub fn drain(&mut self) {
        let mut pending = Vec::new();
        if let Some(ref mut rx) = self.rx {
            while let Ok((key, result)) = rx.try_recv() {
                let key = Self::truncate_key(key);
                pending.push((key, result));
            }
        }
        self.drained_any = !pending.is_empty();
        for (key, result) in pending {
            if !self.cache.contains_key(&key) {
                self.insertion_order.push(key.clone());
            }
            self.cache.insert(key, result);
        }
        self.evict_excess();
    }

    /// Read the latest perception result for a (stream_id, model_id) pair.
    ///
    /// Builds the slot key `{stream_id}/{model_id}` on the stack
    /// (no heap allocation) using a `[u8; MAX_SLOT_KEY_LEN]` buffer.
    pub fn read(&mut self, stream_id: &str, model_id: &str) -> Option<PerceptionResult> {
        let mut buf = [0u8; MAX_SLOT_KEY_LEN];
        let sid = stream_id.as_bytes();
        let mid = model_id.as_bytes();
        let total = sid.len() + 1 + mid.len();
        if total > MAX_SLOT_KEY_LEN {
            return None;
        }
        buf[..sid.len()].copy_from_slice(sid);
        buf[sid.len()] = b'/';
        buf[sid.len() + 1..total].copy_from_slice(mid);
        let slot_key = std::str::from_utf8(&buf[..total]).unwrap_or("");
        self.cache.get(slot_key).cloned()
    }

    /// Whether the last `drain()` received at least one result.
    #[must_use]
    pub fn drained_any(&self) -> bool {
        self.drained_any
    }

    fn truncate_key(key: String) -> String {
        if key.len() > MAX_SLOT_KEY_LEN {
            key[..MAX_SLOT_KEY_LEN].to_string()
        } else {
            key
        }
    }

    fn evict_excess(&mut self) {
        while self.insertion_order.len() > MAX_CACHED_SLOTS {
            if let Some(oldest) = self.insertion_order.first() {
                self.cache.remove(oldest);
            }
            self.insertion_order.remove(0);
        }
    }
}

impl PerceptionSource for ResultReader {
    fn drain(&mut self) {
        ResultReader::drain(self);
    }
    fn read(&mut self, stream_id: &str, model_id: &str) -> Option<PerceptionResult> {
        ResultReader::read(self, stream_id, model_id)
    }
    fn drained_any(&self) -> bool {
        ResultReader::drained_any(self)
    }
}
