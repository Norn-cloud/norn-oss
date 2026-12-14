//! Entitlement Core admission, validation, and lowering.

use std::collections::{BTreeMap, BTreeSet};

use norn_core::{Abs, AdmittedCore, EvalExit, ValidatedInputs, Value, eval};
use norn_expr::{FieldSource, RecordType, Type};
use norn_ir::mapping::{
    EntitlementConditionMap, EntitlementCoverageStatus, EntitlementGranteeKind, EntitlementJoin,
    EntitlementJoinMode, EntitlementMap, IdentityBinding, MappingIr,
};
use norn_ir::source_schema::SourceSchemaIr;
use norn_ir::v2::{core::CoreProgram, ty::CoreType};
use norn_ir::{ActionRoot, ArtifactEnvelope, ObjectTypeName, RuntimeObject};
use serde_json::json;

use super::compile::{
    ANY_JSON_SCHEMA, EntitlementCoverageReport, OBJECT_ID_FIELD, build_action_root,
};
use super::{
    MappingModel, SourceIndex, codes as c, err, exact_entitlement_value, indexed_span, member_id,
    record_name, set_has,
};
use crate::{Diagnostic, Span};

pub(super) const MAX_EVIDENCE_VALUE_BYTES: usize = 1_024;

#[derive(Clone, Copy)]
pub(super) enum Output {
    Predicate,
    Scope,
}

fn compatible(source: &Type, read: &CoreType) -> bool {
    if let (Type::Optional(f), CoreType::Option { inner }) = (source, read) {
        return compatible(f, inner);
    }
    matches!(
        (source, read),
        (Type::Bool, CoreType::Bool)
            | (Type::Text { .. }, CoreType::Text { .. })
            | (Type::Date, CoreType::Date)
    ) || matches!(
        (source, read),
        (Type::Integer, CoreType::Int(r)) if r.lo == i64::MIN && r.hi == i64::MAX
    ) || matches!(
        (source, read),
        (Type::Enum { values }, CoreType::Enum { values: a }) if values.iter().eq(a.iter())
    )
}

pub(super) fn admit_core(
    program: &CoreProgram,
    output: Output,
    fields: Option<&BTreeMap<String, Type>>,
) -> Result<AdmittedCore, String> {
    let core = crate::lifecycle_guard::admit_snapshot(program)?;
    if let Some(fields) = fields {
        for (path, ty) in core.read_types() {
            let f = path.property.as_str();
            if !fields.get(f).is_some_and(|s| compatible(s, ty)) {
                return Err(format!(
                    "undeclared, unsupported or mistyped entitlement read self.{f}"
                ));
            }
        }
    }
    match output {
        Output::Predicate if core.range() != &Abs::Bool => {
            Err("entitlement predicate must return Boolean".into())
        }
        Output::Scope if !matches!(core.range(), Abs::Text { .. }) => {
            Err("entitlement scope must return text".into())
        }
        Output::Predicate | Output::Scope => Ok(core),
    }
}

fn eval_core(core: &AdmittedCore, row: &RuntimeObject) -> Result<Value, String> {
    let mut reads = BTreeMap::new();
    for (path, ty) in core.read_types() {
        let f = path.property.as_str();
        let raw = row
            .get(f)
            .ok_or_else(|| format!("missing joined field {f}"))?;
        let val = norn_core::persisted::core(ty, raw)
            .ok_or_else(|| format!("invalid entitlement value for {f}"))?;
        if let Some(v) = val.into_snapshot_read() {
            reads.insert(path.clone(), v);
        }
    }
    let inputs = ValidatedInputs::new(core, Vec::new(), reads).map_err(|e| e.to_string())?;
    match eval(core, &inputs).map_err(|e| e.to_string())?.exit {
        EvalExit::Value(v) => Ok(v),
        EvalExit::Trap(site) => Err(format!("entitlement trap at {site:?}")),
        EvalExit::OutOfFuel => Err("entitlement fuel exhausted".into()),
    }
}

