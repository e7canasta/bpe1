// mana-viz/src/config.rs
use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VizConfig {
    pub stream: StreamInfo,
    pub bus: BusConfig,
    #[serde(default)]
    pub qos: mana_bus::QosConfig,
    pub viz: VizSettings,
    #[serde(default)]
    pub recording: RecordingSettings,
    #[serde(default)]
    pub workspace: Option<mana_rerun_common::WorkspaceConfig>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StreamInfo {
    pub id: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BusConfig {
    #[allow(dead_code)] // Validated at runtime by iceoryx2 init; read by serde.
    pub backend: String,
    pub service_prefix: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VizSettings {
    #[serde(default = "default_rerun_addr")]
    pub rerun_addr: String,
    #[serde(default)]
    pub render_resolution: Option<u32>,
}

fn default_rerun_addr() -> String {
    "0.0.0.0:9876".into()
}

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct RecordingSettings {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub path: String,
    #[allow(dead_code)] // Read by serde; compression handled by rerun internally.
    #[serde(default = "default_compress")]
    pub compress: String,
}

fn default_compress() -> String {
    "zstd".into()
}

impl VizConfig {
    pub fn from_file(path: &str) -> anyhow::Result<Self> {
        let content = std::fs::read_to_string(path)?;
        let mut cfg: Self = toml::from_str(&content)?;
        if let Some(ref mut ws) = cfg.workspace {
            let base = std::path::Path::new(path)
                .parent()
                .unwrap_or_else(|| std::path::Path::new("."));
            ws.load_includes(base);
        }
        Ok(cfg)
    }
    #[allow(dead_code)]
    pub fn rerun_addr(&self) -> &str {
        &self.viz.rerun_addr
    }

    pub fn effective_rerun_addr(&self) -> String {
        std::env::var("MANA_RERUN_ADDR").unwrap_or_else(|_| self.viz.rerun_addr.clone())
    }
    pub fn record(&self) -> bool {
        self.recording.enabled
    }
}
