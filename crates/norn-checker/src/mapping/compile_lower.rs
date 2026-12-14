//! Object-map lowering: properties, links, lifecycles, provenance metadata, actions, and coverage.

use std::collections::{BTreeMap, BTreeSet};

use norn_core::AdmittedCore;
use norn_expr::{FieldSource, Type};
use norn_ir::feed::FeedDeclaration;
use norn_ir::mapping::{MappingIr, NestedPropertySource, ObjectMap};
use norn_ir::mapping_evidence::ReviewedReference;
use norn_ir::v2::core::CoreProgram;
use norn_ir::{ActionRoot, ArtifactEnvelope, LinkId, MarkingId, ObjectTypeName, PropertyId};
use serde_json::json;

use super::compile::{
    ANY_JSON_SCHEMA, CompiledLifecycleRule, CompiledLink, CompiledMap, CompiledNestedProperty,
    CompiledProperty, LinkBindingKind, OBJECT_ID_FIELD, PropertyProvenance, ReviewedRefIndex,
    build_action_root,
};
use super::{MappingModel, SourceIndex, codes as c, err, set_has_str};
use crate::core_expr::{ProgramReads, admit_mapping_program, program_reads};
use crate::lint::coverage::{
    IgnoredSourceField, MappingCoverage, MemberCoverage, MemberRef, MemberStatus, SourceRef,
};
use crate::{Diagnostic, Span};

pub(super) struct MapCompileCtx<'a> {
    pub(super) artifact: &'a ArtifactEnvelope,
    pub(super) mapping: &'a MappingIr,
    pub(super) src_idx: &'a SourceIndex<'a>,
    pub(super) model: &'a MappingModel,
    pub(super) maps_by_id: &'a BTreeMap<&'a str, &'a ObjectMap>,
    pub(super) feed_decl: Option<&'a FeedDeclaration>,
    pub(super) refs_by_key: &'a BTreeMap<(&'a str, &'a str), Vec<&'a ReviewedReference>>,
}

pub(super) type CompiledParts = (CompiledMap, Vec<ActionRoot>, MappingCoverage);

fn push_unique(list: &mut Vec<String>, item: String) {
    if !list.contains(&item) {
        list.push(item);
    }
}

pub(super) fn compile_map(
    ctx: &MapCompileCtx<'_>,
    map: &ObjectMap,
    i: usize,
) -> Result<CompiledParts, Box<Diagnostic>> {
    let at = || super::indexed_span("maps", i, &[]);
    let unresolved = || {
        Box::new(err(
            c::UNKNOWN_OBJECT_TYPE,
            format!("map {:?} has no resolvable target", map.id),
            at(),
        ))
    };
    let object_type = ctx
        .model
        .object_type_of(&map.target.entity)
        .ok_or_else(unresolved)?
        .clone();
    let record = ctx
        .model
        .env()
        .record(object_type.as_str())
        .ok_or_else(unresolved)?;
    let entity = ctx
        .model
        .entity_artifact(object_type.as_str())
        .ok_or_else(unresolved)?;
    let input_types = ctx
        .src_idx
        .input_fields_with_children(&map.source.dataset)
        .ok_or_else(unresolved)?;
    let admit = |p: &CoreProgram| {
        admit_mapping_program(p, None).map_err(|f| {
            Box::new(err(
                c::INVALID_EXPRESSION,
                format!("mapping program does not admit: {f}"),
                at(),
            ))
        })
    };
    let when = map.when.as_ref().map(admit).transpose()?;
    let properties =
        compile_properties(map, record, ctx.src_idx, &input_types, &admit, &unresolved)?;
    let links = compile_links(ctx, map, &object_type, &input_types, &admit, &unresolved)?;
    let lifecycles = compile_lifecycles(map, ctx.model, &object_type, &input_types, &admit, &at())?;
    let mut id_progs: Vec<&CoreProgram> = vec![&map.subject, &map.source_record];
    id_progs.extend(map.when.as_ref());
    let identity_fields = rule_fields(&id_progs, &input_types).into_iter().collect();
    let (identity_metadata, property_metadata) = build_provenance_metadata(
        ctx,
        map,
        &object_type,
        &id_progs,
        &properties,
        &lifecycles,
        &links,
    );
    let (observe_action, actions) = build_map_actions(
        ctx,
        &map.id,
        &object_type,
        entity,
        &properties,
        &lifecycles,
        &at(),
    )?;
    let coverage = map_coverage(ctx, map, &object_type, record);
    let compiled = CompiledMap {
        id: map.id.clone(),
        dataset: map.source.dataset.clone(),
        nested_in: map.source.nested_in.clone(),
        declared_feed: ctx
            .feed_decl
            .and_then(|d| d.feeds.get(&map.source.dataset).copied()),
        object_type,
        input_types,
        identity_fields,
        when,
        subject: admit(&map.subject)?,
        source_record: admit(&map.source_record)?,
        properties,
        identity_metadata,
        property_metadata,
        links,
        lifecycles,
        observe_action,
    };
    Ok((compiled, actions, coverage))
}