pub(super) fn eval_pred(core: &AdmittedCore, row: &RuntimeObject) -> Result<bool, String> {
    match eval_core(core, row)? {
        Value::Bool(v) => Ok(v),
        Value::Int(_)
        | Value::Dec(_)
        | Value::Text(_)
        | Value::Date(_)
        | Value::Instant(_)
        | Value::Duration(_)
        | Value::None
        | Value::Some(_)
        | Value::List(_)
        | Value::Record(_)
        | Value::Json(_) => Err("expected entitlement predicate".into()),
    }
}

pub(super) fn eval_scope(core: &AdmittedCore, row: &RuntimeObject) -> Result<String, String> {
    match eval_core(core, row)? {
        Value::Text(v) => Ok(v),
        Value::Bool(_)
        | Value::Int(_)
        | Value::Dec(_)
        | Value::Date(_)
        | Value::Instant(_)
        | Value::Duration(_)
        | Value::None
        | Value::Some(_)
        | Value::List(_)
        | Value::Record(_)
        | Value::Json(_) => Err("expected entitlement scope".into()),
    }
}

fn at(i: usize, rest: &[&str]) -> Span {
    indexed_span("entitlements", i, rest)
}

pub(super) fn expressions(map: &EntitlementMap, i: usize) -> Vec<(&CoreProgram, Output, Span)> {
    let mut out = Vec::new();
    for (r, e) in map.eligibility.iter().enumerate() {
        out.push((
            e,
            Output::Predicate,
            at(i, &["eligibility", &r.to_string()]),
        ));
    }
    for (r, a) in map.actions.iter().enumerate() {
        out.push((
            &a.when,
            Output::Predicate,
            at(i, &["actions", &r.to_string(), "when"]),
        ));
    }
    for (attr, e) in &map.scope_attributes {
        out.push((e, Output::Scope, at(i, &["scopeAttributes", attr])));
    }
    out
}

fn missing_join_dataset(joins: &[EntitlementJoin], req: &BTreeSet<&str>) -> bool {
    joins.iter().any(|j| !req.contains(j.dataset.as_str()))
}

pub(super) fn check_local(mapping: &MappingIr, out: &mut Vec<Diagnostic>) {
    let mut ids = BTreeSet::new();
    for (i, map) in mapping.entitlements.iter().enumerate() {
        let mut emit = |code, msg: String, p: &[&str]| out.push(err(code, msg, at(i, p)));
        if !member_id(&map.id) || !ids.insert(map.id.as_str()) {
            let msg = format!("entitlement map id {:?} is invalid or duplicated", map.id);
            emit(c::INVALID_ENTITLEMENT_MAP, msg, &[]);
        }
        if !member_id(&map.source_alias) {
            let msg = format!("sourceAlias {:?} is not a member id", map.source_alias);
            emit(c::INVALID_ENTITLEMENT_MAP, msg, &["sourceAlias"]);
        }
        match (map.coverage.status, map.actions.is_empty()) {
            (EntitlementCoverageStatus::Missing, false) => emit(
                c::INVALID_ENTITLEMENT_MAP,
                "a Missing coverage entry is declarative only and cannot declare granting actions"
                    .into(),
                &["actions"],
            ),
            (EntitlementCoverageStatus::Exact | EntitlementCoverageStatus::Narrowed, true) => emit(
                c::INVALID_ENTITLEMENT_MAP,
                "an emitting entitlement map must declare at least one granting action".into(),
                &["actions"],
            ),
            _ => {}
        }
        let mut aliases = BTreeSet::from([map.source_alias.as_str()]);
        for (ji, j) in map.joins.iter().enumerate() {
            let inner = j.mode == EntitlementJoinMode::Inner;
            let bad = !member_id(&j.alias)
                || (inner && !aliases.insert(j.alias.as_str()))
                || j.on.is_empty()
                || (inner && (j.record_id.is_none() || j.version.is_none()))
                || (!inner && (j.record_id.is_some() || j.version.is_some()));
            if bad {
                let msg = format!(
                    "join {:?} has an invalid alias, key, or provenance shape",
                    j.alias
                );
                emit(
                    c::INVALID_ENTITLEMENT_JOIN,
                    msg,
                    &["joins", &ji.to_string()],
                );
            }
        }
        let req: BTreeSet<&str> = map.required_snapshot.iter().map(String::as_str).collect();
        if !set_has(&req, &map.source.dataset.as_str()) || missing_join_dataset(&map.joins, &req) {
            emit(
                c::INCOMPLETE_ENTITLEMENT_SNAPSHOT,
                "every entitlement source and join dataset must be in requiredSnapshot".into(),
                &["requiredSnapshot"],
            );
        }
        for (expr, output, loc) in expressions(map, i) {
            if let Err(r) = admit_core(expr, output, None) {
                out.push(err(
                    c::INVALID_EXPRESSION,
                    format!("invalid entitlement program: {r}"),
                    loc,
                ));
            }
        }
    }
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "foreign non-exhaustive Type"
)]
fn is_text_type(ty: &Type) -> bool {
    match ty {
        Type::Optional(i) => is_text_type(i),
        Type::Text { .. } => true,
        _ => false,
    }
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "foreign non-exhaustive Type"
)]
fn projected_string_ok(ty: &Type) -> bool {
    match ty {
        Type::Optional(i) => projected_string_ok(i),
        Type::Text { .. }
        | Type::Timestamp { .. }
        | Type::Date
        | Type::Duration
        | Type::Enum { .. } => true,
        _ => false,
    }
}

