//! `MappingIR` checks: local well-formedness (T2) and source/model binding (T3).

mod compile;
mod compile_codec;
mod compile_lower;
mod compile_runtime;
mod entitlement;
mod entitlement_runtime;
pub mod evidence;
pub mod lens;
mod model;
mod set;
pub mod source_acl;
pub mod vendor;

use std::collections::{BTreeMap, BTreeSet};

use lens::enum_text_admitted;
use norn_expr::{EnvOptions, FieldSource, RecordKind, RecordType, Type, ZenTypeEnv};
use norn_ir::mapping::{MappingIr, NestedPropertySource, ObjectMap, SnapshotDeviationReason};
use norn_ir::source_schema::{NormalizedType, SourceSchemaIr};
use norn_ir::v2::core::{CoreProgram, Literal, Op};
use norn_ir::{DataQualityFinding, DataQualityOutcome, ObjectTypeName};

use compile::compile_mapping;
pub use compile::{
    CompiledMapping, EntitlementCoverageReport, MappedSnapshot, OBJECT_ID_FIELD, SourceDocument,
};
pub use compile_codec::{Derivation, FieldRefusal, RowRefusal};
use model::SourceIndex;
pub use model::{MappingModel, input_child_records, input_fields, input_fields_with_children};
pub use set::{
    check_mapping_artifacts, collect_mapping_coverage, compile_mapping_artifact, mapping_key,
};

use crate::property_types::error;
use crate::receipt::codes::ENVIRONMENT_UNDERIVABLE;
use crate::{Diagnostic, DiagnosticCode, DiagnosticSeverity, Span};

