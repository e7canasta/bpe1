use crate::states::tree::FsmTree;
use crate::states::SceneContext;
use std::sync::Arc;
use tracing::debug;

/// Publishes the current DAG as a PerceptionSpec to mana-vision.
///
/// When the FSM tree changes (new FSM activates, ROI changes, mode shift),
/// the brain publishes an updated DAG spec so mana-vision knows what
/// models+ROIs+streams to run perception on.
///
/// Uses `FsmTree::dag_generation()` as a lightweight change detector
/// before rebuilding the full DAG — avoids unnecessary allocations
/// on every superloop cycle.
///
/// Currently publishes via Zenoh; future: mana-bus iceoryx2.
pub struct SpecPublisher {
    zenoh: Arc<zenoh::Session>,
    node_id: String,
    last_dag_generation: u64,
}

impl SpecPublisher {
    #[must_use]
    pub fn new(zenoh: Arc<zenoh::Session>, node_id: String) -> Self {
        Self {
            zenoh,
            node_id,
            last_dag_generation: 0,
        }
    }

    /// Rebuild the DAG spec. Publishes only if the DAG changed since last call.
    pub async fn publish_if_changed(
        &mut self,
        tree: &FsmTree,
        ctx: &SceneContext,
    ) -> Result<(), anyhow::Error> {
        let dag_gen = tree.dag_generation();
        if dag_gen == self.last_dag_generation {
            return Ok(());
        }
        self.last_dag_generation = dag_gen;

        let dag = tree.build_perception_spec(ctx);
        let nodes: Vec<serde_json::Value> = dag
            .iter()
            .map(|entry| {
                serde_json::json!({
                    "model_id": entry.request.key.model_id,
                    "stream_id": entry.request.key.stream_id,
                    "roi_id": entry.request.key.roi_id,
                    "target_size": [entry.request.target_size.0, entry.request.target_size.1],
                    "priority": entry.request.priority,
                })
            })
            .collect();

        let payload = serde_json::json!({
            "epoch": chrono::Utc::now().timestamp_millis() as u64,
            "node_id": self.node_id,
            "nodes": nodes,
        });

        let key = format!("mana/control/{}", self.node_id);
        let json_str = serde_json::to_string(&payload)?;
        self.zenoh
            .put(key, json_str)
            .encoding(zenoh::bytes::Encoding::APPLICATION_JSON)
            .await
            .map_err(|e| anyhow::anyhow!("zenoh put: {e}"))?;

        debug!("Published DAG spec with {} nodes", dag.len());
        Ok(())
    }
}
