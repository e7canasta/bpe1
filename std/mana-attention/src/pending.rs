//! PendingCommand + CommandQueue — command tracking migrated from clinical-supervisor.
//!
//! `CommandQueue` bundles enqueue/confirm/reply/timeout into one type
//! so `AttentionEngine` composes it rather than owning the HashMap directly.

#![forbid(unsafe_code)]

use mana_pulse::CounterHandle;
use mana_types::ctl::{CtlCommandV1, CtlReplyV1};
use std::collections::{HashMap, HashSet};
use std::time::Instant;

const MAX_PENDING_COMMANDS: usize = 16;
const DEFAULT_COMMAND_TIMEOUT_MS: u64 = 10_000;

/// One in-flight command waiting for a CtlReply.
#[derive(Debug)]
pub(crate) struct PendingCommand {
    target_name: String,
    command: u8,
    deadline: Instant,
    sent_at: Instant,
}

impl PendingCommand {
    pub fn new(target_name: &str, command: u8, timeout_ms: u64) -> Self {
        let now = Instant::now();
        let deadline = now + std::time::Duration::from_millis(timeout_ms);
        Self {
            target_name: target_name.to_string(),
            command,
            deadline,
            sent_at: now,
        }
    }
}

/// Queue of in-flight CtlCommands waiting for CtlReply acknowledgements.
///
/// Protocol:
/// 1. `enqueue()` — build the wire bytes, returns `(request_id, CtlCommandV1)`.
///    Caller publishes to the bus.
/// 2. `confirm()` — tell the queue the wire was sent; start the timeout clock.
///    The command is now tracked for reply correlation and deadline expiry.
/// 3. `process_reply()` — feed each received `CtlReplyV1`; returns acked target.
/// 4. `check_timeouts()` — collect expired commands.
///
/// An `enqueue()` not followed by `confirm()` wastes a request_id (harmless
/// on a u64 counter) and leaves the command **untracked** — no timeout, no
/// reply correlation. Callers MUST pair them.
pub(crate) struct CommandQueue {
    pending: HashMap<u64, PendingCommand>,
    next_request_id: u64,
    command_timeout_ms: u64,
    commands_sent: CounterHandle,
    commands_dropped: CounterHandle,
    replies_ack: CounterHandle,
    replies_fail: CounterHandle,
    timeouts: CounterHandle,
}

impl CommandQueue {
    pub fn new() -> Self {
        Self {
            pending: HashMap::new(),
            next_request_id: 0,
            command_timeout_ms: DEFAULT_COMMAND_TIMEOUT_MS,
            commands_sent: mana_pulse::counter("attention.commands_sent"),
            commands_dropped: mana_pulse::counter("attention.commands_dropped"),
            replies_ack: mana_pulse::counter("attention.replies_ack"),
            replies_fail: mana_pulse::counter("attention.replies_fail"),
            timeouts: mana_pulse::counter("attention.timeouts"),
        }
    }

    pub fn set_command_timeout_ms(&mut self, ms: u64) {
        self.command_timeout_ms = ms;
    }

    /// Build a `CtlCommandV1` and reserve a request_id. Returns `None`
    /// when the queue is full — the caller should log and skip.
    pub fn enqueue(&mut self, target_name: &str, command: u8) -> Option<(u64, CtlCommandV1)> {
        if self.pending.len() >= MAX_PENDING_COMMANDS {
            self.commands_dropped.inc();
            tracing::warn!(
                %target_name,
                command = crate::command_name(command),
                pending = self.pending.len(),
                "ctl command dropped — too many pending commands"
            );
            return None;
        }
        let request_id = self.next_request_id;
        self.next_request_id = self.next_request_id.wrapping_add(1);
        let cmd = CtlCommandV1::new(request_id, command, target_name);
        tracing::info!(
            request_id,
            %target_name,
            command = crate::command_name(command),
            "CtlCommand enqueued"
        );
        Some((request_id, cmd))
    }

    /// The caller published the wire — start the timeout clock.
    pub fn confirm(&mut self, request_id: u64, target_name: &str, command: u8) {
        self.pending.insert(
            request_id,
            PendingCommand::new(target_name, command, self.command_timeout_ms),
        );
        self.commands_sent.inc();
    }

    /// Process one `CtlReplyV1`. On ACK returns `(target_name, command)`;
    /// on failure / unknown request_id returns `None`.
    pub fn process_reply(&mut self, reply: &CtlReplyV1) -> Option<(String, u8)> {
        let request_id = reply.request_id;
        if let Some(pending) = self.pending.remove(&request_id) {
            let elapsed = pending.sent_at.elapsed();
            match reply.status {
                CtlReplyV1::ACK => {
                    self.replies_ack.inc();
                    tracing::info!(
                        request_id,
                        target = %pending.target_name,
                        command = crate::command_name(pending.command),
                        elapsed_ms = elapsed.as_millis(),
                        "CtlReply ACK"
                    );
                    Some((pending.target_name, pending.command))
                }
                _ => {
                    self.replies_fail.inc();
                    let reason = reply.status_str();
                    tracing::warn!(
                        request_id,
                        target = %pending.target_name,
                        command = crate::command_name(pending.command),
                        status = %reason,
                        elapsed_ms = elapsed.as_millis(),
                        "CtlReply failure"
                    );
                    None
                }
            }
        } else {
            None
        }
    }

    /// Expire commands whose deadline has passed. Returns `(target_name, command)`
    /// for timed-out commands so the engine can update assumed-mode tracking.
    pub fn check_timeouts(&mut self) -> Vec<(String, u8)> {
        let now = Instant::now();
        let timed_out_ids: Vec<u64> = self
            .pending
            .iter()
            .filter(|(_, p)| now >= p.deadline)
            .map(|(id, _)| *id)
            .collect();
        let mut targets = Vec::with_capacity(timed_out_ids.len());
        for id in timed_out_ids {
            if let Some(pending) = self.pending.remove(&id) {
                self.timeouts.inc();
                targets.push((pending.target_name.clone(), pending.command));
                tracing::warn!(
                    request_id = id,
                    target = %pending.target_name,
                    command = crate::command_name(pending.command),
                    "CtlCommand timeout"
                );
            }
        }
        targets
    }

    /// Perceptor names with in-flight commands — used by reconciliation
    /// to skip re-commanding already-pending targets.
    pub fn in_flight_perceptores(&self) -> HashSet<String> {
        self.pending
            .values()
            .map(|p| p.target_name.clone())
            .collect()
    }

    pub fn len(&self) -> usize {
        self.pending.len()
    }

    /// Test-only clock control — rewinds deadlines/sent_at (see
    /// `AttentionEngine::advance`).
    #[cfg(test)]
    pub(crate) fn advance(&mut self, d: std::time::Duration) {
        for p in self.pending.values_mut() {
            if let Some(v) = p.deadline.checked_sub(d) {
                p.deadline = v;
            }
            if let Some(v) = p.sent_at.checked_sub(d) {
                p.sent_at = v;
            }
        }
    }
}