/// Stable `mapping.validation.*` (T2) and `mapping.model.*` (T3) codes.
pub mod codes {
    /// The document does not decode as a `MappingIR` document.
    pub const INVALID_DOCUMENT: &str = "mapping.validation.invalid_document";
    /// The mapping's provenance key `<artifactId>@<version>` is ambiguous.
    pub const INVALID_KEY: &str = "mapping.validation.invalid_key";
    /// The interface scope or the map list is empty.
    pub const EMPTY_SCOPE: &str = "mapping.validation.empty_scope";
    /// A map id is not in the member id grammar.
    pub const INVALID_ID: &str = "mapping.validation.invalid_id";
    /// Two maps share an id.
    pub const DUPLICATE_MAP: &str = "mapping.validation.duplicate_map";
    /// A map targets an interface outside the mapping's scope.
    pub const INTERFACE_OUT_OF_SCOPE: &str = "mapping.validation.interface_out_of_scope";
    /// A target member has two rules in one map.
    pub const DUPLICATE_MEMBER: &str = "mapping.validation.duplicate_member";
    /// A link joins to a map the mapping does not declare.
    pub const UNKNOWN_TARGET_MAP: &str = "mapping.validation.unknown_target_map";
    /// A rule does not compile as a ZEN Expression.
    pub const INVALID_EXPRESSION: &str = "mapping.validation.invalid_expression";
    /// A lifecycle rule's `onDelete` names no terminal state of its lifecycle.
    pub const INVALID_ON_DELETE: &str = "mapping.model.invalid_on_delete";
    /// A lifecycle rule must specify exactly one of `state` or `transition`.
    pub const LIFECYCLE_RULE_SHAPE: &str = "mapping.validation.lifecycle_rule_shape";
    /// An observed lifecycle snapshot had no unique shortest declared path.
    pub const OBSERVED_OUT_OF_BAND: &str = "mapping.runtime.observed_out_of_band";
    /// A source or target artifact reference is absent from required dependencies.
    pub const UNDECLARED_DEPENDENCY: &str = "mapping.model.undeclared_dependency";
    /// The bound source schema is not a `source_schema` artifact of the set or base.
    pub const UNRESOLVED_SOURCE: &str = "mapping.model.unresolved_source";
    /// The bound source schema's hash differs from the binding.
    pub const SOURCE_HASH_MISMATCH: &str = "mapping.model.source_hash_mismatch";
    /// A scoped interface or target interface names no `entity` artifact defining an interface.
    pub const UNKNOWN_INTERFACE: &str = "mapping.model.unknown_interface";
    /// A logical source names an undeclared dataset.
    pub const UNKNOWN_DATASET: &str = "mapping.model.unknown_dataset";
    /// A nested source is not a declared child table of its parent.
    pub const INVALID_NESTING: &str = "mapping.model.invalid_nesting";
    /// An ignored field is not a field of the map's dataset.
    pub const UNKNOWN_FIELD: &str = "mapping.model.unknown_field";
    /// A target names no `entity` artifact defining an available object type.
    pub const UNKNOWN_OBJECT_TYPE: &str = "mapping.model.unknown_object_type";
    /// A target object type does not implement its scoped interface.
    pub const INTERFACE_NOT_IMPLEMENTED: &str = "mapping.model.interface_not_implemented";
    /// A rule or gap names no property or link of the target.
    pub const UNKNOWN_MEMBER: &str = "mapping.model.unknown_member";
    /// A property rule writes a computed (read-only) property.
    pub const READ_ONLY_MEMBER: &str = "mapping.model.read_only_member";
    /// A property rule sets a lifecycle property, or a lifecycle rule names a non-lifecycle property.
    pub const LIFECYCLE_MEMBER: &str = "mapping.model.lifecycle_member";
    /// A link joins to a map whose object type the link's target does not admit.
    pub const LINK_TARGET_MISMATCH: &str = "mapping.model.link_target_mismatch";
    /// A map declares links, but `norn.ObservedLinkClaim` is missing from the set or base.
    pub const LINK_CLAIM_TYPE_MISSING: &str = "mapping.model.link_claim_type_missing";
    /// A rule does not type-check against its source and target.
    pub const EXPRESSION_TYPE: &str = "mapping.model.expression_type";
    /// A mapped property's type has no action-input encoding.
    pub const UNENCODABLE_MEMBER: &str = "mapping.model.unencodable_member";
    /// A source record does not conform to its dataset's `input` type.
    pub const INVALID_RECORD: &str = "mapping.runtime.invalid_record";
    /// A rule failed to evaluate, or yielded a value of the wrong shape.
    pub const EVALUATION_FAILED: &str = "mapping.runtime.evaluation_failed";
    /// A subject or source-record rule yielded no non-empty string.
    pub const INVALID_KEY_VALUE: &str = "mapping.runtime.invalid_key";
    /// An entitlement map id is invalid or duplicated.
    pub const INVALID_ENTITLEMENT_MAP: &str = "mapping.validation.invalid_entitlement_map";
    /// An entitlement map refers to an undeclared source dataset or field.
    pub const UNKNOWN_ENTITLEMENT_FIELD: &str = "mapping.model.unknown_entitlement_field";
    /// An entitlement join is ambiguous, malformed, or not type-compatible.
    pub const INVALID_ENTITLEMENT_JOIN: &str = "mapping.model.invalid_entitlement_join";
    /// The grantee type is not the canonical type for its grantee kind.
    pub const INVALID_ENTITLEMENT_GRANTEE: &str = "mapping.model.invalid_entitlement_grantee";
    /// The condition's link does not admit its declared linked object type.
    pub const INVALID_ENTITLEMENT_CONDITION: &str = "mapping.model.invalid_entitlement_condition";
    /// A join-dependent entitlement map does not require complete snapshots.
    pub const INCOMPLETE_ENTITLEMENT_SNAPSHOT: &str =
        "mapping.validation.incomplete_entitlement_snapshot";
    /// A required relationship has no exact target key.
    pub const INVALID_REQUIRED_LINK: &str = "mapping.validation.invalid_required_link";
    /// A principal key is not backed by an explicit reviewed binding.
    pub const INVALID_IDENTITY_BINDING: &str = "mapping.validation.invalid_identity_binding";
}

use codes as c;

pub(super) fn err(code: &'static str, msg: impl Into<String>, at: Span) -> Diagnostic {
    error(code, msg.into(), at)
}

pub(super) fn indexed_span(root: &str, index: usize, rest: &[&str]) -> Span {
    let idx = index.to_string();
    Span::from_segments([root, idx.as_str()].into_iter().chain(rest.iter().copied()))
}

fn map_at(i: usize, rest: &[&str]) -> Span {
    indexed_span("maps", i, rest)
}

fn rule_at(i: usize, list: &str, r: usize, m: &str) -> Span {
    map_at(i, &[list, &r.to_string(), m])
}

pub(super) fn set_has<T: Ord>(s: &BTreeSet<T>, v: &T) -> bool {
    s.contains(v)
}