fn build_map_actions(
    ctx: &MapCompileCtx<'_>,
    map_id: &str,
    object_type: &ObjectTypeName,
    entity: (&str, &str),
    properties: &[CompiledProperty],
    lifecycles: &[CompiledLifecycleRule],
    at: &Span,
) -> Result<(String, Vec<ActionRoot>), Box<Diagnostic>> {
    let prefix = format!("{}.{map_id}", ctx.artifact.artifact_id);
    let observe_action = format!("{prefix}.observe");
    let mut actions = vec![
        observe_action_root(&observe_action, object_type, entity, properties).map_err(|p| {
            Box::new(err(
                c::UNENCODABLE_MEMBER,
                format!(
                    "property {p} of {} has no action-input encoding",
                    object_type.as_str()
                ),
                at.clone(),
            ))
        })?,
    ];
    for lc in lifecycles {
        for tr in ctx
            .model
            .transitions(object_type.as_str(), lc.property.as_str())
            .unwrap_or_default()
        {
            let aid = format!("{prefix}.{}.{tr}", lc.property.as_str());
            let root = transition_action_root(&aid, object_type, entity, lc.property.as_str(), tr)
                .map_err(|r| {
                    Box::new(err(
                        c::UNENCODABLE_MEMBER,
                        format!("transition action {aid} does not encode: {r}"),
                        at.clone(),
                    ))
                })?;
            actions.push(root);
        }
    }
    Ok((observe_action, actions))
}

fn compile_properties(
    map: &ObjectMap,
    record: &norn_expr::RecordType,
    src_idx: &SourceIndex<'_>,
    input_types: &BTreeMap<String, Type>,
    admit: &impl Fn(&CoreProgram) -> Result<AdmittedCore, Box<Diagnostic>>,
    unresolved: &impl Fn() -> Box<Diagnostic>,
) -> Result<Vec<CompiledProperty>, Box<Diagnostic>> {
    map.properties
        .iter()
        .map(|e| {
            let target_type = record
                .fields
                .get(e.property.as_str())
                .map(|f| f.ty.clone())
                .ok_or_else(unresolved)?;
            let nested = e
                .nested
                .as_ref()
                .map(|n| {
                    Ok::<_, Box<Diagnostic>>(CompiledNestedProperty {
                        dataset: n.dataset.clone(),
                        field: n.field.clone(),
                        input_types: src_idx.input_fields(&n.dataset).ok_or_else(unresolved)?,
                        predicate: admit(&n.predicate)?,
                    })
                })
                .transpose()?;
            let source_fields = match &nested {
                Some(n) => vec![n.field.clone()],
                None => rule_fields(&[&e.value], input_types),
            };
            Ok(CompiledProperty {
                property: e.property.clone(),
                expression: admit(&e.value)?,
                target_type,
                nested,
                source_fields,
            })
        })
        .collect()
}

