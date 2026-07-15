//! Generic launch file deserialization
use serde::Deserialize;
use std::collections::HashMap;

/// Max config file size (16 MiB) to prevent OOM from accidental or
/// malicious giant TOML files. Includes count toward this ceiling.
const MAX_CONFIG_BYTES: u64 = 16 * 1024 * 1024;
/// Max recursion depth for `[[include]]` chains to prevent include-bombs.
const MAX_INCLUDE_DEPTH: u32 = 8;

/// Generic pipeline configuration.
///
/// Supports composability via `[[group]]` (named component groups)
/// and `[[include]]` (merge external TOML files). Groups are flattened
/// into the top-level `components` map at load time.
///
/// # Single-stream (backward-compatible)
/// ```toml
/// [stream]
/// id = "demo"
/// [bus]
/// backend = "iceoryx2"
/// service_prefix = "mana"
/// [components.replay]
/// binary = "mana-bag"
/// ```
///
/// # Multi-stream
/// ```toml
/// [bus]
/// backend = "iceoryx2"
/// service_prefix = "mana"
/// [[streams]]
/// id = "camera-1"
/// [streams.components.ingest]
/// binary = "mana-ingest"
/// [[streams]]
/// id = "camera-2"
/// bus_prefix = "mana-bed2"  # overrides global bus.service_prefix
/// [streams.components.ingest]
/// binary = "mana-ingest"
/// ```
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchConfig {
    #[serde(default)]
    pub stream: Option<StreamInfo>,
    #[serde(default)]
    pub bus: Option<BusConfig>,
    #[serde(default)]
    pub lifecycle: LifecycleConfig,
    #[serde(default)]
    pub components: HashMap<String, ComponentSpec>,
    #[serde(default)]
    pub groups: Vec<Group>,
    #[serde(default)]
    pub includes: Vec<Include>,
    /// Multi-stream: array of independent stream configurations.
    /// When present, each stream launches its own set of components
    /// with its own bus prefix (defaults to global `bus.service_prefix`).
    #[serde(default)]
    pub streams: Vec<StreamSpec>,
    /// Global QoS block (ADR-016). The supervisor reads this verbatim from the
    /// raw TOML and propagates it to every component (see `pipeline.rs`).
    /// Accepted here as an opaque passthrough so the typed launch config does
    /// not reject a `[qos]` section — a feature the launcher supports. Never
    /// read through this field (the raw-TOML path owns propagation).
    #[serde(default)]
    #[allow(dead_code)]
    pub qos: Option<toml::Value>,

    /// Optional attention policy (ADR-016 D3/D4). Validated in `--check` against
    /// the D6 invariant: no ClinicalState may have an empty active set.
    #[serde(default)]
    pub attention: Option<AttentionSection>,
}

/// `[attention]` section in the launch TOML (ADR-016 D4).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttentionSection {
    #[serde(default)]
    pub policy: HashMap<String, Vec<String>>,
    #[serde(default = "attention_default_grace_secs")]
    pub grace_secs: u64,
    #[serde(default)]
    pub fail_mode: FailMode,
    /// D4 knobs mirrored from `mana-attention`'s `PolicyToml` (ms). Accepted
    /// here so a launch TOML carrying them still passes `--check`; the deaf
    /// state check only reads `policy`. Keep both schemas in lockstep.
    pub state_ttl_ms: Option<u64>,
    pub command_timeout_ms: Option<u64>,
    pub cadence_ms: Option<u64>,
    pub divergence_alarm_ms: Option<u64>,
    #[serde(default)]
    pub force_active: Vec<String>,
}

/// Failure strategy when ClinicalState is unavailable (D-024 / C2.4).
/// Mirrors `mana_attention::FailMode` to keep the check module free of
/// the attention crate's bus dependencies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FailMode {
    #[default]
    AllOn,
}

fn attention_default_grace_secs() -> u64 {
    10
}

