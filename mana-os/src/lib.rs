// mana-os — Mana OS SDK.
// ========================
//
// Single-dependency umbrella that re-exports the entire kernel API so node
// authors have one Cargo.toml line and one `use` namespace.
//
// # Known limitation: `tracing` macro
//
// `tracing::info!` / `warn!` / `debug!` are macros — Rust 2021 does not
// support re-exporting macros from a dependency. Node authors still need
// `tracing` in their Cargo.toml:
//
// ```toml
// [dependencies]
// mana-os = { workspace = true }
// tracing = { workspace = true }
// ```
//
// Note: `iceoryx2` is NO LONGER needed — use `BusHandle` instead of
// `iceoryx2::node::Node<ipc::Service>` in `ManaComponent::init()`.
//
// This does NOT add new compilation — `tracing` is a transitive dep of
// mana-os already. The contract to verify is that examples don't depend on
// pipeline crates (inference/spatial/clinical), not that they have zero
// external deps beyond mana-os.
//
// TODO(A-1): remove this limitation when mana-bus-api traits land and
// `ManaComponent::init` takes `&impl BusPublisher` instead of `&Node`.
//
// # Type alias — migration handle
//
// `BusHandle` wraps the current concrete transport type. When EPIC-A lands
// and the trait-based `init` replaces `&Node<ipc::Service>`, updating this
// alias is a single-line change; all components that use `BusHandle` in
// their `init` signature migrate to the new trait without touching every
// `ManaComponent` impl.
//
// # Why HeartbeatV1 doesn't implement ServiceKind
//
// `ServiceKind` maps a type to a singleton topic suffix: `Frame`, `Detection`,
// `Pulse`. Health heartbeats use `{prefix}/Health/{task}` — a per-task
// namespace, not a single topic. `Topic::<HeartbeatV1>::from_name(...)`
// is the intended API. See `mana-bus/src/topic.rs:48-51`.
//
// Usage:
//   [dependencies]
//   mana-os = { workspace = true }
//
//   use mana_os::*;  // brings in types, bus, pulse, component

#![forbid(unsafe_code)]

pub use anyhow;
pub use bytemuck;
pub use mana_bus;
pub use mana_component;
pub use mana_pulse;
pub use mana_types;

/// Concrete transport type. Replace with `impl BusPublisher` in EPIC-A.
pub type BusHandle = iceoryx2::node::Node<iceoryx2::service::ipc::Service>;
