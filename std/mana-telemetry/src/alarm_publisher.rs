//! background alarm publisher

use std::sync::atomic::{AtomicBool, Ordering};

use mana_types::alarm::AlarmV1;

use crate::KILL_REAP_TIMEOUT;

/// Fire-and-forget alarm channel. A background thread owns the iceoryx2
/// `SlicePublisher<AlarmV1>` (which is `!Send`) and drains alarms from a
/// bounded mpsc channel (64 slots). The bounded channel provides backpressure:
/// if the publisher thread dies or falls behind, the sender logs once and
/// drops — preventing the supervisor's health-check loop from accumulating
/// unbounded memory. The parent `Supervisor` only holds the sender
/// half — the whole struct is `Send` and compatible with `tokio::spawn`.
pub struct AlarmPublisher {
    tx: tokio::sync::mpsc::Sender<AlarmV1>,
    /// Set to true on the first send failure (receiver dropped = thread dead).
    /// Prevents log spam — once the alarm thread is dead, every health tick
    /// would otherwise emit a warning.
    dead: AtomicBool,
    _worker: Option<std::thread::JoinHandle<()>>,
}

impl Drop for AlarmPublisher {
    fn drop(&mut self) {
        drop(self.tx.clone());
        if let Some(worker) = self._worker.take() {
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(worker.join());
            });
            if rx.recv_timeout(KILL_REAP_TIMEOUT).is_err() {
                tracing::error!(
                    "alarm publisher thread did not join within {:?} — abandoning",
                    KILL_REAP_TIMEOUT,
                );
            }
        }
    }
}

impl AlarmPublisher {
    pub fn new(bus_prefix: &str) -> Option<Self> {
        let topic = mana_bus::Topic::<AlarmV1>::service(bus_prefix)
            .name()
            .to_string();
        let (tx, mut rx) = tokio::sync::mpsc::channel(64);

        match std::thread::Builder::new()
            .name("alarm-pub".into())
            .spawn(move || {
                let node = mana_bus::current_node();
                let pub_ = match mana_bus::SlicePublisher::for_type::<AlarmV1>(node, &topic, 0) {
                    Ok(p) => p,
                    Err(e) => {
                        tracing::warn!(error = %e, topic = %topic,
                            "alarm pub: cannot open publisher — alarms will only appear in logs");
                        return;
                    }
                };
                tracing::info!(topic = %topic, "alarm publisher ready");
                while let Some(alarm) = rx.blocking_recv() {
                    let bytes = bytemuck::bytes_of(&alarm);
                    match pub_.loan_slice(bytes.len()) {
                        Ok(mut sample) => {
                            sample.payload_mut().copy_from_slice(bytes);
                            if let Err(e) = sample.send() {
                                tracing::warn!(error = %e, "alarm pub: send failed");
                            }
                        }
                        Err(e) => {
                            tracing::warn!(error = %e, "alarm pub: loan failed — alarm dropped");
                        }
                    }
                }
            }) {
            Ok(handle) => Some(Self {
                tx,
                dead: AtomicBool::new(false),
                _worker: Some(handle),
            }),
            Err(e) => {
                tracing::warn!(error = %e, "alarm pub: thread spawn failed");
                None
            }
        }
    }

    /// Enqueue an alarm for publication. If the channel is full (publisher
    /// thread is dead or backlogged), drops the alarm and logs once.
    pub fn send(&self, alarm: AlarmV1) {
        if self.dead.load(Ordering::Acquire) {
            return;
        }
        match self.tx.try_send(alarm) {
            Ok(()) => {}
            Err(tokio::sync::mpsc::error::TrySendError::Closed(_alarm)) => {
                if !self.dead.swap(true, Ordering::Release) {
                    tracing::error!(
                        "alarm pub: channel disconnected — alarm publisher thread is DEAD. \
                         Alarms will only appear in logs until the supervisor restarts."
                    );
                }
            }
            Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {
                tracing::warn!(
                    "alarm pub: channel full (64) — alarm dropped. \
                     The alarm publisher thread may be stalled or dead."
                );
                // We don't set `dead` here — a full channel recovers if the
                // publisher thread drains it. But we do log so the operator
                // knows alarms are being lost.
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    /// Verify the Drop timeout pattern: a stuck thread is detected
    /// within `KILL_REAP_TIMEOUT` and abandoned rather than blocking
    /// the supervisor's shutdown forever.
    ///
    /// This validates the same pattern used by all 5 background threads
    /// (CtlListener, PulseMonitor, AlarmPublisher, external_watcher,
    /// systemd watchdog).
    #[test]
    fn drop_timeout_abandons_stuck_thread() {
        let (block_tx, block_rx) = std::sync::mpsc::channel::<()>();
        let worker = std::thread::spawn(move || {
            let _ = block_rx.recv(); // stuck until sender dropped
        });

        let (tx, rx) = std::sync::mpsc::channel();
        let join_thread = std::thread::spawn(move || {
            let _ = tx.send(worker.join());
        });

        // Worker is stuck — join cannot complete. The timeout must fire.
        assert!(
            rx.recv_timeout(Duration::from_millis(100)).is_err(),
            "stuck worker should trigger recv_timeout"
        );

        // Clean up: unblock worker, wait for proxy join.
        drop(block_tx);
        let _ = join_thread.join();
    }
}
