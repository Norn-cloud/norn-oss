//! Semantic structural adapter for Surface 4: `ActionRoot` (`STRUCT-FP-1`).

use norn_ir::{
    ActionEffectProgram, ActionQuantityOperation, ActionRoot, ArtifactEnvelope, UpsertWriteMode,
};
use serde_json::Value as JsonValue;

use super::super::IrSurface;
use super::super::index::{StructuralGraph, StructuralIndex};
use super::super::normalizer::CanonicalNormalizer;
use super::{ExtractedPredicate, attach_schema, json_arr, json_str, push_pred};

pub(super) fn adapt_action(
    env: &ArtifactEnvelope,
    val: &JsonValue,
    index: &mut StructuralIndex,
    predicates: &mut Vec<ExtractedPredicate>,
    decode_errors: &mut Vec<String>,
) {
    let Ok(action) = env.payload.to_json_value().decode::<ActionRoot>() else {
        decode_errors.push(format!("{}: failed to decode ActionRoot", env.artifact_id));
        return;
    };
    let mut g = StructuralGraph::default();
    let root = g.add_node(format!(
        "action:idem={}:ledg={}",
        action.idempotent,
        action.ledgered.appends_event()
    ));
    let fmt = |prefix: &'static str| {
        move |name: &str, prop: &JsonValue, req: bool| {
            format!("{prefix}:name={name}:{}:req={req}", schema_desc(prop, 0))
        }
    };
    attach_schema(
        &mut g,
        root,
        "has_input",
        val.get("inputSchema"),
        fmt("in_prop"),
    );
    attach_schema(
        &mut g,
        root,
        "has_output",
        val.get("outputSchema"),
        fmt("out_prop"),
    );
    attach_effect(&mut g, root, &action, predicates);
    attach_v2(&mut g, root, val);
    attach_metadata(&mut g, root, &action);
    for (idx, pre) in action.preconditions.iter().enumerate() {
        let norm = CanonicalNormalizer::program(pre);
        g.child(root, "precondition", format!("pre:{}", norm.digest));
        push_pred(
            predicates,
            IrSurface::Action,
            &action.action_id,
            format!("{}#pre:{idx}", action.action_id),
            norm,
        );
    }
    for d in &action.derive {
        let digest = CanonicalNormalizer::program(&d.expression).digest;
        g.child(
            root,
            "derives",
            format!("derive:field={}:req={}:{digest}", d.field, d.input_required),
        );
    }
    index.insert(IrSurface::Action, &action.action_id, &g);
}

fn attach_metadata(g: &mut StructuralGraph, root: usize, action: &ActionRoot) {
    let mut scopes: Vec<&str> = action.scope_required.iter().map(String::as_str).collect();
    scopes.sort_unstable();
    for dim in scopes {
        g.child(root, "requires_scope", format!("scope:{dim}"));
    }
    for w in &action.writes {
        g.child(
            root,
            "writes",
            format!("write:entity={}:change={:?}", w.entity_kind, w.change),
        );
    }
    for s in &action.slice {
        g.child(
            root,
            "reads_slice",
            format!(
                "slice:entity={}:list={}:opt={}",
                s.object_type.as_str(),
                s.is_list(),
                s.optional
            ),
        );
    }
    for l in &action.create_links {
        g.child(
            root,
            "creates_link",
            format!(
                "link:id={}:target={}:has_src={}",
                l.link,
                l.target_type,
                l.source.is_some()
            ),
        );
    }
    for a in &action.aggregates {
        g.child(
            root,
            "aggregates",
            format!(
                "agg:entity={}:filters={}:win={}",
                a.object_type.as_str(),
                a.filter.len(),
                a.window.is_some()
            ),
        );
    }
    for c in &action.commands {
        g.child(
            root,
            "commands",
            format!(
                "cmd:conn={}:op={:?}:doctype={}:fields={}:merges={}",
                c.connector,
                c.operation,
                c.doctype,
                c.fields.len(),
                c.child_merges.len()
            ),
        );
    }
    attach_bindings(g, root, action);
}

