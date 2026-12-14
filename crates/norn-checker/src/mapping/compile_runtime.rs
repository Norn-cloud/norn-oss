//! Runtime evaluation for compiled object maps, patch rows, links, lifecycles, and deletes.

use std::collections::{BTreeMap, BTreeSet};

use norn_core::AdmittedCore;
use norn_expr::{Type, Value};
use norn_ir::feed::{FeedMode, FieldPatch};
use norn_ir::mapping::{
    ActionInvocation, IdentityBinding, LinkPatch, MappedDelete, MappedRecord,
    ObservedLifecycleSnapshot,
};
use norn_ir::provenance::{InstanceProvenance, UtcTimestamp};
use norn_ir::{PropertyId, ResourceLimitProfile, RuntimeObject, RuntimeValue};

use super::compile::{
    CompiledLifecycleRule, CompiledLink, CompiledMap, CompiledMapping, CompiledNestedProperty,
    CompiledProperty, LinkBindingKind, OBJECT_ID_FIELD, PropertyProvenance, ReviewedRefIndex,
    SourceDocument,
};
use super::compile_codec::{
    Derivation, FieldRefusal, Refused, conform, encode, json_text, type_name,
};
use super::{codes as c, exact_entitlement_value, set_has_str};
use crate::core_expr::{DEFAULT_CORE_BUDGET, eval_core_with_expr_context};

type EvalErr = (&'static str, String);

pub(super) fn rows<'d>(
    map: &CompiledMap,
    doc: &'d SourceDocument,
) -> Vec<Option<&'d norn_canonical::JsonValue>> {
    match &map.nested_in {
        None if doc.dataset == map.dataset => vec![Some(&doc.record)],
        Some(n) if doc.dataset == n.dataset => {
            let norn_canonical::JsonValue::Object(rec) = &doc.record else {
                return vec![None];
            };
            match rec.get(&n.field) {
                None | Some(norn_canonical::JsonValue::Null) => Vec::new(),
                Some(norn_canonical::JsonValue::Array(items)) => items.iter().map(Some).collect(),
                Some(_) => vec![None],
            }
        }
        _ => Vec::new(),
    }
}

pub(super) fn delete_row(
    compiled: &CompiledMapping,
    map: &CompiledMap,
    doc: &SourceDocument,
    recorded_at: &UtcTimestamp,
) -> Result<Option<MappedDelete>, EvalErr> {
    let norn_canonical::JsonValue::Object(row) = &doc.record else {
        return Err((c::INVALID_RECORD, "the record is not an object".into()));
    };
    let mut input = BTreeMap::new();
    for (field, ty) in &map.input_types {
        let raw = row.get(field);
        let val = if map.when.is_some() {
            if raw.is_none() {
                let msg = format!(
                    "partial delete is missing input field {field:?}; guarded maps require a complete record"
                );
                return Err((c::INVALID_RECORD, msg));
            }
            conform(raw, ty, Derivation::V2)
                .map_err(|r| (c::INVALID_RECORD, format!("delete field {field:?} {r}")))?
        } else {
            conform(raw, ty, Derivation::V2).unwrap_or(Value::Null)
        };
        input.insert(field.clone(), val);
    }
    let ctx = Value::object([("input", Value::Object(input))]);
    if !map_matches(map, &ctx)? {
        return Ok(None);
    }
    let (key, src_rec) = (text(&map.subject, &ctx)?, text(&map.source_record, &ctx)?);
    let prov = |m: &str, meta: Option<&PropertyProvenance>| {
        compiled.provenance(map, &src_rec, m, doc, recorded_at, meta)
    };
    let lifecycle_snapshots = map
        .lifecycles
        .iter()
        .filter_map(|lc| {
            lc.on_delete
                .as_ref()
                .map(|state| ObservedLifecycleSnapshot {
                    property: lc.property.clone(),
                    state: state.clone(),
                    provenance: prov(
                        lc.property.as_str(),
                        map.property_metadata.get(lc.property.as_str()),
                    ),
                })
        })
        .collect();
    Ok(Some(MappedDelete {
        map: map.id.clone(),
        object_type: map.object_type.clone(),
        key,
        lifecycle_snapshots,
        provenance: prov("delete", Some(&map.identity_metadata)),
    }))
}

