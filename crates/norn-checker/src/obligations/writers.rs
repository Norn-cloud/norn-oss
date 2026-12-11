//! Single authoritative effective-catalog writer inventory for `obligations`.
//!
//! Computes every writer's target types and field write effects over
//! `(pool, catalog)` using full `is_a` subtype and interface lineage resolution
//! via [`EffectiveCatalog`], covering `UpsertInputObject`, `FireTransition`,
//! `MutateParentWithRows` (both parent `object_kind` and child `row_kind`s),
//! `Mapping`, `Rule`, `Connector`, and lifecycle transitions, while failing
//! closed (`WriterEffect::Open`) on any undecodable or unresolved effect.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::mapping::MappingDocument;
use norn_ir::{
    ActionEffectProgram, ActionRoot, ArtifactEnvelope, ArtifactKind, ConnectorMapping,
    ConnectorRoot, EntityRoot, JsonValue, LawIR, UpsertWriteMode, WriteChange,
};

use crate::entity_artifacts::{Decoded, decode_v2};
use crate::lifecycle_writes::FactSchema;
use crate::verification::LawWriter;
use crate::{EffectiveCatalog, EffectiveObjectType};

use super::frame_core::{
    TypeRelation, WriteTargetKind, WriterCoverage, frame_preservation_holds, is_subtype_or_equal,
    writer_effective_mask, writer_is_open, writer_matches_subject,
};

/// Outcome of evaluating frame preservation for one law.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PreservationOutcome {
    /// An open writer or overlapping matching writer blocks frame preservation.
    Blocked,
    /// Frame preservation holds and the law's subject/reads are mutable.
    DisjointMutable,
    /// Frame preservation holds and the law's subject or all read fields are immutable.
    DisjointImmutable,
}

/// Classified write effect of one artifact or lifecycle transition.
#[derive(Debug, Clone)]
pub(crate) enum WriterEffect {
    /// Lifecycle transition modifying exactly one lifecycle property on `object_type`.
    Transition {
        object_type: String,
        property: String,
    },
    /// Closed writer targeting resolved object/interface names with an optional
    /// closed set of fields modified on existing instances (`None` = whole object).
    Closed {
        targets: BTreeSet<String>,
        preservation_fields: Option<BTreeSet<String>>,
        respects_immutability: bool,
    },
    /// Undecodable, unresolved, or opaque writer that conservatively touches
    /// every type and field.
    Open,
}

/// One writer entry in the effective-catalog inventory.
#[derive(Debug, Clone)]
struct WriterEntry {
    writer: LawWriter,
    effect: WriterEffect,
}

/// Preservation summary for one law's subject and direct field reads, computed
/// through the Verus-verified [`super::frame_core`] decision core.
#[derive(Debug, Clone)]
pub(crate) struct LawPreservationSummary {
    /// Frame-preservation verdict and immutability status.
    pub(crate) outcome: PreservationOutcome,
    /// Matching lifecycle transition writers (checked via `induction::build`).
    pub(crate) matching_transitions: BTreeSet<LawWriter>,
    /// All matching writers (transitions and closed disjoint artifact writers),
    /// sorted deterministically for canonical evidence commitment.
    pub(crate) matching_writers: BTreeSet<LawWriter>,
}

/// Authoritative writer inventory over `(pool, catalog)`.
pub(crate) struct WriterInventory<'a> {
    pool: &'a [ArtifactEnvelope],
    catalog: &'a EffectiveCatalog,
    entries: Vec<WriterEntry>,
    artifact_effects: BTreeMap<String, Option<WriterEffect>>,
}

impl<'a> WriterInventory<'a> {
    /// Construct the single writer inventory over `(pool, catalog)`.
    #[must_use]
    pub(crate) fn build(pool: &'a [ArtifactEnvelope], catalog: &'a EffectiveCatalog) -> Self {
        let mut entries = Vec::new();
        for name in catalog.object_type_names() {
            let Some(Ok(object)) = catalog.object_type_named(name) else {
                continue;
            };
            for lifecycle in &object.lifecycles {
                for transition in &lifecycle.lifecycle.transitions {
                    let object_type = object.name.as_str().to_owned();
                    let property = lifecycle.lifecycle.property.as_str().to_owned();
                    entries.push(WriterEntry {
                        writer: LawWriter::Transition {
                            object_type: object_type.clone(),
                            property: property.clone(),
                            transition: transition.id.as_str().to_owned(),
                        },
                        effect: WriterEffect::Transition {
                            object_type,
                            property,
                        },
                    });
                }
            }
        }

        let effective_artifacts: BTreeMap<&str, &ArtifactEnvelope> = pool
            .iter()
            .map(|artifact| (artifact.artifact_id.as_str(), artifact))
            .collect();

        let mut artifact_effects = BTreeMap::new();
        for (artifact_id, artifact) in effective_artifacts {
            let classified = classify_artifact(artifact, catalog);
            if let Some(effect) = &classified {
                entries.push(WriterEntry {
                    writer: LawWriter::Artifact {
                        artifact_id: artifact_id.to_owned(),
                    },
                    effect: effect.clone(),
                });
            }
            artifact_effects.insert(artifact_id.to_owned(), classified);
        }

        Self {
            pool,
            catalog,
            entries,
            artifact_effects,
        }
    }

