//! Semantic queries folded into `norn explain`: `outline`, `object --who-can-read`, and `role`.

use std::collections::{BTreeMap, BTreeSet};

use norn_api::declared_reads::{ConcreteReadDecision, ConcreteReadQuery, compile_and_lineage};
use norn_ir::access::{
    AccessCondition, AccessIr, AccessRule, DECLASSIFY_ACTION, PolicyRoot, PrincipalAttributeSource,
    READ_ACTION, REVEAL_ACTION, SLICE_READ_ACTION, ScopeDimension, decode_policy_declassify_rules,
    decode_policy_reveal_rules,
};
use norn_ir::{
    ActionRoot, ArtifactEnvelope, ArtifactKind, EntityRoot, InterfaceName, MarkingId, MarkingIr,
    ObjectTypeDef, ObjectTypeName, RuntimeObject, RuntimeValue,
};
use serde_json::{Value, json};

use crate::explain::ExplainArgs;

#[path = "explain_semantic_render.rs"]
mod render;
use render::{render_outline_text, render_role_text, render_who_can_read_text};

/// Principal and scope inputs for concrete runtime read evaluation.
struct PrincipalInputs {
    principal: Option<String>,
    roles: Vec<String>,
    scope: Option<BTreeMap<String, String>>,
}

/// Resource target inputs for concrete runtime read evaluation.
struct ResourceInputs {
    resource: Option<String>,
    resource_values: Option<RuntimeObject>,
    revision: Option<String>,
}

/// Concrete runtime read-evaluation inputs parsed from CLI / MCP flags.
struct ConcreteInputs {
    principal: PrincipalInputs,
    resource: ResourceInputs,
}

struct SemanticCatalog {
    artifacts: Vec<ArtifactEnvelope>,
    objects: BTreeMap<String, ObjectTypeDef>,
    actions: Vec<(String, ActionRoot)>,
    views: Vec<Value>,
    markings: BTreeMap<String, MarkingIr>,
    policies: Vec<(String, AccessIr)>,
    declassify: Vec<MarkingRuleEntry>,
}

#[derive(Clone)]
struct MarkingRuleEntry {
    policy_id: String,
    artifact_id: String,
    action: &'static str,
    rule: AccessRule,
}

fn parse_artifacts_json(raw: &str) -> Result<Vec<ArtifactEnvelope>, String> {
    let parsed: Value = serde_json::from_str(raw).map_err(|error| error.to_string())?;
    match parsed {
        Value::Array(items) => items
            .into_iter()
            .map(|item| serde_json::from_value(item).map_err(|error| error.to_string()))
            .collect(),
        Value::Object(_) => Ok(vec![
            serde_json::from_value(parsed).map_err(|error| error.to_string())?,
        ]),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
            Err("definitions must be a JSON artifact object or array".to_owned())
        }
    }
}

fn load_all_artifacts(
    artifacts_json: &str,
    context_json: &str,
) -> Result<Vec<ArtifactEnvelope>, String> {
    let mut all = parse_artifacts_json(artifacts_json)?;
    let context: Value = serde_json::from_str(context_json).map_err(|error| error.to_string())?;
    if let Some(base) = context.get("base").and_then(Value::as_array) {
        for item in base {
            all.push(serde_json::from_value(item.clone()).map_err(|error| error.to_string())?);
        }
    }
    Ok(all)
}

fn decode_view_summary(artifact: &ArtifactEnvelope) -> Value {
    let raw = artifact.payload.to_json_value();
    let id = raw
        .as_object()
        .and_then(|obj| obj.get("viewId").or_else(|| obj.get("id")))
        .and_then(norn_ir::JsonValue::as_string)
        .map_or(Value::Null, |s| Value::String(s.to_owned()));
    let source = raw
        .as_object()
        .and_then(|obj| obj.get("source").or_else(|| obj.get("objectType")))
        .and_then(norn_ir::JsonValue::as_string)
        .map_or(Value::Null, |s| Value::String(s.to_owned()));
    json!({
        "artifactId": artifact.artifact_id,
        "name": artifact.name,
        "id": id,
        "source": source,
    })
}

