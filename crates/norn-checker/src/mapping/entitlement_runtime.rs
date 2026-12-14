//! Complete-snapshot entitlement indexing, joins, and row reconciliation.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::entitlement::{
    Entitlement, EntitlementCondition, EntitlementGrantee, EntitlementSource, ObjectRef,
};
use norn_ir::mapping::{
    ActionInvocation, EntitlementConditionMap, EntitlementGranteeKind, EntitlementJoinCardinality,
    EntitlementJoinMode, MappedDelete, MappedRecord,
};
use norn_ir::provenance::{InstanceProvenance, MappingVersion, SourceRecordRef, UtcTimestamp};
use norn_ir::{IrVersion01, ObjectTypeName, PropertyId, RuntimeObject, RuntimeValue};
use serde_json::json;
use sha2::{Digest, Sha256};

use super::compile::{CompiledMapping, MappedSnapshot, OBJECT_ID_FIELD, SourceDocument};
use super::compile_codec::{Derivation, conform_runtime};
use super::entitlement::{
    CompiledEntitlementMap, JoinIndexSpec, MAX_EVIDENCE_VALUE_BYTES, eval_pred, eval_scope,
};
use super::{codes as c, err, exact_entitlement_value, set_has_str};
use crate::{Diagnostic, Span};

const MAX_COMPARISONS: usize = 100_000;
const MAX_DOCS: usize = 100_000;
const MAX_INDEX_ENTRIES: usize = 100_000;
const MAX_ROWS: usize = 4_096;

#[derive(Default)]
struct JoinBudget {
    comparisons: usize,
    index_entries: usize,
    rows: usize,
}

impl JoinBudget {
    fn bump(count: &mut usize, max: usize, msg: &'static str) -> Result<(), String> {
        if *count >= max {
            return Err(format!("{msg} ({max})"));
        }
        *count = count.saturating_add(1);
        Ok(())
    }

    fn cmp(&mut self) -> Result<(), String> {
        Self::bump(
            &mut self.comparisons,
            MAX_COMPARISONS,
            "complete permission snapshot exceeded the shared entitlement join comparison budget",
        )
    }

    fn idx(&mut self) -> Result<(), String> {
        Self::bump(
            &mut self.index_entries,
            MAX_INDEX_ENTRIES,
            "complete permission snapshot exceeded the shared entitlement join-key index entry budget",
        )
    }

    fn row(&mut self) -> Result<(), String> {
        Self::bump(
            &mut self.rows,
            MAX_ROWS,
            "complete permission snapshot exceeded the per-map entitlement intermediate-row budget",
        )
    }
}

struct IndexedDocs<'a, 'm> {
    by_dataset: BTreeMap<&'a str, Vec<&'a SourceDocument>>,
    by_join_key: BTreeMap<&'m JoinIndexSpec, BTreeMap<Vec<&'a str>, Vec<&'a SourceDocument>>>,
}

fn index_docs<'a, 'm>(
    docs: &'a [SourceDocument],
    maps: &'m [CompiledEntitlementMap],
    budget: &mut JoinBudget,
) -> Result<IndexedDocs<'a, 'm>, Box<Diagnostic>> {
    let fail = |msg| Box::new(err(c::EVALUATION_FAILED, msg, Span::pointer("/documents")));
    if docs.len() > MAX_DOCS {
        return Err(fail(format!(
            "complete permission snapshot exceeded the entitlement input document budget ({MAX_DOCS})"
        )));
    }
    let mut by_dataset: BTreeMap<&str, Vec<&SourceDocument>> = BTreeMap::new();
    for d in docs {
        by_dataset.entry(d.dataset.as_str()).or_default().push(d);
    }
    let specs: BTreeSet<&JoinIndexSpec> = maps
        .iter()
        .filter(|m| !m.observe_action.is_empty())
        .flat_map(|m| m.joins.iter().map(|j| &j.index_spec))
        .collect();
    let mut by_join_key = BTreeMap::new();
    for spec in specs {
        let mut indexed: BTreeMap<Vec<&str>, Vec<&SourceDocument>> = BTreeMap::new();
        for &doc in by_dataset.get(spec.dataset.as_str()).into_iter().flatten() {
            let Some(key) = index_key(doc, spec).map_err(fail)? else {
                continue;
            };
            budget.idx().map_err(fail)?;
            indexed.entry(key).or_default().push(doc);
        }
        by_join_key.insert(spec, indexed);
    }
    Ok(IndexedDocs {
        by_dataset,
        by_join_key,
    })
}