    /// Evaluate frame preservation for a law on `subject` reading `reads`.
    #[must_use]
    pub(crate) fn law_preservation_summary(
        &self,
        subject: &str,
        reads: &BTreeSet<String>,
    ) -> LawPreservationSummary {
        let immutable_reads = is_immutable_entity(self.pool, self.catalog, subject)
            || all_reads_immutable_after_create(self.catalog, subject, reads);

        let mut field_bits: BTreeMap<&str, u32> = BTreeMap::new();
        let mut law_reads_mask = 0_u64;
        let mut has_open_writer = false;

        for (index, field) in reads.iter().enumerate() {
            if let Ok(bit) = u32::try_from(index)
                && let Some(shifted) = 1_u64.checked_shl(bit)
            {
                field_bits.insert(field.as_str(), bit);
                law_reads_mask |= shifted;
            } else {
                has_open_writer = true;
            }
        }

        let mut coverage = if has_open_writer {
            WriterCoverage::HasOpenWriter
        } else {
            WriterCoverage::NoneMatching
        };
        let mut writer_writes_mask = 0_u64;
        let mut matching_transitions = BTreeSet::new();
        let mut matching_writers = BTreeSet::new();

        for entry in &self.entries {
            let target = self.classify_target(&entry.effect, subject, &field_bits, immutable_reads);
            if writer_is_open(target) {
                coverage = WriterCoverage::HasOpenWriter;
            }
            if writer_matches_subject(target) {
                if coverage == WriterCoverage::NoneMatching {
                    coverage = WriterCoverage::ClosedMatching;
                }
                writer_writes_mask |= writer_effective_mask(target);
                matching_writers.insert(entry.writer.clone());
                if matches!(entry.writer, LawWriter::Transition { .. }) {
                    matching_transitions.insert(entry.writer.clone());
                }
            }
        }

        let outcome = if !frame_preservation_holds(law_reads_mask, writer_writes_mask, coverage) {
            PreservationOutcome::Blocked
        } else if immutable_reads {
            PreservationOutcome::DisjointImmutable
        } else {
            PreservationOutcome::DisjointMutable
        };

        LawPreservationSummary {
            outcome,
            matching_transitions,
            matching_writers,
        }
    }

    /// All object/interface types relevant to `law`: its subject, declared
    /// `scope.object_types`, and every subtype or interface implementor in
    /// `catalog`.
    #[must_use]
    pub(crate) fn relevant_types_for_law(&self, law: &LawIR) -> BTreeSet<String> {
        let mut seeds: BTreeSet<String> = law.scope.object_types.iter().cloned().collect();
        seeds.insert(law.subject.clone());
        let mut relevant = seeds.clone();
        for name in self.catalog.object_type_names() {
            let Some(Ok(object)) = self.catalog.object_type_named(name) else {
                continue;
            };
            if object_matches_seed_types(object, &seeds) {
                relevant.insert(name.to_owned());
            }
        }
        relevant
    }

    /// Whether `writer` can affect any type in `relevant_types`.
    #[must_use]
    pub(crate) fn writer_relevant_to_types(
        &self,
        writer: &LawWriter,
        relevant_types: &BTreeSet<String>,
    ) -> bool {
        match writer {
            LawWriter::Transition { object_type, .. } => {
                self.target_touches_any(object_type, relevant_types)
            }
            LawWriter::Artifact { artifact_id } => {
                self.artifact_relevant_to_types(artifact_id, relevant_types)
            }
        }
    }