fn build_catalog(artifacts: Vec<ArtifactEnvelope>) -> SemanticCatalog {
    let mut objects = BTreeMap::new();
    let mut actions = Vec::new();
    let mut views = Vec::new();
    let mut markings = BTreeMap::new();
    let mut policies = Vec::new();
    let mut declassify = Vec::new();

    for artifact in &artifacts {
        match artifact.kind() {
            ArtifactKind::Entity => {
                if let Ok(root) = artifact.payload.to_json_value().decode::<EntityRoot>() {
                    match root {
                        EntityRoot::V2(v2) => {
                            objects.insert(v2.object_type.name.as_str().to_owned(), v2.object_type);
                        }
                        EntityRoot::V2Markings(catalog) => {
                            for marking in catalog.markings {
                                markings.insert(marking.id.as_str().to_owned(), marking);
                            }
                        }
                        EntityRoot::V1(_)
                        | EntityRoot::V2Interface(_)
                        | EntityRoot::V2Extension(_)
                        | EntityRoot::V2PropertyTypes(_) => {}
                    }
                }
            }
            ArtifactKind::Action => {
                if let Ok(action) = artifact.payload.to_json_value().decode::<ActionRoot>() {
                    actions.push((artifact.artifact_id.clone(), action));
                }
            }
            ArtifactKind::Derived => {
                views.push(decode_view_summary(artifact));
            }
            ArtifactKind::Policy => {
                if let Ok(PolicyRoot::Access(access)) =
                    artifact.payload.to_json_value().decode::<PolicyRoot>()
                {
                    let policy_id = access.policy_id.clone();
                    for rule in decode_policy_reveal_rules(artifact).unwrap_or_default() {
                        declassify.push(MarkingRuleEntry {
                            policy_id: policy_id.clone(),
                            artifact_id: artifact.artifact_id.clone(),
                            action: REVEAL_ACTION,
                            rule,
                        });
                    }
                    for rule in decode_policy_declassify_rules(artifact).unwrap_or_default() {
                        declassify.push(MarkingRuleEntry {
                            policy_id: policy_id.clone(),
                            artifact_id: artifact.artifact_id.clone(),
                            action: DECLASSIFY_ACTION,
                            rule,
                        });
                    }
                    policies.push((artifact.artifact_id.clone(), access));
                }
            }
            ArtifactKind::Relation
            | ArtifactKind::Rule
            | ArtifactKind::Connector
            | ArtifactKind::Widget
            | ArtifactKind::Customization
            | ArtifactKind::Setting
            | ArtifactKind::BusinessPack
            | ArtifactKind::SourceSchema
            | ArtifactKind::Mapping
            | ArtifactKind::Law
            | ArtifactKind::DefinedConcept
            | ArtifactKind::Labels
            | ArtifactKind::Model => {}
        }
    }

    SemanticCatalog {
        artifacts,
        objects,
        actions,
        views,
        markings,
        policies,
        declassify,
    }
}

fn parse_concrete_inputs(args: &ExplainArgs) -> Result<ConcreteInputs, String> {
    let resource_values = args
        .resource
        .resource_values
        .as_deref()
        .map(|raw| {
            let rv = RuntimeValue::from_json_text(raw)
                .map_err(|error| format!("invalid --resource-values JSON: {error}"))?;
            match rv {
                RuntimeValue::Object(obj) => Ok(obj),
                RuntimeValue::Null
                | RuntimeValue::Bool(_)
                | RuntimeValue::Number(_)
                | RuntimeValue::String(_)
                | RuntimeValue::Array(_) => {
                    Err("--resource-values must be a JSON object".to_owned())
                }
            }
        })
        .transpose()?;
    let scope = args
        .principal
        .scope
        .as_deref()
        .map(|raw| {
            serde_json::from_str::<BTreeMap<String, String>>(raw)
                .map_err(|error| format!("invalid --scope JSON object: {error}"))
        })
        .transpose()?;
    Ok(ConcreteInputs {
        principal: PrincipalInputs {
            principal: args.principal.principal.clone(),
            roles: args.principal.role.clone(),
            scope,
        },
        resource: ResourceInputs {
            resource: args.resource.resource.clone(),
            resource_values,
            revision: args.resource.revision.clone(),
        },
    })
}