fn build_ref_index(refs: &[&ReviewedReference], target_type: &str) -> Option<ReviewedRefIndex> {
    let first = *refs.first()?;
    if refs.iter().any(|r| r.target_type != target_type) {
        return None;
    }
    let (mut selector_values, mut by_key) = (BTreeSet::new(), BTreeMap::new());
    for &r in refs {
        if let Some(sv) = &r.selector_value {
            selector_values.insert(sv.clone());
        }
        by_key.insert(
            (r.selector_value.clone(), r.external_key.clone()),
            r.canonical_key.clone(),
        );
    }
    Some(ReviewedRefIndex {
        field: first.field.clone(),
        selector_field: first.selector_field.clone(),
        selector_values,
        by_key,
    })
}

fn compile_links(
    ctx: &MapCompileCtx<'_>,
    map: &ObjectMap,
    object_type: &ObjectTypeName,
    input_types: &BTreeMap<String, Type>,
    admit: &impl Fn(&CoreProgram) -> Result<AdmittedCore, Box<Diagnostic>>,
    unresolved: &impl Fn() -> Box<Diagnostic>,
) -> Result<Vec<CompiledLink>, Box<Diagnostic>> {
    let (mut links, mut by_id) = (Vec::<CompiledLink>::new(), BTreeMap::<LinkId, usize>::new());
    let target_rec = ctx.model.env().record(object_type.as_str());
    for e in &map.links {
        let target_type = match &e.target_map {
            Some(tm) => ctx
                .maps_by_id
                .get(tm.as_str())
                .and_then(|j| ctx.model.object_type_of(&j.target.entity))
                .ok_or_else(unresolved)?
                .clone(),
            None => ObjectTypeName("party.Person".to_owned()),
        };
        let reviewed_refs = match ctx
            .refs_by_key
            .get(&(map.source.dataset.as_str(), e.link.as_str()))
        {
            Some(refs) if !refs.is_empty() => {
                Some(build_ref_index(refs, target_type.as_str()).ok_or_else(unresolved)?)
            }
            _ => None,
        };
        let (expression, source_fields) = (admit(&e.key)?, rule_fields(&[&e.key], input_types));
        if let Some(&pos) = by_id.get(&e.link)
            && let Some(ex) = links.get_mut(pos)
        {
            ex.chunks.push(expression);
            for f in source_fields {
                push_unique(&mut ex.source_fields, f);
            }
        } else {
            let required = target_rec
                .and_then(|t| t.fields.get(e.link.as_str()))
                .is_some_and(|f| matches!(f.source, FieldSource::Link { required: true }));
            by_id.insert(e.link.clone(), links.len());
            links.push(CompiledLink {
                link: e.link.clone(),
                expression,
                target_type,
                binding: if e.identity_binding {
                    LinkBindingKind::Identity
                } else {
                    LinkBindingKind::Direct
                },
                required,
                reviewed_refs,
                chunks: Vec::new(),
                source_fields,
            });
        }
    }
    Ok(links)
}

fn compile_lifecycles(
    map: &ObjectMap,
    model: &MappingModel,
    object_type: &ObjectTypeName,
    input_types: &BTreeMap<String, Type>,
    admit: &impl Fn(&CoreProgram) -> Result<AdmittedCore, Box<Diagnostic>>,
    at: &Span,
) -> Result<Vec<CompiledLifecycleRule>, Box<Diagnostic>> {
    map.lifecycles
        .iter()
        .map(|e| {
            let (expression, transition_destinations, source_fields) =
                match (&e.state, &e.transition) {
                    (Some(s), None) => (admit(s)?, None, rule_fields(&[s], input_types)),
                    (None, Some(tr)) => {
                        let dests = model
                            .transitions(object_type.as_str(), e.property.as_str())
                            .unwrap_or_default()
                            .iter()
                            .filter_map(|id| {
                                model
                                    .transition_destination(
                                        object_type.as_str(),
                                        e.property.as_str(),
                                        id,
                                    )
                                    .map(|st| (id.clone(), st.to_owned()))
                            })
                            .collect();
                        (admit(tr)?, Some(dests), rule_fields(&[tr], input_types))
                    }
                    _ => {
                        return Err(Box::new(err(
                            c::LIFECYCLE_RULE_SHAPE,
                            format!(
                                "lifecycle {} must specify exactly one of state or transition",
                                e.property.as_str()
                            ),
                            at.clone(),
                        )));
                    }
                };
            Ok(CompiledLifecycleRule {
                property: e.property.clone(),
                expression,
                transition_destinations,
                on_delete: e.on_delete.clone(),
                source_fields,
            })
        })
        .collect()
}