pub(super) fn set_has_str(s: &BTreeSet<String>, v: &str) -> bool {
    s.contains(v)
}

fn slice_has(s: &[String], v: &String) -> bool {
    s.contains(v)
}

/// Report observed lifecycle findings with no unique shortest declared path.
#[must_use]
pub fn lint_observed_deviations(findings: &[DataQualityFinding]) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for f in findings {
        let DataQualityOutcome::ObservedOutOfBand {
            property,
            from,
            state,
            reason,
        } = &f.outcome
        else {
            continue;
        };
        let from = from.as_deref().unwrap_or("<initial>");
        let reason = match reason {
            SnapshotDeviationReason::NoDeclaredPath => "no_declared_path",
            SnapshotDeviationReason::AmbiguousShortestPath => "ambiguous_shortest_path",
        };
        for subj in &f.subjects {
            for lin in &f.provenance {
                let p = &lin.provenance;
                let at = p
                    .observed_at
                    .as_ref()
                    .map_or("<unspecified>", |t| t.as_str());
                out.push(Diagnostic {
                    witness: None,
                    code: DiagnosticCode::new(c::OBSERVED_OUT_OF_BAND),
                    severity: DiagnosticSeverity::Warning,
                    message: format!(
                        "the observed lifecycle snapshot from {}/{} for {}/{}.{} ({from} -> {state}) has no unique shortest declared path; mappingVersion={}, observedAt={at}, reason={reason}",
                        p.source.system,
                        p.source.record,
                        subj.object_type.as_str(),
                        subj.key,
                        property.as_str(),
                        p.mapping_version.as_str(),
                    ),
                    span: None,
                    artifact_id: None,
                    remediation: crate::RemediationHint::None,
                });
            }
        }
    }
    out
}

/// Decode a `MappingIR` document from its wire JSON and run [`check_mapping_local`].
///
/// # Errors
/// [`codes::INVALID_DOCUMENT`] when the JSON does not decode, or every local finding.
pub fn decode_mapping(value: &serde_json::Value) -> Result<MappingIr, Vec<Diagnostic>> {
    let mapping: MappingIr = serde_json::from_value(value.clone()).map_err(|e| {
        vec![err(
            c::INVALID_DOCUMENT,
            format!("the document is not a MappingIR document: {e}"),
            Span::pointer(""),
        )]
    })?;
    let findings = check_mapping_local(&mapping);
    if findings.is_empty() {
        Ok(mapping)
    } else {
        Err(findings)
    }
}

/// The per-document (T2) check of a mapping. Empty when it is valid.
#[must_use]
pub fn check_mapping_local(mapping: &MappingIr) -> Vec<Diagnostic> {
    check_mapping_with_source(mapping, None).0
}

fn check_mapping_with_source(
    mapping: &MappingIr,
    source: Option<&SourceSchemaIr>,
) -> (Vec<Diagnostic>, BTreeSet<usize>) {
    let mut out = Vec::new();
    let lens_res = source.map_or_else(
        || lens::check_local(mapping),
        |s| lens::admit(mapping, s).map(|_| ()),
    );
    if let Err(reason) = lens_res {
        out.push(err(
            c::INVALID_DOCUMENT,
            reason,
            Span::pointer("/extensions"),
        ));
    }
    out.extend(compile::validate_feed_declaration(mapping, source));
    out.extend(source_acl::check(mapping, source));
    for (empty, m) in [
        (mapping.interfaces.is_empty(), "interfaces"),
        (mapping.maps.is_empty(), "maps"),
    ] {
        if empty {
            out.push(err(
                c::EMPTY_SCOPE,
                format!("{m} must not be empty"),
                Span::from_segments([m]),
            ));
        }
    }
    let ids: BTreeSet<&str> = mapping.maps.iter().map(|m| m.id.as_str()).collect();
    let ifaces: BTreeSet<&str> = mapping.interfaces.iter().map(String::as_str).collect();
    let mut reviewed: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for r in evidence::read_evidence(mapping)
        .ok()
        .flatten()
        .into_iter()
        .flat_map(|e| e.reviewed_references)
    {
        reviewed.entry(r.dataset).or_default().insert(r.link);
    }
    let (mut seen, mut bad_exprs) = (BTreeSet::new(), BTreeSet::new());
    for (i, map) in mapping.maps.iter().enumerate() {
        if !member_id(&map.id) {
            let msg = format!("map id {:?} is not a member id (`[a-z][a-z0-9_]*`)", map.id);
            out.push(err(c::INVALID_ID, msg, map_at(i, &["id"])));
        } else if !seen.insert(map.id.as_str()) {
            let msg = format!("map id {:?} is declared twice", map.id);
            out.push(err(c::DUPLICATE_MAP, msg, map_at(i, &["id"])));
        }
        if !set_has(&ifaces, &map.target.interface.as_str()) {
            let msg = format!(
                "map {:?} targets interface artifact {:?}, which is not in the mapping's interfaces",
                map.id, map.target.interface
            );
            out.push(err(
                c::INTERFACE_OUT_OF_SCOPE,
                msg,
                map_at(i, &["target", "interface"]),
            ));
        }
        check_map_members(map, i, &ids, reviewed.get(&map.source.dataset), &mut out);
        check_map_expressions(map, i, &mut bad_exprs, &mut out);
    }
    entitlement::check_local(mapping, &mut out);
    (out, bad_exprs)
}