fn inferred_scope(
    explicit: Option<&BTreeMap<String, String>>,
    artifacts: &[ArtifactEnvelope],
) -> BTreeMap<String, String> {
    if let Some(scope) = explicit {
        return scope.clone();
    }
    let mut out = BTreeMap::new();
    for artifact in artifacts {
        if let Some(org) = &artifact.scope.org_id {
            out.entry("org".to_owned()).or_insert_with(|| org.clone());
        }
        if let Some(tenant) = &artifact.scope.tenant_id {
            out.entry("tenant".to_owned())
                .or_insert_with(|| tenant.clone());
        }
        if let Some(workspace) = &artifact.scope.workspace_id {
            out.entry("workspace".to_owned())
                .or_insert_with(|| workspace.clone());
        }
        if let Some(env) = &artifact.scope.environment_id {
            out.entry("environment".to_owned())
                .or_insert_with(|| env.clone());
        }
        if let Some(bu) = &artifact.scope.business_unit_id {
            out.entry("businessUnit".to_owned())
                .or_insert_with(|| bu.clone());
        }
    }
    out
}

fn scope_dim_name(dim: ScopeDimension) -> &'static str {
    match dim {
        ScopeDimension::Org => "org",
        ScopeDimension::Tenant => "tenant",
        ScopeDimension::Workspace => "workspace",
        ScopeDimension::Environment => "environment",
        ScopeDimension::BusinessUnit => "businessUnit",
    }
}

fn has_read_action(rule: &AccessRule) -> bool {
    rule.actions
        .iter()
        .any(|act| act == READ_ACTION || act == SLICE_READ_ACTION)
}

fn rule_roles(rule: &AccessRule) -> Vec<String> {
    let mut roles = BTreeSet::new();
    for cond in &rule.all_of {
        if let AccessCondition::Role(role) = cond {
            roles.extend(role.any_of.iter().cloned());
        }
    }
    roles.into_iter().collect()
}

fn rule_mentions_role(rule: &AccessRule, role_name: &str) -> bool {
    rule.all_of.iter().any(|cond| match cond {
        AccessCondition::Role(role) => role.any_of.iter().any(|r| r == role_name),
        AccessCondition::Rel(_)
        | AccessCondition::Context(_)
        | AccessCondition::Resource(_)
        | AccessCondition::Marking(_)
        | AccessCondition::Entitlement(_) => false,
    })
}

fn rule_markings(rule: &AccessRule) -> Vec<String> {
    let mut ids = BTreeSet::new();
    for cond in &rule.all_of {
        if let AccessCondition::Marking(marking) = cond {
            ids.extend(marking.any_of.iter().map(|id| id.as_str().to_owned()));
        }
    }
    ids.into_iter().collect()
}

fn rule_intersects_markings(rule: &AccessRule, target: &BTreeSet<String>) -> bool {
    rule_markings(rule)
        .iter()
        .any(|marking| BTreeSet::contains(target, marking))
}

fn rule_json(policy_id: &str, artifact_id: &str, rule: &AccessRule) -> Value {
    let scope: Vec<&str> = rule
        .scope
        .dimensions
        .iter()
        .copied()
        .map(scope_dim_name)
        .collect();
    json!({
        "policyId": policy_id,
        "artifactId": artifact_id,
        "ruleId": rule.rule_id,
        "resourceType": rule.resource_type.as_str(),
        "actions": rule.actions,
        "scopeDimensions": scope,
        "roles": rule_roles(rule),
        "conditions": rule.all_of,
    })
}

fn marking_rule_json(entry: &MarkingRuleEntry) -> Value {
    let scope: Vec<&str> = entry
        .rule
        .scope
        .dimensions
        .iter()
        .copied()
        .map(scope_dim_name)
        .collect();
    json!({
        "policyId": entry.policy_id,
        "artifactId": entry.artifact_id,
        "ruleId": entry.rule.rule_id,
        "action": entry.action,
        "markings": rule_markings(&entry.rule),
        "roles": rule_roles(&entry.rule),
        "scopeDimensions": scope,
        "conditions": entry.rule.all_of,
    })
}

fn all_roles(policies: &[(String, AccessIr)]) -> Vec<String> {
    let mut roles = BTreeSet::new();
    for (_, access) in policies {
        for entry in &access.principal_catalog {
            match &entry.source {
                PrincipalAttributeSource::Role => {
                    roles.insert(entry.name.clone());
                }
                PrincipalAttributeSource::RoleProfile { roles: bundled } => {
                    roles.extend(bundled.iter().cloned());
                }
                PrincipalAttributeSource::Attribute => {}
            }
        }
        for rule in &access.rules {
            roles.extend(rule_roles(rule));
        }
    }
    roles.into_iter().collect()
}