pub(super) fn check_model(
    mapping: &MappingIr,
    source: &SourceSchemaIr,
    src_idx: &SourceIndex<'_>,
    model: &MappingModel,
    out: &mut Vec<Diagnostic>,
) {
    let mut keys = BTreeSet::new();
    for (i, b) in mapping.identity_bindings.iter().enumerate() {
        let ok = exact_entitlement_value(&b.source_key)
            && exact_entitlement_value(&b.key)
            && b.key.len() <= norn_ir::identifier_limits::MAX_OBJECT_KEY_BYTES
            && !b.evidence.trim().is_empty()
            && b.object_type.as_str() == "party.Person"
            && keys.insert(b.source_key.as_str());
        if !ok {
            let msg = "identity binding needs a unique exact source key, a party.Person reference, and review evidence";
            out.push(err(
                c::INVALID_IDENTITY_BINDING,
                msg,
                indexed_span("identityBindings", i, &[]),
            ));
        }
    }
    for (i, map) in mapping.entitlements.iter().enumerate() {
        check_one(
            map,
            i,
            source,
            src_idx,
            model,
            &mapping.identity_bindings,
            out,
        );
    }
}

fn check_one(
    map: &EntitlementMap,
    i: usize,
    source: &SourceSchemaIr,
    src_idx: &SourceIndex<'_>,
    model: &MappingModel,
    bindings: &[IdentityBinding],
    out: &mut Vec<Diagnostic>,
) {
    if map.coverage.status != EntitlementCoverageStatus::Missing
        && (!exact_entitlement_value(&source.source.system)
            || source.source.system.len() > MAX_EVIDENCE_VALUE_BYTES)
    {
        let msg =
            "an emitting entitlement map requires an exact source system of at most 1024 bytes";
        out.push(err(c::INVALID_ENTITLEMENT_MAP, msg, at(i, &["source"])));
    }
    for ds in &map.required_snapshot {
        if !src_idx.has_dataset(ds) {
            let msg =
                format!("required snapshot dataset {ds:?} is not declared by the source schema");
            out.push(err(c::UNKNOWN_DATASET, msg, at(i, &["requiredSnapshot"])));
        }
    }
    if map.source.nested_in.is_some() {
        let msg = "nested entitlement sources are unsupported; complete snapshots must supply direct source dataset rows";
        out.push(err(
            c::INVALID_ENTITLEMENT_MAP,
            msg,
            at(i, &["source", "nestedIn"]),
        ));
    }
    let (datasets, fields) = check_joins_and_fields(map, i, src_idx, out);
    if !src_idx.has_dataset(&map.source.dataset) {
        let msg = format!(
            "dataset {:?} is not declared by the source schema",
            map.source.dataset
        );
        out.push(err(c::UNKNOWN_DATASET, msg, at(i, &["source", "dataset"])));
        return;
    }
    for (f, lbl) in [
        (&map.source_record, "sourceRecord"),
        (&map.source_version, "sourceVersion"),
    ] {
        if !src_idx
            .field_type(&map.source.dataset, f)
            .is_some_and(|t| is_text_type(&t))
        {
            let msg = format!(
                "primary dataset {:?} has no text field {f:?}",
                map.source.dataset
            );
            out.push(err(c::UNKNOWN_ENTITLEMENT_FIELD, msg, at(i, &[lbl])));
        }
    }
    let linked = match &map.condition {
        EntitlementConditionMap::LinkedRecord { target_key, .. } => Some(target_key),
        EntitlementConditionMap::None | EntitlementConditionMap::OwnerOnly { .. } => None,
    };
    for p in std::iter::once(&map.grantee.key).chain(linked) {
        let ok = datasets
            .get(p.alias.as_str())
            .and_then(|ds| src_idx.field_type(ds, &p.field))
            .is_some_and(|t| is_text_type(&t));
        if !ok {
            let msg = format!(
                "field path {}.{} does not name a bound text field",
                p.alias, p.field
            );
            out.push(err(
                c::UNKNOWN_ENTITLEMENT_FIELD,
                msg,
                at(i, &["grantee", "key"]),
            ));
        }
    }
    check_target_and_rules(map, i, &fields, model, bindings, out);
}