fn check_map_members(
    map: &ObjectMap,
    i: usize,
    ids: &BTreeSet<&str>,
    reviewed_links: Option<&BTreeSet<String>>,
    out: &mut Vec<Diagnostic>,
) {
    let mut members = BTreeMap::new();
    let mut claim = |member: &str, list: &'static str, r: usize, field: &str| {
        let dup = members.insert(member.to_owned(), list).is_some_and(|prev| {
            !(list == "links"
                && prev == "links"
                && reviewed_links.is_some_and(|s| set_has_str(s, member)))
        });
        if dup {
            let msg = format!("map {:?} has two rules for member {member:?}", map.id);
            out.push(err(c::DUPLICATE_MEMBER, msg, rule_at(i, list, r, field)));
        }
    };
    for (r, e) in map.properties.iter().enumerate() {
        claim(e.property.as_str(), "properties", r, "property");
    }
    for (r, e) in map.links.iter().enumerate() {
        claim(e.link.as_str(), "links", r, "link");
    }
    for (r, e) in map.lifecycles.iter().enumerate() {
        claim(e.property.as_str(), "lifecycles", r, "property");
    }
    for (r, e) in map.gaps.iter().enumerate() {
        claim(&e.member, "gaps", r, "member");
    }
    for (r, l) in map.links.iter().enumerate() {
        if l.target_map.is_some() == l.identity_binding
            || l.target_map.as_deref().is_some_and(|t| !set_has(ids, &t))
        {
            let msg = format!(
                "link {} must name exactly one declared target map or identity binding",
                l.link.as_str()
            );
            out.push(err(
                c::UNKNOWN_TARGET_MAP,
                msg,
                rule_at(i, "links", r, "targetMap"),
            ));
        }
    }
    for (r, lc) in map.lifecycles.iter().enumerate() {
        if lc.state.is_some() == lc.transition.is_some() {
            let msg = format!(
                "map {:?} lifecycle {} must specify exactly one of state or transition",
                map.id,
                lc.property.as_str()
            );
            out.push(err(
                c::LIFECYCLE_RULE_SHAPE,
                msg,
                rule_at(i, "lifecycles", r, "state"),
            ));
        }
    }
}

fn check_map_expressions(
    map: &ObjectMap,
    i: usize,
    bad_exprs: &mut BTreeSet<usize>,
    out: &mut Vec<Diagnostic>,
) {
    let mut admit = |prog: &CoreProgram, at: Span| {
        if let Err(f) = crate::core_expr::admit_mapping_program(prog, None) {
            bad_exprs.insert(std::ptr::from_ref(prog).addr());
            out.push(err(
                c::INVALID_EXPRESSION,
                format!("mapping program does not admit: {f}"),
                at,
            ));
        }
    };
    if let Some(w) = &map.when {
        admit(w, map_at(i, &["when"]));
    }
    admit(&map.subject, map_at(i, &["subject"]));
    admit(&map.source_record, map_at(i, &["sourceRecord"]));
    for (r, e) in map.properties.iter().enumerate() {
        admit(&e.value, rule_at(i, "properties", r, "value"));
    }
    for (r, e) in map.properties.iter().enumerate() {
        if let Some(n) = &e.nested {
            admit(
                &n.predicate,
                map_at(i, &["properties", &r.to_string(), "nested", "where"]),
            );
        }
    }
    for (r, e) in map.links.iter().enumerate() {
        admit(&e.key, rule_at(i, "links", r, "key"));
    }
    for (r, e) in map.lifecycles.iter().enumerate() {
        if let Some(s) = &e.state {
            admit(s, rule_at(i, "lifecycles", r, "state"));
        }
        if let Some(t) = &e.transition {
            admit(t, rule_at(i, "lifecycles", r, "transition"));
        }
    }
}

