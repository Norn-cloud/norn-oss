use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::Deserialize;
use serde_json::Value;

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Policy {
    roots: Vec<String>,
    namespaces: Vec<String>,
    direction: Direction,
    #[serde(default)]
    entity_references: Vec<EntityReference>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EntityReference {
    source: String,
    property: String,
    target: String,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Direction {
    Either,
    TowardRoot,
}

pub(super) fn refusal(message: &str) -> super::CommandOutput {
    super::CommandOutput {
        stdout: String::new(),
        stderr: format!("norn: {message}"),
        exit_code: 1,
    }
}

impl Policy {
    pub(super) fn from_manifest(value: &Value) -> Result<Option<Self>, String> {
        let Some(raw) = value.get("relationshipReachability") else {
            return Ok(None);
        };
        let policy: Self = serde_json::from_value(raw.clone())
            .map_err(|error| format!("norn.json relationshipReachability: {error}"))?;
        if policy.roots.is_empty() || policy.namespaces.is_empty() {
            return Err(
                "norn.json relationshipReachability requires non-empty roots and namespaces"
                    .to_owned(),
            );
        }
        if policy.roots.iter().any(|name| !qualified_type_name(name)) {
            return Err(
                "norn.json relationshipReachability roots must be qualified type names".to_owned(),
            );
        }
        if policy.namespaces.iter().any(|name| !namespace_name(name)) {
            return Err(
                "norn.json relationshipReachability namespaces must be qualified namespaces"
                    .to_owned(),
            );
        }
        if policy.entity_references.iter().any(|reference| {
            !qualified_type_name(&reference.source)
                || !qualified_type_name(&reference.target)
                || !member_name(&reference.property)
        }) {
            return Err(
                "norn.json relationshipReachability entityReferences require qualified source and target names and a member name".to_owned(),
            );
        }
        Ok(Some(policy))
    }

    pub(super) fn check(&self, candidates: &str, context: &str) -> Result<(), String> {
        let candidates: Vec<Value> = serde_json::from_str(candidates)
            .map_err(|e| format!("invalid candidate definitions: {e}"))?;
        let context: Value =
            serde_json::from_str(context).map_err(|e| format!("invalid context: {e}"))?;
        let mut objects = BTreeMap::new();
        let mut scope = None;
        collect_objects(&candidates, &mut scope, &mut objects, false)?;
        let candidate_names: BTreeSet<_> = objects.keys().cloned().collect();
        let roots: BTreeSet<_> = self.roots.iter().cloned().collect();
        if !roots.is_disjoint(&candidate_names) {
            return Err(
                "relationship reachability roots must come from installed definitions".to_owned(),
            );
        }
        if let Some(base) = context.get("base").and_then(Value::as_array) {
            collect_objects(base, &mut scope, &mut objects, true)?;
        }
        for root in &roots {
            if !objects.contains_key(root) {
                return Err(format!("unresolved relationship root {root}"));
            }
        }
        for reference in &self.entity_references {
            if !candidate_names.contains(&reference.source)
                || !objects.contains_key(&reference.target)
                || objects
                    .get(&reference.source)
                    .and_then(|links| links.get(&reference.property))
                    != Some(&reference.target)
            {
                return Err(format!(
                    "{}.{} must be modeled as a typed link to {}",
                    reference.source, reference.property, reference.target
                ));
            }
        }
        let mut graph = BTreeMap::<String, BTreeSet<String>>::new();
        for (source, links) in &objects {
            for target in links
                .values()
                .filter(|target| objects.contains_key(*target))
            {
                graph
                    .entry(target.clone())
                    .or_default()
                    .insert(source.clone());
                if matches!(self.direction, Direction::Either) {
                    graph
                        .entry(source.clone())
                        .or_default()
                        .insert(target.clone());
                }
            }
        }
        let mut reached = roots;
        let mut queue: VecDeque<_> = reached.iter().cloned().collect();
        while let Some(node) = queue.pop_front() {
            for neighbor in graph.get(&node).into_iter().flatten() {
                if reached.insert(neighbor.clone()) {
                    queue.push_back(neighbor.clone());
                }
            }
        }
        let configured: BTreeSet<_> = self.namespaces.iter().map(String::as_str).collect();
        let mut matched = BTreeSet::new();
        let mut isolated = Vec::new();
        for name in &candidate_names {
            let mut selected = false;
            for (dot, _) in name.match_indices('.') {
                if let Some(prefix) = name.get(..dot).and_then(|prefix| configured.get(prefix)) {
                    matched.insert(*prefix);
                    selected = true;
                }
            }
            if selected && !reached.contains(name) {
                isolated.push(name.as_str());
            }
        }
        if let Some(namespace) = self
            .namespaces
            .iter()
            .find(|ns| !matched.contains(ns.as_str()))
        {
            return Err(format!(
                "relationship namespace {namespace} matched no object types"
            ));
        }
        if isolated.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "objects have no typed link path to a declared business root: {}",
                isolated.join(", ")
            ))
        }
    }
}