    /// Whether the artifact identified by `artifact_id` can write to any type
    /// in `relevant_types`. Fails closed for unknown or unresolved artifacts.
    #[must_use]
    pub(crate) fn artifact_relevant_to_types(
        &self,
        artifact_id: &str,
        relevant_types: &BTreeSet<String>,
    ) -> bool {
        let Some(classified) = self.artifact_effects.get(artifact_id) else {
            return true;
        };
        let Some(effect) = classified else {
            return false;
        };
        match effect {
            WriterEffect::Open => true,
            WriterEffect::Transition { object_type, .. } => {
                self.target_touches_any(object_type, relevant_types)
            }
            WriterEffect::Closed { targets, .. } => targets
                .iter()
                .any(|target| self.target_touches_any(target, relevant_types)),
        }
    }

    /// Whether any candidate artifact in `candidates` writes to any type
    /// relevant to `law` (or introduces an open/unresolved writer).
    #[must_use]
    pub(crate) fn candidate_affects_law(
        &self,
        candidates: &[ArtifactEnvelope],
        law: &LawIR,
    ) -> bool {
        let relevant = self.relevant_types_for_law(law);
        for candidate in candidates {
            match candidate.kind() {
                ArtifactKind::Action
                | ArtifactKind::Mapping
                | ArtifactKind::Rule
                | ArtifactKind::Connector => {
                    if self.artifact_relevant_to_types(&candidate.artifact_id, &relevant) {
                        return true;
                    }
                }
                ArtifactKind::Entity => {
                    if let Decoded::Root(root) = decode_v2(candidate)
                        && let EntityRoot::V2(v2) = &*root
                        && !v2.object_type.lifecycles.is_empty()
                        && self.target_touches_any(v2.object_type.name.as_str(), &relevant)
                    {
                        return true;
                    }
                }
                ArtifactKind::Relation
                | ArtifactKind::Widget
                | ArtifactKind::Customization
                | ArtifactKind::Setting
                | ArtifactKind::BusinessPack
                | ArtifactKind::Policy
                | ArtifactKind::Derived
                | ArtifactKind::SourceSchema
                | ArtifactKind::Law
                | ArtifactKind::DefinedConcept
                | ArtifactKind::Labels
                | ArtifactKind::Model => {}
            }
        }
        false
    }

    fn target_touches_any(&self, target: &str, relevant_types: &BTreeSet<String>) -> bool {
        relevant_types
            .iter()
            .any(|subject| target_matches_subject(self.catalog, target, subject) != Some(false))
    }

    fn classify_target(
        &self,
        effect: &WriterEffect,
        subject: &str,
        field_bits: &BTreeMap<&str, u32>,
        immutable_reads: bool,
    ) -> WriteTargetKind {
        match effect {
            WriterEffect::Open => WriteTargetKind::OpenWriteAll,
            WriterEffect::Transition {
                object_type,
                property,
            } => match target_matches_subject(self.catalog, object_type, subject) {
                None => WriteTargetKind::OpenWriteAll,
                Some(false) => WriteTargetKind::ClosedExact {
                    is_subtype_or_equal: false,
                    writes_mask: 0_u64,
                },
                Some(true) => WriteTargetKind::ClosedExact {
                    is_subtype_or_equal: true,
                    writes_mask: field_bit_mask(field_bits, property.as_str()),
                },
            },
            WriterEffect::Closed {
                targets,
                preservation_fields,
                respects_immutability,
            } => {
                let mut any_match = false;
                for target in targets {
                    match target_matches_subject(self.catalog, target, subject) {
                        None => return WriteTargetKind::OpenWriteAll,
                        Some(true) => any_match = true,
                        Some(false) => {}
                    }
                }
                if !any_match {
                    return WriteTargetKind::ClosedExact {
                        is_subtype_or_equal: false,
                        writes_mask: 0_u64,
                    };
                }
                if *respects_immutability && immutable_reads {
                    return WriteTargetKind::ClosedExact {
                        is_subtype_or_equal: true,
                        writes_mask: 0_u64,
                    };
                }
                match preservation_fields {
                    Some(fields) => {
                        let mut writes_mask = 0_u64;
                        for field in fields {
                            writes_mask |= field_bit_mask(field_bits, field.as_str());
                        }
                        WriteTargetKind::ClosedExact {
                            is_subtype_or_equal: true,
                            writes_mask,
                        }
                    }
                    None => WriteTargetKind::ClosedWholeObject {
                        is_subtype_or_equal: true,
                    },
                }
            }
        }
    }
}

fn field_bit_mask(field_bits: &BTreeMap<&str, u32>, field: &str) -> u64 {
    field_bits
        .get(field)
        .and_then(|bit| 1_u64.checked_shl(*bit))
        .unwrap_or(0_u64)
}