fn record_str<'a>(record: &'a norn_canonical::JsonValue, field: &str) -> Option<&'a str> {
    let norn_canonical::JsonValue::Object(fields) = record else {
        return None;
    };
    match fields.get(field)? {
        norn_canonical::JsonValue::String(s) => Some(s.as_str()),
        norn_canonical::JsonValue::Null
        | norn_canonical::JsonValue::Bool(_)
        | norn_canonical::JsonValue::Number(_)
        | norn_canonical::JsonValue::Array(_)
        | norn_canonical::JsonValue::Object(_) => None,
    }
}

fn index_key<'a>(
    doc: &'a SourceDocument,
    spec: &JoinIndexSpec,
) -> Result<Option<Vec<&'a str>>, String> {
    let mut key = Vec::with_capacity(spec.fields.len());
    let mut absent_nullable = false;
    for f in &spec.fields {
        if let Some(v) = record_str(&doc.record, f) {
            key.push(v);
            continue;
        }
        let is_null = matches!(
            &doc.record,
            norn_canonical::JsonValue::Object(m) if matches!(m.get(f), None | Some(norn_canonical::JsonValue::Null))
        );
        if is_null && set_has_str(&spec.nullable_fields, f) {
            absent_nullable = true;
            continue;
        }
        return Err(format!(
            "source dataset {:?} has a malformed text entitlement join key {f:?}",
            spec.dataset
        ));
    }
    Ok((!absent_nullable).then_some(key))
}

fn row_str<'a>(
    row: &BTreeMap<&str, &'a SourceDocument>,
    alias: &str,
    field: &str,
) -> Result<&'a str, String> {
    let doc = row
        .get(alias)
        .ok_or_else(|| format!("joined alias {alias:?} is unavailable"))?;
    record_str(&doc.record, field)
        .ok_or_else(|| format!("{alias}.{field} is missing or is not text"))
}

fn entitlement_rows<'a, 'm>(
    map: &'m CompiledEntitlementMap,
    docs: &IndexedDocs<'a, 'm>,
    budget: &mut JoinBudget,
) -> Result<Vec<BTreeMap<&'m str, &'a SourceDocument>>, String> {
    let mut rows = Vec::new();
    for &doc in docs
        .by_dataset
        .get(map.spec.source.dataset.as_str())
        .into_iter()
        .flatten()
    {
        budget.row()?;
        rows.push(BTreeMap::from([(map.spec.source_alias.as_str(), doc)]));
    }
    for join in &map.joins {
        let table = docs.by_join_key.get(&join.index_spec);
        let mut next = Vec::new();
        for row in rows {
            let key: Option<Vec<&'a str>> = join
                .raw
                .on
                .iter()
                .map(|k| row_str(&row, &k.left.alias, &k.left.field).ok())
                .collect();
            let cands = key
                .and_then(|k| table?.get(&k))
                .map_or(&[][..], Vec::as_slice);
            if join.raw.mode == EntitlementJoinMode::Anti {
                if cands.is_empty() {
                    budget.row()?;
                    next.push(row);
                } else {
                    budget.cmp()?;
                }
            } else if join.raw.cardinality == EntitlementJoinCardinality::AtMostOne {
                let (mut matching, mut ambiguous) = (None, false);
                for &cand in cands {
                    budget.cmp()?;
                    if matching.replace(cand).is_some() {
                        ambiguous = true;
                        break;
                    }
                }
                if !ambiguous && let Some(cand) = matching {
                    budget.row()?;
                    let mut joined = row;
                    joined.insert(join.raw.alias.as_str(), cand);
                    next.push(joined);
                }
            } else {
                for &cand in cands {
                    budget.cmp()?;
                    budget.row()?;
                    let mut joined = row.clone();
                    joined.insert(join.raw.alias.as_str(), cand);
                    next.push(joined);
                }
            }
        }
        rows = next;
    }
    Ok(rows)
}

