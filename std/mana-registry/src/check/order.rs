//! Validate that explicit `order` fields don't silently override the
//! DAG-based topological order from `topics.toml`.
//!
//! When a component has a non-zero `order` AND the topic registry
//! provides publisher→subscriber edges for that component, the manual
//! `order` may contradict the computed launch order.  The check emits
//! a diagnostic (not an error) — the launch proceeds but the operator
//! should review whether the manual `order` is still correct.

use std::collections::HashSet;

use super::CheckResult;
use crate::config::NormalizedStream;
use crate::topology::TopicEntry;

impl CheckResult {
    pub(super) fn check_topology_orders(
        &mut self,
        streams: &[NormalizedStream],
        topics: &[TopicEntry],
    ) {
        if topics.is_empty() {
            return;
        }

        for stream in streams {
            let components_with_order: Vec<(&str, u32)> = stream
                .components
                .iter()
                .filter(|(_, spec)| spec.order > 0)
                .map(|(key, spec)| (key.as_str(), spec.order))
                .collect();

            if components_with_order.is_empty() {
                continue;
            }

            let mut mentioned_in_topics: HashSet<&str> = HashSet::new();
            for topic in topics {
                for pub_name in &topic.publishers {
                    if stream.components.contains_key(pub_name) {
                        mentioned_in_topics.insert(pub_name);
                    }
                }
                for sub_name in topic
                    .subscribers
                    .iter()
                    .chain(topic.subscribers_runtime.iter())
                {
                    if stream.components.contains_key(sub_name) {
                        mentioned_in_topics.insert(sub_name);
                    }
                }
            }

            for (key, order) in &components_with_order {
                if mentioned_in_topics.contains(key) {
                    self.diagnostics.push(format!(
                        "stream '{}': component '{}' has explicit `order={}` \
                         but also appears in the topic registry — the registry \
                         provides automatic topological ordering. Consider \
                         removing the explicit `order` field and letting the \
                         DAG decide the launch order to avoid startup races.",
                        stream.id, key, order,
                    ));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::CheckResult;
    use crate::config::{ComponentSpec, NormalizedStream};
    use crate::topology::TopicEntry;
    use std::collections::HashMap;

    fn make_spec(binary: &str, order: u32) -> ComponentSpec {
        ComponentSpec {
            binary: binary.into(),
            enabled: true,
            order,
            use_config: true,
            args: vec![],
            params: None,
            section: None,
            source_id: None,
            env: Default::default(),
            oom_score_adj: 0,
            rlimit_memory_mb: None,
            consumes: vec![],
            publishes: vec![],
            cadence_hz: None,
        }
    }

    #[test]
    fn explicit_order_with_registry_presence_warns() {
        let mut result = CheckResult::default();

        let mut components = HashMap::new();
        components.insert("ingest".into(), make_spec("mana-ingest", 1));

        let stream = NormalizedStream {
            id: "test".into(),
            description: String::new(),
            bus_prefix: "mana".into(),
            components,
            groups: vec![],
            includes: vec![],
            expects_external: vec![],
            external_timeout_secs: 30,
            lifecycle: Default::default(),
        };

        let topics = vec![TopicEntry {
            name: "Frame".into(),
            publishers: vec!["ingest".into()],
            subscribers: vec!["detect".into()],
            subscribers_runtime: vec![],
            required: true,
        }];

        result.check_topology_orders(&[stream], &topics);
        assert_eq!(result.diagnostics.len(), 1);
        assert!(result.diagnostics[0].contains("order=1"));
    }

    #[test]
    fn no_order_no_diagnostic() {
        let mut result = CheckResult::default();

        let mut components = HashMap::new();
        components.insert("ingest".into(), make_spec("mana-ingest", 0));

        let stream = NormalizedStream {
            id: "test".into(),
            description: String::new(),
            bus_prefix: "mana".into(),
            components,
            groups: vec![],
            includes: vec![],
            expects_external: vec![],
            external_timeout_secs: 30,
            lifecycle: Default::default(),
        };

        let topics = vec![TopicEntry {
            name: "Frame".into(),
            publishers: vec!["ingest".into()],
            subscribers: vec!["detect".into()],
            subscribers_runtime: vec![],
            required: true,
        }];

        result.check_topology_orders(&[stream], &topics);
        assert!(result.diagnostics.is_empty());
    }
}