/// The full check of a mapping against its `SourceSchemaIR` and [`MappingModel`] (T2 + T3).
#[must_use]
pub fn check_mapping(
    mapping: &MappingIr,
    source: &SourceSchemaIr,
    model: &MappingModel,
) -> Vec<Diagnostic> {
    check_mapping_indexed(mapping, source, &SourceIndex::new(source), model)
}

fn check_mapping_indexed(
    mapping: &MappingIr,
    source: &SourceSchemaIr,
    src_idx: &SourceIndex<'_>,
    model: &MappingModel,
) -> Vec<Diagnostic> {
    let (mut out, bad_exprs) = check_mapping_with_source(mapping, Some(source));
    out.extend(vendor::check_vendor_mapping(mapping, source));
    let ref_check = evidence::read_evidence(mapping).and_then(|ev| {
        ev.map_or(Ok(()), |ev| {
            evidence::validate_reviewed_reference_maps(mapping, &ev, source)
        })
    });
    if let Err(reason) = ref_check {
        out.push(err(
            c::INVALID_DOCUMENT,
            reason,
            Span::pointer("/extensions"),
        ));
    }
    crate::source_schema::check_source_identity(source, &mut out);
    for (i, iface) in mapping.interfaces.iter().enumerate() {
        if model.interface_of(iface).is_none() {
            let msg = format!("{iface:?} is not an entity artifact defining an interface");
            out.push(err(
                c::UNKNOWN_INTERFACE,
                msg,
                indexed_span("interfaces", i, &[]),
            ));
        }
    }
    let maps_by_id: BTreeMap<&str, &ObjectMap> =
        mapping.maps.iter().map(|m| (m.id.as_str(), m)).collect();
    for (i, map) in mapping.maps.iter().enumerate() {
        check_map(&maps_by_id, map, i, src_idx, model, &bad_exprs, &mut out);
    }
    let claim = norn_ir::mapping::OBSERVED_LINK_CLAIM_TYPE;
    if model.entity_artifact(claim).is_none()
        && let Some((i, map)) = mapping
            .maps
            .iter()
            .enumerate()
            .find(|(_, m)| !m.links.is_empty())
    {
        let msg = format!(
            "map {:?} declares links, but {claim} is not an object type of the set or the base",
            map.id
        );
        out.push(err(c::LINK_CLAIM_TYPE_MISSING, msg, map_at(i, &["links"])));
    }
    entitlement::check_model(mapping, source, src_idx, model, &mut out);
    out
}

fn check_map_source(
    map: &ObjectMap,
    i: usize,
    src_idx: &SourceIndex<'_>,
    out: &mut Vec<Diagnostic>,
) -> Option<BTreeMap<String, Type>> {
    let ds = map.source.dataset.as_str();
    let Some(base_fields) = src_idx.input_fields(ds) else {
        let msg = format!("dataset {ds:?} is not declared by the source schema");
        out.push(err(
            c::UNKNOWN_DATASET,
            msg,
            map_at(i, &["source", "dataset"]),
        ));
        return None;
    };
    if let Some(n) = &map.source.nested_in
        && !src_idx.has_parent_child(ds, &n.dataset, &n.field)
    {
        let msg = format!(
            "dataset {ds:?} is not the child collection {:?} a parent_child constraint declares on {:?}",
            n.field, n.dataset
        );
        out.push(err(
            c::INVALID_NESTING,
            msg,
            map_at(i, &["source", "nestedIn"]),
        ));
    }
    for (r, ign) in map.ignored_fields.iter().enumerate() {
        if !base_fields.contains_key(&ign.field) {
            let msg = format!("dataset {ds:?} has no field {:?}", ign.field);
            out.push(err(
                c::UNKNOWN_FIELD,
                msg,
                rule_at(i, "ignoredFields", r, "field"),
            ));
        }
    }
    Some(base_fields)
}

