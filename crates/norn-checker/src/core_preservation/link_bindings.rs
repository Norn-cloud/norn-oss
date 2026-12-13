//! Structural required core-link binding checks for `create_only` actions
//! targeting `core.*`-specializing concepts.
//!
//! Both `createLinks` bindings and `synchronousRule` outputs fail closed:
//! - a `createLinks` entry counts only when its source is the implicit created
//!   object (`source: None`) or an explicit `ActionLinkSource` matching BOTH
//!   `object_kind` and `object_id_field`;
//! - a `synchronousRule` counts for a specific `(object_kind, object_id_field,
//!   link_id)` only when its `outputSchema` requires `links` admitting `op:
//!   "add"`, `sourceType: object_kind`, and `link: link_id`, AND its JDM graph
//!   is an unconditional straight-line pipeline whose final `links` array
//!   literal statically emits `{ op: "add", sourceType: <object_kind>,
//!   sourceKey: event.input.<object_id_field>, link: <link_id>, ... }`.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::jdm::JdmExecutionMode;
use norn_ir::{
    ActionCreateLink, ActionEffectProgram, ActionRoot, ArtifactEnvelope, ArtifactKind,
    InterfaceDef, InterfaceName, JdmNode, JsonValue, UpsertWriteMode,
};

use super::profile::Protection;
use super::{codes, decode_action, finding, interface_lineage};
use crate::entity_scopes::ScopedViews;
use crate::{Diagnostic, DiagnosticWitness, EffectiveObjectType};

/// Verify that every candidate `create_only` action targeting a concept
/// specializing a `core.*` interface explicitly binds every `required: true`
/// link declared on those `core.*` interfaces.
pub(super) fn check_required_core_link_bindings(
    artifacts: &[&ArtifactEnvelope],
    interfaces: &BTreeMap<InterfaceName, InterfaceDef>,
    protected: &Protection,
    views: &ScopedViews<'_>,
    findings: &mut Vec<Diagnostic>,
) {
    for artifact in artifacts {
        let Some(root) = decode_action(artifact) else {
            continue;
        };
        let Some(ActionEffectProgram::UpsertInputObject {
            object_id_field,
            object_kind,
            write_mode: UpsertWriteMode::CreateOnly,
            ..
        }) = &root.effect_program
        else {
            continue;
        };
        let view = views.known(artifact);
        let Some(Ok(effective)) = view.catalog().object_type_named(object_kind) else {
            continue;
        };
        let required_core_links = required_core_interface_links(effective, interfaces, protected);
        if required_core_links.is_empty() {
            continue;
        }
        let bound_links = bound_create_links(&root, view.pool(), object_kind, object_id_field);
        for (link_id, (iface_name, target_name)) in required_core_links {
            if bound_links.contains(link_id.as_str()) {
                continue;
            }
            let expected = format!(
                "createLinks binding (or guaranteed synchronousRule add) for required link {link_id} -> {target_name} sourced from created {object_kind} (idField={object_id_field})"
            );
            let actual = format!("unbound in create_only action {}", root.action_id);
            findings.push(finding(
                codes::MISSING_REQUIRED_LINK_BINDING,
                artifact,
                "/payload/createLinks",
                format!(
                    "create_only action {:?} creates {:?} (implementing {:?}) without binding required core link {:?} -> {:?}",
                    root.action_id, object_kind, iface_name, link_id, target_name
                ),
                Some(DiagnosticWitness::core_link(
                    object_kind.as_str(),
                    iface_name,
                    link_id,
                    expected,
                    actual,
                )),
            ));
        }
    }
}

/// Returns whether a `createLinks` entry binds the newly created object of a
/// `create_only` upsert action (implicit source, or explicit source matching
/// both `object_kind` and `object_id_field`).
fn create_link_binds_created_object(
    binding: &ActionCreateLink,
    object_kind: &str,
    object_id_field: &str,
) -> bool {
    binding
        .source
        .as_ref()
        .is_none_or(|src| src.object_type == object_kind && src.id_field == object_id_field)
}

/// Collect the exact link IDs statically guaranteed to be bound on the newly
/// created `(object_kind, object_id_field)` object by either `createLinks` or
/// an unconditional `synchronousRule` `links` output.
pub(super) fn bound_create_links(
    root: &ActionRoot,
    pool: &[&ArtifactEnvelope],
    object_kind: &str,
    object_id_field: &str,
) -> BTreeSet<String> {
    let mut bound: BTreeSet<String> = root
        .create_links
        .iter()
        .filter(|binding| create_link_binds_created_object(binding, object_kind, object_id_field))
        .map(|binding| binding.link.clone())
        .collect();
    if let Some(rule_ref) = &root.synchronous_rule {
        bound.extend(synchronous_rule_bound_links(
            pool,
            &rule_ref.artifact_id,
            &rule_ref.version,
            object_kind,
            object_id_field,
        ));
    }
    bound
}