fn validate_snapshot_inputs(
    compiled: &CompiledMapping,
    maps: &[CompiledEntitlementMap],
    complete: &BTreeSet<String>,
    prior: &BTreeMap<String, BTreeSet<String>>,
) -> Result<(), Vec<Diagnostic>> {
    let mut findings = Vec::new();
    for map in maps.iter().filter(|m| !m.observe_action.is_empty()) {
        if !map.required_snapshot.is_subset(complete) {
            let missing: Vec<_> = map
                .required_snapshot
                .difference(complete)
                .cloned()
                .collect();
            let msg = format!(
                "entitlement map {:?} needs complete datasets {missing:?}",
                map.spec.id
            );
            findings.push(err(
                c::INCOMPLETE_ENTITLEMENT_SNAPSHOT,
                msg,
                Span::pointer("/entitlements"),
            ));
        }
    }
    if !findings.is_empty() {
        return Err(findings);
    }
    for (map_id, keys) in prior {
        for key in keys {
            if compiled.owned_entitlement_map_id(key).as_deref() != Some(map_id.as_str()) {
                let msg = format!(
                    "snapshot key {key:?} is outside mapping-owned prefix for map {map_id:?}"
                );
                findings.push(err(
                    c::INVALID_ENTITLEMENT_MAP,
                    msg,
                    Span::pointer("/entitlements"),
                ));
            }
        }
    }
    if findings.is_empty() {
        Ok(())
    } else {
        Err(findings)
    }
}

fn is_in_current(current: Option<&BTreeSet<String>>, key: &str) -> bool {
    current.is_some_and(|s| s.contains(key))
}

pub(super) fn apply_complete_snapshot(
    compiled: &CompiledMapping,
    maps: &[CompiledEntitlementMap],
    documents: &[SourceDocument],
    complete_datasets: &BTreeSet<String>,
    previously_owned: &BTreeMap<String, BTreeSet<String>>,
    recorded_at: &UtcTimestamp,
) -> Result<MappedSnapshot, Vec<Diagnostic>> {
    validate_snapshot_inputs(compiled, maps, complete_datasets, previously_owned)?;
    let mut budget = JoinBudget::default();
    let doc_index = index_docs(documents, maps, &mut budget).map_err(|f| vec![*f])?;
    let (mut ent_records, mut failures) = (Vec::new(), Vec::new());
    let mut current_by_map: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for map in maps.iter().filter(|m| !m.observe_action.is_empty()) {
        budget.rows = 0;
        let rows = match entitlement_rows(map, &doc_index, &mut budget) {
            Ok(rows) => rows,
            Err(msg) => {
                let text = format!("entitlement map {:?}: {msg}", map.spec.id);
                failures.push(err(c::EVALUATION_FAILED, text, Span::pointer("/documents")));
                break;
            }
        };
        for row in rows {
            match apply_row(compiled, map, &row, recorded_at) {
                Ok(Some(rec)) => {
                    if current_by_map
                        .entry(map.spec.id.as_str())
                        .or_default()
                        .insert(rec.key.clone())
                    {
                        ent_records.push(rec);
                    } else {
                        let msg = format!(
                            "entitlement map {:?} generated duplicate identity {:?}",
                            map.spec.id, rec.key
                        );
                        failures.push(err(
                            c::INVALID_ENTITLEMENT_MAP,
                            msg,
                            Span::pointer("/documents"),
                        ));
                    }
                }
                Ok(None) => {}
                Err(msg) => {
                    let text = format!("entitlement map {:?}: {msg}", map.spec.id);
                    failures.push(err(c::EVALUATION_FAILED, text, Span::pointer("/documents")));
                }
            }
        }
    }
    if !failures.is_empty() {
        return Err(failures);
    }
    let mut records = compiled.apply(documents, recorded_at)?;
    records.extend(ent_records);
    let mut deletes = Vec::new();
    for (map_id, prior_keys) in previously_owned {
        let cur = current_by_map.get(map_id.as_str());
        for key in prior_keys {
            if !is_in_current(cur, key) {
                deletes.push(MappedDelete {
                    map: map_id.clone(),
                    object_type: ObjectTypeName("core.Entitlement".to_owned()),
                    key: key.clone(),
                    lifecycle_snapshots: Vec::new(),
                    provenance: make_prov(
                        compiled,
                        format!("complete-snapshot/{map_id}"),
                        format!("{map_id}.reconcile"),
                        None,
                        recorded_at,
                    ),
                });
            }
        }
    }
    Ok(MappedSnapshot { records, deletes })
}

fn make_prov(
    compiled: &CompiledMapping,
    record: String,
    transform: String,
    observed_at: Option<UtcTimestamp>,
    recorded_at: &UtcTimestamp,
) -> InstanceProvenance {
    InstanceProvenance {
        source: SourceRecordRef::new(compiled.source_system().to_owned(), record),
        mapping_version: MappingVersion(compiled.key().to_owned()),
        transform: Some(transform),
        observed_at,
        recorded_at: recorded_at.clone(),
        source_fields: Vec::new(),
        markings: Vec::new(),
        upstream: Vec::new(),
    }
}