fn check_map(
    maps_by_id: &BTreeMap<&str, &ObjectMap>,
    map: &ObjectMap,
    i: usize,
    src_idx: &SourceIndex<'_>,
    model: &MappingModel,
    bad_exprs: &BTreeSet<usize>,
    out: &mut Vec<Diagnostic>,
) {
    let Some(base_fields) = check_map_source(map, i, src_idx, out) else {
        return;
    };
    let Some((obj, record)) = target_record(map, i, model, out) else {
        return;
    };
    let ds = map.source.dataset.as_str();
    let fields = src_idx
        .input_fields_with_children(ds)
        .unwrap_or(base_fields);
    let env = match ZenTypeEnv::input_only_with_records(
        src_idx.input_child_records(ds),
        fields,
        EnvOptions::default(),
    ) {
        Ok(env) => env,
        Err(r) => {
            let msg = format!("map {:?} cannot bind its input: {r}", map.id);
            out.push(err(ENVIRONMENT_UNDERIVABLE, msg, map_at(i, &["source"])));
            return;
        }
    };
    let kt = if map.when.is_some() {
        Type::text().optional()
    } else {
        Type::text()
    };
    let ctx = MapCheckCtx {
        i,
        ds,
        src_idx,
        model,
        object_type: obj.as_str(),
        record,
        env: &env,
        bad_exprs,
    };
    if let Some(w) = &map.when {
        ctx.typed(w, &Type::Bool, &env, map_at(i, &["when"]), out);
    }
    ctx.typed(&map.subject, &kt, &env, map_at(i, &["subject"]), out);
    ctx.typed(
        &map.source_record,
        &kt,
        &env,
        map_at(i, &["sourceRecord"]),
        out,
    );
    for (r, e) in map.properties.iter().enumerate() {
        check_property(e, r, &ctx, out);
    }
    check_links(maps_by_id, map, &ctx, out);
    check_lifecycles_and_gaps(map, &ctx, out);
}

struct MapCheckCtx<'a> {
    i: usize,
    ds: &'a str,
    src_idx: &'a SourceIndex<'a>,
    model: &'a MappingModel,
    object_type: &'a str,
    record: &'a RecordType,
    env: &'a ZenTypeEnv,
    bad_exprs: &'a BTreeSet<usize>,
}

impl MapCheckCtx<'_> {
    fn typed(
        &self,
        prog: &CoreProgram,
        exp: &Type,
        env: &ZenTypeEnv,
        at: Span,
        out: &mut Vec<Diagnostic>,
    ) {
        if set_has(self.bad_exprs, &std::ptr::from_ref(prog).addr()) {
            return;
        }
        if prog.params.is_empty()
            && let [b] = prog.body.lets.as_slice()
            && b.id == prog.body.result
            && let Op::Const { value } = &b.op
            && let Type::Optional(inner) = exp
        {
            match (value, inner.as_ref()) {
                (Literal::None, _) => return,
                (Literal::Text(t), Type::Enum { values }) if values.iter().any(|v| v == t) => {
                    return;
                }
                _ => {}
            }
        }
        if let Err(f) = crate::core_expr::admit_mapping_program(prog, Some((env, exp))) {
            out.push(err(c::EXPRESSION_TYPE, f.message, at));
        }
    }
}

fn check_property(
    e: &norn_ir::mapping::PropertyMap,
    r: usize,
    cx: &MapCheckCtx<'_>,
    out: &mut Vec<Diagnostic>,
) {
    let (prop, at) = (
        e.property.as_str(),
        rule_at(cx.i, "properties", r, "property"),
    );
    match cx.record.fields.get(prop).map(|f| (&f.source, f)) {
        Some((FieldSource::Property { read_only: false }, field)) => {
            if cx.model.transitions(cx.object_type, prop).is_some() {
                let msg = format!(
                    "{prop} of {} has a lifecycle; map it with a lifecycle rule, never a set",
                    cx.object_type
                );
                out.push(err(c::LIFECYCLE_MEMBER, msg, at));
                return;
            }
            let val_at = rule_at(cx.i, "properties", r, "value");
            if let Some(n) = &e.nested {
                if let Some(ch_env) = nested_property_env(n, cx.ds, cx.i, r, cx.src_idx, out) {
                    let pred_at = map_at(cx.i, &["properties", &r.to_string(), "nested", "where"]);
                    cx.typed(&n.predicate, &Type::Bool, &ch_env, pred_at, out);
                    cx.typed(&e.value, &field.ty, &ch_env, val_at, out);
                }
            } else if !enum_text_admitted(&e.value, cx.env, &field.ty) {
                cx.typed(&e.value, &field.ty, cx.env, val_at, out);
            }
        }
        Some((FieldSource::Property { read_only: true }, _)) => {
            let msg = format!("{prop} of {} is computed and read-only", cx.object_type);
            out.push(err(c::READ_ONLY_MEMBER, msg, at));
        }
        _ => {
            let msg = format!("{} has no property {prop:?}", cx.object_type);
            out.push(err(c::UNKNOWN_MEMBER, msg, at));
        }
    }
}