fn attach_bindings(g: &mut StructuralGraph, root: usize, action: &ActionRoot) {
    if let Some(r) = &action.synchronous_rule {
        g.child(root, "sync_rule", format!("sync_rule:{}", r.artifact_id));
    }
    if let Some(q) = &action.quantity_effect {
        let op = match &q.operation {
            ActionQuantityOperation::Reserve { template_id, .. } => {
                format!("reserve:{template_id}")
            }
            ActionQuantityOperation::Post { template_id, .. } => format!("post:{template_id}"),
            ActionQuantityOperation::PostReservation { .. } => "post".to_owned(),
        };
        g.child(
            root,
            "quantity_effect",
            format!("qty:ledger={}:op={op}", q.ledger_id),
        );
    }
    if let Some(c) = &action.compensation {
        g.child(root, "compensation", format!("comp:{}", c.action_id));
    }
    if let Some(a) = &action.access {
        g.child(root, "access", format!("access:{}", a.artifact_id));
    }
    if let Some(iv) = &action.interval {
        g.child(
            root,
            "interval",
            format!(
                "interval:{}..{}",
                iv.start.property.as_str(),
                iv.end.property.as_str()
            ),
        );
    }
    for prop in &action.independent_of {
        g.child(root, "independent_of", format!("sod:{}", prop.as_str()));
    }
}

