//! Channel graph validation (B2-T2, E2.A, E2)
//!
//! Validates consume/publish graph — every declared `consumes`
//! must have a corresponding `publishes` from some component.
//! External channel declarations are validated against both the
//! launch TOML and topics.toml (ADR-007 D9).

use std::collections::{HashMap, HashSet};

use crate::config::NormalizedStream;
use crate::topology::TopicEntry;

use super::CheckResult;

impl CheckResult {
    /// B2-T2: Validate consume/publish graph — every declared `consumes` must have
    /// a corresponding `publishes` from some component in the same stream.
    pub(super) fn check_wiring(&mut self, streams: &[NormalizedStream]) {
        for stream in streams {
            let publishers: HashMap<&str, Vec<&str>> = {
                let mut m: HashMap<&str, Vec<&str>> = HashMap::new();
                for (comp_name, spec) in &stream.components {
                    for topic in &spec.publishes {
                        m.entry(topic.as_str())
                            .or_default()
                            .push(comp_name.as_str());
                    }
                }
                m
            };

            for (comp_name, spec) in &stream.components {
                for consume in &spec.consumes {
                    if stream.expects_external.contains(consume) {
                        continue;
                    }
                    if !publishers.contains_key(consume.as_str()) {
                        self.errors.push(format!(
                            "stream '{}', component '{}' consumes '{}' but no component publishes it.\n  hint: no component in stream publishes \"{}\". \
                            Check the topic name for typos, or add a \
                            `publishes` entry to the producing component.",
                            stream.id, comp_name, consume, consume,
                        ));
                    }
                }
            }
        }
    }

    /// E2.A: Validate external declarations — every name in `expects_external`
    /// must be consumed by at least one component in this stream (proves it's
    /// not a typo). Consumption knowledge comes from THREE sources (ADR-007 D9 +
    /// ADR-016 D1): explicit `consumes` in the launch TOML, topics.toml `subscribers`
    /// (hard edges), and `subscribers_runtime` (context edges) — all matched by
    /// binary name or component key. Launch TOMLs are not required to duplicate
    /// what the registry already knows.
    pub(super) fn check_expects_external(
        &mut self,
        streams: &[NormalizedStream],
        topics: &[TopicEntry],
    ) {
        for stream in streams {
            let mut all_consumes: HashSet<&str> = stream
                .components
                .values()
                .flat_map(|s| s.consumes.iter().map(|t| t.as_str()))
                .collect();
            let names: HashSet<&str> = stream
                .components
                .iter()
                .flat_map(|(key, spec)| [key.as_str(), spec.binary.as_str()])
                .collect();
            // Track which channels are consumed *only* via runtime (for diagnostics).
            let mut hard_consumed: HashSet<&str> = HashSet::new();
            let mut runtime_consumed: HashSet<&str> = HashSet::new();
            for topic in topics {
                let name = topic.name.as_str();
                if topic.subscribers.iter().any(|s| names.contains(s.as_str())) {
                    hard_consumed.insert(name);
                    all_consumes.insert(name);
                }
                if topic
                    .subscribers_runtime
                    .iter()
                    .any(|s| names.contains(s.as_str()))
                {
                    runtime_consumed.insert(name);
                    all_consumes.insert(name);
                }
            }
            for ch in &stream.expects_external {
                if !all_consumes.contains(ch.as_str()) {
                    self.errors.push(format!(
                        "stream '{}' expects_external = [\"{}\"] but no component \
                         in this stream consumes that channel (checked TOML `consumes`, \
                         topics.toml `subscribers`, and `subscribers_runtime`).\n  hint: check for typos in the \
                         channel name, or add the consuming component to this launch.",
                        stream.id, ch
                    ));
                } else if runtime_consumed.contains(ch.as_str())
                    && !hard_consumed.contains(ch.as_str())
                {
                    self.diagnostics.push(format!(
                        "stream '{}' channel '{}' is consumed via `subscribers_runtime` \
                         only — no launch-order dependency. This is a context edge \
                         (ADR-016 D1), not a data dependency. The cycle through this \
                         channel is legal.",
                        stream.id, ch
                    ));
                }
            }
        }
    }

    /// E2: validate expects_external names against topics.toml — catch typos
    /// like `expects_external = ["Framee"]`. Also verifies the channel has at
    /// least one publisher in the registry (if none exists, no process in the
    /// system produces this channel — runtime dead-end).
    /// Registry loaded once in `run_all_checks`; empty registry already warned there.
    pub(super) fn check_expects_external_topics(
        &mut self,
        streams: &[NormalizedStream],
        topics: &[TopicEntry],
    ) {
        if topics.is_empty() {
            return;
        }
        let known: HashSet<&str> = topics.iter().map(|t| t.name.as_str()).collect();
        let has_publishers: HashSet<&str> = topics
            .iter()
            .filter(|t| !t.publishers.is_empty())
            .map(|t| t.name.as_str())
            .collect();
        for stream in streams {
            for ch in &stream.expects_external {
                if !known.contains(ch.as_str()) {
                    self.errors.push(format!(
                        "stream '{}' expects_external = [\"{}\"] but that channel \
                         is not defined in topics.toml.\n  hint: check for typos. \
                         Known channels: {:?}",
                        stream.id,
                        ch,
                        topics.iter().map(|t| &t.name).collect::<Vec<_>>()
                    ));
                } else if !has_publishers.contains(ch.as_str()) {
                    self.errors.push(format!(
                        "stream '{}' expects_external = [\"{}\"] but that channel \
                         has no publishers declared in topics.toml — no process in \
                         the system produces it.\n  hint: add at least one publisher \
                         for \"{}\" in topics.toml, or remove it from expects_external.",
                        stream.id, ch, ch
                    ));
                }
            }
        }
    }
}