pub(super) fn apply_row(
    compiled: &CompiledMapping,
    map: &CompiledMap,
    row: Option<&norn_canonical::JsonValue>,
    doc: &SourceDocument,
    recorded_at: &UtcTimestamp,
    derivation: Derivation,
) -> Result<Option<MappedRecord>, Refused> {
    let Some(norn_canonical::JsonValue::Object(row)) = row else {
        return Err((c::INVALID_RECORD, "the record is not an object".into()).into());
    };
    let mode = match (map.declared_feed.map(|f| f.mode), doc.mode) {
        (Some(d), Some(s)) if d != s => {
            let msg = format!(
                "source document mode {} contradicts mapping norn.feed/1 mode {}",
                s.as_str(),
                d.as_str()
            );
            return Err((c::INVALID_RECORD, msg).into());
        }
        (Some(d), _) => d,
        (None, Some(s)) => s,
        (None, None) => FeedMode::FullSnapshot,
    };
    let (input, present) = build_row_input(map, row, mode, derivation)?;
    let ctx = Value::object([("input", Value::Object(input))]);
    if !map_matches(map, &ctx)? {
        return Ok(None);
    }
    let (key, src_rec) = (text(&map.subject, &ctx)?, text(&map.source_record, &ctx)?);
    let prov = |m: &str, meta: Option<&PropertyProvenance>| {
        compiled.provenance(map, &src_rec, m, doc, recorded_at, meta)
    };
    let present_ok = |sf: &[String], k, m| check_patch_presence(mode, sf, &present, k, m);
    let row_ctx = PropEvalCtx {
        map,
        row,
        ctx: &ctx,
        mode,
        derivation,
        key: &key,
        present: &present,
    };
    let (values, field_patches, mut prop_prov) = eval_properties(&row_ctx, &prov)?;
    let mut lifecycle_snapshots = Vec::new();
    for lc in &map.lifecycles {
        if !present_ok(&lc.source_fields, "lifecycle", lc.property.as_str())? {
            continue;
        }
        if let Some(snap) = eval_lifecycle(lc, map, &ctx, &prov)? {
            prop_prov.insert(snap.property.clone(), snap.provenance.clone());
            lifecycle_snapshots.push(snap);
        }
    }
    let (mut links, mut cleared_links) = (Vec::new(), Vec::new());
    for link in &map.links {
        if !present_ok(&link.source_fields, "link", link.link.as_str())? {
            continue;
        }
        match resolve_link_target(link, map, compiled.identity_bindings(), &ctx)? {
            None => cleared_links.push(link.link.clone()),
            Some(target_key) => links.push(LinkPatch {
                object_type: map.object_type.clone(),
                key: key.clone(),
                link: link.link.clone(),
                target_type: link.target_type.clone(),
                target_key,
                provenance: prov(link.link.as_str(), None),
            }),
        }
    }
    Ok(Some(MappedRecord {
        map: map.id.clone(),
        object_type: map.object_type.clone(),
        key,
        invocations: vec![ActionInvocation {
            action_id: map.observe_action.clone(),
            input: values,
        }],
        lifecycle_snapshots,
        links,
        cleared_links,
        field_patches,
        property_provenance: prop_prov,
        provenance: prov("subject", Some(&map.identity_metadata)),
    }))
}

type EvalPropsOut = (
    RuntimeObject,
    BTreeMap<PropertyId, FieldPatch<RuntimeValue>>,
    BTreeMap<PropertyId, InstanceProvenance>,
);

struct PropEvalCtx<'a> {
    map: &'a CompiledMap,
    row: &'a BTreeMap<String, norn_canonical::JsonValue>,
    ctx: &'a Value,
    mode: FeedMode,
    derivation: Derivation,
    key: &'a str,
    present: &'a BTreeSet<String>,
}

