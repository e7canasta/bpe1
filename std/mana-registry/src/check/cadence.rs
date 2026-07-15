//! Cadence × frames validation (B2-T4)
//!
//! Implements invariant #6: config is clinical policy, units are ms not frames.
//! Every `_frames` parameter must have a declared cadence, and the effective
//! dwell must be in clinical range.

use crate::config::NormalizedStream;

use super::CheckResult;

impl CheckResult {
    /// B2-T4: Validate cadence×frames — every `_frames` parameter must have a
    /// declared cadence, and the effective dwell must be in clinical range.
    /// Implements invariant #6: config is clinical policy, units are ms not frames.
    pub(super) fn check_cadence(&mut self, streams: &[NormalizedStream]) {
        for stream in streams {
            for (comp_name, spec) in &stream.components {
                let cadence = spec.cadence_hz;
                if let Some(ref params) = spec.params {
                    check_frame_params(
                        params,
                        "",
                        &stream.id,
                        comp_name,
                        cadence,
                        &mut self.errors,
                    );
                }
            }
        }
    }
}

fn check_frame_params(
    value: &toml::Value,
    parent_path: &str,
    stream_id: &str,
    comp_name: &str,
    cadence_hz: Option<f32>,
    errors: &mut Vec<String>,
) {
    match value {
        toml::Value::Table(map) => {
            for (key, val) in map {
                let path = format!("{}.{}", parent_path, key);
                check_frame_params(val, &path, stream_id, comp_name, cadence_hz, errors);
            }
        }
        toml::Value::Array(arr) => {
            for (i, val) in arr.iter().enumerate() {
                let path = format!("{}[{}]", parent_path, i);
                check_frame_params(val, &path, stream_id, comp_name, cadence_hz, errors);
            }
        }
        toml::Value::Integer(frames) => {
            let is_frames_key = parent_path.ends_with("_frames") || parent_path.ends_with("_frame");
            if !is_frames_key {
                return;
            }
            let frames = *frames as f64;
            if frames == 0.0 {
                return;
            }
            match cadence_hz {
                Some(hz) if hz > 0.0 => {
                    let dwell_ms = frames / hz as f64 * 1000.0;
                    if dwell_ms < 500.0 {
                        errors.push(format!(
                            "stream '{}', component '{}' at `params{}` has {} frame(s) @ {:.1} Hz = {:.0} ms dwell — below 500 ms minimum.\n  hint: increase the frame count or reduce cadence for clinical stability.",
                            stream_id, comp_name, parent_path, frames as u64, hz, dwell_ms,
                        ));
                    } else if dwell_ms > 30_000.0 {
                        errors.push(format!(
                            "stream '{}', component '{}' at `params{}` has {} frame(s) @ {:.1} Hz = {:.0} ms dwell — above 30 s maximum.\n  hint: reduce the frame count. Dwells > 30 s delay clinical response unacceptably.",
                            stream_id, comp_name, parent_path, frames as u64, hz, dwell_ms,
                        ));
                    }
                }
                Some(_) => {}
                None => {
                    errors.push(format!(
                        "stream '{}', component '{}' at `params{}` uses frame-based parameter ({}) without declaring `cadence_hz`.\n  hint: add `cadence_hz = <Hz>` to the component's TOML so `--check` can validate dwell in ms (invariant #6: config is clinical policy, units are ms not frames).",
                        stream_id, comp_name, parent_path, frames as u64,
                    ));
                }
            }
        }
        _ => {}
    }
}