fn add_alias_fields(
    src_idx: &SourceIndex<'_>,
    alias: &str,
    ds: &str,
    fields: &mut BTreeMap<String, Type>,
    span: Span,
    out: &mut Vec<Diagnostic>,
) {
    let Some(sf) = src_idx.input_fields(ds) else {
        let msg = format!("dataset {ds:?} is not declared by the source schema");
        out.push(err(c::UNKNOWN_DATASET, msg, span));
        return;
    };
    for (f, ty) in sf {
        let flat = format!("{alias}_{f}");
        if fields.insert(flat.clone(), ty).is_some() {
            let msg = format!("flattened alias field {flat:?} is ambiguous");
            out.push(err(c::INVALID_ENTITLEMENT_MAP, msg, span.clone()));
        }
    }
}

fn check_joins_and_fields<'a>(
    map: &'a EntitlementMap,
    i: usize,
    src_idx: &SourceIndex<'_>,
    out: &mut Vec<Diagnostic>,
) -> (BTreeMap<&'a str, &'a str>, BTreeMap<String, Type>) {
    let mut datasets = BTreeMap::from([(map.source_alias.as_str(), map.source.dataset.as_str())]);
    let mut seen = BTreeSet::from([map.source_alias.as_str()]);
    let mut fields = BTreeMap::new();
    add_alias_fields(
        src_idx,
        &map.source_alias,
        &map.source.dataset,
        &mut fields,
        at(i, &["source"]),
        out,
    );
    for (ji, j) in map.joins.iter().enumerate() {
        let js = ji.to_string();
        let jat = at(i, &["joins", &js]);
        if !seen.insert(j.alias.as_str()) {
            let msg = format!("join alias {:?} is duplicated", j.alias);
            out.push(err(c::INVALID_ENTITLEMENT_JOIN, msg, jat.clone()));
        }
        if !src_idx.has_dataset(&j.dataset) {
            let msg = format!(
                "dataset {:?} is not declared by the source schema",
                j.dataset
            );
            out.push(err(c::UNKNOWN_DATASET, msg, jat));
            continue;
        }
        for (ki, k) in j.on.iter().enumerate() {
            let l_ok = datasets
                .get(k.left.alias.as_str())
                .and_then(|ds| src_idx.field_type(ds, &k.left.field))
                .is_some_and(|t| is_text_type(&t));
            let r_ok = src_idx
                .field_type(&j.dataset, &k.right)
                .is_some_and(|t| is_text_type(&t));
            if !l_ok || !r_ok {
                let msg = format!(
                    "join key {}.{} must be a declared nullable or required text field, and the right side {:?} must also be text",
                    k.left.alias, k.left.field, k.right
                );
                out.push(err(
                    c::INVALID_ENTITLEMENT_JOIN,
                    msg,
                    at(i, &["joins", &js, "on", &ki.to_string()]),
                ));
            }
        }
        if j.mode == EntitlementJoinMode::Inner {
            add_alias_fields(src_idx, &j.alias, &j.dataset, &mut fields, jat.clone(), out);
            datasets.insert(j.alias.as_str(), j.dataset.as_str());
            let prov_ok = |f: Option<&str>| {
                f.is_some_and(|n| {
                    src_idx
                        .field_type(&j.dataset, n)
                        .is_some_and(|t| is_text_type(&t))
                })
            };
            if !prov_ok(j.record_id.as_deref()) || !prov_ok(j.version.as_deref()) {
                out.push(err(
                    c::UNKNOWN_ENTITLEMENT_FIELD,
                    "inner join provenance fields must be declared text fields",
                    jat,
                ));
            }
        }
    }
    (datasets, fields)
}