fn build_provenance_metadata(
    ctx: &MapCompileCtx<'_>,
    map: &ObjectMap,
    object_type: &ObjectTypeName,
    id_progs: &[&CoreProgram],
    properties: &[CompiledProperty],
    lifecycles: &[CompiledLifecycleRule],
    links: &[CompiledLink],
) -> (PropertyProvenance, BTreeMap<String, PropertyProvenance>) {
    let ds = map.source.dataset.as_str();
    let id_reads = reads_union(id_progs);
    let mut id_meta = source_prov(&id_reads, ctx.src_idx, ds);
    if let Some(p) = &map.source.nested_in
        && let Some(col) = ctx.src_idx.field(&p.dataset, &p.field)
    {
        id_meta.markings = merge_markings(id_meta.markings, &col.markings);
    }
    let member_prov = |prog: Option<&CoreProgram>, reads_base: &ProgramReads, member: &str| {
        let mut reads = reads_base.clone();
        if let Some(p) = prog {
            let mr = program_reads(p, "input");
            reads.fields.extend(mr.fields);
            reads.whole_root |= mr.whole_root;
        }
        let mut meta = source_prov(&reads, ctx.src_idx, ds);
        if let Some(t) = ctx.model.property_markings(object_type.as_str(), member) {
            meta.markings = merge_markings(meta.markings, t);
        }
        meta
    };
    let mut prop_meta = BTreeMap::new();
    for e in properties {
        let name = e.property.as_str();
        let meta = if let Some(n) = &e.nested {
            let mut pr = id_reads.clone();
            pr.fields.insert(n.field.clone());
            let mut m = member_prov(None, &pr, name);
            let cm = source_prov(
                &reads_union(&[n.predicate.program(), e.expression.program()]),
                ctx.src_idx,
                &n.dataset,
            );
            m.source_fields.extend(
                cm.source_fields
                    .into_iter()
                    .map(|f| format!("{}.{f}", n.field)),
            );
            m.markings = merge_markings(m.markings, &cm.markings);
            m
        } else {
            member_prov(Some(e.expression.program()), &id_reads, name)
        };
        prop_meta.insert(name.to_owned(), meta);
    }
    for lc in lifecycles {
        prop_meta.insert(
            lc.property.as_str().to_owned(),
            member_prov(
                Some(lc.expression.program()),
                &id_reads,
                lc.property.as_str(),
            ),
        );
    }
    for link in links {
        let (mut fields, mut markings) = (BTreeSet::new(), BTreeSet::new());
        for expr in std::iter::once(&link.expression).chain(&link.chunks) {
            let m = member_prov(Some(expr.program()), &id_reads, link.link.as_str());
            fields.extend(m.source_fields);
            markings.extend(m.markings);
        }
        prop_meta.insert(
            link.link.as_str().to_owned(),
            PropertyProvenance {
                source_fields: fields.into_iter().collect(),
                markings: markings.into_iter().collect(),
            },
        );
    }
    for m in prop_meta.values_mut() {
        m.markings = merge_markings(std::mem::take(&mut m.markings), &id_meta.markings);
    }
    (id_meta, prop_meta)
}