#[derive(Clone, Copy)]
enum ProvPart {
    Record,
    Version,
}

fn resolve_grantee(
    compiled: &CompiledMapping,
    map: &CompiledEntitlementMap,
    row: &BTreeMap<&str, &SourceDocument>,
) -> Option<EntitlementGrantee> {
    let raw = row_str(
        row,
        &map.spec.grantee.key.alias,
        &map.spec.grantee.key.field,
    )
    .ok()?;
    if !exact_entitlement_value(raw) {
        return None;
    }
    match map.spec.grantee.kind {
        EntitlementGranteeKind::Role => Some(EntitlementGrantee::Role {
            object_type: map.spec.grantee.object_type.clone(),
            key: raw.to_owned(),
        }),
        EntitlementGranteeKind::Group => Some(EntitlementGrantee::Group {
            object_type: map.spec.grantee.object_type.clone(),
            key: raw.to_owned(),
        }),
        EntitlementGranteeKind::Principal => {
            let b = compiled.identity_binding(raw)?;
            Some(EntitlementGrantee::Principal {
                object_type: b.object_type.clone(),
                key: b.key.clone(),
            })
        }
    }
}

fn resolve_condition(
    condition: &EntitlementConditionMap,
    row: &BTreeMap<&str, &SourceDocument>,
) -> Option<EntitlementCondition> {
    match condition {
        EntitlementConditionMap::None => Some(EntitlementCondition::None),
        EntitlementConditionMap::OwnerOnly { link } => {
            Some(EntitlementCondition::OwnerOnly { link: link.clone() })
        }
        EntitlementConditionMap::LinkedRecord {
            link,
            target_type,
            target_key,
        } => {
            let k = row_str(row, &target_key.alias, &target_key.field).ok()?;
            exact_entitlement_value(k).then(|| EntitlementCondition::LinkedRecord {
                link: link.clone(),
                target: ObjectRef {
                    object_type: target_type.clone(),
                    key: k.to_owned(),
                },
            })
        }
    }
}

fn build_entitlement(
    compiled: &CompiledMapping,
    map: &CompiledEntitlementMap,
    row: &BTreeMap<&str, &SourceDocument>,
) -> Result<Option<(String, String, Entitlement)>, String> {
    let ctx = row_context(map, row)?;
    for expr in &map.eligibility {
        if !eval_pred(expr, &ctx)? {
            return Ok(None);
        }
    }
    let Some(grantee) = resolve_grantee(compiled, map, row) else {
        return Ok(None);
    };
    let key_prefix = format!(
        "{}:{}:{}:",
        compiled.artifact_id(),
        map.spec.id,
        compiled.source_digest()
    );
    let overhead = key_prefix
        .len()
        .max(map.spec.source.dataset.len().saturating_add(1));
    let max_rec = MAX_EVIDENCE_VALUE_BYTES.saturating_sub(overhead);
    let Some(src_rec) = source_identity(map, row, ProvPart::Record, max_rec)? else {
        return Ok(None);
    };
    let Some(src_ver) = source_identity(map, row, ProvPart::Version, MAX_EVIDENCE_VALUE_BYTES)?
    else {
        return Ok(None);
    };
    let mut actions = BTreeSet::new();
    for (a, cond) in &map.actions {
        if eval_pred(cond, &ctx)? {
            actions.insert(a.clone());
        }
    }
    if actions.is_empty() {
        return Ok(None);
    }
    let mut scope_attributes = BTreeMap::new();
    for (attr, expr) in &map.scope_attributes {
        let v = eval_scope(expr, &ctx)?;
        if !exact_entitlement_value(&v) {
            return Ok(None);
        }
        scope_attributes.insert(attr.clone(), v);
    }
    let Some(condition) = resolve_condition(&map.spec.condition, row) else {
        return Ok(None);
    };
    let id = format!("{key_prefix}{src_rec}");
    let ent = Entitlement {
        entitlement_version: IrVersion01::V0_1,
        id: id.clone(),
        grantee,
        target_type: map.spec.target_type.clone(),
        actions: actions.into_iter().collect(),
        scope_attributes,
        condition,
        source: EntitlementSource {
            system: compiled.source_system().to_owned(),
            record_id: src_rec.clone(),
            version: src_ver,
        },
        status: map.spec.status,
    };
    Ok(Some((id, src_rec, ent)))
}