fn eval_properties(
    c: &PropEvalCtx<'_>,
    prov: &impl Fn(&str, Option<&PropertyProvenance>) -> InstanceProvenance,
) -> Result<EvalPropsOut, Refused> {
    let (mut values, mut field_patches, mut prop_prov) =
        (RuntimeObject::new(), BTreeMap::new(), BTreeMap::new());
    values.insert(
        OBJECT_ID_FIELD.to_owned(),
        RuntimeValue::String(c.key.to_owned()),
    );
    for e in &c.map.properties {
        if !check_patch_presence(
            c.mode,
            &e.source_fields,
            c.present,
            "property",
            e.property.as_str(),
        )? {
            field_patches.insert(e.property.clone(), FieldPatch::Absent);
            continue;
        }
        let val = match &e.nested {
            Some(n) => select_nested_value(n, e, c.row, c.derivation)?,
            None => evaluate(&e.expression, c.ctx)?,
        };
        if let Some(enc) = encode(&val, &e.target_type).map_err(|r| {
            (
                c::EVALUATION_FAILED,
                format!("property {}: {r}", e.property.as_str()),
            )
        })? {
            if c.mode == FeedMode::Patch {
                let p = if enc.is_null() {
                    FieldPatch::ExplicitNull
                } else {
                    FieldPatch::Value(enc.clone())
                };
                field_patches.insert(e.property.clone(), p);
            }
            let name = e.property.as_str();
            values.insert(name.to_owned(), enc);
            prop_prov.insert(
                e.property.clone(),
                prov(name, c.map.property_metadata.get(name)),
            );
        }
    }
    Ok((values, field_patches, prop_prov))
}

fn check_patch_presence(
    mode: FeedMode,
    source_fields: &[String],
    present: &BTreeSet<String>,
    kind: &str,
    member: &str,
) -> Result<bool, Refused> {
    if mode != FeedMode::Patch || source_fields.is_empty() {
        return Ok(true);
    }
    let missing: Vec<&str> = source_fields
        .iter()
        .filter(|f| !set_has_str(present, f))
        .map(String::as_str)
        .collect();
    if missing.is_empty() {
        Ok(true)
    } else if missing.len() == source_fields.len() {
        Ok(false)
    } else {
        let msg = format!(
            "patch record supplied part of {kind} rule {member} but omitted source field(s): {}",
            missing.join(", ")
        );
        Err((c::INVALID_RECORD, msg).into())
    }
}

fn build_row_input(
    map: &CompiledMap,
    row: &BTreeMap<String, norn_canonical::JsonValue>,
    mode: FeedMode,
    derivation: Derivation,
) -> Result<(BTreeMap<String, Value>, BTreeSet<String>), Refused> {
    let (mut input, mut present) = (BTreeMap::new(), BTreeSet::new());
    for (field, ty) in &map.input_types {
        let raw = row.get(field);
        if raw.is_some() {
            present.insert(field.clone());
        } else if mode == FeedMode::Patch {
            if set_has_str(&map.identity_fields, field) {
                let reason =
                    "is required on patch records (identity/guard input omitted)".to_owned();
                return Err(Refused {
                    code: c::INVALID_RECORD,
                    reason: format!("field {field:?} {reason}"),
                    field: Some(Box::new(FieldRefusal {
                        field: field.clone(),
                        value: None,
                        expected: type_name(ty),
                        reason,
                    })),
                });
            }
            continue;
        }
        let val = conform(raw, ty, derivation).map_err(|reason| Refused {
            code: c::INVALID_RECORD,
            reason: format!("field {field:?} {reason}"),
            field: Some(Box::new(FieldRefusal {
                field: field.clone(),
                value: raw.map(json_text),
                expected: type_name(ty),
                reason,
            })),
        })?;
        input.insert(field.clone(), val);
    }
    Ok((input, present))
}

fn resolve_link_target(
    link: &CompiledLink,
    map: &CompiledMap,
    identity_bindings: &BTreeMap<String, IdentityBinding>,
    ctx: &Value,
) -> Result<Option<String>, EvalErr> {
    let name = link.link.as_str();
    if map
        .property_metadata
        .get(name)
        .is_some_and(|m| !m.markings.is_empty())
    {
        return Err((
            c::EVALUATION_FAILED,
            format!(
                "classified association rule {name} is unsupported until durable edge classification is available"
            ),
        ));
    }
    let mut evaluated = evaluate(&link.expression, ctx)?;
    for chunk in &link.chunks {
        let val = evaluate(chunk, ctx)?;
        if val != Value::Null {
            if evaluated != Value::Null {
                return Err((
                    c::INVALID_IDENTITY_BINDING,
                    "reviewed reference chunks overlap".into(),
                ));
            }
            evaluated = val;
        }
    }
    if let Some(refs) = &link.reviewed_refs {
        verify_reviewed_ref(name, refs, ctx, &evaluated)?;
    }
    let is_id = link.binding == LinkBindingKind::Identity;
    let req_code = if is_id {
        c::INVALID_IDENTITY_BINDING
    } else {
        c::INVALID_REQUIRED_LINK
    };
    let req_lbl = if is_id {
        "required identity link"
    } else {
        "required link"
    };
    let target_key = match evaluated {
        Value::Null if link.required => {
            return Err((req_code, format!("{req_lbl} {name} has no source key")));
        }
        Value::Null => return Ok(None),
        Value::String(k) if !exact_entitlement_value(&k) => {
            return if link.required {
                Err((
                    req_code,
                    format!("{req_lbl} {name} has invalid source key {k:?}"),
                ))
            } else {
                Ok(None)
            };
        }
        Value::String(k) => k,
        other @ (Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::Object(_)) => {
            return Err((
                c::EVALUATION_FAILED,
                format!("link rule {name} yielded {other:?}"),
            ));
        }
    };
    if !is_id {
        return Ok(Some(target_key));
    }
    if let Some(b) = identity_bindings.get(&target_key) {
        return Ok(Some(b.key.clone()));
    }
    if link.required {
        return Err((
            c::INVALID_IDENTITY_BINDING,
            format!("required identity link {name} has no binding for source key {target_key:?}"),
        ));
    }
    Ok(None)
}

