//! mana-bus/src/sysconfig.rs — Host-level bus capacity ("system" config).
//!
//! This is *system* configuration, not *policy*: it sizes the shared iceoryx2
//! services for the largest stream this box will run, the way `/etc/postgresql`
//! sizes a database host. Clinical thresholds, escalation, per-topic QoS — those
//! are policy and live in the per-stream launch TOML. Capacity lives here.
//!
//! WHY A SINGLE HOST-WIDE FILE: iceoryx2 fixes participant caps (max_publishers,
//! …) at service *creation* and every participant of a service must agree
//! (open_or_create). So the value cannot come from divergent per-component
//! configs — it must come from one source every mana process on the box reads
//! identically. That is exactly this file (`mana.toml`, `[bus]`).
//!
//! The binding case is `/Pulse`: unlike a data topic (one producer), `/Pulse` is
//! a *fan-in* — every component in a stream heartbeats to the one `/Pulse`
//! service, so its publisher count is the whole stream's component count
//! (~11-13 today: perceptors + inferencers + scene + world + clinical). iceoryx2's
//! built-in default (`max_publishers = 2`) is nowhere near that, which is why the
//! 3rd publisher tripped `ExceedsMaxSupportedPublishers`.

#[cfg(feature = "serde")]
use std::path::PathBuf;
use std::sync::OnceLock;

use iceoryx2::config::Config;

/// Host-level bus capacity, deserialized from `mana.toml`'s `[bus]` table.
///
/// `#[serde(default)]` on every field means a partial `[bus]` (or an absent
/// file) falls back to the built-in floor — a machine with no `mana.toml` still
/// runs one comfortable stream out of the box (dev laptop, CI, workshop).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(deny_unknown_fields, default))]
pub struct BusCaps {
    /// Max concurrent publishers **per service**. The binding cap for the
    /// `/Pulse` fan-in (one publisher per component in the stream).
    pub max_publishers: usize,
    /// Max concurrent subscribers per service.
    pub max_subscribers: usize,
    /// Max nodes (processes) that may open a service concurrently.
    pub max_nodes: usize,
}

impl Default for BusCaps {
    /// Built-in floor when no `mana.toml` is present. Sized for one comfortable
    /// single-stream deployment (~11-13 `/Pulse` publishers) with headroom.
    /// Multi-stream or dense hosts raise these in `mana.toml`.
    fn default() -> Self {
        Self {
            max_publishers: 24,
            max_subscribers: 16,
            max_nodes: 32,
        }
    }
}

/// The `mana.toml` system config file. Only `[bus]` today; a typed home for
/// future host-level sections (e.g. `[telemetry]`, `[storage]`).
#[cfg(feature = "serde")]
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(deny_unknown_fields, default)]
struct ManaSystemConfig {
    bus: BusCaps,
}

/// Resolve the host bus capacity once per process (cached).
///
/// Lookup order (first match wins), mirroring iceoryx2's own config search so
/// the two feel consistent to an operator:
///   1. `$MANA_CONFIG`            — explicit override (absolute path)
///   2. `./config/mana.toml`      — project-local (dev, `dist/` layout)
///   3. `/etc/mana/mana.toml`     — global host config (the `/etc/postgresql`)
///
/// A missing file is normal → floor defaults. A *present but malformed* file
/// warns and falls back (a typo must not silently divide the cap and resurrect
/// the ExceedsMaxSupportedPublishers crash under load).
pub fn bus_caps() -> &'static BusCaps {
    static CAPS: OnceLock<BusCaps> = OnceLock::new();
    CAPS.get_or_init(load_bus_caps)
}

#[cfg(feature = "serde")]
fn load_bus_caps() -> BusCaps {
    for path in candidate_paths() {
        let raw = match std::fs::read_to_string(&path) {
            Ok(s) => s,
            Err(_) => continue, // not found / unreadable → try next
        };
        return match toml::from_str::<ManaSystemConfig>(&raw) {
            Ok(cfg) => {
                tracing::info!(
                    path = %path.display(),
                    max_publishers = cfg.bus.max_publishers,
                    max_subscribers = cfg.bus.max_subscribers,
                    max_nodes = cfg.bus.max_nodes,
                    "loaded mana system config"
                );
                cfg.bus
            }
            Err(e) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %e,
                    "malformed mana.toml — falling back to built-in bus caps"
                );
                BusCaps::default()
            }
        };
    }
    BusCaps::default()
}

/// Without the `serde` feature there is no TOML parser linked, so the caps are
/// always the built-in floor. (No component runs without `serde`; this keeps
/// the core crate buildable in isolation.)
#[cfg(not(feature = "serde"))]
fn load_bus_caps() -> BusCaps {
    BusCaps::default()
}

#[cfg(feature = "serde")]
fn candidate_paths() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Ok(p) = std::env::var("MANA_CONFIG") {
        v.push(PathBuf::from(p));
    }
    v.push(PathBuf::from("config/mana.toml"));
    v.push(PathBuf::from("/etc/mana/mana.toml"));
    v
}

/// The process-wide iceoryx2 [`Config`] every mana node is built from.
///
/// Based on `Config::default()` (iceoryx2's built-in defaults) with the `[bus]`
/// caps overlaid — deliberately NOT `Config::global_config()`, so:
///   * `mana.toml` is the single source of truth (we don't silently inherit a
///     stray `iceoryx2.toml`), and
///   * building a node from this `Config` skips iceoryx2's file lookup, which
///     also silences the recurring "No config file was loaded" warning.
pub fn system_config() -> &'static Config {
    static CFG: OnceLock<Config> = OnceLock::new();
    CFG.get_or_init(|| {
        let caps = bus_caps();
        let mut cfg = Config::default();
        let ps = &mut cfg.defaults.publish_subscribe;
        ps.max_publishers = caps.max_publishers;
        ps.max_subscribers = caps.max_subscribers;
        ps.max_nodes = caps.max_nodes;
        cfg
    })
}

#[cfg(all(test, feature = "serde"))]
mod tests {
    use super::*;

    #[test]
    fn full_bus_section_parses_all_fields() {
        let cfg: ManaSystemConfig =
            toml::from_str("[bus]\nmax_publishers = 40\nmax_subscribers = 12\nmax_nodes = 50\n")
                .expect("parse [bus]");
        assert_eq!(cfg.bus.max_publishers, 40);
        assert_eq!(cfg.bus.max_subscribers, 12);
        assert_eq!(cfg.bus.max_nodes, 50);
    }

    #[test]
    fn partial_bus_section_fills_missing_from_floor() {
        // `#[serde(default)]` per field: an operator who only raises the binding
        // cap (max_publishers) keeps the floor for the rest.
        let cfg: ManaSystemConfig =
            toml::from_str("[bus]\nmax_publishers = 40\n").expect("parse partial [bus]");
        assert_eq!(cfg.bus.max_publishers, 40);
        assert_eq!(cfg.bus.max_subscribers, BusCaps::default().max_subscribers);
        assert_eq!(cfg.bus.max_nodes, BusCaps::default().max_nodes);
    }

    #[test]
    fn empty_file_is_all_floor() {
        let cfg: ManaSystemConfig = toml::from_str("").expect("parse empty mana.toml");
        assert_eq!(cfg.bus, BusCaps::default());
    }

    #[test]
    fn unknown_field_rejected() {
        // deny_unknown_fields: a typo must fail loudly, not silently keep the
        // floor and resurrect the ExceedsMaxSupportedPublishers crash under load.
        let err = toml::from_str::<ManaSystemConfig>("[bus]\nmax_publisher = 40\n");
        assert!(err.is_err(), "typo'd key should be rejected");
    }
}
