//! DAG-based launch ordering
//! ===================================================================
//!
//! Builds a directed acyclic graph from the canonical topic registry
//! (topics.toml) and uses Kahn's algorithm to produce a topological
//! ordering. Each level is a set of components that can be launched
//! concurrently — they have no data dependencies between them.
//!
//! Edge rule: A → B iff A publishes a topic that B subscribes.
//! This places producers before consumers so that every consumer's
//! input source is running (or at least its service exists) by the
//! time the consumer starts.
//!
//! Nodes in the DAG are **component keys** (TOML keys), not binary
//! names. Two instances of the same binary (e.g. detect and pose
//! both running mana-inference) are separate DAG nodes — they can
//! be ordered independently and can launch concurrently if they have
//! no data dependencies between them.

use anyhow::Result;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;

/// One topic entry parsed from topics.toml — shared across all
/// consumers (validator, QoS lint, and topological sorter).
#[derive(Debug, Clone)]
pub struct TopicEntry {
    pub name: String,
    pub publishers: Vec<String>,
    /// Subscribers that create a launch-order dependency (hard edge).
    /// The publisher must be running before these subscribers start.
    pub subscribers: Vec<String>,
    /// Subscribers that consume this topic at runtime but do NOT create
    /// a launch-order dependency. Their edge appears in the DAG
    /// visualization but does not participate in topological ordering.
    /// Use case: reactive gating where the consumer can handle late-join
    /// (ClinicalPerceptorShell subscribing to ClinicalState for gating).
    pub subscribers_runtime: Vec<String>,
    pub required: bool,
}

/// Canonical location of topics.toml: `$MANA_HOME/dist/share/mana/topics.toml`,
/// defaulting to the current directory (dev checkout from the repo root).
///
/// Single resolver shared by pipeline validation and `mana-launch --check`
/// (ADR-012 / D-012) — the two must never disagree on which registry they
/// validate against.
pub fn registry_path() -> std::path::PathBuf {
    let home = std::env::var("MANA_HOME").unwrap_or_else(|_| ".".into());
    Path::new(&home).join("dist/share/mana/topics.toml")
}