fn verify_reviewed_ref(
    link_name: &str,
    refs: &ReviewedRefIndex,
    ctx: &Value,
    evaluated: &Value,
) -> Result<(), EvalErr> {
    let Value::Object(root) = ctx else {
        return Err((
            c::INVALID_IDENTITY_BINDING,
            "reference input is unavailable".into(),
        ));
    };
    let Some(Value::Object(input)) = root.get("input") else {
        return Err((
            c::INVALID_IDENTITY_BINDING,
            "reference input is unavailable".into(),
        ));
    };
    let sel_match = match &refs.selector_field {
        Some(sf) => match input.get(sf) {
            Some(Value::String(sv)) if refs.selector_values.contains(sv) => Some(Some(sv.as_str())),
            _ => None,
        },
        None => Some(None),
    };
    let (applicable, expected) = if let Some(sel_val) = sel_match {
        match input.get(&refs.field) {
            None | Some(Value::Null) => (false, None),
            Some(Value::String(v)) if v.is_empty() => (false, None),
            Some(Value::String(v)) => (
                true,
                refs.by_key
                    .get(&(sel_val.map(str::to_owned), v.clone()))
                    .map(String::as_str),
            ),
            Some(Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::Object(_)) => {
                return Err((
                    c::INVALID_IDENTITY_BINDING,
                    "canonical reference key must be text".into(),
                ));
            }
        }
    } else {
        (false, None)
    };
    let ok = match (expected, evaluated) {
        (Some(exp), Value::String(act)) => exp == act,
        (None, Value::Null) => !applicable,
        (Some(_) | None, _) => false,
    };
    if ok {
        Ok(())
    } else {
        Err((
            c::INVALID_IDENTITY_BINDING,
            format!(
                "canonical reference {link_name} has no matching reviewed exact key, or its transform differs from the reviewed binding"
            ),
        ))
    }
}

fn map_matches(map: &CompiledMap, ctx: &Value) -> Result<bool, EvalErr> {
    let Some(w) = &map.when else {
        return Ok(true);
    };
    match evaluate(w, ctx)? {
        Value::Bool(m) => Ok(m),
        other @ (Value::Null
        | Value::Number(_)
        | Value::String(_)
        | Value::Array(_)
        | Value::Object(_)) => Err((
            c::EVALUATION_FAILED,
            format!("map guard yielded {other:?}, not a boolean"),
        )),
    }
}

