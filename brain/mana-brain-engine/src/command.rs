use mana_fsm::guard::GuardId;
use mana_fsm::system::SystemMode;

/// Command from the bridge to the engine.
///
/// The bridge translates transport-specific commands (Zenoh, MQTT, etc.)
/// into this domain enum. The engine applies them before executing the tick.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Command {
    SetMode(SystemMode),
    DisableGuard(GuardId),
    EnableGuard(GuardId),
    ClearDisabledGuards,
}
