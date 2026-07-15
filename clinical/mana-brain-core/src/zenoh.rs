//! Zenoh control-plane bridge.
//!
//! # Endpoints
//!
//! | Key              | Type       | Purpose                         |
//! |------------------|------------|---------------------------------|
//! | `mana/status`  | Queryable  | Returns `StatusSnapshot` as JSON |
//! | `mana/command` | Subscriber | Accepts `{cmd, args}`            |
//! | `mana/config`  | Subscriber | Accepts `PartialConfig` JSON     |
//! | `mana/event/*` | Publisher  | Pre-declared, cached per topic   |
//! | `mana/alive`   | Liveliness | Service health heartbeat         |
//!
//! # Thread model
//!
//! - **Zenoh session**: created on the tokio runtime, shared via `Arc`.
//! - **Queryable handler**: spawned as a tokio task, reads `StatusSnapshot`
//!   lock-free via `ArcSwap`.
//! - **Command subscriber**: spawned as a tokio task, sends parsed commands
//!   to the superloop via `mpsc` (mode changes) or `watch` (shutdown).
//! - **Config subscriber**: spawned as a tokio task, sends `PartialConfig`
//!   to the superloop via `mpsc`.
//! - **Superloop**: the main task. Writes `StatusSnapshot` via `ArcSwap`,
//!   reads commands from `mpsc::try_recv()`.
//!
//! # Shutdown path
//!
//! Two triggers converge on a single `watch::Sender<bool>`:
//! 1. OS signal (SIGTERM/SIGINT) → `shutdown_tx.send(true)`
//! 2. Zenoh command `{"cmd":"shutdown"}` → `shutdown_tx.send(true)`
//!
//! The superloop awaits `shutdown_rx.changed()` in its main `select!`.
//! There is no separate `Shutdown` variant in `ServiceCommand` — the
//! watch channel is the single source of truth.

use crate::config::PartialConfig;
use crate::types::{Capabilities, HealthVector, StatusSnapshot, SystemMode};
use anyhow::{anyhow, Result};
use arc_swap::ArcSwapOption;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio::sync::watch;
use tracing::{error, info, warn};
use uuid::Uuid;

// ── Wire types ─────────────────────────────────────────────────

/// Command received from `mana/command` subscriber.
#[derive(Debug, Clone, Deserialize)]
pub struct ZenohCommand {
    pub cmd: String,
    #[serde(default)]
    pub args: serde_json::Value,
}

/// Public contract for every event published via Zenoh.
///
/// Uses `#[serde(flatten)]` on `payload` so that `SceneEvent` fields
/// are merged into the envelope in a single serialization pass.
#[derive(Debug, Clone, Serialize)]
pub struct ZenohEvent {
    pub event_id: Uuid,
    pub timestamp: String,
    pub site_id: String,
    pub room_id: String,
    pub trace_id: Uuid,
    #[serde(flatten)]
    pub payload: serde_json::Value,
}

#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum ServiceCommand {
    SetMode(SystemMode),
    AcknowledgeAlert,
}

// ── Event topic enum ────────────────────────────────────────────

/// Known event topics.  Indexed directly as array offsets — zero hashing,
/// zero String allocation on the publish hot path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EventTopic {
    State = 0,
    Alert = 1,
    System = 2,
}

impl EventTopic {
    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::State => "mana/event/state",
            Self::Alert => "mana/event/alert",
            Self::System => "mana/event/system",
        }
    }

    pub(crate) fn from_event(event: &crate::states::SceneEvent) -> Self {
        match event {
            crate::states::SceneEvent::StateChange { .. } => Self::State,
            crate::states::SceneEvent::Alert { .. } => Self::Alert,
            crate::states::SceneEvent::SystemStatus { .. } => Self::System,
            _ => Self::System,
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        match key {
            "mana/event/state" => Some(Self::State),
            "mana/event/alert" => Some(Self::Alert),
            "mana/event/system" => Some(Self::System),
            _ => None,
        }
    }
}

const N_TOPICS: usize = 3;

// ── Error helper ───────────────────────────────────────────────

/// Convert a Zenoh error to anyhow.  Zenoh returns `Box<dyn Error>` in
/// some paths — Rust does not implement `Error` for `Box<dyn Error>`,
/// so the inner chain cannot be attached as `.source()`.  The Display
/// representation (which Zenoh formats as a chain) is preserved.
fn into_anyhow(e: impl std::fmt::Display + Send + Sync + 'static) -> anyhow::Error {
    anyhow!("zenoh: {e}")
}

// ── ZenohBridge ────────────────────────────────────────────────