fn check_target_and_rules(
    map: &EntitlementMap,
    i: usize,
    fields: &BTreeMap<String, Type>,
    model: &MappingModel,
    bindings: &[IdentityBinding],
    out: &mut Vec<Diagnostic>,
) {
    let tn = map.target_type.as_str();
    let Some(rec) = model.env().record(tn) else {
        let msg = format!("target type {tn:?} is not in the checked entity model");
        out.push(err(c::UNKNOWN_OBJECT_TYPE, msg, at(i, &["targetType"])));
        return;
    };
    if model.entity_artifact(tn).is_none() {
        let msg = format!("target type {tn:?} has no entity artifact");
        out.push(err(c::UNKNOWN_OBJECT_TYPE, msg, at(i, &["targetType"])));
    }
    let req_gt = match map.grantee.kind {
        EntitlementGranteeKind::Role => "identity.Role",
        EntitlementGranteeKind::Group => "identity.Group",
        EntitlementGranteeKind::Principal => "party.Person",
    };
    if map.grantee.object_type.as_str() != req_gt
        || model
            .entity_artifact(map.grantee.object_type.as_str())
            .is_none()
    {
        let msg = format!("{:?} grantees must reference {req_gt}", map.grantee.kind);
        out.push(err(
            c::INVALID_ENTITLEMENT_GRANTEE,
            msg,
            at(i, &["grantee", "objectType"]),
        ));
    }
    if map.grantee.kind == EntitlementGranteeKind::Principal
        && bindings.iter().any(|b| b.object_type.as_str() != req_gt)
    {
        out.push(err(
            c::INVALID_IDENTITY_BINDING,
            "principal bindings must resolve to party.Person",
            at(i, &["grantee"]),
        ));
    }
    let cond_link = match &map.condition {
        EntitlementConditionMap::None => None,
        EntitlementConditionMap::OwnerOnly { link } => Some((link, "party.Person")),
        EntitlementConditionMap::LinkedRecord {
            link, target_type, ..
        } => Some((link, target_type.as_str())),
    };
    if let Some((link, exp)) = cond_link {
        let act = rec
            .fields
            .get(link.as_str())
            .filter(|f| matches!(f.source, FieldSource::Link { .. }))
            .and_then(|f| record_name(&f.ty));
        if act.is_none_or(|a| !model.admits(a, exp)) {
            let msg = format!(
                "condition link {} must admit the required target type {exp:?}",
                link.as_str()
            );
            out.push(err(
                c::INVALID_ENTITLEMENT_CONDITION,
                msg,
                at(i, &["condition", "link"]),
            ));
        }
    }
    check_rules(map, i, fields, tn, rec, out);
}