fn merge_markings(base: Vec<MarkingId>, extra: &[MarkingId]) -> Vec<MarkingId> {
    base.into_iter()
        .chain(extra.iter().cloned())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn reads_union(programs: &[&CoreProgram]) -> ProgramReads {
    let mut union = ProgramReads::default();
    for p in programs {
        let r = program_reads(p, "input");
        union.fields.extend(r.fields);
        union.whole_root |= r.whole_root;
    }
    union
}

fn rule_fields(programs: &[&CoreProgram], input_types: &BTreeMap<String, Type>) -> Vec<String> {
    let r = reads_union(programs);
    if r.whole_root {
        input_types.keys().cloned().collect()
    } else {
        r.fields
            .into_iter()
            .filter(|f| input_types.contains_key(f))
            .collect()
    }
}

fn source_prov(reads: &ProgramReads, src_idx: &SourceIndex<'_>, ds: &str) -> PropertyProvenance {
    let (mut source_fields, mut markings) = (Vec::new(), BTreeSet::new());
    for &f in src_idx.fields_of(ds) {
        if reads.whole_root || set_has_str(&reads.fields, &f.name) {
            source_fields.push(f.name.clone());
            markings.extend(f.markings.iter().cloned());
        }
    }
    PropertyProvenance {
        source_fields,
        markings: markings.into_iter().collect(),
    }
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "foreign non-exhaustive Type"
)]
fn input_schema_type(ty: &Type) -> Option<&'static str> {
    match ty {
        Type::Optional(i) => input_schema_type(i),
        Type::Text { .. }
        | Type::Date
        | Type::Timestamp { .. }
        | Type::Duration
        | Type::Enum { .. }
        | Type::Decimal { .. }
        | Type::Number => Some("string"),
        Type::Integer => Some("integer"),
        Type::Bool => Some("boolean"),
        _ => None,
    }
}

fn observe_action_root(
    action_id: &str,
    object_type: &ObjectTypeName,
    entity: (&str, &str),
    properties: &[CompiledProperty],
) -> Result<ActionRoot, String> {
    let mut schema =
        serde_json::Map::from_iter([(OBJECT_ID_FIELD.to_owned(), json!({ "type": "string" }))]);
    let mut required = vec![OBJECT_ID_FIELD.to_owned()];
    for e in properties {
        let p = e.property.as_str();
        if p == OBJECT_ID_FIELD {
            return Err(p.to_owned());
        }
        let (is_opt, is_json) = (
            matches!(e.target_type, Type::Optional(_)),
            matches!(e.target_type, Type::Json)
                || matches!(&e.target_type, Type::Optional(i) if matches!(**i, Type::Json)),
        );
        let fs = if is_json {
            json!({ "type": ANY_JSON_SCHEMA })
        } else {
            let k = input_schema_type(&e.target_type).ok_or_else(|| p.to_owned())?;
            if is_opt {
                json!({ "type": [k, "null"] })
            } else {
                json!({ "type": k })
            }
        };
        schema.insert(p.to_owned(), fs);
        if !is_opt {
            required.push(p.to_owned());
        }
    }
    let ty = object_type.as_str();
    build_action_root(
        action_id,
        &format!("Observe {ty}"),
        &format!("Upsert one {ty} observed in a source record (MappingIR)."),
        &serde_json::Value::Object(schema),
        &json!(required),
        &json!({ "kind": "upsert_input_object", "objectIdField": OBJECT_ID_FIELD, "objectKind": ty, "entityArtifactId": entity.0, "entityArtifactVersion": entity.1 }),
        &json!([{ "entityKind": ty, "change": "created" }, { "entityKind": ty, "change": "modified" }]),
    )
}

fn transition_action_root(
    action_id: &str,
    object_type: &ObjectTypeName,
    entity: (&str, &str),
    prop: &str,
    tr: &str,
) -> Result<ActionRoot, String> {
    let ty = object_type.as_str();
    build_action_root(
        action_id,
        &format!("Observe {tr} of {ty}"),
        &format!(
            "Fire the {prop} lifecycle's {tr} transition a source record evidences (MappingIR observed transition)."
        ),
        &json!({ OBJECT_ID_FIELD: { "type": "string" } }),
        &json!([OBJECT_ID_FIELD]),
        &json!({ "kind": "fire_transition", "objectIdField": OBJECT_ID_FIELD, "objectKind": ty, "entityArtifactId": entity.0, "entityArtifactVersion": entity.1, "lifecycle": prop, "transition": tr }),
        &json!([{ "entityKind": ty, "change": "modified" }]),
    )
}