/// Owns the zenoh session and all control-plane endpoints.
///
/// Publishers for the 3 known event topics are pre-declared at
/// construction time and stored in a fixed-size array indexed by
/// [`EventTopic`] discriminant — zero hashing on the publish path.
pub struct ZenohBridge {
    session: Arc<zenoh::Session>,
    status: Arc<ArcSwapOption<StatusSnapshot>>,
    /// Pre-declared publishers indexed by `EventTopic` discriminant.
    publishers: [Option<zenoh::pubsub::Publisher<'static>>; N_TOPICS],
    _liveliness: zenoh::liveliness::LivelinessToken,
}

/// How often the superloop syncs status to the Zenoh-visible snapshot.
pub const STATUS_SYNC_INTERVAL_TICKS: u64 = 10;

impl ZenohBridge {
    pub async fn new(
        shutdown_tx: watch::Sender<bool>,
    ) -> crate::error::Result<(
        Self,
        tokio::sync::mpsc::Receiver<ServiceCommand>,
        tokio::sync::mpsc::Receiver<PartialConfig>,
    )> {
        let session = Self::open_session().await?;
        let (publishers, declared) = Self::predeclare_publishers(&session).await;
        info!("Pre-declared {} event publishers", declared);

        let status = Self::create_status_snapshot();
        let (cmd_tx, cmd_rx) = tokio::sync::mpsc::channel::<ServiceCommand>(256);
        let (partial_tx, partial_rx) = tokio::sync::mpsc::channel::<PartialConfig>(256);

        Self::spawn_queryable_task(&session, &status).await?;
        Self::spawn_command_subscriber(&session, &cmd_tx, &shutdown_tx).await?;
        Self::spawn_config_subscriber(&session, &partial_tx).await?;

        let liveliness = Self::declare_liveliness(&session).await?;

        info!("Zenoh bridge ready");
        Ok((
            Self {
                session,
                status,
                publishers,
                _liveliness: liveliness,
            },
            cmd_rx,
            partial_rx,
        ))
    }

    /// Atomically update the status snapshot read by the queryable.
    pub fn sync_status(&self, snapshot: StatusSnapshot) {
        self.status.store(Some(Arc::new(snapshot)));
    }

    /// Access the underlying Zenoh session (for SpecPublisher).
    #[must_use]
    pub fn session(&self) -> Arc<zenoh::Session> {
        self.session.clone()
    }

    /// Publish an event on a known topic using a pre-declared publisher.
    ///
    /// Indexes the array directly via [`EventTopic`] discriminant —
    /// O(1) array access, zero key hashing, zero string matching.
    ///
    /// Returns an error if the publisher slot is empty — this indicates
    /// a construction-time failure that should abort the superloop tick.
    pub(crate) async fn publish_known_event(
        &self,
        topic: EventTopic,
        payload: serde_json::Value,
    ) -> Result<()> {
        let json = serde_json::to_vec(&payload)?;
        let Some(ref publisher) = self.publishers[topic as usize] else {
            return Err(anyhow!("publisher not pre-declared for {topic:?}"));
        };
        Self::zenoh_put(publisher, &json).await
    }

    /// Publish an event on the given key using a pre-declared publisher.
    ///
    /// Looks up the [`EventTopic`] from the key and indexes the pre-declared
    /// publisher array directly (O(1) array access, zero hashing).
    /// Falls back to declaring a new publisher on-demand for unknown topics.
    pub async fn publish_event(&self, key: &str, payload: serde_json::Value) -> Result<()> {
        let json = serde_json::to_vec(&payload)?;
        if let Some(topic) = EventTopic::from_key(key) {
            if let Some(ref publisher) = self.publishers[topic as usize] {
                return Self::zenoh_put(publisher, &json).await;
            }
        }
        // Fallback for unknown topics
        let publisher = self
            .session
            .declare_publisher(key)
            .await
            .map_err(into_anyhow)?;
        Self::zenoh_put(&publisher, &json).await
    }

    // ── Construction helpers ──────────────────────────────────

    async fn zenoh_put(publisher: &zenoh::pubsub::Publisher<'_>, json: &[u8]) -> Result<()> {
        publisher
            .put(zenoh::bytes::ZBytes::from(json))
            .encoding(zenoh::bytes::Encoding::APPLICATION_JSON)
            .await
            .map_err(into_anyhow)
    }

    async fn open_session() -> Result<Arc<zenoh::Session>> {
        info!("Opening Zenoh session...");
        let session = zenoh::open(zenoh::Config::default())
            .await
            .map_err(into_anyhow)?;
        Ok(Arc::new(session))
    }