fn select_nested_value(
    n: &CompiledNestedProperty,
    entry: &CompiledProperty,
    parent: &BTreeMap<String, norn_canonical::JsonValue>,
    derivation: Derivation,
) -> Result<Value, EvalErr> {
    use norn_canonical::JsonValue as Json;
    let rows = match parent.get(&n.field) {
        None | Some(Json::Null) => &[][..],
        Some(Json::Array(r)) => r.as_slice(),
        Some(v) => {
            return Err((
                c::INVALID_RECORD,
                format!("nested collection {:?} is not an array: {v:?}", n.field),
            ));
        }
    };
    let max_rows = usize::try_from(ResourceLimitProfile::norn_limits_v1().slice.max_records)
        .map_err(|_e| {
            (
                c::INVALID_RECORD,
                "the configured nested-row limit does not fit the host size".into(),
            )
        })?;
    if rows.len() > max_rows {
        return Err((
            c::INVALID_RECORD,
            format!(
                "nested collection {:?} has {} rows; the slice limit is {max_rows}",
                n.field,
                rows.len()
            ),
        ));
    }
    let (mut rem, mut selected) = (DEFAULT_CORE_BUDGET, None);
    for (i, child) in rows.iter().enumerate() {
        let Json::Object(child) = child else {
            return Err((
                c::INVALID_RECORD,
                format!("nested dataset {:?} row {i} is not an object", n.dataset),
            ));
        };
        let mut input = BTreeMap::new();
        for (f, ty) in &n.input_types {
            let v = conform(child.get(f), ty, derivation).map_err(|r| {
                (
                    c::INVALID_RECORD,
                    format!("nested dataset {:?} row {i} field {f:?} {r}", n.dataset),
                )
            })?;
            input.insert(f.clone(), v);
        }
        let ctx = Value::object([("input", Value::Object(input))]);
        let pred = eval_budgeted(&n.predicate, &ctx, &mut rem)?;
        let Value::Bool(matches) = pred else {
            return Err((
                c::EVALUATION_FAILED,
                format!(
                    "nested predicate for {} yielded {pred:?}, not a boolean",
                    entry.property.as_str()
                ),
            ));
        };
        if matches && selected.replace(ctx).is_some() {
            return Err((
                c::EVALUATION_FAILED,
                format!(
                    "nested property {} matched multiple rows in {:?}.{}",
                    entry.property.as_str(),
                    n.dataset,
                    n.field
                ),
            ));
        }
    }
    let Some(ctx) = selected else {
        return if matches!(entry.target_type, Type::Optional(_)) {
            Ok(Value::Null)
        } else {
            Err((
                c::EVALUATION_FAILED,
                format!(
                    "nested property {} has no matching child row for a non-nullable target",
                    entry.property.as_str()
                ),
            ))
        };
    };
    eval_budgeted(&entry.expression, &ctx, &mut rem)
}

fn eval_budgeted(expr: &AdmittedCore, ctx: &Value, rem: &mut u64) -> Result<Value, EvalErr> {
    let (val, used) =
        eval_core_with_expr_context(expr, ctx).map_err(|f| (c::EVALUATION_FAILED, f))?;
    if used > *rem {
        *rem = 0;
        return Err((
            c::EVALUATION_FAILED,
            "nested mapping evaluation budget exhausted".into(),
        ));
    }
    *rem = rem.saturating_sub(used);
    Ok(val)
}

fn eval_lifecycle(
    lc: &CompiledLifecycleRule,
    map: &CompiledMap,
    ctx: &Value,
    prov: &impl Fn(&str, Option<&PropertyProvenance>) -> InstanceProvenance,
) -> Result<Option<ObservedLifecycleSnapshot>, EvalErr> {
    let property = lc.property.as_str();
    match evaluate(&lc.expression, ctx)? {
        Value::Null => Ok(None),
        Value::String(obs) => {
            let state = match &lc.transition_destinations {
                Some(d) => d.get(&obs).cloned().ok_or_else(|| {
                    (
                        c::EVALUATION_FAILED,
                        format!("{obs:?} is not a transition of {property}"),
                    )
                })?,
                None => obs,
            };
            Ok(Some(ObservedLifecycleSnapshot {
                property: lc.property.clone(),
                state,
                provenance: prov(property, map.property_metadata.get(property)),
            }))
        }
        other @ (Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::Object(_)) => Err((
            c::EVALUATION_FAILED,
            format!("lifecycle rule {property} yielded {other:?}"),
        )),
    }
}

fn evaluate(expr: &AdmittedCore, ctx: &Value) -> Result<Value, EvalErr> {
    eval_core_with_expr_context(expr, ctx)
        .map(|(v, _)| v)
        .map_err(|f| (c::EVALUATION_FAILED, f))
}

fn text(expr: &AdmittedCore, ctx: &Value) -> Result<String, EvalErr> {
    match evaluate(expr, ctx)? {
        Value::String(t) if !t.is_empty() => Ok(t),
        other @ (Value::Null
        | Value::Bool(_)
        | Value::Number(_)
        | Value::String(_)
        | Value::Array(_)
        | Value::Object(_)) => Err((
            c::INVALID_KEY_VALUE,
            format!(
                "{:?} yielded {other:?}, not a non-empty string",
                expr.program()
            ),
        )),
    }
}
