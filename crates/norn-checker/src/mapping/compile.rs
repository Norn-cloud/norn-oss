//! `MappingIR` compilation, action lowering, and [`CompiledMapping`] entry points.

use std::collections::{BTreeMap, BTreeSet};

use norn_core::AdmittedCore;
use norn_expr::Type;
use norn_ir::feed::{FeedContract, FeedDeclaration, FeedMode};
use norn_ir::mapping::{
    EntitlementCoverageStatus, IdentityBinding, MappedDelete, MappedRecord, MappingIr,
    NestedSource, ObjectMap, ObservedLifecycleSnapshot,
};
use norn_ir::mapping_evidence::ReviewedReference;
use norn_ir::provenance::{InstanceProvenance, MappingVersion, SourceRecordRef, UtcTimestamp};
use norn_ir::source_schema::SourceSchemaIr;
use norn_ir::{
    ActionRoot, ArtifactDependency, ArtifactEnvelope, ArtifactKind, ArtifactPayload, LinkId,
    MarkingId, ObjectTypeName, PropertyId, SUPPORTED_IR_VERSION,
};
use serde_json::json;
use sha2::{Digest, Sha256};

use super::compile_codec::{Derivation, RowRefusal};
use super::compile_lower::{MapCompileCtx, compile_map};
use super::compile_runtime;
use super::entitlement::{self, CompiledEntitlementMap};
use super::{
    MappingModel, SourceIndex, check_mapping_indexed, codes as c, err, mapping_key, set_has,
};
use crate::lint::coverage::MappingCoverage;
use crate::{Diagnostic, Span};

/// The input field of a compiled action naming the object it writes.
pub const OBJECT_ID_FIELD: &str = "objectId";

pub(super) const ANY_JSON_SCHEMA: [&str; 6] =
    ["null", "boolean", "number", "string", "array", "object"];

/// One source document: a record of `dataset` as the source returned it.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceDocument {
    /// The `SourceSchemaIR` dataset id.
    pub dataset: String,
    /// The record (a JSON object; nested child rows stay in their parent field).
    pub record: norn_canonical::JsonValue,
    /// When the source last changed the record, if it says.
    pub observed_at: Option<UtcTimestamp>,
    /// Delivery semantics of this record.
    pub mode: Option<FeedMode>,
}

impl SourceDocument {
    /// Parse a source document without rounding decimal JSON numbers.
    ///
    /// # Errors
    /// Invalid JSON, duplicate normalized keys, or numbers outside canonical parser bounds.
    pub fn from_json(
        dataset: impl Into<String>,
        record: &str,
        observed_at: Option<UtcTimestamp>,
    ) -> Result<Self, norn_canonical::CanonicalJsonError> {
        Ok(Self {
            dataset: dataset.into(),
            record: norn_canonical::parse(record)?,
            observed_at,
            mode: None,
        })
    }

    /// Set the delivery [`FeedMode`] of this source document.
    #[must_use]
    pub const fn with_mode(mut self, mode: FeedMode) -> Self {
        self.mode = Some(mode);
        self
    }
}

/// A checked mapping lowered to actions, coverage, and an applicator.
#[derive(Debug, Clone)]
pub struct CompiledMapping {
    key: String,
    artifact_id: String,
    source_system: String,
    source_digest: String,
    identity_bindings: BTreeMap<String, IdentityBinding>,
    actions: Vec<ActionRoot>,
    action_artifacts: Vec<ArtifactEnvelope>,
    coverage: Vec<MappingCoverage>,
    entitlement_coverage: Vec<EntitlementCoverageReport>,
    maps: Vec<CompiledMap>,
    entitlement_maps: Vec<CompiledEntitlementMap>,
}

/// Generic coverage of one permission mapping family.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntitlementCoverageReport {
    /// The declarative entitlement map id.
    pub map: String,
    /// The mapped business target type.
    pub target_type: ObjectTypeName,
    /// Exact, narrowed, or missing coverage category.
    pub status: EntitlementCoverageStatus,
    /// Why this coverage level applies.
    pub reason: String,
}