fn object_matches_seed_types(object: &EffectiveObjectType, seeds: &BTreeSet<String>) -> bool {
    object
        .lineage
        .iter()
        .any(|ancestor| seeds.contains(ancestor.as_str()))
        || object
            .interfaces
            .iter()
            .any(|iface| seeds.contains(iface.as_str()))
}

/// Whether `candidate` overlaps `subject` through identity, `is_a` subtype
/// lineage, or interface implementation in `catalog`.
///
/// Returns `None` when `candidate` or `subject` cannot be resolved in `catalog`
/// (except the well-known synthetic entitlement target `"core.Entitlement"` when
/// `subject` is resolved to another type), forcing callers to fail closed.
pub(crate) fn target_matches_subject(
    catalog: &EffectiveCatalog,
    candidate: &str,
    subject: &str,
) -> Option<bool> {
    if candidate == subject {
        return Some(is_subtype_or_equal(TypeRelation::Same));
    }
    let candidate_resolved = catalog.target_types(candidate);
    let subject_resolved = catalog.target_types(subject);

    let candidate_obj = catalog.object_type_named(candidate).and_then(Result::ok);
    let subject_obj = catalog.object_type_named(subject).and_then(Result::ok);

    let has_ancestor_match = candidate_obj
        .is_some_and(|obj| obj.lineage.iter().any(|anc| anc.as_str() == subject))
        || subject_obj.is_some_and(|obj| obj.lineage.iter().any(|anc| anc.as_str() == candidate));
    if has_ancestor_match {
        return Some(is_subtype_or_equal(TypeRelation::Lineage));
    }

    let has_interface_match = candidate_obj
        .is_some_and(|obj| obj.interfaces.iter().any(|iface| iface.as_str() == subject))
        || subject_obj.is_some_and(|obj| {
            obj.interfaces
                .iter()
                .any(|iface| iface.as_str() == candidate)
        });
    if has_interface_match {
        return Some(is_subtype_or_equal(TypeRelation::Interface));
    }

    match (candidate_resolved, subject_resolved) {
        (Some(cand_set), Some(subj_set)) => {
            let relation = if cand_set.is_disjoint(&subj_set) {
                TypeRelation::Disjoint
            } else {
                TypeRelation::Interface
            };
            Some(is_subtype_or_equal(relation))
        }
        (None, Some(_)) if candidate == "core.Entitlement" => {
            Some(is_subtype_or_equal(TypeRelation::Disjoint))
        }
        (None, Some(_) | None) | (Some(_), None) => None,
    }
}

fn is_immutable_entity(
    pool: &[ArtifactEnvelope],
    catalog: &EffectiveCatalog,
    subject: &str,
) -> bool {
    let mut lineage: BTreeSet<&str> = BTreeSet::from([subject]);
    if let Some(Ok(object)) = catalog.object_type_named(subject) {
        for ancestor in &object.lineage {
            lineage.insert(ancestor.as_str());
        }
    }
    pool.iter().any(|artifact| {
        artifact.kind() == ArtifactKind::Entity
            && matches!(
                decode_v2(artifact),
                Decoded::Root(root)
                    if matches!(&*root, EntityRoot::V2(v2) if v2.object_type.immutable && lineage.contains(v2.object_type.name.as_str()))
            )
    })
}

fn all_reads_immutable_after_create(
    catalog: &EffectiveCatalog,
    subject: &str,
    reads: &BTreeSet<String>,
) -> bool {
    !reads.is_empty()
        && catalog
            .object_type_named(subject)
            .and_then(Result::ok)
            .is_some_and(|object| {
                reads.iter().all(|field| {
                    object
                        .property(field)
                        .is_some_and(crate::EffectiveProperty::immutable_after_create)
                })
            })
}

fn classify_artifact(
    artifact: &ArtifactEnvelope,
    catalog: &EffectiveCatalog,
) -> Option<WriterEffect> {
    match artifact.kind() {
        ArtifactKind::Action => Some(classify_action(artifact, catalog)),
        ArtifactKind::Mapping => classify_mapping(artifact, catalog),
        ArtifactKind::Rule => classify_rule(artifact),
        ArtifactKind::Connector => Some(classify_connector(artifact)),
        ArtifactKind::Entity
        | ArtifactKind::Relation
        | ArtifactKind::Widget
        | ArtifactKind::Customization
        | ArtifactKind::Setting
        | ArtifactKind::BusinessPack
        | ArtifactKind::Policy
        | ArtifactKind::Derived
        | ArtifactKind::SourceSchema
        | ArtifactKind::Law
        | ArtifactKind::DefinedConcept
        | ArtifactKind::Labels
        | ArtifactKind::Model => None,
    }
}