/// A single stream specification within a multi-stream launch config.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StreamSpec {
    pub id: String,
    #[serde(default)]
    pub description: String,
    /// Override the global `bus.service_prefix` for this stream.
    /// If absent, uses the global bus prefix.
    #[serde(default)]
    pub bus_prefix: Option<String>,
    /// Override the global `[lifecycle]` for this stream.
    #[serde(default)]
    pub lifecycle: Option<LifecycleConfig>,
    #[serde(default)]
    pub components: HashMap<String, ComponentSpec>,
    #[serde(default)]
    pub groups: Vec<Group>,
    #[serde(default)]
    pub includes: Vec<Include>,
    /// Channels provided by another launch of the same `stream.id` (E2.A).
    #[serde(default)]
    pub expects_external: Vec<String>,
    /// Silence threshold (seconds) for external-channel watchers. If a
    /// channel declared in `expects_external` receives no data for this
    /// duration, the watcher emits a warning. Default 30 s (ADR12.2).
    #[serde(default = "default_external_timeout")]
    pub external_timeout_secs: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StreamInfo {
    /// Stream identifier. Used as the lane name in pulse subscriptions
    /// (`{prefix}/{id}/Pulse`).
    pub id: String,
    #[serde(default)]
    pub description: String,
    /// Channels provided by another launch of the same `stream.id`.
    /// Missing publishers for these channels produce a warning instead
    /// of a fatal error.  G0 multi-launch composition (E2.A).
    #[serde(default)]
    pub expects_external: Vec<String>,
    /// Silence threshold (seconds) for external-channel watchers (ADR12.2).
    #[serde(default = "default_external_timeout")]
    pub external_timeout_secs: u64,
}

/// A resolved stream with all defaults applied (from global config).
/// One per stream — ready to build a Pipeline.
#[derive(Debug, Clone)]
pub struct NormalizedStream {
    pub id: String,
    /// Used by dry-run display; stored for forward-compat.
    #[allow(dead_code)]
    pub description: String,
    pub bus_prefix: String,
    pub lifecycle: LifecycleConfig,
    pub components: HashMap<String, ComponentSpec>,
    /// Enabled groups (pending multi-stream group flattening).
    #[allow(dead_code)]
    pub groups: Vec<Group>,
    /// Enabled includes (pending multi-stream include resolution).
    #[allow(dead_code)]
    pub includes: Vec<Include>,
    /// Channels provided by another launch of the same `stream.id` (E2.A).
    pub expects_external: Vec<String>,
    /// Silence threshold (seconds) for external-channel watchers (ADR12.2).
    pub external_timeout_secs: u64,
}

