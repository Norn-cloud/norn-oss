use std::collections::BTreeMap;

use norn_ir::ArtifactEnvelope;
use serde_json::{Value, json};

use super::{json_arr, json_str};
use crate::jdm_profile::{MAX_SUB_DECISION_DEPTH, Pool};
use crate::structural::normalizer::sha256_hex;

/// Fingerprint fold declarations and their version-pinned helper graphs.
pub(super) struct FoldFingerprints<'a> {
    pool: Pool<'a>,
    helpers: BTreeMap<(&'a str, &'a str, usize), String>,
}

impl<'a> FoldFingerprints<'a> {
    pub(super) fn new(artifacts: &'a [ArtifactEnvelope]) -> Self {
        Self {
            pool: Pool::new(artifacts, &[]),
            helpers: BTreeMap::new(),
        }
    }

    pub(super) fn node_label(&mut self, owner: &ArtifactEnvelope, node: &Value) -> String {
        let content = node.get("content").unwrap_or(&Value::Null);
        let Some(fold) = content.get("orderedFold") else {
            return "jdm:decisionNode".to_owned();
        };
        let helper = self.helper(owner, json_str(content, "key", ""), MAX_SUB_DECISION_DEPTH);
        format!("jdm:orderedFold:{}", digest(json!([fold, helper])))
    }

    fn helper(&mut self, owner: &ArtifactEnvelope, key: &str, depth: usize) -> Value {
        if depth > 0
            && let Some(target) = self.pool.target(owner, key)
        {
            let id = (target.artifact_id.as_str(), target.version.as_str(), depth);
            if let Some(known) = self.helpers.get(&id) {
                return json!({"graph": known});
            }
            if let Ok(payload) = serde_json::to_value(target.payload.to_json_value())
                && let Some(graph) = payload.get("graph")
            {
                let graph = self.project_graph(target, graph, depth.saturating_sub(1));
                let hash = digest(json!([
                    graph,
                    payload.get("inputSchema"),
                    payload.get("outputSchema")
                ]));
                self.helpers.insert(id, hash.clone());
                return json!({"graph": hash});
            }
        }
        let pin = owner.dependencies.iter().find(|dep| dep.artifact_id == key);
        json!({"key": key, "version": pin.and_then(|dep| dep.version.as_deref())})
    }

    fn project_graph(&mut self, owner: &ArtifactEnvelope, graph: &Value, depth: usize) -> Value {
        let nodes = json_arr(graph, "nodes");
        let positions: BTreeMap<_, _> = nodes
            .iter()
            .enumerate()
            .map(|(i, node)| (json_str(node, "id", ""), i))
            .collect();
        let edges: Vec<_> = json_arr(graph, "edges")
            .iter()
            .map(|edge| {
                let source = positions.get(json_str(edge, "sourceId", "")).copied();
                let target = positions.get(json_str(edge, "targetId", "")).copied();
                let branch = edge
                    .get("sourceHandle")
                    .and_then(Value::as_str)
                    .and_then(|h| branch_index(nodes.get(source?)?, h));
                json!([source, target, branch])
            })
            .collect();
        let nodes: Vec<_> = nodes
            .iter()
            .map(|node| {
                let kind = json_str(node, "type", "");
                let mut content = node.get("content").cloned().unwrap_or_default();
                match kind {
                    "decisionNode" => {
                        let helper = self.helper(owner, json_str(&content, "key", ""), depth);
                        if let Some(obj) = content.as_object_mut() {
                            obj.insert("key".to_owned(), helper);
                        }
                    }
                    "decisionTableNode" => project_table(&mut content),
                    "expressionNode" => drop_id(&mut content, "expressions"),
                    "switchNode" => drop_id(&mut content, "statements"),
                    _ => {}
                }
                json!([kind, content])
            })
            .collect();
        json!([nodes, edges])
    }
}

fn branch_index(node: &Value, handle: &str) -> Option<usize> {
    json_arr(node.get("content")?, "statements")
        .iter()
        .position(|stmt| json_str(stmt, "id", "") == handle)
}

fn project_table(content: &mut Value) {
    let mut columns = BTreeMap::new();
    for member in ["inputs", "outputs"] {
        if let Some(entries) = content.get_mut(member).and_then(Value::as_array_mut) {
            for (index, col) in entries
                .iter_mut()
                .filter_map(Value::as_object_mut)
                .enumerate()
            {
                if let Some(Value::String(id)) = col.remove("id") {
                    columns.insert(id, format!("{member}:{index}"));
                }
                col.remove("name");
            }
        }
    }
    if let Some(rows) = content.get_mut("rules").and_then(Value::as_array_mut) {
        for row in rows.iter_mut().filter_map(Value::as_object_mut) {
            let cells = std::mem::take(row);
            row.extend(
                cells
                    .into_iter()
                    .filter_map(|(c, cell)| columns.get(&c).map(|k| (k.clone(), cell))),
            );
        }
    }
}

fn drop_id(content: &mut Value, array: &str) {
    if let Some(items) = content.get_mut(array).and_then(Value::as_array_mut) {
        for item in items.iter_mut().filter_map(Value::as_object_mut) {
            item.remove("id");
        }
    }
}

fn digest(mut value: Value) -> String {
    value.sort_all_objects();
    sha256_hex(value.to_string().as_bytes())
}