fn required_core_interface_links(
    effective: &EffectiveObjectType,
    interfaces: &BTreeMap<InterfaceName, InterfaceDef>,
    protected: &Protection,
) -> BTreeMap<String, (String, String)> {
    let mut required = BTreeMap::new();
    for iface_name in &effective.interfaces {
        if !protected.name(iface_name.as_str()) {
            continue;
        }
        for def in interface_lineage(iface_name, interfaces) {
            if !protected.name(def.name.as_str()) {
                continue;
            }
            for link in &def.links {
                if link.cardinality.required {
                    required
                        .entry(link.id.as_str().to_owned())
                        .or_insert_with(|| {
                            (
                                def.name.as_str().to_owned(),
                                link.target.as_str().to_owned(),
                            )
                        });
                }
            }
        }
    }
    required
}

/// Return the link IDs that `synchronousRule` `(artifact_id, version)` is
/// statically guaranteed to emit as `op: "add"` for the newly created
/// `(object_kind, object_id_field)`. Fails closed (returns empty) whenever the
/// output schema does not require `links`, the graph branches/has non-linear
/// nodes, or the `links` expression is not a top-level array of literal link
/// objects bound to `event.input.<object_id_field>`.
fn synchronous_rule_bound_links(
    pool: &[&ArtifactEnvelope],
    artifact_id: &str,
    version: &str,
    object_kind: &str,
    object_id_field: &str,
) -> BTreeSet<String> {
    let Some(rule) = pool.iter().find(|artifact| {
        artifact.kind() == ArtifactKind::Rule
            && artifact.artifact_id == artifact_id
            && artifact.version == version
    }) else {
        return BTreeSet::new();
    };
    let Some(admitted_links) = schema_admitted_add_links(rule, object_kind) else {
        return BTreeSet::new();
    };
    let Some(links_program) = unconditional_links_expression(rule) else {
        return BTreeSet::new();
    };
    extract_guaranteed_add_links(
        &links_program,
        object_kind,
        object_id_field,
        &admitted_links,
    )
}

fn schema_admitted_add_links(
    rule: &ArtifactEnvelope,
    object_kind: &str,
) -> Option<BTreeSet<String>> {
    let payload = rule.payload.to_json_value();
    let output_schema = payload.as_object()?.get("outputSchema")?.as_object()?;
    let required = output_schema.get("required")?.as_array()?;
    if !required
        .iter()
        .any(|entry| entry.as_string() == Some("links"))
    {
        return None;
    }
    let items_props = output_schema
        .get("properties")?
        .as_object()?
        .get("links")?
        .as_object()?
        .get("items")?
        .as_object()?
        .get("properties")?
        .as_object()?;
    if !enum_contains(items_props.get("op")?, "add") {
        return None;
    }
    if !enum_contains(items_props.get("sourceType")?, object_kind) {
        return None;
    }
    let link_enum = items_props
        .get("link")?
        .as_object()?
        .get("enum")?
        .as_array()?;
    let links: BTreeSet<String> = link_enum
        .iter()
        .filter_map(JsonValue::as_string)
        .map(str::to_owned)
        .collect();
    (!links.is_empty()).then_some(links)
}

fn enum_contains(schema: &JsonValue, expected: &str) -> bool {
    schema
        .as_object()
        .and_then(|obj| obj.get("enum"))
        .and_then(JsonValue::as_array)
        .is_some_and(|items| items.iter().any(|item| item.as_string() == Some(expected)))
}