fn canonical_json_string(value: &Value) -> Result<String, String> {
    let bytes = norn_ir::canonical::canonical_json_of(value).map_err(|error| error.to_string())?;
    String::from_utf8(bytes).map_err(|error| error.to_string())
}

fn outline_objects_and_lifecycles(catalog: &SemanticCatalog) -> (Vec<Value>, Vec<Value>) {
    let mut lifecycles = Vec::new();
    let objects: Vec<Value> = catalog
        .objects
        .values()
        .map(|obj| {
            let props: Vec<Value> = obj
                .properties
                .iter()
                .map(|prop| {
                    json!({
                        "id": prop.id.as_str(),
                        "kind": prop.property_type.kind().as_str(),
                        "nullable": prop.constraints.nullable,
                        "maxLength": prop.constraints.max_length.map(|n| n.0),
                        "computed": prop.computed.is_some(),
                        "markings": prop.markings.iter().map(MarkingId::as_str).collect::<Vec<_>>(),
                    })
                })
                .collect();
            let links: Vec<Value> = obj
                .links
                .iter()
                .map(|link| json!({"id": link.id.as_str(), "target": link.target.as_str()}))
                .collect();
            for lc in &obj.lifecycles {
                let transitions: Vec<Value> = lc
                    .transitions
                    .iter()
                    .map(|t| json!({"id": t.id.as_str(), "from": t.from, "to": t.to}))
                    .collect();
                lifecycles.push(json!({
                    "objectType": obj.name.as_str(),
                    "property": lc.property.as_str(),
                    "initial": lc.initial,
                    "terminal": lc.terminal,
                    "transitions": transitions,
                }));
            }
            json!({
                "name": obj.name.as_str(),
                "extends": obj.extends.as_ref().map(ObjectTypeName::as_str),
                "implements": obj.implements.iter().map(InterfaceName::as_str).collect::<Vec<_>>(),
                "properties": props,
                "links": links,
                "markings": obj.markings.iter().map(MarkingId::as_str).collect::<Vec<_>>(),
                "invariants": obj.invariants.len(),
            })
        })
        .collect();
    (objects, lifecycles)
}

/// Dispatch semantic `norn explain` sub-queries (`outline`, `object`, `role`),
/// returning `Ok(None)` for other explain kinds handled by the checker ABI.
pub(crate) fn try_execute(
    args: &ExplainArgs,
    artifacts_json: &str,
    context_json: &str,
) -> Result<Option<(String, bool)>, String> {
    match args.kind.as_str() {
        "outline" => {
            if args.id.is_some() {
                return Err("unexpected id: usage `norn explain outline --defs <PATH>`".to_owned());
            }
            execute_outline(artifacts_json, context_json, &args.format).map(Some)
        }
        "object" => {
            let object_type = args.id.as_deref().ok_or_else(|| {
                "missing object type: usage `norn explain object <TYPE> --who-can-read --defs <PATH>`"
                    .to_owned()
            })?;
            execute_object_who_can_read(object_type, artifacts_json, context_json, args).map(Some)
        }
        "role" => {
            let role = args.id.as_deref().ok_or_else(|| {
                "missing role: usage `norn explain role <ROLE> --defs <PATH>`".to_owned()
            })?;
            execute_role(role, artifacts_json, context_json, args).map(Some)
        }
        _ => Ok(None),
    }
}