/// The `[bus]` section of a launch TOML.  Holds the backend name and the
/// iceoryx2 service prefix used for pulse, ctl, and alarm topics.  Each
/// stream in a multi-stream config may override `service_prefix`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BusConfig {
    /// Backend identifier (e.g. "iceoryx2") — used for validation and display.
    #[allow(dead_code)]
    pub backend: String,
    pub service_prefix: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComponentSpec {
    /// Path or name of the binary to execute. Relative paths resolve against
    /// `$MANA_HOME`. Absolute paths are used as-is.
    pub binary: String,
    /// When false, the component is parsed but not launched. Disabled
    /// components still appear in `--check` validation.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// When true (default), the supervisor generates a per-component TOML
    /// with `[stream]`, `[bus]`, `[qos]`, and component params at `section`.
    /// Set `false` for components that don't accept `--config`.
    #[serde(default = "default_true")]
    pub use_config: bool,
    /// Manual ordering hint (0-based). Overridden when topics.toml provides
    /// a topological DAG. Lower values launch first.
    #[serde(default)]
    pub order: u32,
    /// Extra CLI arguments passed after `--config`. Use for flag-only options
    /// (e.g. `--task detect`). Long-form params should go in `params` + `section`.
    #[serde(default)]
    pub args: Vec<String>,
    /// Component-specific TOML parameters, placed at `section` in the generated
    /// config file. Opaque to the supervisor — validated by the child binary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<toml::Value>,
    /// Top-level TOML section where params are placed in the generated
    /// per-component config file. Supervisor merges [stream] + [bus] +
    /// params at this key. If absent but use_config is true, only [stream]
    /// and [bus] are included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
    /// Explicit source_id for pulse heartbeat matching.
    /// If set, overrides the derived heuristic (binary + --task arg).
    /// Must match the first argument to `mana_pulse::init()` in the child.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_id: Option<String>,
    /// Environment variables forwarded to the child process.
    #[serde(default, skip_serializing_if = "std::collections::HashMap::is_empty")]
    pub env: std::collections::HashMap<String, String>,
    /// OOM-killer priority for this component. Range [-1000, 1000], lower = less
    /// likely to be killed. Default 0 (normal priority). Critical components
    /// (alarm-path) should use negative values (-500 to -100); non-critical
    /// (viz, bag) can use positive values (500+). The supervisor itself uses -1000
    /// (set separately in main.rs). Set via `/proc/self/oom_score_adj` in the
    /// child's pre_exec hook before execve().
    #[serde(default)]
    pub oom_score_adj: i32,
    /// Topics this component subscribes to (e.g. `["/Frame", "/Entity"]`).
    /// Declared in short form (topic path relative to the stream's bus prefix).
    /// `--check` validates that every declared consume has a matching publish
    /// from another component in the same stream. If absent, the component is
    /// skipped in wiring validation — retrocompatible sin romper configs existentes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[allow(dead_code)]
    pub consumes: Vec<String>,
    /// Topics this component publishes (e.g. `["/Scene", "/ClinicalSignal"]`).
    /// Same short-form convention as `consumes`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[allow(dead_code)]
    pub publishes: Vec<String>,
    /// Nominal cadence of this component in Hz (ticks per second). Used by
    /// `--check` to convert frame-based dwell parameters into physical time
    /// (invariant #6: config is clinical policy, units are ms not frames).
    /// If absent, frame-based parameter checks produce a warning.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(dead_code)]
    pub cadence_hz: Option<f32>,
    /// Per-component virtual memory cap in MiB. Set in the child via
    /// `setrlimit(RLIMIT_AS)` before `execve()`. A component exceeding its
    /// cap receives SIGSEGV from the kernel BEFORE the global OOM killer
    /// fires — the OOM killer is non-deterministic and may pick the
    /// supervisor or clinical engine instead of the offender.
    ///
    /// If absent (the default), a safe cap of 16 GiB is applied. To
    /// explicitly opt-out of the limit, set this to `0` — but that should
    /// be reserved for very specialized deployments where the operator
    /// accepts the risk of an unbounded process triggering the global OOM
    /// killer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rlimit_memory_mb: Option<u32>,
}

/// A named group of components. Flattened into the top-level `components`
/// map with names prefixed as `{group_name}/{component_name}`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub components: HashMap<String, ComponentSpec>,
}

