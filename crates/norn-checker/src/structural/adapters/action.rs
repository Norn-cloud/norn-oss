//! Semantic structural adapter for Surface 4: `ActionRoot` (`STRUCT-FP-1`).
//!
//! Includes target `entityKind` / `writes`, `effectProgram` semantics (target
//! kind, lifecycle, transition, write mode, `setFields`, receipt bindings,
//! owned collections), named input/output schema shapes, slice/aggregate/link/
//! command targets, and normalized preconditions/derivations so unrelated
//! lifecycle or upsert actions on distinct entities do not collide at
//! `10,000 bps`.

use std::collections::BTreeSet;

use norn_ir::{
    ActionEffectProgram, ActionQuantityOperation, ActionRoot, ArtifactEnvelope, UpsertWriteMode,
};
use serde_json::Value as JsonValue;

use super::super::IrSurface;
use super::super::index::{StructuralGraph, StructuralIndex};
use super::super::normalizer::CanonicalNormalizer;
use super::{ExtractedPredicate, attach_child, json_arr, json_str};

/// Surface 4: Action (`ActionRoot`).
pub(super) fn adapt_action(
    env: &ArtifactEnvelope,
    json_val: &JsonValue,
    index: &mut StructuralIndex,
    predicates: &mut Vec<ExtractedPredicate>,
    decode_errors: &mut Vec<String>,
) {
    let Ok(action) = serde_json::from_value::<ActionRoot>(json_val.clone()) else {
        decode_errors.push(format!("{}: failed to decode ActionRoot", env.artifact_id));
        return;
    };
    let mut g = StructuralGraph::default();
    let root = g.add_node(format!(
        "action:idem={}:ledg={}",
        action.idempotent,
        action.ledgered.appends_event(),
    ));
    attach_action_schema(
        &mut g,
        root,
        "in_prop",
        "has_input",
        json_val.get("inputSchema"),
    );
    attach_action_schema(
        &mut g,
        root,
        "out_prop",
        "has_output",
        json_val.get("outputSchema"),
    );
    attach_action_effect(&mut g, root, &action, predicates);
    attach_v2_action_semantics(&mut g, root, json_val);
    attach_action_metadata(&mut g, root, &action);
    for (idx, pre) in action.preconditions.iter().enumerate() {
        let norm = CanonicalNormalizer::normalize(pre.as_str());
        attach_child(&mut g, root, format!("pre:{}", norm.digest), "precondition");
        predicates.push(ExtractedPredicate {
            surface: IrSurface::Action,
            bucket: action.action_id.clone(),
            unit_id: format!("{}#pre:{idx}", action.action_id),
            normalized: norm,
        });
    }
    for derive in &action.derive {
        let norm = CanonicalNormalizer::normalize(derive.expression.as_str());
        attach_child(
            &mut g,
            root,
            format!(
                "derive:field={}:req={}:{}",
                derive.field, derive.input_required, norm.digest
            ),
            "derives",
        );
    }
    index.insert(IrSurface::Action, &action.action_id, &g);
}

fn attach_action_metadata(g: &mut StructuralGraph, root: usize, action: &ActionRoot) {
    let mut scopes: Vec<&str> = action.scope_required.iter().map(String::as_str).collect();
    scopes.sort_unstable();
    for dim in scopes {
        attach_child(g, root, format!("scope:{dim}"), "requires_scope");
    }
    for write in &action.writes {
        attach_child(
            g,
            root,
            format!(
                "write:entity={}:change={:?}",
                write.entity_kind, write.change
            ),
            "writes",
        );
    }
    for slice in &action.slice {
        attach_child(
            g,
            root,
            format!(
                "slice:entity={}:list={}:opt={}",
                slice.object_type.as_str(),
                slice.is_list(),
                slice.optional
            ),
            "reads_slice",
        );
    }
    for link in &action.create_links {
        attach_child(
            g,
            root,
            format!(
                "link:id={}:target={}:has_src={}",
                link.link,
                link.target_type,
                link.source.is_some()
            ),
            "creates_link",
        );
    }
    for agg in &action.aggregates {
        attach_child(
            g,
            root,
            format!(
                "agg:entity={}:filters={}:win={}",
                agg.object_type.as_str(),
                agg.filter.len(),
                agg.window.is_some()
            ),
            "aggregates",
        );
    }
    for cmd in &action.commands {
        attach_child(
            g,
            root,
            format!(
                "cmd:conn={}:op={:?}:doctype={}:fields={}:merges={}",
                cmd.connector,
                cmd.operation,
                cmd.doctype,
                cmd.fields.len(),
                cmd.child_merges.len()
            ),
            "commands",
        );
    }
    attach_action_bindings(g, root, action);
}

