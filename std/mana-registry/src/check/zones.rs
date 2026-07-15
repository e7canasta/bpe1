//! Zone reference validation (B2-T3)
//!
//! Validates zone references — every `zone = "bed"` string must match
//! a zone definition in a `rois` block somewhere in the same stream.
//! TOML traversal helpers for collecting zone definitions and references.

use std::collections::HashSet;

use crate::config::NormalizedStream;

use super::CheckResult;

impl CheckResult {
    /// B2-T3: Validate zone references — every `zone = "bed"` string must match
    /// a zone definition in a `rois` block somewhere in the same stream.
    pub(super) fn check_zones(&mut self, streams: &[NormalizedStream]) {
        for stream in streams {
            let mut defined: HashSet<String> = HashSet::new();
            let mut referenced: Vec<(String, String, String)> = Vec::new();

            for (comp_name, spec) in &stream.components {
                if let Some(ref params) = spec.params {
                    collect_zone_defs(params, "", &mut defined);
                    collect_zone_refs(params, "", comp_name, &mut referenced);
                }
            }

            let zones_arrive_external = stream.expects_external.iter().any(|c| c == "Scene");

            for (comp_name, path, zone_name) in &referenced {
                if !defined.contains(zone_name.as_str()) {
                    if zones_arrive_external {
                        tracing::warn!(
                            stream = %stream.id,
                            component = %comp_name,
                            zone = %zone_name,
                            "zone not defined in this launch — assuming the \
                             launch providing Scene defines it (expects_external); \
                             a typo here is only detectable at runtime"
                        );
                        continue;
                    }
                    self.errors.push(format!(
                        "stream '{}', component '{}' at `params{}` references zone '{}' that is not defined.\n  hint: add a `[components.{{}}.params.rois.{}]` block to a component that defines it (e.g. scene-spatial).",
                        stream.id, comp_name, path, zone_name, zone_name,
                    ));
                }
            }
        }
    }
}

fn collect_zone_defs(value: &toml::Value, parent_path: &str, defined: &mut HashSet<String>) {
    match value {
        toml::Value::Table(map) => {
            for (key, val) in map {
                if key == "rois" {
                    if let toml::Value::Table(rois) = val {
                        for roi_name in rois.keys() {
                            defined.insert(roi_name.clone());
                        }
                    }
                } else {
                    let path = format!("{}.{}", parent_path, key);
                    collect_zone_defs(val, &path, defined);
                }
            }
        }
        toml::Value::Array(arr) => {
            for (i, val) in arr.iter().enumerate() {
                let path = format!("{}[{}]", parent_path, i);
                collect_zone_defs(val, &path, defined);
            }
        }
        _ => {}
    }
}

fn collect_zone_refs(
    value: &toml::Value,
    parent_path: &str,
    comp_name: &str,
    refs: &mut Vec<(String, String, String)>,
) {
    match value {
        toml::Value::Table(map) => {
            for (key, val) in map {
                let path = format!("{}.{}", parent_path, key);
                let is_zone_key = key == "zone" || key == "bed_zone" || key.ends_with("_zone");
                if is_zone_key {
                    if let toml::Value::String(s) = val {
                        refs.push((comp_name.to_string(), path.clone(), s.clone()));
                    }
                }
                if key != "rois" {
                    collect_zone_refs(val, &path, comp_name, refs);
                }
            }
        }
        toml::Value::Array(arr) => {
            for (i, val) in arr.iter().enumerate() {
                let path = format!("{}[{}]", parent_path, i);
                collect_zone_refs(val, &path, comp_name, refs);
            }
        }
        _ => {}
    }
}