/// Reference to an external launch file. The referenced file's `[components]`
/// and `[[group]]` tables are merged into the current config.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Include {
    pub path: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LifecycleConfig {
    /// When true (default), crashed components are automatically restarted
    /// with exponential backoff. Set `false` for manual-only recovery.
    #[serde(default = "default_true")]
    pub auto_restart: bool,
    /// Maximum restarts allowed within `restart_window_secs` before the
    /// crash-loop guard trips and the node enters `GaveUp` (degraded safe-state).
    /// Clamped to ≥1 at load time. Default 5.
    #[serde(default = "default_5")]
    pub max_restarts: u32,
    /// Sliding window in seconds for the crash-loop guard. Restarts older
    /// than this window are expired and don't count toward `max_restarts`.
    /// Clamped to ≥1 at load time. Default 30s.
    #[serde(default = "default_30")]
    pub restart_window_secs: u32,
    /// Cap on exponential backoff in seconds. The backoff doubles each
    /// attempt (1, 2, 4, 8, 16, 32, 64…) but is clamped to this value.
    /// Setting this below 64s overrides the internal `BACKOFF_MAX_SHIFT`.
    /// Clamped to ≥1 at load time. Default 64s.
    #[serde(default = "default_max_backoff")]
    pub max_backoff_secs: u32,
    /// Total shutdown grace period in seconds. The supervisor divides this
    /// evenly across all processes (at least 1s each). With N processes, the
    /// total shutdown time is at most N × max(1s, graceful_timeout / N).
    ///
    /// After the per-process timeout, a stuck child receives SIGKILL plus a
    /// 5s D-state escape hatch. Default: 3s.
    #[serde(default = "default_3")]
    pub graceful_timeout_secs: u32,
    /// Max seconds to wait for a child's first stdout line before
    /// assuming it is alive (readiness signal, replaces hardcoded 500ms sleep).
    #[serde(default = "default_ready_timeout")]
    pub ready_timeout_secs: u32,
    /// Seconds without a pulse heartbeat before a node is considered stale.
    #[serde(default = "default_10")]
    pub heartbeat_timeout_secs: u32,
    /// Consecutive stale checks before declaring a node dead and restarting it.
    #[serde(default = "default_3")]
    pub heartbeat_dead_threshold: u32,
    /// Consecutive not-ready checks before emitting a warning (graduated watchdog).
    /// Component is alive (pulse ticking) but reporting ready=false.
    #[serde(default = "default_2")]
    pub heartbeat_warning_threshold: u32,
    /// Consecutive not-ready checks before marking a node unhealthy.
    /// Operator should investigate.
    #[serde(default = "default_5")]
    pub heartbeat_unhealthy_threshold: u32,
    /// Consecutive not-ready checks before sending SIGTERM (graceful shutdown
    /// attempt). If the component still doesn't exit, the dead threshold
    /// eventually sends SIGKILL.
    #[serde(default = "default_10")]
    pub heartbeat_isolated_threshold: u32,
    /// If true, the child process aborts at spawn if `PR_SET_PDEATHSIG` fails
    /// (e.g. blocked by seccomp). If false, PDEATHSIG is best-effort.
    #[serde(default)]
    pub pdeathsig_required: bool,
    /// Optional path to a system flight-recorder (BlackBox). When set, the
    /// supervisor appends lifecycle events (spawn, restart, watchdog
    /// transitions Warning→Unhealthy→Isolated→Dead, shutdown) as JSON Lines
    /// for clinical post-mortem. Distinct from `mana-bag`, which records *bus
    /// data* — this records *system events*. Default: disabled.
    #[serde(default)]
    pub blackbox_path: Option<String>,
    /// Max bytes the blackbox may grow before it stops recording (the
    /// operator rotates it externally, e.g. logrotate). `0` = unbounded.
    /// Default 16 MiB.
    #[serde(default = "default_blackbox_max")]
    pub blackbox_max_bytes: u64,
    /// Hard lifetime restart limit.  Even if the sliding window resets, a
    /// component that exceeds this many restarts over its entire lifecycle
    /// is permanently degraded to `GaveUp`.  Default 100.
    #[serde(default = "default_100")]
    pub absolute_restart_cap: u32,
}

fn default_true() -> bool {
    true
}
fn default_2() -> u32 {
    2
}
fn default_3() -> u32 {
    3
}
fn default_5() -> u32 {
    5
}
fn default_10() -> u32 {
    10
}
fn default_30() -> u32 {
    30
}
fn default_max_backoff() -> u32 {
    64
}
fn default_ready_timeout() -> u32 {
    5
}
fn default_blackbox_max() -> u64 {
    16 * 1024 * 1024
}
fn default_external_timeout() -> u64 {
    30
}
fn default_100() -> u32 {
    100
}

impl LifecycleConfig {
    /// Clamp pathological values to sensible minimums so a mis-typed TOML
    /// doesn't silently disable crash-loop protection or dead detection.
    ///
    /// These are safety nets, not validators — the operator's intent is
    /// best-effort honored, but values that would brick the supervisor are
    /// clamped with a warning.
    pub(crate) fn sanitize(&mut self) {
        if self.restart_window_secs == 0 {
            tracing::warn!(
                "restart_window_secs = 0 would disable crash-loop guard — clamping to 1"
            );
            self.restart_window_secs = 1;
        }
        if self.max_backoff_secs == 0 {
            tracing::warn!("max_backoff_secs = 0 would disable restart backoff — clamping to 1");
            self.max_backoff_secs = 1;
        }
        if self.heartbeat_dead_threshold == 0 {
            tracing::warn!("heartbeat_dead_threshold = 0 would declare death on first stale tick — clamping to 1");
            self.heartbeat_dead_threshold = 1;
        }
        if self.auto_restart && self.max_restarts == 0 {
            tracing::warn!(
                "auto_restart=true with max_restarts=0 — first crash will degrade permanently. \
                            To allow restarts, set max_restarts >= 1."
            );
        }
        if self.heartbeat_warning_threshold >= self.heartbeat_unhealthy_threshold {
            tracing::warn!(
                warning = self.heartbeat_warning_threshold,
                unhealthy = self.heartbeat_unhealthy_threshold,
                "heartbeat_warning_threshold should be less than heartbeat_unhealthy_threshold"
            );
        }
        if self.heartbeat_unhealthy_threshold >= self.heartbeat_isolated_threshold {
            tracing::warn!(
                unhealthy = self.heartbeat_unhealthy_threshold,
                isolated = self.heartbeat_isolated_threshold,
                "heartbeat_unhealthy_threshold should be less than heartbeat_isolated_threshold"
            );
        }
        if self.absolute_restart_cap == 0 {
            tracing::warn!("absolute_restart_cap = 0 would prevent any restart — clamping to 1");
            self.absolute_restart_cap = 1;
        }
    }
}