    async fn predeclare_publishers(
        session: &Arc<zenoh::Session>,
    ) -> ([Option<zenoh::pubsub::Publisher<'static>>; N_TOPICS], usize) {
        let mut publishers: [Option<zenoh::pubsub::Publisher<'static>>; N_TOPICS] =
            std::array::from_fn(|_| None);
        for topic in [EventTopic::State, EventTopic::Alert, EventTopic::System] {
            match session.declare_publisher(topic.key()).await {
                Ok(p) => {
                    publishers[topic as usize] = Some(p);
                }
                Err(e) => {
                    warn!("Failed to declare publisher '{}': {e}", topic.key());
                }
            }
        }
        let declared = publishers.iter().filter(|p| p.is_some()).count();
        (publishers, declared)
    }

    fn create_status_snapshot() -> Arc<ArcSwapOption<StatusSnapshot>> {
        Arc::new(ArcSwapOption::new(Some(Arc::new(StatusSnapshot {
            mode: SystemMode::Standby,
            tick: 0,
            health: HealthVector::default(),
            capabilities: Capabilities::default(),
            fsm_states: vec![],
        }))))
    }

    async fn spawn_queryable_task(
        session: &Arc<zenoh::Session>,
        status: &Arc<ArcSwapOption<StatusSnapshot>>,
    ) -> Result<()> {
        let q = session
            .declare_queryable("mana/status")
            .complete(true)
            .await
            .map_err(into_anyhow)?;
        let status_clone = status.clone();
        tokio::spawn(async move {
            while let Ok(query) = q.recv_async().await {
                let maybe_snapshot = status_clone.load();
                let json = match maybe_snapshot.as_ref() {
                    Some(s) => serde_json::to_vec(&**s).unwrap_or_default(),
                    None => br#"{"error":"no status available"}"#.to_vec(),
                };
                if let Err(e) = query
                    .reply("mana/status", zenoh::bytes::ZBytes::from(json))
                    .encoding(zenoh::bytes::Encoding::APPLICATION_JSON)
                    .await
                {
                    error!("Failed to reply to status query: {}", e);
                }
            }
        });
        Ok(())
    }

    async fn spawn_command_subscriber(
        session: &Arc<zenoh::Session>,
        cmd_tx: &tokio::sync::mpsc::Sender<ServiceCommand>,
        shutdown_tx: &watch::Sender<bool>,
    ) -> Result<()> {
        let sub = session
            .declare_subscriber("mana/command")
            .await
            .map_err(into_anyhow)?;
        let cmd_tx_task = cmd_tx.clone();
        let shutdown = shutdown_tx.clone();
        tokio::spawn(async move {
            while let Ok(sample) = sub.recv_async().await {
                let payload = sample.payload().to_bytes();
                let cmd = match serde_json::from_slice::<ZenohCommand>(&payload) {
                    Ok(c) => c,
                    Err(e) => {
                        error!("Failed to parse command: {}", e);
                        continue;
                    }
                };
                info!("Received command: {}", cmd.cmd);
                match cmd.cmd.as_str() {
                    "set_mode" => match parse_mode_arg(&cmd.args) {
                        Ok(mode) => {
                            let _ = cmd_tx_task.send(ServiceCommand::SetMode(mode)).await;
                        }
                        Err(e) => error!("{e}"),
                    },
                    "shutdown" => {
                        let _ = shutdown.send(true);
                    }
                    "acknowledge_alert" => {
                        let _ = cmd_tx_task.send(ServiceCommand::AcknowledgeAlert).await;
                    }
                    other => error!("Unknown command: {}", other),
                }
            }
        });
        Ok(())
    }

    async fn spawn_config_subscriber(
        session: &Arc<zenoh::Session>,
        partial_tx: &tokio::sync::mpsc::Sender<PartialConfig>,
    ) -> Result<()> {
        let config_sub = session
            .declare_subscriber("mana/config")
            .await
            .map_err(into_anyhow)?;
        let tx = partial_tx.clone();
        tokio::spawn(async move {
            while let Ok(sample) = config_sub.recv_async().await {
                let payload = sample.payload().to_bytes();
                match serde_json::from_slice::<PartialConfig>(&payload) {
                    Ok(partial) => {
                        info!("Received partial config update");
                        if let Err(e) = tx.send(partial).await {
                            warn!("Partial config channel closed: {}", e);
                            break;
                        }
                    }
                    Err(e) => {
                        error!("Failed to parse partial config: {}", e);
                    }
                }
            }
        });
        Ok(())
    }

    async fn declare_liveliness(
        session: &Arc<zenoh::Session>,
    ) -> Result<zenoh::liveliness::LivelinessToken> {
        session
            .liveliness()
            .declare_token("mana/alive")
            .await
            .map_err(into_anyhow)
    }
}

// ── Helpers ────────────────────────────────────────────────────

fn parse_mode_arg(args: &serde_json::Value) -> Result<SystemMode> {
    let value = args.get("mode").unwrap_or(args);
    serde_json::from_value::<SystemMode>(value.clone()).map_err(|e| anyhow!("invalid mode: {e}"))
}