fn closed_action_written_fields(action: &ActionRoot) -> Option<BTreeSet<String>> {
    if action.synchronous_rule.is_some() {
        return None;
    }
    if !matches!(
        action.input_schema.get("additionalProperties"),
        Some(JsonValue::Bool(false))
    ) {
        return None;
    }
    let properties = action.input_schema.get("properties")?.as_object()?;
    let mut fields: BTreeSet<String> = properties.keys().cloned().collect();
    for derivation in &action.derive {
        fields.insert(derivation.field.clone());
    }
    Some(fields)
}

const V2_EXT_KEY: &str = "norn.v2/1.0.0";

fn v2_non_empty_array(container: &BTreeMap<String, JsonValue>, key: &str) -> bool {
    container
        .get(key)
        .and_then(JsonValue::as_array)
        .is_some_and(|items| !items.is_empty())
}

fn v2_str<'a>(obj: &'a BTreeMap<String, JsonValue>, key: &str) -> Option<&'a str> {
    obj.get(key).and_then(JsonValue::as_string)
}

fn v2_arr<'a>(obj: &'a BTreeMap<String, JsonValue>, key: &str) -> &'a [JsonValue] {
    obj.get(key)
        .and_then(JsonValue::as_array)
        .unwrap_or_default()
}

enum V2FieldPrecision {
    Closed(BTreeSet<String>),
    WholeObject,
    Open,
}

impl V2FieldPrecision {
    fn insert(&mut self, field: String) {
        if let Self::Closed(fields) = self {
            fields.insert(field);
        }
    }

    fn widen_to_whole_object(&mut self) {
        if matches!(self, Self::Closed(_)) {
            *self = Self::WholeObject;
        }
    }
}

struct V2ActionScan {
    targets: BTreeSet<String>,
    precision: V2FieldPrecision,
    saw_existing_write: bool,
}

fn scan_v2_action_writes(
    act: &BTreeMap<String, JsonValue>,
    targets: BTreeSet<String>,
) -> V2ActionScan {
    let mut binding_types: BTreeMap<&str, &str> = BTreeMap::new();
    let mut produced: BTreeSet<&str> = BTreeSet::new();
    let mut scan = V2ActionScan {
        targets,
        precision: V2FieldPrecision::Closed(BTreeSet::new()),
        saw_existing_write: false,
    };
    if let Some(contract) = act.get("contract").and_then(JsonValue::as_object) {
        for binding in v2_arr(contract, "bindings") {
            if let Some(obj) = binding.as_object()
                && let (Some(name), Some(object_type)) =
                    (v2_str(obj, "name"), v2_str(obj, "objectType"))
            {
                binding_types.insert(name, object_type);
                if v2_str(obj, "mode") == Some("produce") {
                    produced.insert(name);
                    scan.targets.insert(object_type.to_owned());
                }
            }
        }
    }
    for write in v2_arr(act, "writes") {
        let Some(obj) = write.as_object() else {
            scan.precision.widen_to_whole_object();
            continue;
        };
        let Some(object_type) = v2_str(obj, "objectType") else {
            scan.precision = V2FieldPrecision::Open;
            return scan;
        };
        scan.targets.insert(object_type.to_owned());
        if v2_str(obj, "binding").is_none_or(|b| !BTreeSet::contains(&produced, b)) {
            scan.saw_existing_write = true;
            if let Some(prop) = v2_str(obj, "property") {
                scan.precision.insert(prop.to_owned());
            } else {
                scan.precision.widen_to_whole_object();
            }
        }
    }
    scan_v2_extra_writes(act, &binding_types, &produced, &mut scan);
    scan
}

