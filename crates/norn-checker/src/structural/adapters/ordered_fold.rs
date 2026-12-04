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
        // Expressions and order paths bind to concrete schema fields. Preserve their
        // spelling so swapping two same-typed fields still changes the fingerprint.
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
        // Graph IDs are editor bindings. Array positions preserve how nodes and
        // switch branches are linked while keeping evaluation order intact.
        let nodes = json_arr(graph, "nodes");
        let positions: BTreeMap<_, _> = nodes
            .iter()
            .enumerate()
            .map(|(i, node)| (json_str(node, "id", ""), i))
            .collect();
        let edges: Vec<_> = json_arr(graph, "edges")
            .iter()
            .map(|edge| {
                let source = positions.get(json_str(edge, "sourceId", ""));
                let target = positions.get(json_str(edge, "targetId", ""));
                let branch = edge
                    .get("sourceHandle")
                    .and_then(Value::as_str)
                    .and_then(|handle| {
                        let node = nodes.get(*source?)?;
                        json_arr(node.get("content")?, "statements")
                            .iter()
                            .position(|stmt| json_str(stmt, "id", "") == handle)
                    });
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
                    "expressionNode" => drop_members(&mut content, "expressions", &["id"]),
                    "switchNode" => drop_members(&mut content, "statements", &["id"]),
                    _ => {}
                }
                json!([kind, content])
            })
            .collect();
        json!([nodes, edges])
    }
}

fn project_table(content: &mut Value) {
    let mut columns = BTreeMap::new();
    for member in ["inputs", "outputs"] {
        if let Some(entries) = content.get_mut(member).and_then(Value::as_array_mut) {
            for (index, column) in entries
                .iter_mut()
                .filter_map(Value::as_object_mut)
                .enumerate()
            {
                if let Some(Value::String(id)) = column.remove("id") {
                    columns.insert(id, format!("{member}:{index}"));
                }
                column.remove("name");
            }
        }
    }
    if let Some(rows) = content.get_mut("rules").and_then(Value::as_array_mut) {
        for row in rows.iter_mut().filter_map(Value::as_object_mut) {
            let cells = std::mem::take(row);
            row.extend(
                cells.into_iter().filter_map(|(column, cell)| {
                    columns.get(&column).map(|key| (key.clone(), cell))
                }),
            );
        }
    }
}

fn drop_members(content: &mut Value, array: &str, members: &[&str]) {
    if let Some(items) = content.get_mut(array).and_then(Value::as_array_mut) {
        for item in items.iter_mut().filter_map(Value::as_object_mut) {
            for member in members {
                item.remove(*member);
            }
        }
    }
}

fn digest(mut value: Value) -> String {
    value.sort_all_objects();
    sha256_hex(value.to_string().as_bytes())
}