fn map_coverage(
    ctx: &MapCompileCtx<'_>,
    map: &ObjectMap,
    object_type: &ObjectTypeName,
    record: &norn_expr::RecordType,
) -> MappingCoverage {
    let mut fields = ctx.src_idx.fields_of(&map.source.dataset).to_vec();
    fields.sort_by_key(|f| f.ordinal);
    let mut shared: Vec<String> = program_reads(&map.subject, "input")
        .fields
        .into_iter()
        .collect();
    for f in program_reads(&map.source_record, "input")
        .fields
        .into_iter()
        .chain(
            map.when
                .as_ref()
                .into_iter()
                .flat_map(|w| program_reads(w, "input").fields),
        )
    {
        push_unique(&mut shared, f);
    }
    let mut members: Vec<MemberCoverage> = map
        .properties
        .iter()
        .map(|e| {
            member_cov(
                MemberRef::Property(e.property.clone()),
                &e.value,
                e.nested.as_ref(),
                &shared,
            )
        })
        .chain(
            map.links
                .iter()
                .map(|e| member_cov(MemberRef::Link(e.link.clone()), &e.key, None, &shared)),
        )
        .chain(map.lifecycles.iter().filter_map(|e| {
            e.state
                .as_ref()
                .or(e.transition.as_ref())
                .map(|p| member_cov(MemberRef::Property(e.property.clone()), p, None, &shared))
        }))
        .collect();
    for gap in &map.gaps {
        let is_link = record
            .fields
            .get(gap.member.as_str())
            .is_some_and(|f| matches!(f.source, FieldSource::Link { .. }));
        let member = if is_link {
            MemberRef::Link(LinkId(gap.member.clone()))
        } else {
            MemberRef::Property(PropertyId(gap.member.clone()))
        };
        let base = match gap.reason {
            norn_ir::mapping::GapReason::NotInSource => "not_in_source",
            norn_ir::mapping::GapReason::Defaulted => "defaulted",
            norn_ir::mapping::GapReason::Deferred => "deferred",
            norn_ir::mapping::GapReason::DerivedElsewhere => "derived_elsewhere",
        };
        let reason = match &gap.note {
            Some(note) => format!("{base}: {note}"),
            None => base.to_owned(),
        };
        members.push(MemberCoverage {
            member,
            status: MemberStatus::Gap { reason },
        });
    }
    MappingCoverage {
        mapping_artifact_id: ctx.artifact.artifact_id.clone(),
        mapping_version: ctx.artifact.version.clone(),
        source: SourceRef {
            schema_id: ctx.mapping.source.schema_id.clone(),
            entity: map.source.dataset.clone(),
            fields: fields.iter().map(|f| f.name.clone()).collect(),
        },
        target: object_type.clone(),
        members,
        ignored_source_fields: map
            .ignored_fields
            .iter()
            .map(|i| IgnoredSourceField {
                field: i.field.clone(),
                reason: i.reason.clone(),
            })
            .collect(),
    }
}

fn member_cov(
    member: MemberRef,
    program: &CoreProgram,
    nested: Option<&NestedPropertySource>,
    shared: &[String],
) -> MemberCoverage {
    let mut source_fields = shared.to_vec();
    if let Some(n) = nested {
        push_unique(&mut source_fields, n.field.clone());
        for f in program_reads(&n.predicate, "input")
            .fields
            .into_iter()
            .chain(program_reads(program, "input").fields)
        {
            push_unique(&mut source_fields, format!("{}.{f}", n.field));
        }
    } else {
        for f in program_reads(program, "input").fields {
            push_unique(&mut source_fields, f);
        }
    }
    MemberCoverage {
        member,
        status: MemberStatus::Mapped { source_fields },
    }
}