fn scan_v2_extra_writes(
    act: &BTreeMap<String, JsonValue>,
    binding_types: &BTreeMap<&str, &str>,
    produced: &BTreeSet<&str>,
    scan: &mut V2ActionScan,
) {
    for link in v2_arr(act, "linkWrites") {
        if let Some(obj) = link.as_object() {
            if let Some(object_type) = v2_str(obj, "objectType") {
                scan.targets.insert(object_type.to_owned());
            }
            if v2_str(obj, "alias").is_none_or(|a| !BTreeSet::contains(produced, a)) {
                scan.saw_existing_write = true;
                if let Some(link_id) = v2_str(obj, "link") {
                    scan.precision.insert(link_id.to_owned());
                } else {
                    scan.precision.widen_to_whole_object();
                }
            }
        }
    }
    let rows_list = v2_arr(act, "ownedRows");
    if !rows_list.is_empty() {
        scan.precision.widen_to_whole_object();
        for rows in rows_list {
            if let Some(obj) = rows.as_object() {
                if let Some(child_type) = v2_str(obj, "childType") {
                    scan.targets.insert(child_type.to_owned());
                }
                if let Some(parent) =
                    v2_str(obj, "binding").and_then(|alias| binding_types.get(alias).copied())
                {
                    scan.targets.insert(parent.to_owned());
                }
            }
        }
    }
    if let Some(receipt) = act.get("acceptReceipt").and_then(JsonValue::as_object) {
        let binding = v2_str(receipt, "binding");
        if let Some(object_type) = binding.and_then(|alias| binding_types.get(alias).copied()) {
            scan.targets.insert(object_type.to_owned());
        }
        if binding.is_none_or(|b| !BTreeSet::contains(produced, b)) {
            scan.saw_existing_write = true;
            if let Some(digest) = v2_str(receipt, "digestProperty") {
                scan.precision.insert(digest.to_owned());
            } else {
                scan.precision.widen_to_whole_object();
            }
            if let Some(bindings) = receipt.get("resultBindings").and_then(JsonValue::as_object) {
                for key in bindings.keys() {
                    scan.precision.insert(key.clone());
                }
            }
        }
    }
}

fn classify_v2_action(
    action: &ActionRoot,
    v2_ext: &BTreeMap<String, JsonValue>,
    targets: BTreeSet<String>,
) -> WriterEffect {
    let v2_action = v2_ext.get("action").and_then(JsonValue::as_object);
    if v2_non_empty_array(v2_ext, "quantityEffects")
        || v2_non_empty_array(v2_ext, "commands")
        || v2_action.is_some_and(|act| {
            v2_non_empty_array(act, "commands")
                || v2_non_empty_array(act, "quantityEffects")
                || v2_non_empty_array(act, "transfers")
        })
    {
        return WriterEffect::Open;
    }
    let Some(act) = v2_action else {
        return if targets.is_empty() {
            WriterEffect::Open
        } else {
            WriterEffect::Closed {
                targets,
                preservation_fields: None,
                respects_immutability: false,
            }
        };
    };
    let scan = scan_v2_action_writes(act, targets);
    if matches!(scan.precision, V2FieldPrecision::Open) || scan.targets.is_empty() {
        return WriterEffect::Open;
    }
    let has_delete = action
        .writes
        .iter()
        .any(|w| w.change == WriteChange::Deleted);
    let has_unexplained_modify = !scan.saw_existing_write
        && action
            .writes
            .iter()
            .any(|w| w.change == WriteChange::Modified);
    let preservation_fields = match scan.precision {
        V2FieldPrecision::Closed(fields)
            if scan.targets.len() == 1 && !has_delete && !has_unexplained_modify =>
        {
            Some(fields)
        }
        V2FieldPrecision::Closed(_) | V2FieldPrecision::WholeObject | V2FieldPrecision::Open => {
            None
        }
    };
    WriterEffect::Closed {
        targets: scan.targets,
        preservation_fields,
        respects_immutability: false,
    }
}

fn classify_action(artifact: &ArtifactEnvelope, catalog: &EffectiveCatalog) -> WriterEffect {
    let Ok(payload) = serde_json::to_value(artifact.payload.to_json_value()) else {
        return WriterEffect::Open;
    };
    let Ok(action) = serde_json::from_value::<ActionRoot>(payload) else {
        return WriterEffect::Open;
    };
    if action.synchronous_rule.is_some()
        || !action.commands.is_empty()
        || action.quantity_effect.is_some()
    {
        return WriterEffect::Open;
    }
    let targets: BTreeSet<String> = action
        .writes
        .iter()
        .map(|write| write.entity_kind.clone())
        .collect();
    let Some(program) = &action.effect_program else {
        if let Some(v2_ext) = action
            .extensions
            .as_ref()
            .and_then(|ext| ext.get(V2_EXT_KEY))
            .and_then(JsonValue::as_object)
        {
            return classify_v2_action(&action, v2_ext, targets);
        }
        return if targets.is_empty() {
            WriterEffect::Open
        } else {
            WriterEffect::Closed {
                targets,
                preservation_fields: None,
                respects_immutability: false,
            }
        };
    };
    classify_effect_program(&action, program, targets, catalog)
}

