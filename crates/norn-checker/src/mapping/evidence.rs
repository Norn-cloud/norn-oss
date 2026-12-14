//! Hash-bound proposal evidence in the reserved `MappingIR` extension slot.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::mapping::{MappingIr, ObjectMap};
use norn_ir::source_schema::{NormalizedType, SourceSchemaIr};
use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Literal, Op, ReadPath, UnOp};
use norn_ir::v2::idx::{Idx, IdxVec, ValueId};
use norn_ir::v2::ty::CoreType;
use norn_ir::{ArtifactEnvelope, PropertyId};

use crate::receipt::ArtifactRef;

pub use norn_ir::mapping_evidence::{
    EVIDENCE_SLOT, EvidenceArtifact, EvidenceDecision, EvidenceEdge, MappingEvidence, ReviewedKey,
    ReviewedReference,
};

/// Pinned source-owned projection declarations shared by generator and admission.
pub const SOURCE_RECORD_SLOT: &str = "norn.source-record/0.1.0";
/// Imported Frappe declarations use the native `name` record identity.
pub const FRAPPE_IMPORT_SLOT: &str = "norn.importers.frappe/0.1.0";
/// Generator provenance outside the removable evidence payload.
pub const CORE_MAPPING_GENERATOR: &str = "norn-ontology/core-mapping/0.1.0";

const IDENTITY_CHUNK_KEYS: usize = 16;
const IDENTITY_TEXT_MAX_BYTES: u32 = 4096;

fn ensure(ok: bool, msg: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(msg.into()) }
}

fn set_has<T: Ord>(set: &BTreeSet<T>, value: &T) -> bool {
    set.contains(value)
}

/// Return impacted target ids when source or target evidence is stale.
///
/// # Errors
/// Reject malformed reserved evidence rather than treating it as absent.
pub fn evidence_impacts(
    mapping: &MappingIr,
    artifacts: &[ArtifactEnvelope],
) -> Result<Vec<String>, String> {
    let refs: Vec<&ArtifactEnvelope> = artifacts.iter().collect();
    evidence_impacts_in(mapping, &refs)
}

