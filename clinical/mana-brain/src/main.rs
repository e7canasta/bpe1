#![forbid(unsafe_code)]
//! mana-brain — brain service for elder care monitoring.
//!
//! Pure FSM engine: receives perception from mana-vision, publishes events via Zenoh.

use anyhow::{bail, Result};
use mana_brain_core::{BrainService, ServiceConfig};
use tokio::sync::watch;
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

/// Resolve the config directory in this order:
/// 1. `--config-dir <path>` CLI flag
/// 2. `MANA_CONFIG_DIR` env var
/// 3. `./config` (existing default)
fn resolve_config_dir() -> Result<Option<String>> {
    let args: Vec<String> = std::env::args().collect();
    if let Some(idx) = args.iter().position(|a| a == "--config-dir") {
        match args.get(idx + 1) {
            Some(path) => return Ok(Some(path.clone())),
            None => bail!("--config-dir requires a path argument"),
        }
    }
    if let Some(eq) = args.iter().find_map(|a| a.strip_prefix("--config-dir=")) {
        return Ok(Some(eq.to_string()));
    }
    if let Ok(path) = std::env::var("MANA_CONFIG_DIR") {
        if !path.is_empty() {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

#[tokio::main]
async fn main() -> Result<()> {
    // Init logging
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    info!("mana-brain v{} starting...", env!("CARGO_PKG_VERSION"));

    let config_dir = resolve_config_dir()?;
    if let Some(ref d) = config_dir {
        info!("config dir: {}", d);
    } else {
        info!("config dir: ./config (default)");
    }
    let config = ServiceConfig::load(config_dir.as_deref())?;
    info!("Config loaded: tick_idle_ms={}", config.tick_idle_ms);

    // Shutdown signal: sent by SIGTERM/SIGINT or Zenoh command
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    // Create and start service
    let mut service = BrainService::new(config, shutdown_tx.clone(), shutdown_rx).await?;

    // Handle OS signals -> trigger graceful shutdown
    {
        let tx = shutdown_tx.clone();
        tokio::spawn(async move {
            let sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate());
            let sigint = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt());

            let (mut sigterm, mut sigint) = match (sigterm, sigint) {
                (Ok(st), Ok(si)) => (st, si),
                _ => {
                    warn!("signal handler setup failed — shutdown via SIGTERM/SIGINT unavailable");
                    return;
                }
            };

            tokio::select! {
                _ = sigterm.recv() => info!("Received SIGTERM"),
                _ = sigint.recv() => info!("Received SIGINT"),
            }
            let _ = tx.send(true);
        });
    }

    // Run service (blocks until shutdown)
    service.run().await?;

    info!("mana-brain stopped");
    Ok(())
}