/// Results of applying a complete entitlement snapshot, including explicit deletes.
#[derive(Debug, Clone, PartialEq)]
pub struct MappedSnapshot {
    /// Business and entitlement records emitted by the snapshot.
    pub records: Vec<MappedRecord>,
    /// Prior entitlement keys removed by authoritative snapshot reconciliation.
    pub deletes: Vec<MappedDelete>,
}

#[derive(Debug, Clone)]
pub(super) struct CompiledMap {
    pub(super) id: String,
    pub(super) dataset: String,
    pub(super) nested_in: Option<NestedSource>,
    pub(super) declared_feed: Option<FeedContract>,
    pub(super) object_type: ObjectTypeName,
    pub(super) input_types: BTreeMap<String, Type>,
    pub(super) identity_fields: BTreeSet<String>,
    pub(super) when: Option<AdmittedCore>,
    pub(super) subject: AdmittedCore,
    pub(super) source_record: AdmittedCore,
    pub(super) properties: Vec<CompiledProperty>,
    pub(super) identity_metadata: PropertyProvenance,
    pub(super) property_metadata: BTreeMap<String, PropertyProvenance>,
    pub(super) links: Vec<CompiledLink>,
    pub(super) lifecycles: Vec<CompiledLifecycleRule>,
    pub(super) observe_action: String,
}

#[derive(Debug, Clone, Default)]
pub(super) struct PropertyProvenance {
    pub(super) source_fields: Vec<String>,
    pub(super) markings: Vec<MarkingId>,
}

#[derive(Debug, Clone)]
pub(super) struct CompiledProperty {
    pub(super) property: PropertyId,
    pub(super) expression: AdmittedCore,
    pub(super) target_type: Type,
    pub(super) nested: Option<CompiledNestedProperty>,
    pub(super) source_fields: Vec<String>,
}