pub(crate) fn evidence_impacts_in(
    mapping: &MappingIr,
    artifacts: &[&ArtifactEnvelope],
) -> Result<Vec<String>, String> {
    let Some(ev) = read_evidence(mapping)? else {
        return Ok(Vec::new());
    };
    let valid_hdr = !ev.generator.trim().is_empty()
        && ev.source.artifact_id == mapping.source.schema_id
        && ev.source.version == mapping.source.version
        && ev.source.sha256 == mapping.source.sha256
        && !ev.edges.is_empty()
        && ev
            .edges
            .iter()
            .all(|e| !e.dataset.is_empty() && !e.reason.trim().is_empty());
    ensure(valid_hdr, "invalid or unbound mapping evidence")?;
    let refs: BTreeMap<_, _> = artifacts
        .iter()
        .map(|a| evidence_artifact(a).map(|r| (a.artifact_id.as_str(), r)))
        .collect::<Result<_, _>>()?;
    let current = |r: &EvidenceArtifact| refs.get(r.artifact_id.as_str()) == Some(r);
    let src_env = artifacts
        .iter()
        .find(|a| a.artifact_id == mapping.source.schema_id)
        .ok_or("evidence source missing")?;
    let source: SourceSchemaIr = serde_json::to_value(src_env.payload.to_json_value())
        .and_then(serde_json::from_value)
        .map_err(|e| e.to_string())?;
    let src_changed = !current(&ev.source);
    let checked_src = (!src_changed).then_some(&source);
    validate_identity_table(&ev.reviewed_keys, checked_src)?;
    validate_reference_table(&ev.reviewed_references, checked_src)?;
    validate_evidence_bindings(mapping, &ev, checked_src)?;
    let target_refs: BTreeMap<_, _> = ev
        .targets
        .iter()
        .map(|t| (t.artifact_id.as_str(), t))
        .collect();
    ensure(
        target_refs.len() == ev.targets.len()
            && ev
                .edges
                .iter()
                .all(|e| target_refs.contains_key(e.target.as_str())),
        "duplicate or unresolved evidence target identity",
    )?;
    let impacted: Vec<_> = ev
        .edges
        .iter()
        .filter(|e| {
            src_changed
                || target_refs
                    .get(e.target.as_str())
                    .is_none_or(|t| !current(t))
        })
        .map(|e| e.target.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if impacted.is_empty() {
        validate_reviewed_identity_maps(mapping, &ev, &source, artifacts)?;
        validate_reviewed_reference_maps(mapping, &ev, &source)?;
    }
    ensure(
        ev.mapping_sha256 == mapping_evidence_sha256(mapping)?,
        "mapping evidence binding differs from executable content or retained field decisions; regenerate and review the proposal",
    )?;
    Ok(impacted)
}

fn validate_evidence_bindings(
    mapping: &MappingIr,
    ev: &MappingEvidence,
    checked_src: Option<&SourceSchemaIr>,
) -> Result<(), String> {
    let map_links: BTreeSet<(&str, &str)> = mapping
        .maps
        .iter()
        .flat_map(|m| {
            m.links
                .iter()
                .map(move |l| (m.source.dataset.as_str(), l.link.as_str()))
        })
        .collect();
    ensure(
        ev.reviewed_references
            .iter()
            .all(|r| map_links.contains(&(r.dataset.as_str(), r.link.as_str()))),
        "canonical reference evidence is not bound to a LinkMap",
    )?;
    if let Some(src) = checked_src {
        let ok = ev.edges.iter().all(|e| {
            src.dataset(&e.dataset).is_some()
                && e.field
                    .as_deref()
                    .is_none_or(|f| src.field(&e.dataset, f).is_some())
        });
        ensure(ok, "mapping evidence references an unknown source node")?;
    }
    Ok(())
}

/// Bind a generated mapping and all its retained review decisions together.
///
/// # Errors
/// Missing/malformed reserved evidence or canonical serialization failure.
pub fn mapping_evidence_sha256(mapping: &MappingIr) -> Result<String, String> {
    let mut value = serde_json::to_value(mapping).map_err(|e| e.to_string())?;
    value
        .get_mut("extensions")
        .and_then(|e| e.get_mut(EVIDENCE_SLOT))
        .and_then(serde_json::Value::as_object_mut)
        .ok_or("mapping evidence binding requires a reserved evidence object")?
        .remove("mappingSha256");
    norn_ir::canonical::domain_hash_hex(b"norn.mapping-evidence.binding.v1\0", &value)
        .map_err(|e| e.to_string())
}

/// Hash a definition using the checker receipt implementation.
///
/// # Errors
/// Return canonical hashing errors without substituting a digest.
pub fn evidence_artifact(artifact: &ArtifactEnvelope) -> Result<EvidenceArtifact, String> {
    let r = ArtifactRef::of(artifact).map_err(|e| e.to_string())?;
    Ok(EvidenceArtifact {
        artifact_id: r.artifact_id,
        version: r.version,
        sha256: r.sha256,
    })
}

/// Decode the reserved extension contract without treating malformed evidence as absent.
///
/// # Errors
/// Invalid reserved-slot content.
pub fn read_evidence(mapping: &MappingIr) -> Result<Option<MappingEvidence>, String> {
    mapping
        .extensions
        .as_ref()
        .and_then(|e| e.get(EVIDENCE_SLOT))
        .map(|v| {
            serde_json::to_value(v)
                .and_then(serde_json::from_value)
                .map_err(|e| e.to_string())
        })
        .transpose()
}

fn canonical_bytes(program: &CoreProgram) -> Result<Vec<u8>, String> {
    norn_canonical::canonical_json_of(program).map_err(|e| e.to_string())
}

const fn text_ty() -> CoreType {
    CoreType::Text {
        max_bytes: IDENTITY_TEXT_MAX_BYTES,
    }
}

fn opt_text_ty() -> CoreType {
    CoreType::Option {
        inner: Box::new(text_ty()),
    }
}

fn validate_text_literal(value: &str) -> Result<(), String> {
    ensure(
        !crate::source_schema::source_identity_has_control_chars(value),
        "mapping program text contains control characters",
    )?;
    ensure(
        value.len() <= usize::try_from(IDENTITY_TEXT_MAX_BYTES).unwrap_or(4096),
        "reviewed identity exceeds the admitted literal byte budget",
    )
}

fn is_text_field(source: &SourceSchemaIr, dataset: &str, field: &str) -> bool {
    source.field(dataset, field).is_some_and(|f| {
        matches!(
            f.type_candidate.normalized,
            NormalizedType::String | NormalizedType::Text | NormalizedType::Reference
        )
    })
}

fn chunk_profiles<T: Copy, P>(
    items: impl IntoIterator<Item = T>,
    build: impl Fn(&[T]) -> Result<P, String>,
    check: impl Fn(&P) -> Result<(), String>,
    allow_empty: bool,
) -> Result<Vec<P>, String> {
    let mut out = Vec::new();
    let mut chunk = Vec::new();
    let mut last = None;
    for item in items {
        let mut next = chunk.clone();
        next.push(item);
        let candidate = (next.len() <= IDENTITY_CHUNK_KEYS)
            .then(|| build(&next))
            .transpose()?;
        if let Some(p) = candidate
            && check(&p).is_ok()
        {
            chunk = next;
            last = Some(p);
            continue;
        }
        if let Some(prev) = last.take() {
            out.push(prev);
        }
        chunk = vec![item];
        let single = build(&chunk)?;
        check(&single)?;
        last = Some(single);
    }
    if let Some(p) = last {
        out.push(p);
    } else if allow_empty && out.is_empty() {
        out.push(build(&[])?);
    }
    Ok(out)
}

/// Build bounded, disjoint guard/subject chunks for reviewed `name` identities.
///
/// # Errors
/// Refuse an identity that cannot fit the admitted Core type and fuel profile.
pub fn reviewed_identity_profiles(
    dataset: &str,
    keys: &[ReviewedKey],
    source: &SourceSchemaIr,
) -> Result<Vec<(CoreProgram, CoreProgram)>, String> {
    let fields = super::input_fields(source, dataset).ok_or("identity dataset missing")?;
    let env = norn_expr::ZenTypeEnv::input_only(fields, norn_expr::EnvOptions::default())
        .map_err(|e| e.to_string())?;
    let opt = norn_expr::Type::text().optional();
    let b = crate::core_expr::DEFAULT_CORE_BUDGET;
    chunk_profiles(
        keys.iter().filter(|k| k.dataset == dataset),
        identity_chunk_programs,
        |(g, s)| {
            crate::core_expr::admit_program_against_env(g, &env, &norn_expr::Type::Bool, b)
                .map_err(|e| format!("reviewed identity guard profile: {e}"))?;
            crate::core_expr::admit_program_against_env(s, &env, &opt, b)
                .map_err(|e| format!("reviewed identity subject profile: {e}"))?;
            Ok(())
        },
        true,
    )
}

/// Build independent nullable key programs for one reviewed relationship.
///
/// # Errors
/// A single binding cannot fit the admitted type or fuel limits.
pub fn reviewed_reference_profiles(
    references: &[&ReviewedReference],
    source: &SourceSchemaIr,
) -> Result<Vec<CoreProgram>, String> {
    let first = references.first().ok_or("reviewed reference group empty")?;
    let fields = super::input_fields(source, &first.dataset).ok_or("reference dataset missing")?;
    let env = norn_expr::ZenTypeEnv::input_only(fields, norn_expr::EnvOptions::default())
        .map_err(|e| e.to_string())?;
    let opt = norn_expr::Type::text().optional();
    chunk_profiles(
        references.iter().copied(),
        |chunk| reference_chunk_program(chunk, source),
        |p| {
            crate::core_expr::admit_program_against_env(
                p,
                &env,
                &opt,
                crate::core_expr::DEFAULT_CORE_BUDGET,
            )
            .map_err(|e| format!("reviewed reference Core profile: {e}"))?;
            Ok(())
        },
        false,
    )
}

fn referenced_maps(mapping: &MappingIr) -> BTreeSet<&str> {
    mapping
        .maps
        .iter()
        .flat_map(|m| m.links.iter().filter_map(|l| l.target_map.as_deref()))
        .collect()
}

fn is_empty_map(m: &ObjectMap) -> bool {
    m.properties.is_empty() && m.links.is_empty() && m.lifecycles.is_empty()
}

fn is_disabled(m: &ObjectMap) -> bool {
    m.when
        .as_ref()
        .is_some_and(|w| crate::core_expr::program_const_bool(w) == Some(false))
}

/// Bind retained reference decisions to complete, disjoint executable chunks.
///
/// # Errors
/// Missing, duplicated, edited, retargeted or unbound reference chunks.
pub fn validate_reviewed_reference_maps(
    mapping: &MappingIr,
    evidence: &MappingEvidence,
    source: &SourceSchemaIr,
) -> Result<(), String> {
    validate_reference_table(&evidence.reviewed_references, Some(source))?;
    let referenced = referenced_maps(mapping);
    let maps_by_id: BTreeMap<_, _> = mapping.maps.iter().map(|m| (m.id.as_str(), m)).collect();
    let mut by_ds: BTreeMap<&str, BTreeMap<&str, Vec<&ReviewedReference>>> = BTreeMap::new();
    for r in &evidence.reviewed_references {
        by_ds
            .entry(r.dataset.as_str())
            .or_default()
            .entry(r.link.as_str())
            .or_default()
            .push(r);
    }
    for map in &mapping.maps {
        if is_empty_map(map) && set_has(&referenced, &map.id.as_str()) {
            continue;
        }
        let groups = by_ds.get(map.source.dataset.as_str());
        for (&link, refs) in groups.into_iter().flatten() {
            let mut pending: BTreeSet<Vec<u8>> = reviewed_reference_profiles(refs, source)?
                .iter()
                .map(canonical_bytes)
                .collect::<Result<_, _>>()?;
            let mut target = None;
            for e in map.links.iter().filter(|e| e.link.as_str() == link) {
                let ok = !e.identity_binding
                    && e.target_map.is_some()
                    && pending.remove(&canonical_bytes(&e.key)?)
                    && target.is_none_or(|prev| Some(prev) == e.target_map.as_deref());
                ensure(
                    ok,
                    "reviewed reference evidence differs from executable chunks",
                )?;
                target = e.target_map.as_deref();
            }
            ensure(
                pending.is_empty(),
                "reviewed reference evidence is not bound to complete executable chunks",
            )?;
        }
        for link in &map.links {
            let anchor = link
                .target_map
                .as_deref()
                .and_then(|id| maps_by_id.get(id))
                .is_some_and(|t| is_empty_map(t) && is_disabled(t));
            ensure(
                !anchor || groups.is_some_and(|g| g.contains_key(link.link.as_str())),
                "reviewed reference evidence missing for executable chunks",
            )?;
        }
    }
    Ok(())
}

/// Encode exact text using admitted ZEN literals and concatenation.
///
/// # Errors
/// Refuse control-bearing text rather than emitting executable control tokens.
pub fn mapping_text_expression(value: &str) -> Result<String, String> {
    ensure(
        !crate::source_schema::source_identity_has_control_chars(value),
        "mapping expression text contains control characters",
    )?;
    Ok(if !value.contains('"') {
        format!("\"{value}\"")
    } else if !value.contains('\'') {
        format!("'{value}'")
    } else {
        let parts: Vec<_> = value.split('\'').map(|p| format!("'{p}'")).collect();
        format!("({})", parts.join(" + \"'\" + "))
    })
}

/// Derive record identity from the hash-pinned target's projection declaration.
///
/// # Errors
/// Refuse absent, mismatched or non-text source identity declarations.
pub fn source_owned_identity_expressions(
    target: &ArtifactEnvelope,
    source: &SourceSchemaIr,
    dataset: &str,
) -> Result<(CoreProgram, CoreProgram), String> {
    let val = serde_json::to_value(target.payload.to_json_value()).map_err(|e| e.to_string())?;
    let ext = val
        .get("extensions")
        .ok_or("source identity declarations missing")?;
    let field = if let Some(d) = ext.get(SOURCE_RECORD_SLOT) {
        ensure(
            d.get("dataset").and_then(serde_json::Value::as_str) == Some(dataset),
            "source identity declaration names a different dataset",
        )?;
        d.get("identityField")
            .and_then(serde_json::Value::as_str)
            .ok_or("source identityField declaration missing")?
    } else if ext
        .get(FRAPPE_IMPORT_SLOT)
        .and_then(|d| d.get("doctype"))
        .and_then(serde_json::Value::as_str)
        == Some(dataset)
    {
        "name"
    } else {
        return Err("source identity declaration is not bound to the dataset".into());
    };
    ensure(
        is_text_field(source, dataset, field),
        "source identity declaration requires a text source field",
    )?;
    Ok((
        crate::core_expr::core_read_text("input", field, IDENTITY_TEXT_MAX_BYTES),
        source_owned_identity_subject(&source.source.instance, dataset, field)?,
    ))
}

/// Namespace a source-owned subject using its pinned source instance and dataset.
///
/// # Errors
/// Return canonical hashing or string serialization failures.
pub fn source_owned_identity_subject(
    instance: &str,
    dataset: &str,
    field: &str,
) -> Result<CoreProgram, String> {
    let ns =
        norn_ir::canonical::domain_hash_hex(b"norn.imported-record-key.v1\0", &(instance, dataset))
            .map_err(|e| e.to_string())?;
    let prefix = format!("source:{ns}:");
    validate_text_literal(&prefix)?;
    let mut b = CoreBuilder::new();
    let p = b.const_lit(text_ty(), Literal::Text(prefix));
    let r = b.read_input(text_ty(), field);
    let sum = b.bin(text_ty(), BinOp::Add, p, r);
    Ok(b.finish(sum))
}

type PendingIdentities<'a> = BTreeMap<(&'a str, &'a str), BTreeSet<(Vec<u8>, Vec<u8>)>>;

fn validate_reviewed_identity_maps(
    mapping: &MappingIr,
    ev: &MappingEvidence,
    source: &SourceSchemaIr,
    artifacts: &[&ArtifactEnvelope],
) -> Result<(), String> {
    let (mut identities, mut derived, mut field_refs) =
        (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    for e in &ev.edges {
        let pair = (e.dataset.as_str(), e.target.as_str());
        if e.field.is_none() && e.member.is_none() {
            match e.decision {
                EvidenceDecision::ReferenceCandidate => {
                    identities.insert(pair);
                }
                EvidenceDecision::DerivedFrom => {
                    derived.insert(pair);
                }
                EvidenceDecision::Gap => {}
            }
        } else if e.field.is_some() && e.decision == EvidenceDecision::ReferenceCandidate {
            field_refs.insert(pair);
        }
    }
    let mut pending: PendingIdentities<'_> = identities
        .iter()
        .map(|&id| {
            let set = reviewed_identity_profiles(id.0, &ev.reviewed_keys, source)?
                .iter()
                .map(|(g, s)| Ok((canonical_bytes(g)?, canonical_bytes(s)?)))
                .collect::<Result<BTreeSet<_>, String>>()?;
            Ok((id, set))
        })
        .collect::<Result<_, String>>()?;
    let referenced = referenced_maps(mapping);
    let by_id: BTreeMap<_, _> = artifacts
        .iter()
        .map(|&a| (a.artifact_id.as_str(), a))
        .collect();
    for map in &mapping.maps {
        let id = (map.source.dataset.as_str(), map.target.entity.as_str());
        let disabled = is_disabled(map);
        if is_empty_map(map) && set_has(&referenced, &map.id.as_str()) {
            ensure(
                disabled,
                "reviewed identity evidence has an active reference-only map",
            )?;
            continue;
        }
        if let Some(profiles) = pending.get_mut(&id) {
            let when = map
                .when
                .as_ref()
                .ok_or("reviewed identity evidence differs from executable identity chunks")?;
            let ok = profiles.remove(&(canonical_bytes(when)?, canonical_bytes(&map.subject)?))
                && norn_ir::direct_input_column(&map.source_record) == Some("name")
                && map.source.nested_in.is_none();
            ensure(
                ok,
                "reviewed identity evidence differs from executable identity chunks",
            )?;
        } else if set_has(&derived, &id) {
            let target = by_id
                .get(map.target.entity.as_str())
                .ok_or("source-owned identity target missing")?;
            let (rec, subj) =
                source_owned_identity_expressions(target, source, &map.source.dataset)
                    .map_err(|r| format!("reviewed identity evidence: {r}"))?;
            ensure(
                map.source_record == rec && map.subject == subj && map.source.nested_in.is_none(),
                "reviewed identity evidence differs from the declared source-owned identity",
            )?;
        } else {
            ensure(
                disabled && set_has(&field_refs, &id),
                "reviewed identity evidence has an unbound or active reference-only map",
            )?;
        }
    }
    let id_datasets: BTreeSet<&str> = identities.iter().map(|&(d, _)| d).collect();
    ensure(
        pending.values().all(BTreeSet::is_empty)
            && ev
                .reviewed_keys
                .iter()
                .all(|k| id_datasets.contains(k.dataset.as_str())),
        "reviewed identity evidence is not bound to complete executable chunks",
    )
}

/// Validate exact reviewed identities at both proposal and admission boundaries.
///
/// # Errors
/// Empty, wildcard, control-bearing, oversized, ambiguous or unknown identities.
pub fn validate_identity_table(
    keys: &[ReviewedKey],
    source: Option<&SourceSchemaIr>,
) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for k in keys {
        let ok = super::exact_entitlement_value(&k.external_key)
            && super::exact_entitlement_value(&k.canonical_key)
            && k.canonical_key.len() <= norn_ir::identifier_limits::MAX_OBJECT_KEY_BYTES
            && !k.dataset.is_empty()
            && !k.evidence.trim().is_empty()
            && source.is_none_or(|s| s.dataset(&k.dataset).is_some())
            && seen.insert((&k.dataset, &k.external_key));
        ensure(ok, "invalid or ambiguous reviewed identity evidence")?;
    }
    Ok(())
}

/// Validate exact-key reference configuration, including overlapping selector ambiguity.
///
/// # Errors
/// Empty, ambiguous, non-text or unknown source reference fields.
pub fn validate_reference_table(
    references: &[ReviewedReference],
    source: Option<&SourceSchemaIr>,
) -> Result<(), String> {
    let (mut keys, mut links, mut fields) = (BTreeSet::new(), BTreeMap::new(), BTreeMap::new());
    for r in references {
        let ok = super::exact_entitlement_value(&r.external_key)
            && super::exact_entitlement_value(&r.canonical_key)
            && r.canonical_key.len() <= norn_ir::identifier_limits::MAX_OBJECT_KEY_BYTES
            && !r.dataset.is_empty()
            && !r.field.is_empty()
            && !r.link.is_empty()
            && !r.target_type.is_empty()
            && !r.evidence.trim().is_empty()
            && r.selector_field.is_some() == r.selector_value.is_some()
            && r.selector_value
                .as_deref()
                .is_none_or(super::exact_entitlement_value)
            && keys.insert((&r.dataset, &r.link, &r.external_key, &r.selector_value));
        ensure(ok, "invalid or ambiguous reviewed canonical reference")?;
        let cfg = (&r.field, &r.target_type, &r.selector_field);
        ensure(
            links
                .insert((&r.dataset, &r.link), cfg)
                .is_none_or(|p| p == cfg),
            "one reviewed link must have one source field, target type and discriminator",
        )?;
        let dst = (&r.link, &r.target_type);
        ensure(
            fields
                .insert((&r.dataset, &r.field), dst)
                .is_none_or(|p| p == dst),
            "one source reference field must have one canonical relationship",
        )?;
        if let Some(src) = source {
            let text_ok = is_text_field(src, &r.dataset, &r.field)
                && r.selector_field
                    .as_deref()
                    .is_none_or(|f| is_text_field(src, &r.dataset, f));
            ensure(
                text_ok,
                "reviewed reference and discriminator require declared text source fields",
            )?;
        }
    }
    Ok(())
}

struct CoreBuilder {
    lets: Vec<Let>,
    next_id: u32,
}

impl CoreBuilder {
    const fn new() -> Self {
        Self {
            lets: Vec::new(),
            next_id: 0,
        }
    }

    fn alloc(&mut self) -> ValueId {
        let id = ValueId::from_raw(self.next_id);
        self.next_id = self.next_id.saturating_add(1);
        id
    }

    fn push(&mut self, ty: CoreType, op: Op) -> ValueId {
        let id = self.alloc();
        self.lets.push(Let { id, ty, op });
        id
    }

    fn read_input(&mut self, ty: CoreType, field: &str) -> ValueId {
        let path = ReadPath {
            alias: "input".to_owned(),
            hops: Vec::new(),
            property: PropertyId(field.to_owned()),
        };
        self.push(ty, Op::Read { path })
    }

    fn const_lit(&mut self, ty: CoreType, value: Literal) -> ValueId {
        self.push(ty, Op::Const { value })
    }

    fn bin(&mut self, ty: CoreType, fun: BinOp, lhs: ValueId, rhs: ValueId) -> ValueId {
        self.push(ty, Op::Bin { fun, lhs, rhs })
    }

    fn single_block(&mut self, ty: CoreType, op: Op) -> Block {
        let id = self.alloc();
        Block {
            lets: vec![Let { id, ty, op }],
            result: id,
        }
    }

    fn const_block(&mut self, ty: CoreType, value: Literal) -> Block {
        self.single_block(ty, Op::Const { value })
    }

    fn if_block(&mut self, ty: CoreType, cond: ValueId, then: Block, otherwise: Block) -> Block {
        self.single_block(
            ty,
            Op::If {
                cond,
                then,
                otherwise,
            },
        )
    }

    fn finish(self, result: ValueId) -> CoreProgram {
        CoreProgram {
            params: IdxVec::new(),
            tables: IdxVec::new(),
            body: Block {
                lets: self.lets,
                result,
            },
        }
    }

    fn finish_block(mut self, block: Block) -> CoreProgram {
        self.lets.extend(block.lets);
        self.finish(block.result)
    }
}

fn identity_chunk_programs(keys: &[&ReviewedKey]) -> Result<(CoreProgram, CoreProgram), String> {
    if keys.is_empty() {
        return Ok((
            crate::core_expr::core_bool_const(false),
            crate::core_expr::core_read_text("input", "name", IDENTITY_TEXT_MAX_BYTES),
        ));
    }
    let mut g = CoreBuilder::new();
    let input = g.read_input(text_ty(), "name");
    let mut acc = None;
    for key in keys {
        validate_text_literal(&key.external_key)?;
        let lit = g.const_lit(text_ty(), Literal::Text(key.external_key.clone()));
        let eq = g.bin(CoreType::Bool, BinOp::Eq, input, lit);
        acc = Some(acc.map_or(eq, |prev| g.bin(CoreType::Bool, BinOp::Or, prev, eq)));
    }
    let guard = g.finish(acc.unwrap_or(input));

    let mut s = CoreBuilder::new();
    let input = s.read_input(text_ty(), "name");
    let last = keys.last().ok_or("empty identity chunk")?;
    validate_text_literal(&last.canonical_key)?;
    let mut block = s.const_block(text_ty(), Literal::Text(last.canonical_key.clone()));
    for key in keys.iter().take(keys.len().saturating_sub(1)).rev() {
        validate_text_literal(&key.canonical_key)?;
        let ext = s.const_lit(text_ty(), Literal::Text(key.external_key.clone()));
        let cond = s.bin(CoreType::Bool, BinOp::Eq, input, ext);
        let then = s.const_block(text_ty(), Literal::Text(key.canonical_key.clone()));
        block = s.if_block(text_ty(), cond, then, block);
    }
    Ok((guard, s.finish_block(block)))
}

fn reference_chunk_program(
    references: &[&ReviewedReference],
    source: &SourceSchemaIr,
) -> Result<CoreProgram, String> {
    let mut b = CoreBuilder::new();
    let mut acc = b.const_block(opt_text_ty(), Literal::None);
    for r in references.iter().rev() {
        validate_text_literal(&r.canonical_key)?;
        let cond = emit_reference_eq(&mut b, source, &r.dataset, &r.field, &r.external_key)?;
        let full = if let (Some(sf), Some(sv)) = (&r.selector_field, &r.selector_value) {
            let sel = emit_reference_eq(&mut b, source, &r.dataset, sf, sv)?;
            b.bin(CoreType::Bool, BinOp::And, cond, sel)
        } else {
            cond
        };
        let then = b.const_block(opt_text_ty(), Literal::Text(r.canonical_key.clone()));
        acc = b.if_block(opt_text_ty(), full, then, acc);
    }
    Ok(b.finish_block(acc))
}

fn emit_reference_eq(
    b: &mut CoreBuilder,
    source: &SourceSchemaIr,
    dataset: &str,
    field: &str,
    expected: &str,
) -> Result<ValueId, String> {
    validate_text_literal(expected)?;
    let required = source
        .field(dataset, field)
        .ok_or("reviewed reference source field missing")?
        .required
        == Some(true);
    let read_id = b.read_input(if required { text_ty() } else { opt_text_ty() }, field);
    let lit_id = b.const_lit(text_ty(), Literal::Text(expected.to_owned()));
    if required {
        return Ok(b.bin(CoreType::Bool, BinOp::Eq, read_id, lit_id));
    }
    let is_some = b.push(
        CoreType::Bool,
        Op::Un {
            fun: UnOp::IsSome,
            arg: read_id,
        },
    );
    let (unwrap_id, eq_id, false_id) = (b.alloc(), b.alloc(), b.alloc());
    let then = Block {
        lets: vec![
            Let {
                id: unwrap_id,
                ty: text_ty(),
                op: Op::Unwrap { value: read_id },
            },
            Let {
                id: eq_id,
                ty: CoreType::Bool,
                op: Op::Bin {
                    fun: BinOp::Eq,
                    lhs: unwrap_id,
                    rhs: lit_id,
                },
            },
        ],
        result: eq_id,
    };
    let otherwise = Block {
        lets: vec![Let {
            id: false_id,
            ty: CoreType::Bool,
            op: Op::Const {
                value: Literal::Bool(false),
            },
        }],
        result: false_id,
    };
    Ok(b.push(
        CoreType::Bool,
        Op::If {
            cond: is_some,
            then,
            otherwise,
        },
    ))
}