fn check_rules(
    map: &EntitlementMap,
    i: usize,
    fields: &BTreeMap<String, Type>,
    tn: &str,
    rec: &RecordType,
    out: &mut Vec<Diagnostic>,
) {
    for (prog, output, loc) in expressions(map, i) {
        if let Err(reason) = admit_core(prog, output, Some(fields)) {
            out.push(err(c::EXPRESSION_TYPE, reason, loc));
        }
    }
    for (ai, a) in map.actions.iter().enumerate() {
        if a.action.is_empty() || !a.action.split('.').all(member_id) {
            let msg = format!(
                "action id {:?} is not an exact dotted action identifier",
                a.action
            );
            out.push(err(
                c::INVALID_ENTITLEMENT_MAP,
                msg,
                at(i, &["actions", &ai.to_string(), "action"]),
            ));
        }
    }
    for attr in map.scope_attributes.keys() {
        if !member_id(attr) {
            let msg = format!("scope attribute {attr:?} is not a member id");
            out.push(err(
                c::INVALID_ENTITLEMENT_MAP,
                msg,
                at(i, &["scopeAttributes", attr]),
            ));
        }
        let ok = rec.fields.get(attr).is_some_and(|f| {
            matches!(f.source, FieldSource::Property { .. }) && projected_string_ok(&f.ty)
        });
        if !ok {
            let msg =
                format!("scope attribute {attr:?} must name a projected text property of {tn:?}");
            out.push(err(
                c::INVALID_ENTITLEMENT_MAP,
                msg,
                at(i, &["scopeAttributes", attr]),
            ));
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct CompiledEntitlementMap {
    pub(super) spec: EntitlementMap,
    pub(super) joins: Vec<CompiledEntitlementJoin>,
    pub(super) required_snapshot: BTreeSet<String>,
    pub(super) eligibility: Vec<AdmittedCore>,
    pub(super) actions: Vec<(String, AdmittedCore)>,
    pub(super) scope_attributes: BTreeMap<String, AdmittedCore>,
    pub(super) alias_types: BTreeMap<String, BTreeMap<String, Type>>,
    pub(super) observe_action: String,
}

#[derive(Debug, Clone)]
pub(super) struct CompiledEntitlementJoin {
    pub(super) raw: EntitlementJoin,
    pub(super) index_spec: JoinIndexSpec,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct JoinIndexSpec {
    pub(super) dataset: String,
    pub(super) fields: Vec<String>,
    pub(super) nullable_fields: BTreeSet<String>,
}

type JoinCompileOut = (
    Vec<CompiledEntitlementJoin>,
    BTreeMap<String, BTreeMap<String, Type>>,
    BTreeMap<String, Type>,
);

fn compile_joins_and_fields(
    map: &EntitlementMap,
    src_idx: &SourceIndex<'_>,
    fail: &impl Fn() -> Box<Diagnostic>,
) -> Result<JoinCompileOut, Box<Diagnostic>> {
    let mut alias_types = BTreeMap::from([(
        map.source_alias.clone(),
        src_idx.input_fields(&map.source.dataset).ok_or_else(fail)?,
    )]);
    let mut joins = Vec::with_capacity(map.joins.len());
    for j in &map.joins {
        let nullable_fields =
            j.on.iter()
                .filter(|k| {
                    src_idx
                        .field(&j.dataset, &k.right)
                        .is_some_and(|f| f.required != Some(true))
                })
                .map(|k| k.right.clone())
                .collect();
        let index_spec = JoinIndexSpec {
            dataset: j.dataset.clone(),
            fields: j.on.iter().map(|k| k.right.clone()).collect(),
            nullable_fields,
        };
        joins.push(CompiledEntitlementJoin {
            raw: j.clone(),
            index_spec,
        });
        if j.mode == EntitlementJoinMode::Inner {
            alias_types.insert(
                j.alias.clone(),
                src_idx.input_fields(&j.dataset).ok_or_else(fail)?,
            );
        }
    }
    let mut fields = BTreeMap::new();
    for (alias, members) in &alias_types {
        for (f, ty) in members {
            if fields.insert(format!("{alias}_{f}"), ty.clone()).is_some() {
                return Err(fail());
            }
        }
    }
    Ok((joins, alias_types, fields))
}

pub(super) fn compile(
    artifact: &ArtifactEnvelope,
    map: &EntitlementMap,
    index: usize,
    src_idx: &SourceIndex<'_>,
    model: &MappingModel,
) -> Result<
    (
        CompiledEntitlementMap,
        Option<ActionRoot>,
        EntitlementCoverageReport,
    ),
    Box<Diagnostic>,
> {
    let span = || at(index, &[]);
    let fail = || {
        Box::new(err(
            c::INVALID_ENTITLEMENT_MAP,
            format!("entitlement map {:?} cannot be compiled", map.id),
            span(),
        ))
    };
    let target_type = model
        .object_type_of("core.Entitlement.entity")
        .ok_or_else(fail)?
        .clone();
    let entity = model
        .entity_artifact(target_type.as_str())
        .ok_or_else(fail)?;
    let (joins, alias_types, fields) = compile_joins_and_fields(map, src_idx, &fail)?;
    let admit = |prog: &CoreProgram, out| {
        admit_core(prog, out, Some(&fields)).map_err(|f| {
            Box::new(err(
                c::INVALID_EXPRESSION,
                format!("entitlement program does not compile: {f}"),
                span(),
            ))
        })
    };
    let eligibility = map
        .eligibility
        .iter()
        .map(|p| admit(p, Output::Predicate))
        .collect::<Result<Vec<_>, _>>()?;
    let actions = map
        .actions
        .iter()
        .map(|a| Ok((a.action.clone(), admit(&a.when, Output::Predicate)?)))
        .collect::<Result<Vec<_>, Box<Diagnostic>>>()?;
    let scope_attributes = map
        .scope_attributes
        .iter()
        .map(|(k, p)| Ok((k.clone(), admit(p, Output::Scope)?)))
        .collect::<Result<BTreeMap<_, _>, Box<Diagnostic>>>()?;
    let action_id = format!("{}.{}.observe", artifact.artifact_id, map.id);
    let action = if map.coverage.status == EntitlementCoverageStatus::Missing {
        None
    } else {
        Some(
            entitlement_action_root(&action_id, &target_type, entity).map_err(|r| {
                Box::new(err(
                    c::UNENCODABLE_MEMBER,
                    format!("entitlement observe action does not encode: {r}"),
                    span(),
                ))
            })?,
        )
    };
    let cov = EntitlementCoverageReport {
        map: map.id.clone(),
        target_type: map.target_type.clone(),
        status: map.coverage.status,
        reason: map.coverage.reason.clone(),
    };
    let compiled = CompiledEntitlementMap {
        spec: map.clone(),
        joins,
        required_snapshot: map.required_snapshot.iter().cloned().collect(),
        eligibility,
        actions,
        scope_attributes,
        alias_types,
        observe_action: if action.is_some() {
            action_id
        } else {
            String::new()
        },
    };
    Ok((compiled, action, cov))
}

fn entitlement_action_root(
    action_id: &str,
    object_type: &ObjectTypeName,
    entity: (&str, &str),
) -> Result<ActionRoot, String> {
    let any = json!({ "type": ANY_JSON_SCHEMA });
    let props = json!({
        OBJECT_ID_FIELD: { "type": "string" },
        "entitlement_version": { "type": "string" },
        "id": { "type": "string" },
        "grantee": any,
        "target_type": { "type": "string" },
        "actions": { "type": "array", "items": { "type": "string" } },
        "scope_attributes": any,
        "condition": any,
        "source": {
            "type": "object",
            "properties": { "system": { "type": "string" }, "recordId": { "type": "string" }, "version": { "type": "string" } },
            "required": ["system", "recordId", "version"],
            "additionalProperties": false
        },
        "status": { "type": "string" }
    });
    let req = json!([
        OBJECT_ID_FIELD,
        "entitlement_version",
        "id",
        "grantee",
        "target_type",
        "actions",
        "scope_attributes",
        "condition",
        "source",
        "status"
    ]);
    let ty = object_type.as_str();
    build_action_root(
        action_id,
        "Import Norn entitlement",
        "Upsert one canonical entitlement row observed in a complete source snapshot (MappingIR).",
        &props,
        &req,
        &json!({ "kind": "upsert_input_object", "objectIdField": OBJECT_ID_FIELD, "objectKind": ty, "entityArtifactId": entity.0, "entityArtifactVersion": entity.1 }),
        &json!([{ "entityKind": ty, "change": "created" }, { "entityKind": ty, "change": "modified" }]),
    )
}

pub(super) fn owned_map_id(artifact_id: &str, source_digest: &str, key: &str) -> Option<String> {
    let tail = key.strip_prefix(artifact_id)?.strip_prefix(':')?;
    let (map_id, rest) = tail.split_once(':')?;
    if !member_id(map_id) {
        return None;
    }
    let (digest, src_rec) = rest.split_once(':')?;
    (!src_rec.is_empty() && digest == source_digest).then(|| map_id.to_owned())
}

pub(super) fn delete_is_unsafe(maps: &[CompiledEntitlementMap], dataset: &str) -> bool {
    maps.iter().any(|m| {
        m.spec.source.dataset == dataset || m.joins.iter().any(|j| j.raw.dataset == dataset)
    })
}