/// Execute `norn explain outline`.
fn execute_outline(
    artifacts_json: &str,
    context_json: &str,
    format: &str,
) -> Result<(String, bool), String> {
    let catalog = build_catalog(load_all_artifacts(artifacts_json, context_json)?);
    let (objects, lifecycles) = outline_objects_and_lifecycles(&catalog);
    let actions: Vec<Value> = catalog
        .actions
        .iter()
        .map(|(artifact_id, action)| {
            let writes: Vec<&str> = action
                .writes
                .iter()
                .map(|w| w.entity_kind.as_str())
                .collect();
            json!({
                "artifactId": artifact_id,
                "actionId": action.action_id,
                "writes": writes,
                "access": action.access.as_ref().map(|a| a.artifact_id.as_str()),
                "scopeRequired": action.scope_required,
            })
        })
        .collect();
    let markings: Vec<Value> = catalog
        .markings
        .values()
        .map(|m| {
            json!({
                "id": m.id.as_str(),
                "label": m.label,
                "category": m.category,
                "severity": m.severity,
                "mask": m.mask,
            })
        })
        .collect();
    let policies: Vec<Value> = catalog
        .policies
        .iter()
        .map(|(artifact_id, access)| {
            let rules: Vec<Value> = access
                .rules
                .iter()
                .map(|rule| rule_json(&access.policy_id, artifact_id, rule))
                .collect();
            json!({
                "artifactId": artifact_id,
                "policyId": access.policy_id,
                "rules": rules,
                "genericRules": access.generic_rules.len(),
            })
        })
        .collect();
    let roles = all_roles(&catalog.policies);
    let doc = json!({
        "format": "norn/explain-outline@1",
        "admitted": true,
        "objects": objects,
        "actions": actions,
        "views": catalog.views,
        "lifecycles": lifecycles,
        "markings": markings,
        "policies": policies,
        "roles": roles,
    });
    if format == "json" {
        return Ok((canonical_json_string(&doc)?, true));
    }
    Ok((render_outline_text(&doc), true))
}

fn collect_object_markings(
    catalog: &SemanticCatalog,
    lineage: &[String],
) -> (Vec<String>, BTreeMap<String, Vec<String>>, BTreeSet<String>) {
    let mut object_markings = BTreeSet::new();
    let mut prop_markings: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for ancestor in lineage {
        if let Some(obj) = catalog.objects.get(ancestor) {
            object_markings.extend(obj.markings.iter().map(|m| m.as_str().to_owned()));
            for prop in &obj.properties {
                if !prop.markings.is_empty() {
                    prop_markings
                        .entry(prop.id.as_str().to_owned())
                        .or_default()
                        .extend(prop.markings.iter().map(|m| m.as_str().to_owned()));
                }
            }
        }
    }
    let mut all_markings = object_markings.clone();
    let prop_map: BTreeMap<String, Vec<String>> = prop_markings
        .into_iter()
        .map(|(k, v)| {
            all_markings.extend(v.iter().cloned());
            (k, v.into_iter().collect())
        })
        .collect();
    (
        object_markings.into_iter().collect(),
        prop_map,
        all_markings,
    )
}

fn merge_roles(default_roles: &[String], extra_roles: &[String]) -> Vec<String> {
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut out = Vec::new();
    for role in default_roles.iter().chain(extra_roles.iter()) {
        if seen.insert(role.as_str()) {
            out.push(role.clone());
        }
    }
    out
}

fn evaluate_concrete_decision(
    reads: &norn_api::declared_reads::DeclaredReads,
    object_type: &str,
    concrete: &ConcreteInputs,
    default_roles: &[String],
    artifacts: &[ArtifactEnvelope],
) -> Option<Value> {
    let principal = concrete.principal.principal.as_deref()?;
    let roles = merge_roles(default_roles, &concrete.principal.roles);
    let scope = inferred_scope(concrete.principal.scope.as_ref(), artifacts);
    let query = ConcreteReadQuery {
        principal,
        roles: &roles,
        object_type,
        resource_id: concrete.resource.resource.as_deref(),
        resource_values: concrete.resource.resource_values.as_ref(),
        scope: Some(&scope),
    };
    let decision: ConcreteReadDecision = reads.evaluate_query(&query);
    Some(json!({
        "principal": principal,
        "roles": roles,
        "objectType": object_type,
        "resource": concrete.resource.resource,
        "revision": concrete.resource.revision,
        "scope": scope,
        "stage": decision.stage,
        "governed": decision.governance.is_governed(),
        "rowIndependent": decision.governance.is_row_independent(),
        "directReadAllowed": decision.direct_read.is_allowed(),
        "sliceReadAllowed": decision.slice_read.is_allowed(),
        "unconditionalAllowed": decision.unconditional.is_allowed(),
    }))
}