fn attach_action_bindings(g: &mut StructuralGraph, root: usize, action: &ActionRoot) {
    if let Some(rule) = &action.synchronous_rule {
        attach_child(
            g,
            root,
            format!("sync_rule:{}", rule.artifact_id),
            "sync_rule",
        );
    }
    if let Some(qty) = &action.quantity_effect {
        let op = match &qty.operation {
            ActionQuantityOperation::Reserve { template_id, .. } => {
                format!("reserve:{template_id}")
            }
            ActionQuantityOperation::Post { template_id, .. } => format!("post:{template_id}"),
            ActionQuantityOperation::PostReservation { .. } => "post".to_owned(),
        };
        attach_child(
            g,
            root,
            format!("qty:ledger={}:op={op}", qty.ledger_id),
            "quantity_effect",
        );
    }
    if let Some(comp) = &action.compensation {
        attach_child(g, root, format!("comp:{}", comp.action_id), "compensation");
    }
    if let Some(access) = &action.access {
        attach_child(g, root, format!("access:{}", access.artifact_id), "access");
    }
    if let Some(interval) = &action.interval {
        attach_child(
            g,
            root,
            format!(
                "interval:{}..{}",
                interval.start.property.as_str(),
                interval.end.property.as_str()
            ),
            "interval",
        );
    }
    for prop in &action.independent_of {
        attach_child(g, root, format!("sod:{}", prop.as_str()), "independent_of");
    }
}

fn attach_action_effect(
    g: &mut StructuralGraph,
    root: usize,
    action: &ActionRoot,
    predicates: &mut Vec<ExtractedPredicate>,
) {
    match &action.effect_program {
        None => {
            attach_child(g, root, "effect:none".to_owned(), "effect");
        }
        Some(ActionEffectProgram::UpsertInputObject {
            object_kind,
            write_mode,
            ..
        }) => {
            let mode = match write_mode {
                UpsertWriteMode::Upsert => "upsert",
                UpsertWriteMode::CreateOnly => "create_only",
                UpsertWriteMode::DraftOnly { .. } => "draft_only",
                UpsertWriteMode::UpdateOnly => "update_only",
            };
            attach_child(
                g,
                root,
                format!("effect:upsert:entity={object_kind}:mode={mode}"),
                "effect",
            );
        }
        Some(ActionEffectProgram::FireTransition {
            object_kind,
            lifecycle,
            transition,
            accept_receipt,
            set_fields,
            ..
        }) => {
            attach_transition_effect(
                g,
                root,
                (
                    object_kind.as_str(),
                    lifecycle.as_str(),
                    transition.as_str(),
                ),
                accept_receipt.as_ref(),
                set_fields,
            );
        }
        Some(ActionEffectProgram::MutateParentWithRows {
            object_kind,
            parent_delete_field,
            collections,
            ..
        }) => {
            let e_node = attach_child(
                g,
                root,
                format!(
                    "effect:mutate_parent_with_rows:entity={object_kind}:del={}",
                    parent_delete_field.is_some()
                ),
                "effect",
            );
            attach_owned_collections(g, e_node, &action.action_id, collections, predicates);
        }
    }
}

