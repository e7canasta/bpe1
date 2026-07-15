//! Example: inspect topological launch order from a launch TOML.
//!
//! Parses a launch config (single-stream or multi-stream), resolves
//! the topic registry, and prints the DAG-based launch order for each
//! stream. Zero runtime dependencies — no iceoryx2, no bus, no tokio.
//!
//! Usage:
//!   cargo run --example inspect_topology -- dist/share/mana/launch/demo_minimal.toml
//!   cargo run --example inspect_topology -- dist/share/mana/launch/full_pipeline.toml

use anyhow::Context;
use mana_registry::{topological_order, LaunchConfig};
use std::collections::HashMap;
use std::env;

fn main() -> anyhow::Result<()> {
    let config_path = env::args()
        .nth(1)
        .unwrap_or_else(|| "dist/share/mana/launch/demo_minimal.toml".into());

    let cfg = LaunchConfig::from_file(&config_path)
        .with_context(|| format!("failed to load {config_path}"))?;
    let streams = cfg.normalized_streams();
    let registry_path = mana_registry::registry_path();
    let registry = mana_registry::parse_registry(&registry_path)
        .with_context(|| format!("failed to parse topic registry at {registry_path:?}"))?;

    println!("=== Launch config: {config_path} ===\n");

    for stream in &streams {
        let enabled: Vec<String> = stream
            .components
            .iter()
            .filter(|(_, spec)| spec.enabled)
            .map(|(k, _)| k.clone())
            .collect();

        let key_to_binary: HashMap<String, String> = stream
            .components
            .iter()
            .map(|(k, spec)| (k.clone(), spec.binary.clone()))
            .collect();

        println!(
            "Stream '{}' (bus_prefix: {}, {} enabled of {} total):",
            stream.id,
            stream.bus_prefix,
            enabled.len(),
            stream.components.len()
        );

        let levels = topological_order(&enabled, &key_to_binary, &registry)?;

        for (level, keys) in levels.iter().enumerate() {
            let labels: Vec<&str> = keys.iter().map(|k| k.as_str()).collect();
            println!("  level {level}: [{}]", labels.join(", "));
        }

        if levels.is_empty() {
            println!("  (no enabled components or all concurrent)");
        }
        println!();
    }

    Ok(())
}