impl Default for LifecycleConfig {
    fn default() -> Self {
        Self {
            auto_restart: true,
            max_restarts: 5,
            restart_window_secs: 30,
            max_backoff_secs: 64,
            graceful_timeout_secs: 3,
            ready_timeout_secs: 5,
            heartbeat_timeout_secs: 10,
            heartbeat_dead_threshold: 3,
            heartbeat_warning_threshold: 2,
            heartbeat_isolated_threshold: 10,
            heartbeat_unhealthy_threshold: 5,
            pdeathsig_required: false,
            blackbox_path: None,
            blackbox_max_bytes: 16 * 1024 * 1024,
            absolute_restart_cap: 100,
        }
    }
}

impl LaunchConfig {
    /// Parse a launch TOML from disk.  The path is relative to `$MANA_HOME`
    /// or absolute.  Validates, flattens groups/includes (up to 8 deep),
    /// resolves the multi-stream vs single-stream format, sanitises
    /// lifecycle values, and enforces a 16 MiB size limit.
    pub fn from_file(path: &str) -> anyhow::Result<Self> {
        let size = std::fs::metadata(path)?.len();
        anyhow::ensure!(
            size <= MAX_CONFIG_BYTES,
            "config file {path} is {size} bytes — exceeds max of {MAX_CONFIG_BYTES} bytes (16 MiB)"
        );
        let mut cfg: Self = toml::from_str(&std::fs::read_to_string(path)?)?;
        cfg.flatten(path, 0)?;
        cfg.lifecycle.sanitize();
        cfg.validate()?;
        Ok(cfg)
    }

    /// Ensure either single-stream or multi-stream format is used, not both.
    fn validate(&self) -> anyhow::Result<()> {
        if !self.streams.is_empty() {
            // Multi-stream: global stream/bus/components are ignored.
            if self.stream.is_some() {
                anyhow::bail!("cannot use both [stream] and [[streams]] — pick one format");
            }
            if !self.components.is_empty() {
                anyhow::bail!("cannot use top-level [components] with [[streams]] — put components inside each [[streams]] entry");
            }
            if self.bus.is_none() {
                anyhow::bail!("multi-stream config requires a global [bus] section (individual streams can override bus_prefix)");
            }
        } else if self.stream.is_none() {
            anyhow::bail!(
                "config must have either [stream] (single) or [[streams]] (multi-stream)"
            );
        } else if self.bus.is_none() {
            anyhow::bail!("single-stream config requires a [bus] section");
        }
        Ok(())
    }

    /// Return the global bus service prefix.
    pub fn service_prefix(&self) -> &str {
        self.bus
            .as_ref()
            .map(|b| b.service_prefix.as_str())
            .unwrap_or("mana")
    }