#[derive(Debug, Clone)]
pub(super) struct CompiledNestedProperty {
    pub(super) dataset: String,
    pub(super) field: String,
    pub(super) input_types: BTreeMap<String, Type>,
    pub(super) predicate: AdmittedCore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LinkBindingKind {
    Direct,
    Identity,
}

#[derive(Debug, Clone)]
pub(super) struct ReviewedRefIndex {
    pub(super) field: String,
    pub(super) selector_field: Option<String>,
    pub(super) selector_values: BTreeSet<String>,
    pub(super) by_key: BTreeMap<(Option<String>, String), String>,
}

#[derive(Debug, Clone)]
pub(super) struct CompiledLink {
    pub(super) link: LinkId,
    pub(super) expression: AdmittedCore,
    pub(super) target_type: ObjectTypeName,
    pub(super) binding: LinkBindingKind,
    pub(super) required: bool,
    pub(super) reviewed_refs: Option<ReviewedRefIndex>,
    pub(super) chunks: Vec<AdmittedCore>,
    pub(super) source_fields: Vec<String>,
}

#[derive(Debug, Clone)]
pub(super) struct CompiledLifecycleRule {
    pub(super) property: PropertyId,
    pub(super) expression: AdmittedCore,
    pub(super) transition_destinations: Option<BTreeMap<String, String>>,
    pub(super) on_delete: Option<String>,
    pub(super) source_fields: Vec<String>,
}

pub(super) fn validate_feed_declaration(
    mapping: &MappingIr,
    source: Option<&SourceSchemaIr>,
) -> Vec<Diagnostic> {
    let decl = match FeedDeclaration::from_extensions(mapping.extensions.as_ref()) {
        Ok(Some(d)) => d,
        Ok(None) => return Vec::new(),
        Err(reason) => {
            return vec![err(
                c::INVALID_DOCUMENT,
                reason,
                Span::pointer("/extensions"),
            )];
        }
    };
    let mut out = Vec::new();
    if let Some(src) = source {
        let ds_set: BTreeSet<&str> = src.datasets.iter().map(|d| d.id.as_str()).collect();
        for ds in decl.feeds.keys() {
            if !set_has(&ds_set, &ds.as_str()) {
                out.push(err(
                    c::INVALID_DOCUMENT,
                    format!("norn.feed/1 references unknown source dataset {ds:?}"),
                    Span::pointer("/extensions"),
                ));
            }
        }
    }
    out
}

pub(super) fn build_action_root(
    action_id: &str,
    title: &str,
    description: &str,
    properties: &serde_json::Value,
    required: &serde_json::Value,
    effect: &serde_json::Value,
    writes: &serde_json::Value,
) -> Result<ActionRoot, String> {
    serde_json::from_value(json!({
        "actionId": action_id, "title": title, "description": description,
        "scopeRequired": ["orgId", "environmentId"], "idempotent": true, "ledgered": true, "ledgerCategory": "observe",
        "inputSchema": { "type": "object", "properties": properties, "required": required, "additionalProperties": false },
        "outputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
        "effectProgram": effect, "writes": writes
    }))
    .map_err(|e| e.to_string())
}

pub(super) fn compile_mapping(
    artifact: &ArtifactEnvelope,
    mapping: &MappingIr,
    source: &SourceSchemaIr,
    model: &MappingModel,
) -> Result<CompiledMapping, Vec<Diagnostic>> {
    let src_idx = SourceIndex::new(source);
    let findings = check_mapping_indexed(mapping, source, &src_idx, model);
    if !findings.is_empty() {
        return Err(findings);
    }
    let feed_decl = FeedDeclaration::from_extensions(mapping.extensions.as_ref())
        .map_err(|r| vec![err(c::INVALID_DOCUMENT, r, Span::pointer("/extensions"))])?;
    let ev = super::evidence::read_evidence(mapping).map_err(|r| {
        vec![err(
            c::INVALID_DOCUMENT,
            format!("invalid canonical reference evidence: {r}"),
            Span::pointer("/extensions"),
        )]
    })?;
    let mut refs_by_key: BTreeMap<(&str, &str), Vec<&ReviewedReference>> = BTreeMap::new();
    for r in ev.iter().flat_map(|e| &e.reviewed_references) {
        refs_by_key
            .entry((r.dataset.as_str(), r.link.as_str()))
            .or_default()
            .push(r);
    }
    let maps_by_id: BTreeMap<&str, &ObjectMap> =
        mapping.maps.iter().map(|m| (m.id.as_str(), m)).collect();
    let ns = format!("{}\0{}", source.source.system, source.source.instance);
    let mut out = CompiledMapping {
        key: mapping_key(artifact),
        artifact_id: artifact.artifact_id.clone(),
        source_system: source.source.system.clone(),
        source_digest: format!("{:x}", Sha256::digest(ns.as_bytes())),
        identity_bindings: mapping
            .identity_bindings
            .iter()
            .map(|b| (b.source_key.clone(), b.clone()))
            .collect(),
        actions: Vec::new(),
        action_artifacts: Vec::new(),
        coverage: Vec::new(),
        entitlement_coverage: Vec::new(),
        maps: Vec::new(),
        entitlement_maps: Vec::new(),
    };
    let mut errors = Vec::new();
    let ctx = MapCompileCtx {
        artifact,
        mapping,
        src_idx: &src_idx,
        model,
        maps_by_id: &maps_by_id,
        feed_decl: feed_decl.as_ref(),
        refs_by_key: &refs_by_key,
    };
    for (i, map) in mapping.maps.iter().enumerate() {
        match compile_map(&ctx, map, i) {
            Ok((m, acts, cov)) => {
                out.maps.push(m);
                out.actions.extend(acts);
                out.coverage.push(cov);
            }
            Err(f) => errors.push(*f),
        }
    }
    for (i, map) in mapping.entitlements.iter().enumerate() {
        match entitlement::compile(artifact, map, i, &src_idx, model) {
            Ok((m, act, cov)) => {
                out.entitlement_maps.push(m);
                out.actions.extend(act);
                out.entitlement_coverage.push(cov);
            }
            Err(f) => errors.push(*f),
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    out.action_artifacts = build_action_envelopes(artifact, &out.actions)?;
    Ok(out)
}

fn build_action_envelopes(
    artifact: &ArtifactEnvelope,
    actions: &[ActionRoot],
) -> Result<Vec<ArtifactEnvelope>, Vec<Diagnostic>> {
    actions
        .iter()
        .map(|root| {
            let payload = serde_json::to_value(root)
                .and_then(serde_json::from_value)
                .map_err(|f| vec![err(c::UNENCODABLE_MEMBER, f.to_string(), Span::pointer(""))])?;
            let dependencies = root.effect_program.as_ref().map_or_default(|p| {
                let t = p.target();
                vec![ArtifactDependency {
                    artifact_id: t.entity_artifact_id.to_owned(),
                    kind: ArtifactKind::Entity,
                    version: Some(t.entity_artifact_version.to_owned()),
                    required: true,
                }]
            });
            Ok(ArtifactEnvelope {
                ir_version: SUPPORTED_IR_VERSION.to_owned(),
                artifact_id: root.action_id.clone(),
                namespace: artifact.namespace.clone(),
                name: root.action_id.clone(),
                version: artifact.version.clone(),
                lifecycle: artifact.lifecycle.clone(),
                scope: artifact.scope.clone(),
                dependencies,
                provenance: artifact.provenance.clone(),
                payload: ArtifactPayload::Action(payload),
            })
        })
        .collect()
}

impl CompiledMapping {
    /// The mapping key `<artifactId>@<version>`.
    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }

    /// The source system the mapping's source schema names.
    #[must_use]
    pub fn source_system(&self) -> &str {
        &self.source_system
    }

    pub(super) fn artifact_id(&self) -> &str {
        &self.artifact_id
    }

    pub(super) fn source_digest(&self) -> &str {
        &self.source_digest
    }

    pub(super) fn identity_binding(&self, key: &str) -> Option<&IdentityBinding> {
        self.identity_bindings.get(key)
    }

    pub(super) const fn identity_bindings(&self) -> &BTreeMap<String, IdentityBinding> {
        &self.identity_bindings
    }

    /// The compiled action roots.
    #[must_use]
    pub fn actions(&self) -> &[ActionRoot] {
        &self.actions
    }

    /// The coverage of every map, in map order.
    #[must_use]
    pub fn coverage(&self) -> &[MappingCoverage] {
        &self.coverage
    }

    /// The exact, narrowed, or missing coverage of declared permission map families.
    #[must_use]
    pub fn entitlement_coverage(&self) -> &[EntitlementCoverageReport] {
        &self.entitlement_coverage
    }

    /// Return the declarative entitlement map id that owns `key`, if its namespace matches.
    #[must_use]
    pub fn owned_entitlement_map_id(&self, key: &str) -> Option<String> {
        entitlement::owned_map_id(&self.artifact_id, &self.source_digest, key)
    }

    /// The compiled actions as `action` artifacts.
    #[must_use]
    pub fn action_artifacts(&self) -> &[ArtifactEnvelope] {
        &self.action_artifacts
    }

    /// Apply the mapping to `documents`, recorded at `recorded_at`.
    ///
    /// # Errors
    /// Diagnostics for every refused row.
    pub fn apply(
        &self,
        documents: &[SourceDocument],
        recorded_at: &UtcTimestamp,
    ) -> Result<Vec<MappedRecord>, Vec<Diagnostic>> {
        self.apply_explained(documents, recorded_at)
            .map_err(|rs| rs.iter().map(RowRefusal::diagnostic).collect())
    }

    /// [`Self::apply`] with each refusal explained (`MAP-EXPLAIN-1`).
    ///
    /// # Errors
    /// One [`RowRefusal`] per refused map and row.
    pub fn apply_explained(
        &self,
        documents: &[SourceDocument],
        recorded_at: &UtcTimestamp,
    ) -> Result<Vec<MappedRecord>, Vec<RowRefusal>> {
        self.apply_derived(documents, recorded_at, Derivation::CURRENT)
    }

    /// [`Self::apply_explained`] under an exact runtime [`Derivation`].
    ///
    /// # Errors
    /// As [`Self::apply_explained`].
    pub fn apply_derived(
        &self,
        documents: &[SourceDocument],
        recorded_at: &UtcTimestamp,
        derivation: Derivation,
    ) -> Result<Vec<MappedRecord>, Vec<RowRefusal>> {
        let (mut records, mut findings) = (Vec::new(), Vec::new());
        for map in &self.maps {
            for (index, doc) in documents.iter().enumerate() {
                for row in compile_runtime::rows(map, doc) {
                    match compile_runtime::apply_row(self, map, row, doc, recorded_at, derivation) {
                        Ok(Some(rec)) => records.push(rec),
                        Ok(None) => {}
                        Err(r) => findings.push(RowRefusal {
                            code: r.code,
                            map: map.id.clone(),
                            document: index,
                            field: r.field.map(|f| *f),
                            reason: r.reason,
                        }),
                    }
                }
            }
        }
        if findings.is_empty() {
            Ok(records)
        } else {
            Err(findings)
        }
    }

    /// Object types a record of `dataset` can write and link to (`INGEST-GROUP-1`).
    #[must_use]
    pub fn footprint(&self, dataset: &str) -> (BTreeSet<String>, BTreeSet<String>) {
        let (mut writes, mut links) = (BTreeSet::new(), BTreeSet::new());
        for map in &self.maps {
            if map
                .nested_in
                .as_ref()
                .map_or(map.dataset.as_str(), |n| n.dataset.as_str())
                == dataset
            {
                writes.insert(map.object_type.as_str().to_owned());
                links.extend(map.links.iter().map(|l| l.target_type.as_str().to_owned()));
            }
        }
        (writes, links)
    }

    /// Apply a complete source snapshot and reconcile entitlement keys owned by this mapping.
    ///
    /// # Errors
    /// Diagnostics when required datasets are incomplete, keys are outside namespace, or evaluation fails.
    pub fn apply_complete_snapshot(
        &self,
        documents: &[SourceDocument],
        complete_datasets: &BTreeSet<String>,
        previously_owned_entitlements: &BTreeMap<String, BTreeSet<String>>,
        recorded_at: &UtcTimestamp,
    ) -> Result<MappedSnapshot, Vec<Diagnostic>> {
        super::entitlement_runtime::apply_complete_snapshot(
            self,
            &self.entitlement_maps,
            documents,
            complete_datasets,
            previously_owned_entitlements,
            recorded_at,
        )
    }

    /// What a source delete of `document` means for every top-level map of its dataset.
    ///
    /// # Errors
    /// Key evaluation, malformed record, or unsafe entitlement dataset delete findings.
    pub fn apply_delete(
        &self,
        document: &SourceDocument,
        recorded_at: &UtcTimestamp,
    ) -> Result<Vec<MappedDelete>, Vec<Diagnostic>> {
        if entitlement::delete_is_unsafe(&self.entitlement_maps, &document.dataset) {
            let msg = format!(
                "deleting from {:?} can invalidate joined entitlements; reconcile a complete snapshot to emit mapping-owned deletes",
                document.dataset
            );
            return Err(vec![err(
                c::INCOMPLETE_ENTITLEMENT_SNAPSHOT,
                msg,
                Span::pointer("/documents/0"),
            )]);
        }
        let (mut deletes, mut findings, at) = (
            Vec::new(),
            Vec::new(),
            Span::from_segments(["documents", "0"]),
        );
        for map in &self.maps {
            if map.nested_in.is_some() || document.dataset != map.dataset {
                continue;
            }
            match compile_runtime::delete_row(self, map, document, recorded_at) {
                Ok(Some(d)) => deletes.push(d),
                Ok(None) => {}
                Err((code, msg)) => {
                    findings.push(err(code, format!("map {:?}: {msg}", map.id), at.clone()));
                }
            }
        }
        if findings.is_empty() {
            Ok(deletes)
        } else {
            Err(findings)
        }
    }

    /// The source-owned retirement template for an output actually emitted by this mapping.
    ///
    /// # Errors
    /// Refuses a record from another mapping version or an unknown map.
    pub fn retirement_for_record(
        &self,
        record: &MappedRecord,
        recorded_at: &UtcTimestamp,
    ) -> Result<MappedDelete, String> {
        if record.provenance.mapping_version.as_str() != self.key() {
            return Err("retirement record belongs to another mapping version".into());
        }
        let map = self
            .maps
            .iter()
            .find(|m| m.id == record.map)
            .ok_or("retirement record names an unknown map")?;
        let prov = |member: &str| {
            let mut p = record.provenance.clone();
            p.recorded_at = recorded_at.clone();
            p.transform = Some(format!("{}.{member}", map.id));
            p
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
                        provenance: prov(lc.property.as_str()),
                    })
            })
            .collect();
        Ok(MappedDelete {
            map: record.map.clone(),
            object_type: record.object_type.clone(),
            key: record.key.clone(),
            lifecycle_snapshots,
            provenance: prov("delete"),
        })
    }

    pub(super) fn provenance(
        &self,
        map: &CompiledMap,
        source_record: &str,
        member: &str,
        document: &SourceDocument,
        recorded_at: &UtcTimestamp,
        meta: Option<&PropertyProvenance>,
    ) -> InstanceProvenance {
        InstanceProvenance {
            source: SourceRecordRef::new(
                self.source_system.clone(),
                format!("{}/{source_record}", map.dataset),
            ),
            mapping_version: MappingVersion(self.key.clone()),
            transform: Some(format!("{}.{member}", map.id)),
            observed_at: document.observed_at.clone(),
            recorded_at: recorded_at.clone(),
            source_fields: meta.map_or_else(Vec::new, |m| m.source_fields.clone()),
            markings: meta.map_or_else(Vec::new, |m| m.markings.clone()),
            upstream: Vec::new(),
        }
    }
}

