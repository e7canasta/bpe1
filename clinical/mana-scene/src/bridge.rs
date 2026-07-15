//! Bridge contract — the roles that connect the brain to the transport layer.
//!
//! `main.rs` (composition root) injects one object implementing all traits.
//! `SceneApp` only knows `impl Bridge` — it never sees FakeBridge or ZenohBridge.
//!
//! | Trait | Kind | Agency | Direction |
//! |-------|------|--------|-----------|
//! | `CommandSource` | Estímulo | Emisor NOS ordena | bus → brain |
//! | `EventSource` | Estímulo | Emisor publica; nosotros suscritos | bus → brain |
//! | `DetectionSource` | Portadora | Fábrica publica; nosotros leemos | bus → brain |
//! | `EventPublisher` | Output | Nosotros publicamos estado | brain → bus |
//! | `DagPublisher` | Output | Nosotros publicamos spec | brain → bus |

use mana_brain_engine::{Command, DagEntry};
use mana_fsm::events::SceneEvent;
use mana_fsm::guard::PerceptionKey;
use mana_fsm::perception::PerceptionResult;

/// Commands: the sender has agency and intent — it knows about us
/// and explicitly orders a change (e.g. `SetMode(Alert)`).
pub trait CommandSource {
    fn drain_commands(&mut self) -> Vec<Command>;
}

/// External events: stimuli our FSM statecharts react to.
/// The sender publishes into the world; we happen to be subscribed
/// because our state machine cares (e.g. VLM response "wheelchair bedside: true").
pub trait EventSource {
    fn drain_external_events(&mut self) -> Vec<SceneEvent>;
}

/// Returns the freshest value from the slot (portadora).
/// `None` only if the slot has never been published or the bridge is dead.
pub trait DetectionSource {
    fn read_detection(&self, key: &PerceptionKey) -> Option<PerceptionResult>;
}

/// Publishes events produced by FSM transitions (state changes, alerts).
pub trait EventPublisher {
    fn publish_events(&mut self, events: &[SceneEvent]);
}

/// Publishes the DAG spec so mana-vision knows what to infer next cycle.
pub trait DagPublisher {
    fn publish_dag(&mut self, dag: &[DagEntry]);
}

/// Combined contract that the superloop uses.
pub trait Bridge:
    CommandSource + EventSource + DetectionSource + EventPublisher + DagPublisher
{
}
