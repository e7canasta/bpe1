#![forbid(unsafe_code)]
//! # mana-brain-core
//!
//! **Core FSM engine library for digital twin monitoring — part of the `mana-os` ecosystem.**
//!
//! `mana-brain-core` provides the brains behind state evaluation.  It receives
//! perception results from [`mana-vision`] via the data plane (mana-bus) and
//! publishes clinical / operational events via the Zenoh control plane.  We
//! perform **zero decode, zero inference** — we only *evaluate* state machines
//! based on incoming perception data.
//!
//! ## Two-plane architecture
//!
//! ```text
//!  ┌──────────────┐   data plane    ┌──────────────┐
//!  │  mana-vision │ ──────────────→ │  mana-brain  │
//!  └──────────────┘  (mana-bus)     └──────┬───────┘
//!                                     │   control plane
//!                                     │    (Zenoh)
//!                                ┌────▼──────┐
//!                                │  Clients   │
//!                                │ Dashboards │
//!                                └────────────┘
//! ```
//!
//! | Plane    | Transport      | Purpose                                      |
//! |----------|----------------|----------------------------------------------|
//! | Data     | mana-bus       | Perception results in real-time              |
//! | Control  | Zenoh          | Status queries, commands, config, events,     |
//! |          |                | and liveliness heartbeats                    |
//!
//! ## Superloop (PLC scan cycle)
//!
//! The core loop runs single-threaded, split into five deterministic phases:
//!
//! ```text
//! TIMERS → EVALUATE → SAMPLE+FEED → COMPOSITES → PUBLISH
//! ```
//!
//! | Phase       | Description |
//! |-------------|-------------|
//! | **TIMERS**  | Evaluate all timer conditions; ton/tof/duration |
//! | **EVALUATE**| Find highest-priority eligible guard in FSM tree; publish DAG spec if changed |
//! | **SAMPLE+FEED** | Drain perception results from bus; route to correct FSM via LCA; cascade feed to children |
//! | **COMPOSITES** | Evaluate composite alert rules (Boolean expressions over timers, with cooldowns) |
//! | **PUBLISH** | Drain `SceneEvent` buffer and publish via Zenoh pre-declared publishers |
//!
//! ## FSM tree hierarchy
//!
//! ```text
//! FsmTree (priority-ordered DAG)
//! └── RoomOccupancy        active: always
//!     └── ResidentActivity active: when person_count == 1
//!         └── BedState     active: when bed_roi configured
//!             └── BedRails active: when rail_rois configured
//! ```
//!
//! ## Module map
//!
//! | Module          | Purpose |
//! |-----------------|---------|
//! | [`bridge`]      | Data-plane abstraction — reads perception results from mana-bus |
//! | [`config`]      | Layered TOML config (base/ → overlay/) with hot-reload |
//! | [`degradation`] | Failure-tracking counters with configurable recovery windows |
//! | [`service`]     | `BrainService` superloop orchestrator |
//! | [`states`]      | FSM system: machine types, blackboard, tree, timers, clinical logic |
//! | [`types`]       | Domain primitives: `SystemMode`, `HealthVector`, `StatusSnapshot` |
//! | [`zenoh`]       | Zenoh control-plane bridge with pre-declared publishers |
//!
//! ## Quick example
//!
//! ```rust,no_run
//! use mana_brain_core::{BrainService, ServiceConfig};
//! use tokio::sync::watch;
//!
//! # async fn example() -> anyhow::Result<()> {
//! let config = ServiceConfig::load(Some("./config"))?;
//! let (shutdown_tx, shutdown_rx) = watch::channel(false);
//! let mut service = BrainService::new(config, shutdown_tx, shutdown_rx).await?;
//! service.run().await?;
//! # Ok(())
//! # }
//! ```
//!
//! ## Control plane endpoints
//!
//! | Key               | Type       | Purpose                           |
//! |-------------------|------------|-----------------------------------|
//! | `mana/status`     | Queryable  | Returns `StatusSnapshot` as JSON  |
//! | `mana/command`    | Subscriber | `{"cmd":"set_mode" \| "shutdown"}`  |
//! | `mana/config`     | Subscriber | Partial config hot-reload         |
//! | `mana/event/*`    | Publisher  | Three pre-declared topics         |
//! | `mana/alive`      | Liveliness | Service health heartbeat          |
//!
//! [`mana-vision`]: https://github.com/mana-os/mana-vision
//! [`bridge`]: bridge/index.html
//! [`config`]: config/index.html
//! [`degradation`]: degradation/index.html
//! [`service`]: service/index.html
//! [`states`]: states/index.html
//! [`types`]: types/index.html
//! [`zenoh`]: zenoh/index.html
//!
//! # Lint policy
//!
//! `unwrap`/`expect` are idiomatic in tests — deny them everywhere else.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod bridge;
pub mod config;
pub mod degradation;
pub mod error;
pub mod replay;
pub mod service;
pub mod states;
pub mod types;
pub mod zenoh;

pub use config::ServiceConfig;
pub use error::{BrainError, Result};
pub use service::BrainService;
pub use types::{Capabilities, HealthVector, StatusSnapshot, SystemMode};