    /// Produce normalized stream configs: one per stream.
    /// For single-stream, wraps the legacy fields. For multi-stream, uses each entry.
    pub fn normalized_streams(&self) -> Vec<NormalizedStream> {
        if !self.streams.is_empty() {
            self.streams
                .iter()
                .map(|s| {
                    let prefix = s
                        .bus_prefix
                        .clone()
                        .unwrap_or_else(|| format!("{}/{}", self.service_prefix(), s.id));
                    NormalizedStream {
                        id: s.id.clone(),
                        description: s.description.clone(),
                        bus_prefix: prefix,
                        lifecycle: s
                            .lifecycle
                            .clone()
                            .unwrap_or_else(|| self.lifecycle.clone()),
                        components: s.components.clone(),
                        groups: s.groups.clone(),
                        includes: s.includes.clone(),
                        expects_external: s.expects_external.clone(),
                        external_timeout_secs: s.external_timeout_secs,
                    }
                })
                .collect()
        } else {
            let stream = self.stream.as_ref().expect("validated: stream is Some");
            vec![NormalizedStream {
                id: stream.id.clone(),
                description: stream.description.clone(),
                bus_prefix: format!("{}/{}", self.service_prefix(), stream.id),
                lifecycle: self.lifecycle.clone(),
                components: self.components.clone(),
                groups: self.groups.clone(),
                includes: self.includes.clone(),
                expects_external: stream.expects_external.clone(),
                external_timeout_secs: stream.external_timeout_secs,
            }]
        }
    }

    /// Flatten `[[group]]` entries into `components` and merge `[[include]]` configs.
    /// Groups produce keys like `"group_name/component_name"` to avoid collisions.
    fn flatten(&mut self, config_path: &str, depth: u32) -> anyhow::Result<()> {
        anyhow::ensure!(
            depth <= MAX_INCLUDE_DEPTH,
            "[[include]] recursion depth {depth} exceeds max of {MAX_INCLUDE_DEPTH}"
        );
        // Process includes first so they form the base layer.
        // Each included config is recursively flattened before merging —
        // this correctly handles nested includes (A → B → C). The previous
        // approach pushed nested includes into self.includes, but
        // std::mem::take() had already captured the includes vector so the
        // pushed entries were silently ignored.
        for inc in std::mem::take(&mut self.includes) {
            if !inc.enabled {
                continue;
            }
            let include_path = resolve_include_path(config_path, &inc.path)?;
            let size = std::fs::metadata(&include_path)?.len();
            anyhow::ensure!(
                size <= MAX_CONFIG_BYTES,
                "included config file {include_path} is {size} bytes — exceeds max of {MAX_CONFIG_BYTES} bytes"
            );
            let mut included: LaunchConfig =
                toml::from_str(&std::fs::read_to_string(&include_path)?)?;
            included.flatten(&include_path, depth + 1)?;
            for (name, spec) in included.components {
                self.components.entry(name).or_insert(spec);
            }
            self.groups.extend(included.groups);
        }

        // Flatten groups into top-level components
        for group in std::mem::take(&mut self.groups) {
            if !group.enabled {
                continue;
            }
            for (comp_name, spec) in group.components {
                let key = format!("{}/{}", group.name, comp_name);
                if self.components.contains_key(&key) {
                    anyhow::bail!(
                        "component '{}' from group '{}' conflicts with existing key",
                        comp_name,
                        group.name
                    );
                }
                self.components.insert(key, spec);
            }
        }

        Ok(())
    }
}

/// Resolve an include path relative to the config file's directory.
///
/// Absolute paths are only allowed within `$MANA_HOME` (or `.` if unset).
/// Relative paths cannot escape the MANA_HOME tree via `..` — the resolved
/// canonical path is validated against the home prefix.
pub fn resolve_include_path(config_path: &str, include_path: &str) -> anyhow::Result<String> {
    let home = std::env::var("MANA_HOME").unwrap_or_else(|_| ".".into());
    let home_canon = std::path::Path::new(&home)
        .canonicalize()
        .unwrap_or_else(|_| std::path::Path::new(&home).to_path_buf());

    let resolved = if include_path.starts_with('/') {
        include_path.to_string()
    } else {
        let dir = std::path::Path::new(config_path)
            .parent()
            .unwrap_or(std::path::Path::new("."));
        dir.join(include_path).to_string_lossy().into_owned()
    };

    let canonical = std::path::Path::new(&resolved).canonicalize().ok();
    if let Some(ref canon) = canonical {
        if !canon.starts_with(&home_canon) {
            anyhow::bail!(
                "include path \"{include_path}\" resolves to \"{}\" which is outside \
                 MANA_HOME (\"{}\"). Include files must be within the deployment tree.",
                canon.display(),
                home_canon.display()
            );
        }
    } else {
        // Path doesn't exist yet — validate syntactically.
        // Reject paths that contain .. segments (they could escape).
        if resolved.contains("..") {
            anyhow::bail!(
                "include path \"{include_path}\" contains \"..\" and the resolved path \
                 \"{resolved}\" does not exist — cannot verify it stays within MANA_HOME."
            );
        }
    }

    Ok(if let Some(canon) = canonical {
        canon.to_string_lossy().into_owned()
    } else {
        resolved
    })
}