fn nested_property_env(
    n: &NestedPropertySource,
    parent: &str,
    i: usize,
    r: usize,
    src: &SourceIndex<'_>,
    out: &mut Vec<Diagnostic>,
) -> Option<ZenTypeEnv> {
    let (is, rs) = (i.to_string(), r.to_string());
    let at = |t: &[&str]| {
        Span::from_segments(
            ["maps", &is, "properties", &rs, "nested"]
                .into_iter()
                .chain(t.iter().copied()),
        )
    };
    if !src.has_parent_child(&n.dataset, parent, &n.field) {
        let msg = format!(
            "dataset {:?} is not the child collection {:?} a parent_child constraint declares on {parent:?}",
            n.dataset, n.field
        );
        out.push(err(c::INVALID_NESTING, msg, at(&[])));
        return None;
    }
    if !src.has_dataset(parent) {
        let msg = format!("parent dataset {parent:?} is not declared by the source schema");
        out.push(err(c::UNKNOWN_DATASET, msg, at(&["dataset"])));
        return None;
    }
    let Some(pf) = src.field(parent, &n.field) else {
        let msg = format!(
            "parent dataset {parent:?} has no collection field {:?}",
            n.field
        );
        out.push(err(c::UNKNOWN_FIELD, msg, at(&["field"])));
        return None;
    };
    if pf.type_candidate.normalized != NormalizedType::Json {
        let msg = format!(
            "parent collection field {:?} on {parent:?} must have JSON type",
            n.field
        );
        out.push(err(c::INVALID_NESTING, msg, at(&["field"])));
        return None;
    }
    let Some(fields) = src.input_fields(&n.dataset) else {
        let msg = format!(
            "dataset {:?} is not declared by the source schema",
            n.dataset
        );
        out.push(err(c::UNKNOWN_DATASET, msg, at(&["dataset"])));
        return None;
    };
    ZenTypeEnv::input_only(fields, EnvOptions::default())
        .map_err(|reason| {
            let msg = format!("nested property map cannot bind child input: {reason}");
            out.push(err(ENVIRONMENT_UNDERIVABLE, msg, at(&[])));
        })
        .ok()
}

fn check_links(
    maps_by_id: &BTreeMap<&str, &ObjectMap>,
    map: &ObjectMap,
    cx: &MapCheckCtx<'_>,
    out: &mut Vec<Diagnostic>,
) {
    let opt = Type::text().optional();
    for (r, e) in map.links.iter().enumerate() {
        let link = e.link.as_str();
        let Some(lt) = cx
            .record
            .fields
            .get(link)
            .filter(|f| matches!(f.source, FieldSource::Link { .. }))
            .and_then(|f| record_name(&f.ty))
        else {
            let msg = format!("{} has no link {link:?}", cx.object_type);
            out.push(err(
                c::UNKNOWN_MEMBER,
                msg,
                rule_at(cx.i, "links", r, "link"),
            ));
            continue;
        };
        let produced = e
            .target_map
            .as_deref()
            .and_then(|tm| {
                cx.model
                    .object_type_of(&maps_by_id.get(tm)?.target.entity)
                    .map(ObjectTypeName::as_str)
            })
            .or_else(|| e.identity_binding.then_some("party.Person"));
        if let Some(p) = produced
            && !cx.model.admits(lt, p)
        {
            let msg = format!(
                "link {link} of {} targets {lt}, which does not admit {p}",
                cx.object_type
            );
            out.push(err(
                c::LINK_TARGET_MISMATCH,
                msg,
                rule_at(cx.i, "links", r, "targetMap"),
            ));
        }
        cx.typed(&e.key, &opt, cx.env, rule_at(cx.i, "links", r, "key"), out);
    }
}