/// Execute `norn explain object <Type> --who-can-read`.
fn execute_object_who_can_read(
    object_type: &str,
    artifacts_json: &str,
    context_json: &str,
    args: &ExplainArgs,
) -> Result<(String, bool), String> {
    if !args.principal.who_can_read {
        return Err(
            "missing query flag: usage `norn explain object <TYPE> --who-can-read --defs <PATH>`"
                .to_owned(),
        );
    }
    let concrete = parse_concrete_inputs(args)?;
    let catalog = build_catalog(load_all_artifacts(artifacts_json, context_json)?);
    if !catalog.objects.contains_key(object_type) {
        let doc = json!({
            "format": "norn/explain-who-can-read@1",
            "admitted": false,
            "objectType": object_type,
            "error": format!("object type `{object_type}` is not declared"),
        });
        if args.format == "json" {
            return Ok((canonical_json_string(&doc)?, false));
        }
        return Ok((format!("Unknown object type: {object_type}"), false));
    }
    let (reads, lineage_map) = compile_and_lineage(&catalog.artifacts)?;
    let lineage = lineage_map
        .get(object_type)
        .cloned()
        .unwrap_or_else(|| vec![object_type.to_owned()]);
    let lineage_set: BTreeSet<&str> = lineage.iter().map(String::as_str).collect();
    let mut read_policies = Vec::new();
    for (artifact_id, access) in &catalog.policies {
        for rule in &access.rules {
            if BTreeSet::contains(&lineage_set, rule.resource_type.as_str())
                && has_read_action(rule)
            {
                read_policies.push(rule_json(&access.policy_id, artifact_id, rule));
            }
        }
    }
    let (object_markings, property_markings, all_markings) =
        collect_object_markings(&catalog, &lineage);
    let declassification_paths: Vec<Value> = catalog
        .declassify
        .iter()
        .filter(|entry| rule_intersects_markings(&entry.rule, &all_markings))
        .map(marking_rule_json)
        .collect();
    let decision =
        evaluate_concrete_decision(&reads, object_type, &concrete, &[], &catalog.artifacts);
    let doc = json!({
        "format": "norn/explain-who-can-read@1",
        "admitted": true,
        "objectType": object_type,
        "lineage": lineage,
        "governedByDeclaredReadPolicy": reads.governs(object_type),
        "rowIndependent": reads.is_row_independent(object_type),
        "readPolicies": read_policies,
        "markings": {
            "object": object_markings,
            "properties": property_markings,
        },
        "declassificationPaths": declassification_paths,
        "decision": decision,
    });
    if args.format == "json" {
        return Ok((canonical_json_string(&doc)?, true));
    }
    Ok((render_who_can_read_text(&doc), true))
}

fn has_callable_action(rule: &norn_ir::AccessRule) -> bool {
    rule.actions.iter().any(|action| {
        !matches!(
            action.as_str(),
            "norn.read" | "norn.read.slice" | "norn.reveal" | "norn.declassify"
        )
    })
}

fn build_descendants_index<'a>(
    catalog: &'a SemanticCatalog,
    lineage_map: &'a BTreeMap<String, Vec<String>>,
) -> BTreeMap<&'a str, Vec<&'a str>> {
    let mut by_ancestor: BTreeMap<&'a str, Vec<&'a str>> = BTreeMap::new();
    for obj in catalog.objects.keys() {
        let Some(chain) = lineage_map.get(obj.as_str()) else {
            continue;
        };
        for ancestor in chain {
            by_ancestor
                .entry(ancestor.as_str())
                .or_default()
                .push(obj.as_str());
        }
    }
    by_ancestor
}

fn evaluate_role_read_target(
    role_name: &str,
    role_vec: &[String],
    target: &str,
    catalog: &SemanticCatalog,
    reads: &norn_api::declared_reads::DeclaredReads,
    descendants_index: &BTreeMap<&str, Vec<&str>>,
    scope: &BTreeMap<String, String>,
) -> (bool, bool) {
    let probe_one = |object_type: &str| {
        let probe = reads.evaluate_query(&ConcreteReadQuery {
            principal: &format!("role:{role_name}"),
            roles: role_vec,
            object_type,
            resource_id: None,
            resource_values: None,
            scope: Some(scope),
        });
        (
            probe.direct_read.is_allowed(),
            probe.slice_read.is_allowed(),
        )
    };
    if catalog.objects.contains_key(target) {
        return probe_one(target);
    }
    let Some(descendants) = descendants_index.get(target) else {
        return (false, false);
    };
    if descendants.is_empty() {
        return (false, false);
    }
    let mut collection_ok = true;
    let mut slice_ok = true;
    for desc in descendants {
        let (direct, slice) = probe_one(desc);
        collection_ok &= direct;
        slice_ok &= slice;
    }
    (collection_ok, slice_ok)
}