fn strip_v2_rule_ids(value: &mut JsonValue) {
    match value {
        JsonValue::Object(map) => {
            map.remove("ruleId");
            for val in map.values_mut() {
                strip_v2_rule_ids(val);
            }
        }
        JsonValue::Array(items) => {
            for item in items {
                strip_v2_rule_ids(item);
            }
        }
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_) => {}
    }
}

fn v2_digest(value: &JsonValue) -> String {
    let mut normalized = value.clone();
    strip_v2_rule_ids(&mut normalized);
    normalized.sort_all_objects();
    super::super::normalizer::sha256_hex(normalized.to_string().as_bytes())
}

fn attach_v2_action_semantics(g: &mut StructuralGraph, root: usize, json_val: &JsonValue) {
    let Some(v2_ext) = json_val
        .get("extensions")
        .and_then(|ext| ext.get("norn.v2/1.0.0"))
    else {
        return;
    };
    let Some(v2_action) = v2_ext.get("action") else {
        return;
    };
    if let Some(bindings) = v2_action
        .pointer("/contract/bindings")
        .and_then(JsonValue::as_array)
    {
        for binding in bindings {
            let mode = json_str(binding, "mode", "");
            let object_type = json_str(binding, "objectType", "");
            attach_child(
                g,
                root,
                format!("v2_bind:{mode}:{object_type}"),
                "v2_binding",
            );
        }
    }
    for write in json_arr(v2_action, "writes") {
        let object_type = json_str(write, "objectType", "");
        let property = json_str(write, "property", "");
        let digest = write.get("rule").map_or_else(String::new, v2_digest);
        attach_child(
            g,
            root,
            format!("v2_write:{object_type}.{property}:{digest}"),
            "v2_write",
        );
    }
    for guard in json_arr(v2_action, "preconditions") {
        let refusal = json_str(guard, "refusal", "");
        let digest = v2_digest(guard);
        attach_child(
            g,
            root,
            format!("v2_pre:{refusal}:{digest}"),
            "v2_precondition",
        );
    }
    let mut refusals: Vec<&str> = json_arr(v2_action, "refusals")
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    refusals.sort_unstable();
    for refusal in refusals {
        attach_child(
            g,
            root,
            format!("v2_refusal:{refusal}"),
            "v2_refusal",
        );
    }
    for key in ["linkWrites", "transfers", "commands", "timers", "ownedRows"] {
        for item in json_arr(v2_action, key) {
            attach_child(
                g,
                root,
                format!("v2_{key}:{}", v2_digest(item)),
                "v2_effect",
            );
        }
    }
    if let Some(receipt) = v2_action.get("acceptReceipt").filter(|v| !v.is_null()) {
        attach_child(
            g,
            root,
            format!("v2_receipt:{}", v2_digest(receipt)),
            "v2_receipt",
        );
    }
    for effect in json_arr(v2_ext, "quantityEffects") {
        attach_child(
            g,
            root,
            format!("v2_qty:{}", v2_digest(effect)),
            "v2_quantity_effect",
        );
    }
}

fn attach_transition_effect(
    g: &mut StructuralGraph,
    root: usize,
    (object_kind, lifecycle, transition): (&str, &str, &str),
    accept_receipt: Option<&norn_ir::ReceiptAcceptance>,
    set_fields: &std::collections::BTreeMap<norn_ir::PropertyId, String>,
) {
    let e_node = attach_child(
        g,
        root,
        format!(
            "effect:fire_transition:entity={object_kind}:lifecycle={lifecycle}:transition={transition}"
        ),
        "effect",
    );
    if let Some(receipt) = accept_receipt {
        attach_child(
            g,
            e_node,
            format!(
                "receipt:digest_prop={}:bindings={}",
                receipt.digest_property.as_str(),
                receipt.result_bindings.len()
            ),
            "accepts_receipt",
        );
        for (target_prop, result_prop) in &receipt.result_bindings {
            attach_child(
                g,
                e_node,
                format!(
                    "receipt_bind:{}<-{}",
                    target_prop.as_str(),
                    result_prop.as_str()
                ),
                "binds_receipt",
            );
        }
    }
    for prop in set_fields.keys() {
        attach_child(
            g,
            e_node,
            format!("set_field:{}", prop.as_str()),
            "sets_field",
        );
    }
}