fn visible(consumer: &norn_ir::ScopeRef, target: &norn_ir::ScopeRef) -> bool {
    [
        (&consumer.org_id, &target.org_id),
        (&consumer.tenant_id, &target.tenant_id),
        (&consumer.workspace_id, &target.workspace_id),
        (&consumer.environment_id, &target.environment_id),
        (&consumer.business_unit_id, &target.business_unit_id),
    ]
    .into_iter()
    .all(|(source, base)| base.is_none() || source == base)
}

fn collect_objects(
    artifacts: &[Value],
    scope: &mut Option<norn_ir::ScopeRef>,
    objects: &mut BTreeMap<String, BTreeMap<String, String>>,
    installed: bool,
) -> Result<(), String> {
    for artifact in artifacts {
        if artifact.get("kind").and_then(Value::as_str) != Some("entity") {
            continue;
        }
        let Some(payload) = artifact
            .get("payload")
            .filter(|p| p.get("objectType").is_some())
        else {
            continue;
        };
        let Some(current) = artifact.get("scope").filter(|v| v.is_object()) else {
            return Err("missing object scope in relationship analysis".to_owned());
        };
        let current: norn_ir::ScopeRef = serde_json::from_value(current.clone())
            .map_err(|e| format!("invalid object scope: {e}"))?;
        if installed {
            let Some(consumer) = scope.as_ref() else {
                continue;
            };
            if !visible(consumer, &current) {
                continue;
            }
        } else if scope.get_or_insert_with(|| current.clone()) != &current {
            return Err("relationship analysis requires one object scope".to_owned());
        }
        let norn_ir::EntityRoot::V2(root) = serde_json::from_value(payload.clone())
            .map_err(|e| format!("invalid relationship object type: {e}"))?
        else {
            return Err("expected a v2 object type".to_owned());
        };
        let object = root.object_type;
        let links = object
            .links
            .into_iter()
            .map(|link| (link.id.0, link.target.0))
            .collect();
        if objects.insert(object.name.0, links).is_some() {
            return Err("duplicate object type in relationship analysis".to_owned());
        }
    }
    Ok(())
}

fn qualified_type_name(value: &str) -> bool {
    value.rsplit_once('.').is_some_and(|(namespace, name)| {
        namespace_name(namespace)
            && name.chars().next().is_some_and(char::is_uppercase)
            && name
                .chars()
                .all(|character| character.is_ascii_alphanumeric())
    })
}

fn member_name(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .next()
            .is_some_and(|character| character.is_ascii_lowercase())
        && value.chars().all(|character| {
            character.is_ascii_lowercase() || character.is_ascii_digit() || character == '_'
        })
}

fn namespace_name(value: &str) -> bool {
    value.split('.').all(member_name)
}

#[cfg(test)]
mod tests {
    use super::{Direction, Policy};
    use serde_json::{Value, json};

    fn entity(name: &str, links: &[(&str, &str)]) -> Value {
        let edges: Vec<_> = links.iter().map(|(id,target)|json!({"id":id,"target":target,"cardinality":{"from":"many","to":"one"}})).collect();
        json!({"kind":"entity","scope":{"orgId":"org_demo","environmentId":"dev"},
           "payload":{"entityVersion":"2.0","objectType":{"name":name,"links":edges}}})
    }

    #[test]
    fn typed_paths_require_installed_roots_and_declared_references() -> Result<(), String> {
        let config = json!({"relationshipReachability":{"roots":["org.Employee"],"namespaces":["sample"],"direction":"towardRoot"}});
        let mut policy = Policy::from_manifest(&config)?.ok_or("missing policy")?;
        let root = entity("org.Employee", &[]);
        let base = json!({"base":[root]}).to_string();
        let schedule = entity("sample.Schedule", &[("employee", "org.Employee")]);
        let entry = entity("sample.Entry", &[("schedule", "sample.Schedule")]);
        let candidates = json!([entry, schedule]).to_string();
        policy.check(&candidates, &base)?;
        policy.namespaces = vec!["sample".into(), "sample.deep".into(), "sample".into()];
        let nested =
            json!([entity("sample.deep.Entry", &[("employee", "org.Employee")])]).to_string();
        policy.check(&nested, &base)?;
        assert!(policy.check(&candidates, &base).is_err());
        policy.namespaces = vec!["sample".into()];
        let mut foundation = root.clone();
        foundation["scope"] = json!({});
        policy.check(&candidates, &json!({"base":[foundation]}).to_string())?;
        foundation["scope"] = json!({"orgId":"other"});
        assert!(
            policy
                .check(&candidates, &json!({"base":[foundation]}).to_string())
                .is_err()
        );
        assert!(policy.check(&candidates, "{}").is_err());
        assert!(
            policy
                .check(&json!([schedule, root]).to_string(), &base)
                .is_err()
        );
        let reversed =
            json!({"base":[entity("org.Employee",&[("schedule","sample.Schedule")])]}).to_string();
        let plain = json!([entity("sample.Schedule", &[])]).to_string();
        assert!(policy.check(&plain, &reversed).is_err());
        policy.direction = Direction::Either;
        policy.check(&plain, &reversed)?;
        policy.entity_references.push(super::EntityReference {
            source: "sample.Schedule".into(),
            property: "employee".into(),
            target: "org.Employee".into(),
        });
        assert!(policy.check(&plain, &reversed).is_err());
        policy.check(&candidates, &base)
    }
}