fn classify_effect_program(
    action: &ActionRoot,
    program: &ActionEffectProgram,
    mut targets: BTreeSet<String>,
    catalog: &EffectiveCatalog,
) -> WriterEffect {
    match program {
        ActionEffectProgram::UpsertInputObject {
            object_kind,
            write_mode,
            ..
        } => {
            targets.insert(object_kind.clone());
            let preservation_fields = if targets.len() > 1 {
                None
            } else {
                match write_mode {
                    UpsertWriteMode::CreateOnly => Some(BTreeSet::new()),
                    UpsertWriteMode::UpdateOnly => closed_action_written_fields(action),
                    UpsertWriteMode::Upsert | UpsertWriteMode::DraftOnly { .. } => None,
                }
            };
            WriterEffect::Closed {
                targets,
                preservation_fields,
                respects_immutability: true,
            }
        }
        ActionEffectProgram::FireTransition {
            object_kind,
            lifecycle,
            accept_receipt,
            set_fields,
            ..
        } => {
            targets.insert(object_kind.clone());
            let preservation_fields = if targets.len() > 1 {
                None
            } else {
                let mut fields = BTreeSet::from([lifecycle.as_str().to_owned()]);
                for prop in set_fields.keys() {
                    fields.insert(prop.as_str().to_owned());
                }
                if let Some(receipt) = accept_receipt {
                    fields.insert(receipt.digest_property.as_str().to_owned());
                    for prop in receipt.result_bindings.keys() {
                        fields.insert(prop.as_str().to_owned());
                    }
                }
                Some(fields)
            };
            WriterEffect::Closed {
                targets,
                preservation_fields,
                respects_immutability: false,
            }
        }
        ActionEffectProgram::MutateParentWithRows { object_kind, .. } => {
            targets.insert(object_kind.clone());
            let Some(concrete_parents) = catalog.target_types(object_kind) else {
                return WriterEffect::Open;
            };
            for concrete in concrete_parents {
                let Some(Ok(parent)) = catalog.object_type_named(&concrete) else {
                    return WriterEffect::Open;
                };
                for collection in &parent.owned_collections {
                    targets.insert(collection.child_type.as_str().to_owned());
                }
            }
            WriterEffect::Closed {
                targets,
                preservation_fields: None,
                respects_immutability: true,
            }
        }
    }
}

fn classify_mapping(
    artifact: &ArtifactEnvelope,
    catalog: &EffectiveCatalog,
) -> Option<WriterEffect> {
    let Ok(payload) = serde_json::to_value(artifact.payload.to_json_value()) else {
        return Some(WriterEffect::Open);
    };
    let Ok(doc) = serde_json::from_value::<MappingDocument>(payload) else {
        return Some(WriterEffect::Open);
    };
    match doc {
        MappingDocument::LawInterpretation(_) => None,
        MappingDocument::SourceRecord(ir) => {
            let mut targets = BTreeSet::new();
            for map in &ir.maps {
                if let Some(Ok(object)) = catalog.object_type(&map.target.entity) {
                    targets.insert(object.name.as_str().to_owned());
                } else {
                    return Some(WriterEffect::Open);
                }
            }
            if !ir.entitlements.is_empty() {
                targets.insert("core.Entitlement".to_owned());
            }
            if targets.is_empty() {
                None
            } else {
                Some(WriterEffect::Closed {
                    targets,
                    preservation_fields: None,
                    respects_immutability: false,
                })
            }
        }
    }
}

fn classify_rule(artifact: &ArtifactEnvelope) -> Option<WriterEffect> {
    let payload = artifact.payload.to_json_value();
    let Some(object) = payload.as_object() else {
        return Some(WriterEffect::Open);
    };
    if object.get("contract").and_then(JsonValue::as_string) != Some("decide") {
        return None;
    }
    if object
        .get("sourceCommands")
        .is_some_and(|cmds| !cmds.as_array().is_some_and(<[_]>::is_empty))
    {
        return Some(WriterEffect::Open);
    }
    let Some(output) = object.get("outputSchema") else {
        return Some(WriterEffect::Open);
    };
    let Some(schema) = FactSchema::of(output) else {
        return Some(WriterEffect::Open);
    };
    let Some(types) = schema.values("objectType") else {
        return Some(WriterEffect::Open);
    };
    if types.is_empty() {
        return None;
    }
    let targets: BTreeSet<String> = types.into_iter().map(str::to_owned).collect();
    Some(WriterEffect::Closed {
        targets,
        preservation_fields: None,
        respects_immutability: false,
    })
}