/// Extract the final expression writing `key == "links"` when the JDM graph is
/// an unconditional straight-line chain `InputNode -> ExpressionNode* -> OutputNode`.
fn unconditional_links_expression(
    rule: &ArtifactEnvelope,
) -> Option<norn_ir::v2::core::CoreProgram> {
    let graph = crate::jdm_profile::decode_graph(rule)?;
    let mut nodes: BTreeMap<&str, &JdmNode> = BTreeMap::new();
    let mut input_id: Option<&str> = None;
    let mut output_id: Option<&str> = None;

    for node in &graph.nodes {
        match node {
            JdmNode::InputNode { id, .. } => {
                if input_id.replace(id.as_str()).is_some() {
                    return None;
                }
                nodes.insert(id.as_str(), node);
            }
            JdmNode::OutputNode { id, .. } => {
                if output_id.replace(id.as_str()).is_some() {
                    return None;
                }
                nodes.insert(id.as_str(), node);
            }
            JdmNode::ExpressionNode { id, .. } => {
                nodes.insert(id.as_str(), node);
            }
            JdmNode::DecisionTableNode { .. }
            | JdmNode::SwitchNode { .. }
            | JdmNode::DecisionNode { .. }
            | JdmNode::FunctionNode { .. }
            | JdmNode::CustomNode { .. } => return None,
        }
    }
    let start = input_id?;
    let end = output_id?;

    let mut next_by_source: BTreeMap<&str, &str> = BTreeMap::new();
    for edge in &graph.edges {
        if next_by_source
            .insert(edge.source_id.as_str(), edge.target_id.as_str())
            .is_some()
        {
            return None;
        }
    }

    let mut current = start;
    let mut seen = BTreeSet::new();
    let mut last_links_expr: Option<norn_ir::v2::core::CoreProgram> = None;
    loop {
        if !seen.insert(current) {
            return None;
        }
        if let Some(JdmNode::ExpressionNode { content, .. }) = nodes.get(current) {
            let trimmed_output = content.output_path.as_deref().map(str::trim);
            let top_level_output = trimmed_output.is_none_or(str::is_empty);
            let overwrites_links_path =
                trimmed_output.is_some_and(|path| path == "links" || path.starts_with("links."));
            if !content.pass_through.unwrap_or(false) || overwrites_links_path {
                last_links_expr = None;
            }
            let top_level_input = content
                .input_field
                .as_deref()
                .map(str::trim)
                .is_none_or(str::is_empty);
            let single_mode = content
                .execution_mode
                .is_none_or(|mode| mode == JdmExecutionMode::Single);
            if top_level_output {
                for expr in &content.expressions {
                    if expr.key == "links" {
                        last_links_expr =
                            (top_level_input && single_mode).then(|| expr.value.clone());
                    } else if expr.key.starts_with("links.") {
                        last_links_expr = None;
                    }
                }
            }
        }
        if current == end {
            return last_links_expr;
        }
        current = *next_by_source.get(current)?;
    }
}

fn extract_guaranteed_add_links(
    program: &norn_ir::v2::core::CoreProgram,
    object_kind: &str,
    object_id_field: &str,
    admitted_links: &BTreeSet<String>,
) -> BTreeSet<String> {
    use norn_ir::v2::core::{Literal, Op};

    let mut bound = BTreeSet::new();
    if !program.params.is_empty() || !program.tables.is_empty() {
        return bound;
    }
    let bindings: BTreeMap<_, _> = program
        .body
        .lets
        .iter()
        .map(|binding| (binding.id, &binding.op))
        .collect();
    fn collect_list_items(
        id: norn_ir::v2::idx::ValueId,
        bindings: &BTreeMap<norn_ir::v2::idx::ValueId, &Op>,
        depth: usize,
        out: &mut Vec<norn_ir::v2::idx::ValueId>,
    ) -> bool {
        if depth > 64 {
            return false;
        }
        match bindings.get(&id) {
            Some(Op::List { items }) => {
                out.extend_from_slice(items);
                true
            }
            Some(Op::ListConcat { lhs, rhs }) => {
                collect_list_items(*lhs, bindings, depth.saturating_add(1), out)
                    && collect_list_items(*rhs, bindings, depth.saturating_add(1), out)
            }
            _ => false,
        }
    }

    let mut items = Vec::new();
    if !collect_list_items(program.body.result, &bindings, 0, &mut items) {
        return bound;
    }
    let text_of = |id| match bindings.get(&id) {
        Some(Op::Const {
            value: Literal::Text(s) | Literal::Enum(s),
        }) => Some(s.as_str()),
        _ => None,
    };
    let reads_source_key = |id| match bindings.get(&id) {
        Some(Op::Read { path }) => {
            (path.alias == "event"
                && path.hops.len() == 1
                && path.hops[0].as_str() == "input"
                && path.property.as_str() == object_id_field)
                || (path.alias == "input"
                    && path.hops.is_empty()
                    && path.property.as_str() == object_id_field)
        }
        _ => false,
    };
    for item in items {
        let Some(Op::Record { fields }) = bindings.get(&item) else {
            continue;
        };
        let op_ok = fields.get("op").and_then(|&id| text_of(id)) == Some("add");
        let source_type_ok =
            fields.get("sourceType").and_then(|&id| text_of(id)) == Some(object_kind);
        let source_key_ok = fields
            .get("sourceKey")
            .is_some_and(|&id| reads_source_key(id));
        let link_id = fields
            .get("link")
            .and_then(|&id| text_of(id))
            .filter(|id| admitted_links.contains(*id));
        if op_ok
            && source_type_ok
            && source_key_ok
            && let Some(link_id) = link_id
        {
            bound.insert(link_id.to_owned());
        }
    }
    bound
}