fn check_lifecycles_and_gaps(map: &ObjectMap, cx: &MapCheckCtx<'_>, out: &mut Vec<Diagnostic>) {
    for (r, e) in map.lifecycles.iter().enumerate() {
        let prop = e.property.as_str();
        let Some(trs) = cx.model.transitions(cx.object_type, prop) else {
            let msg = format!("{prop} of {} has no lifecycle", cx.object_type);
            out.push(err(
                c::LIFECYCLE_MEMBER,
                msg,
                rule_at(cx.i, "lifecycles", r, "property"),
            ));
            continue;
        };
        match (&e.state, &e.transition) {
            (Some(s), None) => {
                let st = cx
                    .model
                    .lifecycle_states(cx.object_type, prop)
                    .unwrap_or_default();
                let exp = Type::enumeration(st.iter().cloned()).optional();
                cx.typed(
                    s,
                    &exp,
                    cx.env,
                    rule_at(cx.i, "lifecycles", r, "state"),
                    out,
                );
            }
            (None, Some(t)) => {
                let exp = Type::enumeration(trs.iter().cloned()).optional();
                cx.typed(
                    t,
                    &exp,
                    cx.env,
                    rule_at(cx.i, "lifecycles", r, "transition"),
                    out,
                );
            }
            _ => {}
        }
        if let Some(state) = &e.on_delete {
            let term = cx
                .model
                .lifecycle_terminal(cx.object_type, prop)
                .unwrap_or_default();
            if !slice_has(term, state) {
                let msg = format!(
                    "onDelete {state:?} of {prop} is not a terminal state of {}'s lifecycle ({term:?})",
                    cx.object_type
                );
                out.push(err(
                    c::INVALID_ON_DELETE,
                    msg,
                    rule_at(cx.i, "lifecycles", r, "onDelete"),
                ));
            }
        }
    }
    for (r, gap) in map.gaps.iter().enumerate() {
        let ok = cx.record.fields.get(gap.member.as_str()).is_some_and(|f| {
            matches!(
                f.source,
                FieldSource::Property { .. } | FieldSource::Link { .. }
            )
        });
        if !ok {
            let msg = format!(
                "{} has no property or link {:?}",
                cx.object_type, gap.member
            );
            out.push(err(
                c::UNKNOWN_MEMBER,
                msg,
                rule_at(cx.i, "gaps", r, "member"),
            ));
        }
    }
}

fn target_record<'m>(
    map: &ObjectMap,
    i: usize,
    model: &'m MappingModel,
    out: &mut Vec<Diagnostic>,
) -> Option<(&'m ObjectTypeName, &'m RecordType)> {
    let ent = map.target.entity.as_str();
    let Some((obj, rec)) = model.object_type_of(ent).and_then(|n| {
        model
            .env()
            .record(n.as_str())
            .filter(|r| r.kind == RecordKind::Object)
            .map(|r| (n, r))
    }) else {
        let msg = format!("{ent:?} is not an entity artifact defining an available object type");
        out.push(err(
            c::UNKNOWN_OBJECT_TYPE,
            msg,
            map_at(i, &["target", "entity"]),
        ));
        return None;
    };
    if !model
        .interface_of(&map.target.interface)
        .is_some_and(|iface| model.implements(obj.as_str(), iface))
    {
        let msg = format!(
            "{} does not implement the interface artifact {:?}",
            obj.as_str(),
            map.target.interface
        );
        out.push(err(
            c::INTERFACE_NOT_IMPLEMENTED,
            msg,
            map_at(i, &["target", "interface"]),
        ));
    }
    Some((obj, rec))
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "foreign non-exhaustive Type"
)]
pub(super) fn record_name(ty: &Type) -> Option<&str> {
    match ty {
        Type::Record(name) => Some(name.as_str()),
        Type::Optional(inner) | Type::List(inner) => record_name(inner),
        _ => None,
    }
}

pub(super) fn exact_entitlement_value(value: &str) -> bool {
    !crate::source_schema::source_identity_has_control_chars(value) && {
        let v = value.trim();
        !v.is_empty() && v != "*"
    }
}

pub(super) fn member_id(id: &str) -> bool {
    let mut chars = id.chars();
    chars.next().is_some_and(|first| first.is_ascii_lowercase())
        && chars.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_')
}