/// Parse topics.toml into a vec of topic entries.
/// Returns empty vec if the file doesn't exist or is unreadable.
pub fn parse_registry(path: &Path) -> Result<Vec<TopicEntry>> {
    let raw = match std::fs::read_to_string(path) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let registry: toml::Table = toml::from_str(&raw)?;
    let topics = registry
        .get("topic")
        .and_then(|v| v.as_table())
        .map(|t| {
            t.iter()
                .filter_map(|(topic_name, def)| {
                    let table = def.as_table()?;
                    let pubs = parse_string_array(table, "publishers");
                    let subs = parse_string_array(table, "subscribers");
                    let subs_runtime = parse_string_array(table, "subscribers_runtime");
                    if pubs.is_empty() && subs.is_empty() && subs_runtime.is_empty() {
                        return None; // topic with no edges of any kind → skip
                    }
                    let required = table
                        .get("required")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    Some(TopicEntry {
                        name: topic_name.clone(),
                        publishers: pubs,
                        subscribers: subs,
                        subscribers_runtime: subs_runtime,
                        required,
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    Ok(topics)
}

/// Parse a TOML `[topic.<name>]` string-array field (publishers, subscribers).
/// Returns an empty vec when the key is absent or not an array of strings.
fn parse_string_array(table: &toml::Table, key: &str) -> Vec<String> {
    table
        .get(key)
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// Produce a topological launch order using component keys as nodes.
///
/// `enabled_keys` — component keys from the launch TOML (e.g. "ingest").
/// `key_to_binary` — maps each key to its binary name (e.g. "ingest" → "mana-ingest").
/// `topics` — parsed topic registry from topics.toml.
///
/// Only [`TopicEntry::subscribers`] create launch-order edges.
/// [`TopicEntry::subscribers_runtime`] are excluded — they represent
/// runtime-only data flows that do not block component startup
/// (e.g. reactive gating via ClinicalPerceptorShell).
///
/// Returns `Ok(levels)` where each `Vec<String>` is a set of component
/// **keys** that can be launched concurrently. Returns an error if the
/// dependency graph contains a cycle.
///
/// Two instances of the same binary (same binary, different keys) are
/// treated as separate nodes — both inherit the binary's publish/subscribe
/// declarations, but they can appear at different levels if their data
/// dependencies differ.
#[must_use = "topological_order() is a pure computation — the result determines launch order"]
pub fn topological_order(
    enabled_keys: &[String],
    key_to_binary: &HashMap<String, String>,
    topics: &[TopicEntry],
) -> Result<Vec<Vec<String>>> {
    if enabled_keys.is_empty() {
        return Ok(Vec::new());
    }

    if topics.is_empty() {
        // No topic data → no edges → all concurrent at level 0.
        return Ok(vec![enabled_keys.to_vec()]);
    }

    let enabled_set: HashSet<&str> = enabled_keys.iter().map(|s| s.as_str()).collect();

    // Reverse map: binary name → [component keys that use it].
    let mut binary_to_keys: HashMap<&str, Vec<&str>> = HashMap::new();
    for (key, binary) in key_to_binary {
        if enabled_set.contains(key.as_str()) {
            binary_to_keys
                .entry(binary.as_str())
                .or_default()
                .push(key.as_str());
        }
    }

    // Build adjacency list: A → {B, C, ...} means A must launch before B, C.
    // in_degree[B] = number of components B depends on.
    let mut adjacency: HashMap<String, HashSet<String>> = HashMap::new();
    let mut in_degree: HashMap<String, usize> = HashMap::new();

    // Initialize all enabled components with empty adjacency and in_degree=0.
    for name in enabled_keys {
        adjacency.entry(name.clone()).or_default();
        in_degree.entry(name.clone()).or_insert(0);
    }

    // For each topic, add edges from each publisher to each subscriber.
    for topic in topics {
        if topic.publishers.is_empty() {
            continue;
        }

        // Collect all component keys whose binary publishes this topic.
        let active_pub_keys: Vec<&str> = topic
            .publishers
            .iter()
            .filter_map(|p| binary_to_keys.get(p.as_str()))
            .flatten()
            .copied()
            .collect();
        let active_sub_keys: Vec<&str> = topic
            .subscribers
            .iter()
            .filter_map(|s| binary_to_keys.get(s.as_str()))
            .flatten()
            .copied()
            .collect();

        if active_pub_keys.is_empty() || active_sub_keys.is_empty() {
            if active_pub_keys.is_empty() && !active_sub_keys.is_empty() {
                tracing::warn!(
                    topic = %topic.name,
                    consumers = ?active_sub_keys,
                    needed = ?topic.publishers,
                    "missing link: topic has active subscribers but no enabled publisher — \
                     consumers will start at level 0 with no data source"
                );
            }
            continue;
        }

        for pub_key in &active_pub_keys {
            let targets = adjacency.entry(pub_key.to_string()).or_default();
            for sub_key in &active_sub_keys {
                if pub_key == sub_key {
                    continue;
                }
                if targets.insert(sub_key.to_string()) {
                    *in_degree.entry(sub_key.to_string()).or_insert(0) += 1;
                }
            }
        }
    }

    // Kahn's algorithm.
    let mut queue: VecDeque<String> = in_degree
        .iter()
        .filter(|(_, deg)| **deg == 0)
        .map(|(name, _)| name.clone())
        .collect();

    let mut levels: Vec<Vec<String>> = Vec::new();

    while !queue.is_empty() {
        let current_level: Vec<String> = queue.drain(..).collect();
        levels.push(current_level.clone());

        for node in &current_level {
            if let Some(targets) = adjacency.get(node) {
                for target in targets {
                    if let Some(deg) = in_degree.get_mut(target) {
                        *deg = deg.saturating_sub(1);
                        if *deg == 0 {
                            queue.push_back(target.clone());
                        }
                    }
                }
            }
        }
    }

    // Sort each level alphabetically for deterministic output: two
    // identical pipelines on two identical machines must produce the
    // same launch order within each parallel-safe level, regardless
    // of HashMap iteration order (SipHash seed is per-process random).
    for level in &mut levels {
        level.sort();
    }

    // Any component with in_degree > 0 after processing is part of a cycle.
    let remaining: Vec<&String> = in_degree
        .iter()
        .filter(|(_, deg)| **deg > 0)
        .map(|(name, _)| name)
        .collect();

    if !remaining.is_empty() {
        anyhow::bail!(
            "dependency cycle detected involving: {remaining:?}. \
             Check for circular topic subscriptions in topics.toml."
        );
    }

    Ok(levels)
}

// ── Tests ───────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir() -> std::path::PathBuf {
        let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("mana_topo_test_{}_{n}", std::process::id()))
    }

    fn write_registry(dir: &std::path::Path, content: &str) -> std::path::PathBuf {
        let path = dir.join("topics.toml");
        std::fs::create_dir_all(dir).unwrap();
        let mut f = std::fs::File::create(&path).unwrap();
        f.write_all(content.as_bytes()).unwrap();
        path
    }

    fn parse(content: &str) -> Vec<TopicEntry> {
        let dir = temp_dir();
        let path = write_registry(&dir, content);
        let topics = parse_registry(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        topics
    }

    fn linear_registry() -> &'static str {
        r#"
[topic.Frame]
publishers = ["ingest"]
subscribers = ["inference"]

[topic.Detection]
publishers = ["inference"]
subscribers = ["track"]

[topic.Entity]
publishers = ["track"]
subscribers = ["scene"]
"#
    }

    fn mk_map(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn mk_keys(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn empty_components_returns_empty() {
        let topics = parse(linear_registry());
        let map = mk_map(&[]);
        let order = topological_order(&[], &map, &topics).unwrap();
        assert!(order.is_empty());
    }

    #[test]
    fn linear_pipeline_orders_correctly() {
        let topics = parse(linear_registry());
        let keys = mk_keys(&["ingest", "inference", "track", "scene"]);
        // Keys match binary names (simple config).
        let map = mk_map(&[
            ("ingest", "ingest"),
            ("inference", "inference"),
            ("track", "track"),
            ("scene", "scene"),
        ]);
        let order = topological_order(&keys, &map, &topics).unwrap();

        // Should be 4 levels: each component depends on the previous.
        assert_eq!(order.len(), 4, "expected 4 levels, got {order:?}");
        assert_eq!(order[0], vec!["ingest"]);
        assert_eq!(order[1], vec!["inference"]);
        assert_eq!(order[2], vec!["track"]);
        assert_eq!(order[3], vec!["scene"]);
    }

    #[test]
    fn missing_registry_all_concurrent() {
        let keys = mk_keys(&["a", "b", "c"]);
        let map = mk_map(&[("a", "bin-a"), ("b", "bin-b"), ("c", "bin-c")]);
        let order = topological_order(&keys, &map, &[]).unwrap();
        assert_eq!(order.len(), 1);
        assert_eq!(order[0].len(), 3);
    }

    #[test]
    fn branching_dag_parallel_levels() {
        let registry = r#"
[topic.Frame]
publishers = ["ingest"]
subscribers = ["detect", "viz"]

[topic.Detection]
publishers = ["detect"]
subscribers = ["track"]

[topic.Pose]
publishers = ["detect"]
subscribers = ["track"]
"#;
        let topics = parse(registry);
        let keys = mk_keys(&["ingest", "detect", "track", "viz"]);
        let map = mk_map(&[
            ("ingest", "ingest"),
            ("detect", "detect"),
            ("track", "track"),
            ("viz", "viz"),
        ]);
        let order = topological_order(&keys, &map, &topics).unwrap();

        // Expected: level 0: [ingest], level 1: [detect, viz], level 2: [track]
        assert_eq!(order[0], vec!["ingest"]);
        let mut level1 = order[1].clone();
        level1.sort();
        assert_eq!(level1, vec!["detect", "viz"]);
        assert_eq!(order[2], vec!["track"]);
    }

    #[test]
    fn unrelated_components_are_concurrent() {
        let registry = r#"
[topic.Frame]
publishers = ["ingest"]
subscribers = ["detect"]

[topic.Other]
publishers = ["sensor"]
subscribers = ["logger"]
"#;
        let topics = parse(registry);
        let keys = mk_keys(&["ingest", "detect", "sensor", "logger"]);
        let map = mk_map(&[
            ("ingest", "ingest"),
            ("detect", "detect"),
            ("sensor", "sensor"),
            ("logger", "logger"),
        ]);
        let order = topological_order(&keys, &map, &topics).unwrap();

        assert_eq!(order.len(), 2);
        let mut level0 = order[0].clone();
        level0.sort();
        assert_eq!(level0, vec!["ingest", "sensor"]);
        let mut level1 = order[1].clone();
        level1.sort();
        assert_eq!(level1, vec!["detect", "logger"]);
    }

    #[test]
    fn cycle_is_detected() {
        let registry = r#"
[topic.A]
publishers = ["bin-a"]
subscribers = ["bin-b"]

[topic.B]
publishers = ["bin-b"]
subscribers = ["bin-a"]
"#;
        let topics = parse(registry);
        let keys = mk_keys(&["comp-a", "comp-b"]);
        let map = mk_map(&[("comp-a", "bin-a"), ("comp-b", "bin-b")]);
        let result = topological_order(&keys, &map, &topics);
        assert!(result.is_err());
        let err = result.unwrap_err().to_string();
        assert!(err.contains("cycle"), "error should mention cycle: {err}");
    }

    #[test]
    fn system_topic_creates_no_edges() {
        let registry = r#"
[topic.Pulse]
publishers = []
subscribers = ["ctl"]

[topic.Frame]
publishers = ["ingest"]
subscribers = ["detect"]
"#;
        let topics = parse(registry);
        let keys = mk_keys(&["ingest", "detect", "ctl"]);
        let map = mk_map(&[("ingest", "ingest"), ("detect", "detect"), ("ctl", "ctl")]);
        let order = topological_order(&keys, &map, &topics).unwrap();

        assert_eq!(order.len(), 2);
        let mut level0 = order[0].clone();
        level0.sort();
        assert_eq!(level0, vec!["ctl", "ingest"]);
        assert_eq!(order[1], vec!["detect"]);
    }

    #[test]
    fn missing_publisher_subscriber_at_level_zero() {
        let registry = r#"
[topic.Frame]
publishers = ["ingest"]
subscribers = ["inference"]

[topic.Detection]
publishers = ["inference"]
subscribers = ["track", "viz"]
"#;
        let topics = parse(registry);
        let keys = mk_keys(&["ingest", "track", "viz"]);
        let map = mk_map(&[("ingest", "ingest"), ("track", "track"), ("viz", "viz")]);
        let order = topological_order(&keys, &map, &topics).unwrap();

        assert_eq!(
            order.len(),
            1,
            "orphaned consumers should be at level 0: {order:?}"
        );
        let mut level0 = order[0].clone();
        level0.sort();
        assert_eq!(level0, vec!["ingest", "track", "viz"]);
    }

    #[test]
    fn key_differs_from_binary_name() {
        let registry = r#"
[topic.Frame]
publishers = ["mana-ingest"]
subscribers = ["mana-inference"]

[topic.Detection]
publishers = ["mana-inference"]
subscribers = ["mana-track"]
"#;
        let topics = parse(registry);
        // Realistic full_pipeline.toml: keys ≠ binaries
        let keys = mk_keys(&["ingest", "detect", "track"]);
        let map = mk_map(&[
            ("ingest", "mana-ingest"),
            ("detect", "mana-inference"),
            ("track", "mana-track"),
        ]);
        let order = topological_order(&keys, &map, &topics).unwrap();
        assert_eq!(order.len(), 3, "expected 3 levels, got {order:?}");
        // Levels now contain component keys, not binary names
        assert_eq!(order[0], vec!["ingest"]);
        assert_eq!(order[1], vec!["detect"]);
        assert_eq!(order[2], vec!["track"]);
    }

    #[test]
    fn same_binary_multiple_instances_are_separate_nodes() {
        let registry = r#"
[topic.Frame]
publishers = ["mana-ingest"]
subscribers = ["mana-inference"]

[topic.Detection]
publishers = ["mana-inference"]
subscribers = ["mana-track"]
"#;
        let topics = parse(registry);
        let keys = mk_keys(&["ingest", "detect", "pose", "track"]);
        let map = mk_map(&[
            ("ingest", "mana-ingest"),
            ("detect", "mana-inference"),
            ("pose", "mana-inference"),
            ("track", "mana-track"),
        ]);
        let order = topological_order(&keys, &map, &topics).unwrap();

        // ingest (pub Frame) → in_degree=0
        // detect, pose (sub Frame, pub Detection via mana-inference) → in_degree=1
        // track (sub Detection from BOTH detect and pose) → in_degree=2
        // Result: 3 levels.
        assert_eq!(order.len(), 3, "expected 3 levels, got {order:?}");
        assert_eq!(order[0], vec!["ingest"]);
        let mut l1 = order[1].clone();
        l1.sort();
        assert_eq!(l1, vec!["detect", "pose"]);
        assert_eq!(order[2], vec!["track"]);
    }

    #[test]
    fn runtime_subscribers_not_in_cycle_detection() {
        // TRIPWIRE — ADR-016 D1: dos clases de aristas en el registro.
        // ClinicalState → (runtime) perceptors → ClinicalSignal → scene-clinical → ClinicalState
        // would be a cycle if runtime subs were treated as hard deps. With runtime edges
        // excluded from Kahn in_degree, the DAG is acyclic: perceptors launch independently.
        // A failure here means the edge model is broken at its foundation.
        let registry = r#"
[topic.ClinicalState]
publishers = ["clinical"]
subscribers = ["bag"]
subscribers_runtime = ["perceptor-occ", "perceptor-pose"]

[topic.ClinicalSignal]
publishers = ["perceptor-occ", "perceptor-pose"]
subscribers = ["clinical"]
"#;
        let topics = parse(registry);
        let keys = mk_keys(&["clinical", "bag", "perceptor-occ", "perceptor-pose"]);
        let map = mk_map(&[
            ("clinical", "clinical"),
            ("bag", "bag"),
            ("perceptor-occ", "perceptor-occ"),
            ("perceptor-pose", "perceptor-pose"),
        ]);
        let order = topological_order(&keys, &map, &topics).unwrap();

        // clinical (pub A → sub B) depends on perceptors for B.
        // bag subscribes to A (hard) from clinical → bag depends on clinical.
        // perceptors depend on A only as runtime — no hard in_degree.
        // Expected: perceptors at L0, clinical at L1, bag at L2.
        assert_eq!(
            order.len(),
            3,
            "expected 3 levels (no cycle), got {order:?}"
        );
        let mut l0 = order[0].clone();
        l0.sort();
        assert!(l0.contains(&"perceptor-occ".to_string()));
        assert!(l0.contains(&"perceptor-pose".to_string()));
        assert_eq!(order[1], vec!["clinical"]);
        assert_eq!(order[2], vec!["bag"]);
    }

    #[test]
    fn parse_runtime_subscribers() {
        let registry = r#"
[topic.Frame]
publishers = ["pub"]
subscribers = ["sub"]
subscribers_runtime = ["rt-sub"]
"#;
        let topics = parse(registry);
        assert_eq!(topics.len(), 1);
        assert_eq!(topics[0].subscribers, vec!["sub"]);
        assert_eq!(topics[0].subscribers_runtime, vec!["rt-sub"]);
    }
}