fn classify_connector(artifact: &ArtifactEnvelope) -> WriterEffect {
    let raw = artifact.payload.to_json_value();
    let has_feed_extension = raw
        .as_object()
        .and_then(|obj| obj.get("extensions"))
        .and_then(JsonValue::as_object)
        .is_some_and(|ext| ext.contains_key("norn.pull/1") || ext.contains_key("norn.poll/1"));
    if has_feed_extension {
        return WriterEffect::Open;
    }
    let Ok(payload) = serde_json::to_value(raw) else {
        return WriterEffect::Open;
    };
    let Ok(connector) = serde_json::from_value::<ConnectorRoot>(payload) else {
        return WriterEffect::Open;
    };
    if connector
        .custom_step_hooks
        .as_ref()
        .is_some_and(|hooks| !hooks.is_empty())
        || connector.mappings.is_empty()
    {
        return WriterEffect::Open;
    }
    let mut targets = BTreeSet::new();
    let mut fields = BTreeSet::new();
    let mut fields_closed = true;
    for mapping in &connector.mappings {
        match mapping {
            ConnectorMapping::Field {
                target_object_kind,
                target_field,
                ..
            } => {
                targets.insert(target_object_kind.clone());
                fields.insert(target_field.clone());
            }
            ConnectorMapping::ExternalId {
                target_object_kind, ..
            } => {
                targets.insert(target_object_kind.clone());
                fields_closed = false;
            }
        }
    }
    let preservation_fields = if targets.len() == 1 && fields_closed {
        Some(fields)
    } else {
        None
    };
    WriterEffect::Closed {
        targets,
        preservation_fields,
        respects_immutability: false,
    }
}

#[cfg(test)] #[rustfmt::skip] mod tests {
    use super::*;
    use serde_json::{Value, json};
    fn env(id: &str, kind: &str, payload: &Value) -> Result<ArtifactEnvelope, serde_json::Error> { serde_json::from_value(json!({"irVersion":"0.1","artifactId":id,"kind":kind,"namespace":"acme","name":id,"version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":payload})) }
    #[test]
    fn v2_action_writer_classification_table() -> Result<(), Box<dyn std::error::Error>> {
        let entity = env("acme.Ord.entity", "entity", &json!({"entityVersion":"2.0","objectType":{"name":"acme.Ord","properties":[{"id":"amount","type":{"kind":"integer"}},{"id":"status","type":{"kind":"text"}}]}}))?;
        let reads = BTreeSet::from(["amount".to_owned()]);
        for (ext, want) in [(json!({"action":{"contract":{"bindings":[{"mode":"pin","name":"o","objectType":"acme.Ord"}]},"writes":[{"binding":"o","objectType":"acme.Ord","property":"status"}]}}), PreservationOutcome::DisjointMutable), (json!({"action":{"contract":{"bindings":[{"mode":"pin","name":"o","objectType":"acme.Ord"}]},"writes":[{"binding":"o","objectType":"acme.Ord","property":"amount"}]}}), PreservationOutcome::Blocked), (json!({"action":{"contract":{"bindings":[{"mode":"pin","name":"o","objectType":"acme.Ord"}]},"writes":[{"binding":"o","objectType":"acme.Ord","property":"status"}],"commands":[{"connector":"bank","operation":"submit","doctype":"Wire"}]}}), PreservationOutcome::Blocked), (json!({"action":{"contract":{"bindings":[{"mode":"pin","name":"o","objectType":"acme.Ord"}]},"writes":[{"binding":"o","objectType":"acme.Ord","property":"status"}]},"quantityEffects":[{"ledger":"acme.l","binding":"o","property":"amount"}]}), PreservationOutcome::Blocked)] {
            let pool = [entity.clone(), env("acme.act.action", "action", &json!({"actionId":"acme.act","scopeRequired":["orgId","environmentId"],"idempotent":false,"ledgered":true,"inputSchema":{"type":"object"},"outputSchema":{"type":"object"},"writes":[{"entityKind":"acme.Ord","change":"modified"}],"extensions":{"norn.v2/1.0.0":ext}}))?];
            assert_eq!(WriterInventory::build(&pool, &EffectiveCatalog::from_artifacts(&pool)).law_preservation_summary("acme.Ord", &reads).outcome, want);
        }
        Ok(())
    }
}
