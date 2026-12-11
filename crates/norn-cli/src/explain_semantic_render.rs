//! Compact human-readable text renderers for `norn explain` semantic queries.

use serde_json::Value;

pub(super) fn render_outline_text(doc: &Value) -> String {
    let mut lines = vec!["Outline".to_owned()];
    let objects = doc
        .get("objects")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    lines.push(format!("Objects ({}):", objects.len()));
    for obj in objects {
        let name = obj.get("name").and_then(Value::as_str).unwrap_or("");
        let props = obj
            .get("properties")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        let links = obj
            .get("links")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        lines.push(format!("  {name} ({props} properties, {links} links)"));
    }
    let actions = doc
        .get("actions")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    lines.push(format!("Actions ({}):", actions.len()));
    for act in actions {
        let id = act.get("actionId").and_then(Value::as_str).unwrap_or("");
        lines.push(format!("  {id}"));
    }
    let views = doc
        .get("views")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    lines.push(format!("Views ({}):", views.len()));
    for view in views {
        let id = view.get("artifactId").and_then(Value::as_str).unwrap_or("");
        lines.push(format!("  {id}"));
    }
    let lifecycles = doc
        .get("lifecycles")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    lines.push(format!("Lifecycles ({}):", lifecycles.len()));
    for lc in lifecycles {
        let ty = lc.get("objectType").and_then(Value::as_str).unwrap_or("");
        let prop = lc.get("property").and_then(Value::as_str).unwrap_or("");
        lines.push(format!("  {ty}.{prop}"));
    }
    let markings = doc
        .get("markings")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    lines.push(format!("Markings ({}):", markings.len()));
    for m in markings {
        let id = m.get("id").and_then(Value::as_str).unwrap_or("");
        lines.push(format!("  {id}"));
    }
    let policies = doc
        .get("policies")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let roles: Vec<&str> = doc
        .get("roles")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    lines.push(format!(
        "Policies ({}); Roles: {}",
        policies.len(),
        if roles.is_empty() {
            "none".to_owned()
        } else {
            roles.join(", ")
        }
    ));
    lines.join("\n")
}

pub(super) fn render_who_can_read_text(doc: &Value) -> String {
    let ty = doc.get("objectType").and_then(Value::as_str).unwrap_or("");
    let governed = doc
        .get("governedByDeclaredReadPolicy")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let row_ind = doc
        .get("rowIndependent")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let mut lines = vec![
        format!("Who can read {ty}"),
        format!("  governed: {governed}; row-independent: {row_ind}"),
    ];
    let policies = doc
        .get("readPolicies")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    lines.push(format!("Read policies ({}):", policies.len()));
    for rule in policies {
        let rid = rule.get("ruleId").and_then(Value::as_str).unwrap_or("");
        let pid = rule.get("policyId").and_then(Value::as_str).unwrap_or("");
        let roles: Vec<&str> = rule
            .get("roles")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let scope: Vec<&str> = rule
            .get("scopeDimensions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        lines.push(format!(
            "  {pid}::{rid} roles=[{}] scope=[{}]",
            roles.join(", "),
            scope.join(", ")
        ));
    }
    let paths = doc
        .get("declassificationPaths")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    lines.push(format!("Declassification paths ({}):", paths.len()));
    for path in paths {
        let act = path.get("action").and_then(Value::as_str).unwrap_or("");
        let rid = path.get("ruleId").and_then(Value::as_str).unwrap_or("");
        lines.push(format!("  {act} {rid}"));
    }
    if let Some(decision) = doc.get("decision").filter(|v| !v.is_null()) {
        let principal = decision
            .get("principal")
            .and_then(Value::as_str)
            .unwrap_or("");
        let direct = decision
            .get("directReadAllowed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let slice = decision
            .get("sliceReadAllowed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let stage = decision.get("stage").and_then(Value::as_str).unwrap_or("");
        lines.push(format!(
            "Decision ({principal}, stage={stage}): direct={direct}, slice={slice}"
        ));
    }
    lines.join("\n")
}

pub(super) fn render_role_text(doc: &Value) -> String {
    let role = doc.get("role").and_then(Value::as_str).unwrap_or("");
    let mut lines = vec![format!("Role {role}")];
    let readable = doc
        .get("readableTypes")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    lines.push(format!("Readable types ({}):", readable.len()));
    for rule in readable {
        let ty = rule
            .get("resourceType")
            .and_then(Value::as_str)
            .unwrap_or("");
        let rid = rule.get("ruleId").and_then(Value::as_str).unwrap_or("");
        let allowed = rule
            .get("runtimeCollectionAllowed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        lines.push(format!("  {ty} ({rid}, collection={allowed})"));
    }
    let actions = doc
        .get("callableActions")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    lines.push(format!("Callable actions ({}):", actions.len()));
    for rule in actions {
        let rid = rule.get("ruleId").and_then(Value::as_str).unwrap_or("");
        let acts: Vec<&str> = rule
            .get("actions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        lines.push(format!("  {} ({rid})", acts.join(", ")));
    }
    let paths = doc
        .get("declassificationPaths")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    lines.push(format!("Declassification paths ({}):", paths.len()));
    for path in paths {
        let act = path.get("action").and_then(Value::as_str).unwrap_or("");
        let rid = path.get("ruleId").and_then(Value::as_str).unwrap_or("");
        lines.push(format!("  {act} {rid}"));
    }
    if let Some(decision) = doc.get("decision").filter(|v| !v.is_null()) {
        let ty = decision
            .get("objectType")
            .and_then(Value::as_str)
            .unwrap_or("");
        let direct = decision
            .get("directReadAllowed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let slice = decision
            .get("sliceReadAllowed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        lines.push(format!("Decision ({ty}): direct={direct}, slice={slice}"));
    }
    lines.join("\n")
}