fn attach_effect(
    g: &mut StructuralGraph,
    root: usize,
    action: &ActionRoot,
    predicates: &mut Vec<ExtractedPredicate>,
) {
    match &action.effect_program {
        None => {
            g.child(root, "effect", "effect:none");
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
            g.child(
                root,
                "effect",
                format!("effect:upsert:entity={object_kind}:mode={mode}"),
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
            let e = g.child(
                root,
                "effect",
                format!(
                    "effect:fire_transition:entity={object_kind}:lifecycle={}:transition={}",
                    lifecycle.as_str(),
                    transition.as_str()
                ),
            );
            if let Some(r) = accept_receipt {
                g.child(
                    e,
                    "accepts_receipt",
                    format!(
                        "receipt:digest_prop={}:bindings={}",
                        r.digest_property.as_str(),
                        r.result_bindings.len()
                    ),
                );
                for (t, res) in &r.result_bindings {
                    g.child(
                        e,
                        "binds_receipt",
                        format!("receipt_bind:{}<-{}", t.as_str(), res.as_str()),
                    );
                }
            }
            for prop in set_fields.keys() {
                g.child(e, "sets_field", format!("set_field:{}", prop.as_str()));
            }
        }
        Some(ActionEffectProgram::MutateParentWithRows {
            object_kind,
            parent_delete_field,
            collections,
            ..
        }) => {
            let e = g.child(
                root,
                "effect",
                format!(
                    "effect:mutate_parent_with_rows:entity={object_kind}:del={}",
                    parent_delete_field.is_some()
                ),
            );
            attach_collections(g, e, &action.action_id, collections, predicates);
        }
    }
}

fn attach_collections(
    g: &mut StructuralGraph,
    parent: usize,
    action_id: &str,
    collections: &[norn_ir::OwnedCollectionAction],
    predicates: &mut Vec<ExtractedPredicate>,
) {
    for (ci, col) in collections.iter().enumerate() {
        let cn = g.child(
            parent,
            "has_collection",
            format!("col:id={}", col.id.as_str()),
        );
        for (pi, pre) in col.preconditions.iter().enumerate() {
            let norm = CanonicalNormalizer::program(pre);
            g.child(cn, "precondition", format!("col_pre:{}", norm.digest));
            push_pred(
                predicates,
                IrSurface::Action,
                format!("{action_id}#col:{ci}"),
                format!("{action_id}#col:{ci}#pre:{pi}"),
                norm,
            );
        }
        for (prop, expr) in &col.derive {
            g.child(
                cn,
                "derives",
                format!(
                    "col_der:{}:{}",
                    prop.as_str(),
                    CanonicalNormalizer::program(expr).digest
                ),
            );
        }
    }
}

fn strip_rule_ids(value: &mut JsonValue) {
    if let JsonValue::Object(map) = value {
        map.remove("ruleId");
        map.values_mut().for_each(strip_rule_ids);
    } else if let JsonValue::Array(items) = value {
        items.iter_mut().for_each(strip_rule_ids);
    }
}

fn v2_digest(value: &JsonValue) -> String {
    let mut n = value.clone();
    strip_rule_ids(&mut n);
    n.sort_all_objects();
    super::super::normalizer::sha256_hex(n.to_string().as_bytes())
}

fn attach_v2(g: &mut StructuralGraph, root: usize, val: &JsonValue) {
    let Some(ext) = val.get("extensions").and_then(|e| e.get("norn.v2/1.0.0")) else {
        return;
    };
    let Some(act) = ext.get("action") else { return };
    for b in act
        .pointer("/contract/bindings")
        .and_then(JsonValue::as_array)
        .into_iter()
        .flatten()
    {
        g.child(
            root,
            "v2_binding",
            format!(
                "v2_bind:{}:{}",
                json_str(b, "mode", ""),
                json_str(b, "objectType", "")
            ),
        );
    }
    for w in json_arr(act, "writes") {
        let d = w.get("rule").map_or_else(String::new, v2_digest);
        g.child(
            root,
            "v2_write",
            format!(
                "v2_write:{}.{}:{d}",
                json_str(w, "objectType", ""),
                json_str(w, "property", "")
            ),
        );
    }
    for guard in json_arr(act, "preconditions") {
        g.child(
            root,
            "v2_precondition",
            format!(
                "v2_pre:{}:{}",
                json_str(guard, "refusal", ""),
                v2_digest(guard)
            ),
        );
    }
    let mut refusals: Vec<&str> = json_arr(act, "refusals")
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    refusals.sort_unstable();
    for r in refusals {
        g.child(root, "v2_refusal", format!("v2_refusal:{r}"));
    }
    for key in ["linkWrites", "transfers", "commands", "timers", "ownedRows"] {
        for item in json_arr(act, key) {
            g.child(root, "v2_effect", format!("v2_{key}:{}", v2_digest(item)));
        }
    }
    if let Some(r) = act.get("acceptReceipt").filter(|v| !v.is_null()) {
        g.child(root, "v2_receipt", format!("v2_receipt:{}", v2_digest(r)));
    }
    for eff in json_arr(ext, "quantityEffects") {
        g.child(
            root,
            "v2_quantity_effect",
            format!("v2_qty:{}", v2_digest(eff)),
        );
    }
}

fn schema_desc(prop: &JsonValue, depth: u8) -> String {
    let ty = if let Some(JsonValue::String(s)) = prop.get("type") {
        s.clone()
    } else if let Some(JsonValue::Array(items)) = prop.get("type") {
        let mut parts: Vec<&str> = items.iter().filter_map(JsonValue::as_str).collect();
        parts.sort_unstable();
        parts.join("|")
    } else {
        "any".to_owned()
    };
    let enum_sig = match prop.get("enum").and_then(JsonValue::as_array) {
        Some(vals) if vals.len() <= 8 => {
            let mut parts: Vec<_> = vals.iter().map(JsonValue::to_string).collect();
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
        let next = depth.saturating_add(1);
        if let Some(items) = prop.get("items") {
            base.push_str(":items=[");
            base.push_str(&schema_desc(items, next));
            base.push(']');
        }
        if let Some(nested) = prop.get("properties").and_then(JsonValue::as_object) {
            let props = nested
                .iter()
                .map(|(k, v)| format!("{k}:{}", schema_desc(v, next)))
                .collect::<Vec<_>>()
                .join(",");
            base.push_str(":props={");
            base.push_str(&props);
            base.push('}');
        }
    }
    base
}