fn collect_role_rules(
    role_name: &str,
    catalog: &SemanticCatalog,
    reads: &norn_api::declared_reads::DeclaredReads,
    lineage_map: &BTreeMap<String, Vec<String>>,
    scope: &BTreeMap<String, String>,
) -> (Vec<Value>, Vec<Value>) {
    let mut readable_types = Vec::new();
    let mut callable_actions = Vec::new();
    let role_vec = vec![role_name.to_owned()];
    let descendants_index = build_descendants_index(catalog, lineage_map);
    for (artifact_id, access) in &catalog.policies {
        for rule in &access.rules {
            if !rule_mentions_role(rule, role_name) {
                continue;
            }
            if has_read_action(rule) {
                let target = rule.resource_type.as_str();
                let lineage = lineage_map
                    .get(target)
                    .cloned()
                    .unwrap_or_else(|| vec![target.to_owned()]);
                let (obj_markings, prop_markings, _) = collect_object_markings(catalog, &lineage);
                let (collection_allowed, slice_allowed) = evaluate_role_read_target(
                    role_name,
                    &role_vec,
                    target,
                    catalog,
                    reads,
                    &descendants_index,
                    scope,
                );
                let mut entry = rule_json(&access.policy_id, artifact_id, rule);
                if let Some(map) = entry.as_object_mut() {
                    map.insert(
                        "markings".to_owned(),
                        json!({"object": obj_markings, "properties": prop_markings}),
                    );
                    map.insert(
                        "runtimeCollectionAllowed".to_owned(),
                        Value::Bool(collection_allowed),
                    );
                    map.insert("runtimeSliceAllowed".to_owned(), Value::Bool(slice_allowed));
                }
                readable_types.push(entry);
            }
            if has_callable_action(rule) {
                callable_actions.push(rule_json(&access.policy_id, artifact_id, rule));
            }
        }
    }
    (readable_types, callable_actions)
}

/// Execute `norn explain role <Role>`.
fn execute_role(
    role_name: &str,
    artifacts_json: &str,
    context_json: &str,
    args: &ExplainArgs,
) -> Result<(String, bool), String> {
    let mut concrete = parse_concrete_inputs(args)?;
    let catalog = build_catalog(load_all_artifacts(artifacts_json, context_json)?);
    let (reads, lineage_map) = compile_and_lineage(&catalog.artifacts)?;
    let scope = inferred_scope(concrete.principal.scope.as_ref(), &catalog.artifacts);
    let (readable_types, callable_actions) =
        collect_role_rules(role_name, &catalog, &reads, &lineage_map, &scope);
    let role_vec = vec![role_name.to_owned()];
    let declassification_paths: Vec<Value> = catalog
        .declassify
        .iter()
        .filter(|entry| rule_mentions_role(&entry.rule, role_name))
        .map(marking_rule_json)
        .collect();
    let decision = if let Some(res) = concrete.resource.resource.take() {
        let (target_type, res_id) = match res.split_once('/') {
            Some((ty, id)) => (ty.to_owned(), Some(id.to_owned())),
            None => (res, None),
        };
        if !catalog.objects.contains_key(&target_type) {
            let doc = json!({
                "format": "norn/explain-role@1",
                "admitted": false,
                "role": role_name,
                "objectType": target_type,
                "error": format!("object type `{target_type}` is not declared"),
            });
            if args.format == "json" {
                return Ok((canonical_json_string(&doc)?, false));
            }
            return Ok((format!("Unknown object type: {target_type}"), false));
        }
        if concrete.principal.principal.is_none() {
            concrete.principal.principal = Some(format!("role:{role_name}"));
        }
        concrete.resource.resource = res_id;
        evaluate_concrete_decision(
            &reads,
            &target_type,
            &concrete,
            &role_vec,
            &catalog.artifacts,
        )
    } else {
        None
    };
    let doc = json!({
        "format": "norn/explain-role@1",
        "admitted": true,
        "role": role_name,
        "readableTypes": readable_types,
        "callableActions": callable_actions,
        "declassificationPaths": declassification_paths,
        "decision": decision,
    });
    if args.format == "json" {
        return Ok((canonical_json_string(&doc)?, true));
    }
    Ok((render_role_text(&doc), true))
}
