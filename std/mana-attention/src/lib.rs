//! mana-attention — MRP degenerado v1: traduce estado clínico → set activo
//! de perceptores con tabla TOML, reconcilia deseado vs observado (CtlReply/Pulse),
//! y emite CtlCommand ACTIVATE/DEACTIVATE warm.
//!
//! # Arquitectura (ADR-016 D2/D3)
//!
//! ```text
//! brain ──(ClinicalState)──► mana-attention ──(CtlCommand ACTIVATE/DEACTIVATE)──► perceptores
//!                              ↑                                    │
//!                              └──(CtlReply/Pulse observe)─────────┘
//!                              (reconciliation loop: desired vs observed)
//! ```
//!
//! La invariante de atención (D6) es chequeable estáticamente en `--check`:
//! > El set activo de cada estado debe cubrir los SignalKind de las transiciones
//! > salientes de ese estado. Nunca apagás el sentido que te despierta.
//!
//! D-024: el gate local en cada perceptor es un failsafe independiente —
//! si attention muere, los perceptores siguen emitiendo por su cuenta.

#![forbid(unsafe_code)]

mod engine;
mod pending;
mod policy;

pub use engine::{default_cadence_ms, AttentionEngine, PreparedCommand, TickResult};
pub use policy::{parse_policy_toml, AttentionPolicy, FailMode};

use mana_types::ctl::CtlCommandV1;

pub(crate) fn command_name(command: u8) -> &'static str {
    match command {
        CtlCommandV1::RESTART => "RESTART",
        CtlCommandV1::STOP => "STOP",
        CtlCommandV1::ACTIVATE => "ACTIVATE",
        CtlCommandV1::DEACTIVATE => "DEACTIVATE",
        _ => "UNKNOWN",
    }
}