/// Insert `value` at a dotted path like `["models", "detect"]` inside `root`.
pub fn set_nested(root: &mut toml::Table, path: &[&str], value: toml::Value) -> anyhow::Result<()> {
    if path.is_empty() {
        return Ok(());
    }
    if path.len() == 1 {
        root.insert(path[0].to_string(), value);
        return Ok(());
    }
    let child = root
        .entry(path[0].to_string())
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    let child_table = child
        .as_table_mut()
        .ok_or_else(|| anyhow::anyhow!("config path conflict at '{}' — not a table", path[0]))?;
    set_nested(child_table, &path[1..], value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_demo_minimal() {
        let root = env!("CARGO_MANIFEST_DIR");
        let path = format!("{root}/../../../dist/share/mana/launch/demo_minimal.toml");
        let cfg = LaunchConfig::from_file(&path);
        let c = match cfg {
            Ok(c) => c,
            Err(e) => panic!("failed to parse demo_minimal.toml: {e}"),
        };
        let stream = c
            .stream
            .as_ref()
            .expect("single-stream config should have [stream]");
        assert_eq!(stream.id, "demo");
        assert!(c.components.contains_key("replay"));
        let replay = &c.components["replay"];
        assert_eq!(replay.binary, "mana-bag");
        assert!(replay.enabled);
    }

    #[test]
    fn parse_multi_stream() {
        let root = env!("CARGO_MANIFEST_DIR");
        let path = format!("{root}/../../../dist/share/mana/launch/multi_stream.toml");
        let cfg = LaunchConfig::from_file(&path);
        let c = match cfg {
            Ok(c) => c,
            Err(e) => panic!("failed to parse multi_stream.toml: {e}"),
        };
        assert_eq!(c.streams.len(), 2);
        assert_eq!(c.streams[0].id, "camera-1");
        assert_eq!(c.streams[1].id, "camera-2");
        assert!(c.streams[0].components.contains_key("replay"));
        assert!(c.streams[1].components.contains_key("replay"));

        let normalized = c.normalized_streams();
        assert_eq!(normalized.len(), 2);
        assert_eq!(normalized[0].bus_prefix, "mana/camera-1");
        assert_eq!(normalized[1].bus_prefix, "mana-hallway");
    }

    #[test]
    fn normalized_streams_single_stream() {
        let root = env!("CARGO_MANIFEST_DIR");
        let path = format!("{root}/../../../dist/share/mana/launch/demo_minimal.toml");
        let cfg = LaunchConfig::from_file(&path).expect("parse demo_minimal");
        let streams = cfg.normalized_streams();
        assert_eq!(streams.len(), 1);
        assert_eq!(streams[0].id, "demo");
        assert_eq!(streams[0].bus_prefix, "mana/demo");
        assert!(streams[0].components.contains_key("replay"));
    }

    #[test]
    fn parse_consumes_publishes() {
        let toml = r#"
            [stream]
            id = "test"
            [bus]
            backend = "iceoryx2"
            service_prefix = "mana"
            [components.ingest]
            binary = "mana-ingest"
            publishes = ["/Frame"]
            [components.detect]
            binary = "mana-inference"
            consumes = ["/Frame"]
            publishes = ["/Entity"]
            [components.track]
            binary = "mana-track"
            consumes = ["/Entity"]
            publishes = ["/Scene"]
            [components.scene]
            binary = "mana-scene-spatial"
            consumes = ["/Scene"]
            publishes = ["/BedEvent"]
        "#;
        let cfg: LaunchConfig = toml::from_str(toml).expect("parse consumes/publishes");
        assert_eq!(cfg.components["ingest"].consumes, Vec::<String>::new());
        assert_eq!(cfg.components["ingest"].publishes, vec!["/Frame"]);
        assert_eq!(cfg.components["detect"].consumes, vec!["/Frame"]);
        assert_eq!(cfg.components["detect"].publishes, vec!["/Entity"]);
        assert_eq!(cfg.components["track"].consumes, vec!["/Entity"]);
        assert_eq!(cfg.components["track"].publishes, vec!["/Scene"]);
        assert_eq!(cfg.components["scene"].consumes, vec!["/Scene"]);
        assert_eq!(cfg.components["scene"].publishes, vec!["/BedEvent"]);
    }

    #[test]
    fn consumes_publishes_backward_compat() {
        let toml = r#"
            [stream]
            id = "test"
            [bus]
            backend = "iceoryx2"
            service_prefix = "mana"
            [components.replay]
            binary = "mana-bag"
        "#;
        let cfg: LaunchConfig = toml::from_str(toml).expect("parse without consumes/publishes");
        assert!(cfg.components["replay"].consumes.is_empty());
        assert!(cfg.components["replay"].publishes.is_empty());
    }

    /// Every launch file we ship in the distribution must parse as a
    /// LaunchConfig (structure + includes/groups flatten + validate). Guards
    /// against shipping a broken launch file — a distribution that ships a
    /// launch file which doesn't even load is a bad look on another machine.
    /// (Deep per-component param schemas — e.g. scene ROIs — are opaque
    /// `toml::Value` here and validated at launch time, now visibly since the
    /// supervisor surfaces child parse errors.)
    #[test]
    fn all_shipped_launch_files_parse() {
        let root = env!("CARGO_MANIFEST_DIR");
        let dir = format!("{root}/../../../dist/share/mana/launch");
        let mut checked = 0;
        for entry in std::fs::read_dir(&dir).expect("read launch dir") {
            let path = entry.unwrap().path();
            if path.extension().and_then(|e| e.to_str()) != Some("toml") {
                continue;
            }
            let p = path.to_string_lossy().into_owned();
            let text = std::fs::read_to_string(&path).expect("read launch file");
            // The launch/ dir also holds standalone *component* configs (e.g.
            // perceptor_pose.toml has [pose], clinical_recorder.toml has
            // [recorder]) which are NOT LaunchConfigs — they're passed to a
            // single binary via --config. A launch file is identified by having
            // component/stream tables. (Mixing the two file kinds in one dir is
            // tracked as organizational debt — component configs belong under a
            // separate config/ dir.)
            let is_launch = text.contains("[components.")
                || text.contains("[[streams]]")
                || text.contains("[[streams.")
                || text.contains("[[group");
            if !is_launch {
                continue;
            }
            if let Err(e) = LaunchConfig::from_file(&p) {
                panic!("shipped launch file failed to parse: {p}\n{e}");
            }
            checked += 1;
        }
        assert!(checked > 0, "no launch files found in {dir}");
    }

    #[test]
    fn expects_external_channels_resolve_to_topics_registry() {
        let root = env!("CARGO_MANIFEST_DIR");
        let launch_dir = format!("{root}/../../../dist/share/mana/launch");
        let registry_path = format!("{root}/../../../dist/share/mana/topics.toml");

        let topics = crate::topology::parse_registry(std::path::Path::new(&registry_path))
            .expect("parse topics.toml");
        let known: std::collections::HashSet<&str> =
            topics.iter().map(|t| t.name.as_str()).collect();

        let mut checked = 0;
        for entry in std::fs::read_dir(&launch_dir).expect("read launch dir") {
            let path = entry.unwrap().path();
            if path.extension().and_then(|e| e.to_str()) != Some("toml") {
                continue;
            }
            let p = path.to_string_lossy().into_owned();
            let text = std::fs::read_to_string(&path).expect("read launch file");
            let is_launch = text.contains("[components.")
                || text.contains("[[streams]]")
                || text.contains("[[streams.")
                || text.contains("[[group");
            if !is_launch {
                continue;
            }
            let cfg = LaunchConfig::from_file(&p).expect("parse launch file");
            for stream in &cfg.streams {
                for ch in &stream.expects_external {
                    assert!(
                        known.contains(ch.as_str()),
                        "launch file {p}: expects_external \"{ch}\" not found in topics.toml"
                    );
                }
            }
            checked += 1;
        }
        assert!(checked > 0, "no launch files found in {launch_dir}");
    }
}