fn apply_row(
    compiled: &CompiledMapping,
    map: &CompiledEntitlementMap,
    row: &BTreeMap<&str, &SourceDocument>,
    recorded_at: &UtcTimestamp,
) -> Result<Option<MappedRecord>, String> {
    let Some((id, src_rec, ent)) = build_entitlement(compiled, map, row)? else {
        return Ok(None);
    };
    let mut val = serde_json::to_value(&ent).map_err(|e| e.to_string())?;
    if let serde_json::Value::Object(obj) = &mut val {
        obj.entry("scope_attributes").or_insert_with(|| json!({}));
    }
    let RuntimeValue::Object(mut input) =
        RuntimeValue::from_json(val).map_err(|e| e.to_string())?
    else {
        return Err("the canonical entitlement did not encode as an object".into());
    };
    input.insert(OBJECT_ID_FIELD.to_owned(), RuntimeValue::String(id.clone()));
    let observed_at = row
        .get(map.spec.source_alias.as_str())
        .and_then(|d| d.observed_at.clone());
    let rec_ref = format!("{}/{src_rec}", map.spec.source.dataset);
    let prov = |m: &str| {
        make_prov(
            compiled,
            rec_ref.clone(),
            format!("{}.{m}", map.spec.id),
            observed_at.clone(),
            recorded_at,
        )
    };
    let property_provenance = [
        "entitlement_version",
        "id",
        "grantee",
        "target_type",
        "actions",
        "scope_attributes",
        "condition",
        "source",
        "status",
    ]
    .into_iter()
    .map(|p| (PropertyId(p.to_owned()), prov(p)))
    .collect();
    Ok(Some(MappedRecord {
        map: map.spec.id.clone(),
        object_type: ObjectTypeName("core.Entitlement".to_owned()),
        key: id,
        invocations: vec![ActionInvocation {
            action_id: map.observe_action.clone(),
            input,
        }],
        lifecycle_snapshots: Vec::new(),
        links: Vec::new(),
        cleared_links: Vec::new(),
        field_patches: BTreeMap::new(),
        property_provenance,
        provenance: prov("id"),
    }))
}

fn row_context(
    map: &CompiledEntitlementMap,
    row: &BTreeMap<&str, &SourceDocument>,
) -> Result<RuntimeObject, String> {
    let mut input = BTreeMap::new();
    for (alias, fields) in &map.alias_types {
        let doc = row
            .get(alias.as_str())
            .ok_or_else(|| format!("joined alias {alias:?} is unavailable"))?;
        let norn_canonical::JsonValue::Object(values) = &doc.record else {
            return Err(format!("joined alias {alias:?} is not a record object"));
        };
        for (field, ty) in fields {
            let v = conform_runtime(values.get(field), ty, Derivation::V2)
                .map_err(|r| format!("field {alias}.{field} {r}"))?;
            input.insert(format!("{alias}_{field}"), v);
        }
    }
    Ok(input)
}

fn source_identity(
    map: &CompiledEntitlementMap,
    row: &BTreeMap<&str, &SourceDocument>,
    part: ProvPart,
    max_bytes: usize,
) -> Result<Option<String>, String> {
    let base_field = match part {
        ProvPart::Record => &map.spec.source_record,
        ProvPart::Version => &map.spec.source_version,
    };
    let Ok(base) = row_str(row, &map.spec.source_alias, base_field) else {
        return Ok(None);
    };
    if base.is_empty() {
        return Ok(None);
    }
    let mut parts = vec![(map.spec.source.dataset.as_str(), base)];
    for j in map
        .joins
        .iter()
        .filter(|j| j.raw.mode == EntitlementJoinMode::Inner)
    {
        let field = match part {
            ProvPart::Record => j.raw.record_id.as_deref(),
            ProvPart::Version => j.raw.version.as_deref(),
        }
        .ok_or_else(|| format!("inner join {:?} lacks provenance fields", j.raw.alias))?;
        let Ok(v) = row_str(row, &j.raw.alias, field) else {
            return Ok(None);
        };
        if v.is_empty() {
            return Ok(None);
        }
        parts.push((j.raw.dataset.as_str(), v));
    }
    let canonical = norn_ir::canonical::canonical_json_of(&parts).map_err(|e| e.to_string())?;
    let suffix = format!("~{:x}", Sha256::digest(canonical));
    let visible = format!("{}={base}", map.spec.source.dataset);
    let Some(budget) = max_bytes.checked_sub(suffix.len()) else {
        return Ok(None);
    };
    let mut end = visible.len().min(budget);
    while !visible.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    Ok(Some(format!(
        "{}{suffix}",
        visible.get(..end).unwrap_or_default()
    )))
}
