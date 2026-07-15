//! Environment checks (B2-T5)
//!
//! Detects hardcoded IPs, `/tmp` paths, and missing model files that would
//! cause silent failures at startup or deploy time.

use crate::config::NormalizedStream;

use super::CheckResult;

impl CheckResult {
    /// B2-T5: Environment checks — detect hardcoded IPs, /tmp paths, and missing
    /// model files that would cause silent failures at startup or deploy time.
    pub(super) fn check_environment(&mut self, streams: &[NormalizedStream]) {
        for stream in streams {
            for (comp_name, spec) in &stream.components {
                if let Some(ref params) = spec.params {
                    check_env_strings(params, "", &stream.id, comp_name, &mut self.errors);
                    check_model_paths(params, "", &stream.id, comp_name, &mut self.errors);
                }
            }
        }
    }
}

fn check_env_strings(
    value: &toml::Value,
    parent_path: &str,
    stream_id: &str,
    comp_name: &str,
    errors: &mut Vec<String>,
) {
    match value {
        toml::Value::Table(map) => {
            for (key, val) in map {
                let path = format!("{}.{}", parent_path, key);
                check_env_strings(val, &path, stream_id, comp_name, errors);
            }
        }
        toml::Value::Array(arr) => {
            for (i, val) in arr.iter().enumerate() {
                let path = format!("{}[{}]", parent_path, i);
                check_env_strings(val, &path, stream_id, comp_name, errors);
            }
        }
        toml::Value::String(s) => {
            if is_hardcoded_ip(s) {
                errors.push(format!(
                    "stream '{}', component '{}' at `params{}` has hardcoded IP '{}'.\n  hint: use an environment variable (e.g. `$CAMERA_HOST`) or a DNS name.",
                    stream_id, comp_name, parent_path, s,
                ));
            }
            if s.starts_with("/tmp/") {
                errors.push(format!(
                    "stream '{}', component '{}' at `params{}` uses path '/tmp/*'.\n  hint: production paths should be under /var/lib/mana/ — /tmp is volatile.",
                    stream_id, comp_name, parent_path,
                ));
            }
        }
        _ => {}
    }
}

fn is_hardcoded_ip(s: &str) -> bool {
    let candidate = s
        .split("://")
        .nth(1)
        .unwrap_or(s)
        .split('/')
        .next()
        .unwrap_or(s);
    let ip_part = candidate.split(':').next().unwrap_or(candidate);
    let parts: Vec<&str> = ip_part.split('.').collect();
    if parts.len() == 4
        && parts.iter().all(|p| p.parse::<u8>().is_ok())
        && ip_part != "127.0.0.1"
        && ip_part != "0.0.0.0"
    {
        return true;
    }
    false
}

fn check_model_paths(
    value: &toml::Value,
    parent_path: &str,
    stream_id: &str,
    comp_name: &str,
    errors: &mut Vec<String>,
) {
    match value {
        toml::Value::Table(map) => {
            for (key, val) in map {
                let path = format!("{}.{}", parent_path, key);
                check_model_paths(val, &path, stream_id, comp_name, errors);
            }
        }
        toml::Value::Array(arr) => {
            for (i, val) in arr.iter().enumerate() {
                let path = format!("{}[{}]", parent_path, i);
                check_model_paths(val, &path, stream_id, comp_name, errors);
            }
        }
        toml::Value::String(s) if key_is_model_path(parent_path) => {
            let resolved = resolve_model_path(s);
            if !std::path::Path::new(&resolved).exists() {
                errors.push(format!(
                    "stream '{}', component '{}' at `params{}` references model path '{}' that does not exist (resolved to: '{}').\n  hint: download the model file or fix the path.",
                    stream_id, comp_name, parent_path, s, resolved,
                ));
            }
        }
        _ => {}
    }
}

fn key_is_model_path(path: &str) -> bool {
    path.ends_with(".model_path")
}

fn resolve_model_path(raw: &str) -> String {
    let home = std::env::var("MANA_HOME").unwrap_or_else(|_| ".".into());
    if raw.starts_with('/') {
        return raw.to_string();
    }
    if let Some(rest) = raw.strip_prefix("$MANA_HOME/") {
        return format!("{home}/{rest}");
    }
    format!("{home}/{raw}")
}
