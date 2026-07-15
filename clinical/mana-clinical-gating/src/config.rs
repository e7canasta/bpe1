//! Common perceptor configuration helpers.

#![forbid(unsafe_code)]

use serde::Deserialize;

/// Re-exported so perceptors name QoS through the shared crate (one source).
pub use mana_bus::{QosConfig, QosProfile};

/// Bus service prefix from `MANA_PREFIX` env (default `"mana"`).
///
/// Standalone fallback only. Under mana-launch the prefix comes from
/// `[bus].service_prefix` (see [`BusSection`]) — all participants of a topic must
/// resolve the SAME prefix or they publish/subscribe to different services.
pub fn service_prefix() -> String {
    std::env::var("MANA_PREFIX").unwrap_or_else(|_| "mana".to_string())
}

/// The `[bus]` section mana-launch injects into every component's extracted
/// config. Perceptors read the prefix from here so it matches the rest of the
/// pipeline (the boundary node, world0, …); `[backend]` and any other keys are
/// tolerated (not `deny_unknown_fields`). Absent `[bus]` or `service_prefix` →
/// the env/`"mana"` fallback, so standalone runs still work.
#[derive(Debug, Clone, Deserialize)]
pub struct BusSection {
    #[serde(default = "service_prefix")]
    pub service_prefix: String,
}

impl Default for BusSection {
    fn default() -> Self {
        Self {
            service_prefix: service_prefix(),
        }
    }
}

/// Resolve the config path from the process argv (see [`resolve_config_path`]).
pub fn config_path_from_args(default_path: &str) -> String {
    let args: Vec<String> = std::env::args().collect();
    resolve_config_path(&args, default_path)
}

/// Pure resolver over an argv slice, accepting both conventions:
///
/// - `--config <path>` — how **mana-launch** spawns pipeline components (it writes
///   a per-component TOML and passes it this way). Without this, a perceptor
///   launched by mana-launch would read the literal string `"--config"` as its
///   path and fail to start — the blocker that kept perceptors un-launchable.
/// - `<path>` (bare positional) — standalone invocation.
/// - neither → `default_path`.
///
/// `args[0]` is the binary name (ignored), matching `std::env::args`.
pub fn resolve_config_path(args: &[String], default_path: &str) -> String {
    if let Some(i) = args.iter().position(|a| a == "--config") {
        if let Some(path) = args.get(i + 1) {
            return path.clone();
        }
    }
    if let Some(first) = args.get(1) {
        if !first.starts_with("--") {
            return first.clone();
        }
    }
    default_path.to_string()
}

#[cfg(test)]
mod tests {
    use super::{resolve_config_path, BusSection};

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn bus_section_reads_prefix_from_toml() {
        // The fix: perceptors take the prefix from [bus] (matching the pipeline),
        // not MANA_PREFIX env. mana-launch writes [bus].service_prefix.
        let bus: BusSection =
            toml::from_str("service_prefix = \"clinic-A\"\nbackend = \"iceoryx2\"").unwrap();
        assert_eq!(
            bus.service_prefix, "clinic-A",
            "prefix comes from [bus], `backend` tolerated"
        );
    }

    #[test]
    fn bus_section_defaults_when_absent() {
        // Absent [bus]/service_prefix → env/`"mana"` fallback (standalone still works).
        let bus = BusSection::default();
        assert!(!bus.service_prefix.is_empty());
    }

    #[test]
    fn mana_launch_dash_dash_config_convention() {
        // The blocker: mana-launch passes `--config <path>`. Must extract the path,
        // not treat `"--config"` as the path.
        let a = argv(&["mana-perceptor-pose", "--config", "/tmp/pose.toml"]);
        assert_eq!(resolve_config_path(&a, "def.toml"), "/tmp/pose.toml");
    }

    #[test]
    fn standalone_bare_positional() {
        let a = argv(&["mana-perceptor-pose", "config/pose.toml"]);
        assert_eq!(resolve_config_path(&a, "def.toml"), "config/pose.toml");
    }

    #[test]
    fn default_when_no_path() {
        let a = argv(&["mana-perceptor-pose"]);
        assert_eq!(resolve_config_path(&a, "def.toml"), "def.toml");
    }

    #[test]
    fn flag_first_is_not_mistaken_for_path() {
        // A bare flag (e.g. `--engine`) must NOT be read as the config path.
        let a = argv(&["mana-perceptor-pose", "--engine", "hsm"]);
        assert_eq!(resolve_config_path(&a, "def.toml"), "def.toml");
    }
}