#[cfg(test)]
mod nested_budget_tests {
    #![allow(
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing,
        reason = "focused unit tests"
    )]

    use super::*;
    use crate::mapping::compile_codec::{conform, conform_runtime};

    #[test]
    fn mapping_and_action_wire_decimals_correspond() {
        let wire: norn_ir::JsonValue =
            serde_json::from_str(r#"{"type":"number","nornType":{"kind":"decimal","scale":18}}"#)
                .expect("schema json");
        let action = norn_expr::schema::Schema::parse_action(&wire, "amount").expect("schema");
        let samples = "0|-0|5|-5|+5|05|-05|00|0.5|.5|5.|-0.0|1e3|1E3|1.5e-2| 5|5 |\t5|1,234|1_000||-|\
            1234.5000|0.000000000000000001|9999999999.5|79228162514264337593543950336|\
            -79228162514264337593543950336|NaN|Infinity|0x10";
        let samples: Vec<String> = samples.split('|').map(str::to_owned).collect();
        crate::hegel(512, |tc| {
            use norn_testkit::hegel::generators::{from_regex, sampled_from};
            let text = tc.draw(norn_testkit::hegel::one_of![
                sampled_from(samples.clone()),
                from_regex("[-+]?[0-9]{0,10}(\\.[0-9]{0,18})?"),
                from_regex("[-+]?[0-9]{1,3}[eE]-?[0-7]"),
                from_regex("[-+ \t.eE_,xNaInfity]{0,6}[0-9]{0,4}"),
            ]);
            let raw = norn_canonical::JsonValue::String(text.clone());
            let mapped = conform(Some(&raw), &Type::Number, Derivation::V2);
            let decoded = conform_runtime(Some(&raw), &Type::Number, Derivation::V2);
            let wired =
                action.decode_action_input(norn_ir::RuntimeValue::String(text.clone()), "amount");
            assert_eq!(decoded.as_ref().ok(), wired.as_ref().ok(), "{text:?}");
            match (&mapped, &wired) {
                (
                    Ok(norn_expr::Value::Number(mapped)),
                    Ok(norn_ir::RuntimeValue::Number(wired)),
                ) => {
                    assert_eq!(mapped.as_str(), wired.canonical(), "{text:?}");
                }
                (Err(_), Err(_)) => {}
                _ => panic!("{text:?}: mapping {mapped:?}, action {wired:?}"),
            }
        });
    }
}