fn attach_owned_collections(
    g: &mut StructuralGraph,
    e_node: usize,
    action_id: &str,
    collections: &[norn_ir::OwnedCollectionAction],
    predicates: &mut Vec<ExtractedPredicate>,
) {
    for (c_idx, col) in collections.iter().enumerate() {
        let col_node = attach_child(
            g,
            e_node,
            format!("col:id={}", col.id.as_str()),
            "has_collection",
        );
        for (p_idx, pre) in col.preconditions.iter().enumerate() {
            let norm = CanonicalNormalizer::normalize(pre.as_str());
            attach_child(
                g,
                col_node,
                format!("col_pre:{}", norm.digest),
                "precondition",
            );
            predicates.push(ExtractedPredicate {
                surface: IrSurface::Action,
                bucket: format!("{action_id}#col:{c_idx}"),
                unit_id: format!("{action_id}#col:{c_idx}#pre:{p_idx}"),
                normalized: norm,
            });
        }
        for (prop, expr) in &col.derive {
            let norm = CanonicalNormalizer::normalize(expr.as_str());
            attach_child(
                g,
                col_node,
                format!("col_der:{}:{}", prop.as_str(), norm.digest),
                "derives",
            );
        }
    }
}

fn attach_action_schema(
    g: &mut StructuralGraph,
    parent: usize,
    prefix: &str,
    edge: &str,
    schema: Option<&JsonValue>,
) {
    let Some(schema) = schema else { return };
    let Some(props) = schema.get("properties").and_then(JsonValue::as_object) else {
        return;
    };
    let required: BTreeSet<&str> = json_arr(schema, "required")
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    for (name, prop) in props {
        let desc = schema_descriptor(prop, 0);
        let label = format!(
            "{prefix}:name={name}:{desc}:req={}",
            required.contains(name.as_str())
        );
        attach_child(g, parent, label, edge);
    }
}

fn schema_descriptor(prop: &JsonValue, depth: u8) -> String {
    let ty = match prop.get("type") {
        Some(JsonValue::String(s)) => s.clone(),
        Some(JsonValue::Array(items)) => {
            let mut parts: Vec<&str> = items.iter().filter_map(JsonValue::as_str).collect();
            parts.sort_unstable();
            parts.join("|")
        }
        None
        | Some(
            JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::Object(_),
        ) => "any".to_owned(),
    };
    let enum_sig = match prop.get("enum").and_then(JsonValue::as_array) {
        Some(vals) if vals.len() <= 8 => {
            let mut parts: Vec<String> = vals.iter().map(JsonValue::to_string).collect();
            parts.sort_unstable();
            parts.join(",")
        }
        Some(vals) => format!("len={}", vals.len()),
        None => String::new(),
    };
    let mut base = format!(
        "type={ty}:norn={}:scale={}:fmt={}:enum={enum_sig}:const={}",
        json_str(prop, "nornType", ""),
        prop.get("scale").and_then(JsonValue::as_u64).unwrap_or(0),
        json_str(prop, "format", ""),
        prop.get("const")
            .map_or_else(String::new, JsonValue::to_string),
    );
    if depth < 4 {
        if let Some(items) = prop.get("items") {
            base.push_str(":items=[");
            base.push_str(&schema_descriptor(items, depth.saturating_add(1)));
            base.push(']');
        }
        if let Some(nested) = prop.get("properties").and_then(JsonValue::as_object) {
            base.push_str(":props={");
            for (idx, (k, v)) in nested.iter().enumerate() {
                if idx > 0 {
                    base.push(',');
                }
                base.push_str(k);
                base.push(':');
                base.push_str(&schema_descriptor(v, depth.saturating_add(1)));
            }
            base.push('}');
        }
    }
    base
}
