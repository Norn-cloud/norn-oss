//! Ring-0 L2-composition enforcement and L1 escape-hatch guards for strict anchoring.
//!
//! Refuses bare `core.Process` escape hatches, unprovenanced bare
//! `core.Observation` objects, bespoke workflow wrapper objects duplicating
//! approval/review lifecycles, and materialized read-only projection objects.
//!
//! Migration for strict projects
//!
//! Existing name-based refusals remain errors under `composition_heuristic`.
//! A typed match takes precedence and emits one `domain_anchoring` finding.
//! Bind the approval gate and lifecycle badge to the same widget slot and
//! object. Cover the decision states and compose governance or commitment
//! semantics on the bound object. For records whose non-key data is entirely
//! computed, move the calculation into a View or Transform. Keep independent
//! write-backed evidence on its appropriate foundation type. Recheck the
//! assembled set with `--strict-anchoring` after applying the change.
//! These are structural checks. Neither a name nor a graph match proves
//! business equivalence or authorizes merging two contexts.

use std::collections::{BTreeMap, BTreeSet};

use crate::consumption::ConsumptionIndex;
use crate::entity_instance::EffectiveObjectType;
use crate::entity_scopes::ScopedView;

use norn_ir::{ObjectTypeDef, PropertyType};

use super::{AnchoringFinding, TypeIndex, codes, is_foundation_namespace};

const L2_OBSERVATION_EVIDENCE_ANCESTORS: &[&str] = &[
    "core.Evidence",
    "norn.SourceEvidence",
    "norn.SourceDocument",
    "data.Observation",
    "source.Synced",
];

const OBSERVATION_PROVENANCE_FIELDS: &[&str] = &[
    "source_ref",
    "source_system",
    "source_record",
    "observed_at",
    "phenomenon_time",
    "result_time",
    "provenance",
    "provenance_digest",
    "source_uri",
    "source_digest",
    "evidence_digest",
    "knowledge_frontier",
    "ingested_at",
    "captured_at",
];

const HEURISTIC: &str = "composition_heuristic";

const WORKFLOW_WRAPPER_SUFFIXES: &[&str] = &["Request", "Review", "Proposal", "Approval"];

const WORKFLOW_ANCHORS: &[&str] = &[
    "gov.Approval",
    "gov.Inspection",
    "core.Commitment",
    "agree.Agreement",
];

const WORKFLOW_STATUS_PROPERTIES: &[&str] = &[
    "status",
    "state",
    "approval_status",
    "review_status",
    "decision",
];

const APPROVAL_REVIEW_TOKENS: &[&str] = &[
    "pending",
    "pending_approval",
    "submitted",
    "review",
    "in_review",
    "under_review",
    "approved",
    "approve",
    "rejected",
    "reject",
    "declined",
    "decline",
    "returned",
    "denied",
    "deny",
];

const PROJECTION_SUFFIXES: &[&str] = &[
    "Snapshot",
    "Replay",
    "Comparison",
    "Preview",
    "Summary",
    "Scorecard",
    "Report",
];

const PROJECTION_EXEMPT_ANCHORS: &[&str] = &[
    "core.EconomicEvent",
    "core.ValuedEvent",
    "core.LedgerEffect",
    "core.Resource",
    "core.Commitment",
    "core.Measure",
    "core.Evidence",
    "norn.SourceEvidence",
    "norn.SourceDocument",
    "data.DatasetSnapshot",
    "gov.AuditFinding",
    "gov.Attestation",
];

const FIX_BARE_PROCESS: &str = "Extend an L2 foundation type or implement a concrete REA/domain interface (such as core.EconomicEvent, core.Resource, core.Commitment, core.TimeInterval, core.Agent, core.Observation, gov.Approval, or agree.Agreement) instead of anchoring solely to bare core.Process.";
const FIX_UNPROVENANCED_OBSERVATION: &str = "Target this core.Observation object from a MappingIR external ingest, declare explicit source provenance properties (such as source_ref, source_system, observed_at, or provenance), or extend an L2 observation/evidence type instead of using core.Observation for unbacked snapshots.";
const FIX_WORKFLOW_WRAPPER: &str = "Compose L2 gov.Approval, gov.Inspection, core.Commitment, or agree.Agreement via extends/implements instead of duplicating an approval or review status lifecycle in a bespoke wrapper object.";
const FIX_MATERIALIZED_PROJECTION: &str = "Replace this materialized read-only projection object with a declarative View, Transform, Question, or Fork, or anchor it to a write-backed REA, Commitment, or Evidence type.";

pub(super) fn check_l2_composition_guards(
    artifact_id: &str,
    def: &ObjectTypeDef,
    ancestors: &BTreeSet<String>,
    index: &TypeIndex,
    out: &mut Vec<AnchoringFinding>,
) {
    let name = def.name.as_str();
    check_bare_process_escape(artifact_id, name, ancestors, out);
    check_unprovenanced_observation(artifact_id, def, ancestors, index, out);
    check_workflow_wrapper_bloat(artifact_id, def, index, out);
    check_materialized_projection(artifact_id, def, index, out);
    check_manual_ledger(artifact_id, def, index, out);
}

fn check_bare_process_escape(
    artifact_id: &str,
    name: &str,
    ancestors: &BTreeSet<String>,
    out: &mut Vec<AnchoringFinding>,
) {
    let foundation: BTreeSet<&str> = ancestors
        .iter()
        .map(String::as_str)
        .filter(|anc| is_foundation_namespace(anc))
        .collect();
    if foundation.len() == 1 && foundation.contains("core.Process") {
        out.push(AnchoringFinding::new(
            codes::BARE_PROCESS_ESCAPE,
            "domain_anchoring",
            artifact_id,
            name,
            "/payload/objectType/implements",
            format!(
                "domain object type `{name}` anchors only to bare `core.Process` without L2 extension or REA/agent/interval/governance/agreement semantics"
            ),
            FIX_BARE_PROCESS,
        ));
    }
}

fn check_unprovenanced_observation(
    artifact_id: &str,
    def: &ObjectTypeDef,
    ancestors: &BTreeSet<String>,
    index: &TypeIndex,
    out: &mut Vec<AnchoringFinding>,
) {
    if !ancestors.contains("core.Observation") {
        return;
    }
    let name = def.name.as_str();
    if index.is_mapping_target(name)
        || index.extends_foundation_object(def)
        || ancestors
            .iter()
            .any(|anc| L2_OBSERVATION_EVIDENCE_ANCESTORS.contains(&anc.as_str()))
    {
        return;
    }
    let prop_ids = index.effective_property_ids(name);
    if prop_ids
        .iter()
        .any(|id| OBSERVATION_PROVENANCE_FIELDS.contains(&id.as_str()))
    {
        return;
    }
    out.push(AnchoringFinding::new(
        codes::UNPROVENANCED_OBSERVATION,
        "domain_anchoring",
        artifact_id,
        name,
        "/payload/objectType/implements",
        format!(
            "domain object type `{name}` anchors to `core.Observation` without a MappingIR ingest, source provenance fields, or L2 observation/evidence ancestry"
        ),
        FIX_UNPROVENANCED_OBSERVATION,
    ));
}

fn check_workflow_wrapper_bloat(
    artifact_id: &str,
    def: &ObjectTypeDef,
    index: &TypeIndex,
    out: &mut Vec<AnchoringFinding>,
) {
    let name = def.name.as_str();
    if index.object_satisfies_any(name, WORKFLOW_ANCHORS) {
        return;
    }
    if let Some(property) = index.approval_gates.get(name) {
        out.push(AnchoringFinding::new(
            codes::WORKFLOW_WRAPPER_BLOAT, "domain_anchoring", artifact_id, name,
            "/payload/objectType/name",
            format!("domain object type `{name}` binds an approval gate and has a request lifecycle on `{property}` without a governance or commitment anchor"),
            FIX_WORKFLOW_WRAPPER,
        ));
    } else if WORKFLOW_WRAPPER_SUFFIXES
        .iter()
        .any(|suffix| name.ends_with(suffix))
        && has_approval_or_review_lifecycle(def)
    {
        out.push(AnchoringFinding::new(
            codes::WORKFLOW_WRAPPER_BLOAT, HEURISTIC, artifact_id, name,
            "/payload/objectType/name",
            format!("Naming heuristic: `{name}` may encode review decisions. Confirm the lifecycle's purpose before migrating."),
            FIX_WORKFLOW_WRAPPER,
        ));
    }
}

/// Only a badge in the same widget slot identifies the gate's lifecycle.
/// Two different requested terminal outcomes must be available from one state.
fn has_resolution_choice(machine: &norn_ir::Lifecycle, covered: &[String]) -> bool {
    let covered: BTreeSet<_> = covered.iter().collect();
    let terminals: BTreeSet<_> = machine.terminal.iter().collect();
    let mut outcomes = BTreeMap::new();
    for transition in &machine.transitions {
        if transition.is_fact()
            || !BTreeSet::contains(&terminals, &transition.to)
            || !BTreeSet::contains(&covered, &transition.to)
        {
            continue;
        }
        for source in &transition.from {
            if BTreeSet::contains(&covered, source)
                && outcomes
                    .insert(source, &transition.to)
                    .is_some_and(|other| other != &transition.to)
            {
                return true;
            }
        }
    }
    false
}

impl TypeIndex {
    pub(super) fn index_composition(&mut self, view: &ScopedView<'_>) {
        use norn_ir::{ArtifactPayload, UiSemanticAnchor as Anchor, WidgetRoot};
        for artifact in view.pool() {
            if !matches!(artifact.payload, ArtifactPayload::Widget(_)) {
                continue;
            }
            let Some(ux) = super::payload_json(artifact)
                .and_then(|v| serde_json::from_value::<WidgetRoot>(v).ok())
                .and_then(|widget| widget.ux)
            else {
                continue;
            };
            let mut gates = BTreeSet::new();
            for anchor in &ux.semantic_anchors {
                if let Anchor::ApprovalGate {
                    slot,
                    object_type,
                    enforces_sod_in_enabled_when: true,
                    exposes_approve: true,
                    exposes_refuse_or_return: true,
                } = anchor
                    && !slot.trim().is_empty()
                {
                    gates.insert((slot, object_type));
                }
            }
            for anchor in &ux.semantic_anchors {
                if let Anchor::LifecycleBadge {
                    slot,
                    object_type,
                    lifecycle_property,
                    covered_states,
                } = anchor
                    && BTreeSet::contains(&gates, &(slot, object_type))
                    && let Some(Ok(object)) = view.catalog().object_type_named(object_type)
                    && let Some(machine) = object.lifecycle(lifecycle_property)
                    && has_resolution_choice(&machine.lifecycle, covered_states)
                {
                    self.approval_gates
                        .entry(object_type.clone())
                        .and_modify(|prior| {
                            if lifecycle_property < prior {
                                prior.clone_from(lifecycle_property);
                            }
                        })
                        .or_insert_with(|| lifecycle_property.clone());
                }
            }
        }
        let consumption = ConsumptionIndex::from_artifacts(view.pool().iter().copied());
        for (name, def) in &self.objects {
            if def.accounting_leg.is_none()
                && let Some(Ok(object)) = view.catalog().object_type_named(name)
                && computed_payload(object)
                && consumption
                    .effective_object_consumption(name)
                    .is_unrestricted()
                && object.lineage.iter().all(|ty| {
                    self.objects.get(ty.as_str()).is_some_and(|ancestor| {
                        ancestor.accounting_leg.is_none()
                            && ancestor.role != Some(norn_ir::ConceptRole::Happening)
                    })
                })
            {
                self.projections.insert(name.clone());
            }
        }
    }
}

fn check_materialized_projection(
    artifact_id: &str,
    def: &ObjectTypeDef,
    index: &TypeIndex,
    out: &mut Vec<AnchoringFinding>,
) {
    let name = def.name.as_str();
    if index.is_mapping_target(name) || index.object_satisfies_any(name, PROJECTION_EXEMPT_ANCHORS)
    {
        return;
    }
    if index.projections.contains(name) {
        let pointer = def
            .properties
            .iter()
            .position(norn_ir::Property::is_read_only)
            .map_or_else(
                || "/payload/objectType/name".to_owned(),
                |i| format!("/payload/objectType/properties/{i}/computed"),
            );
        out.push(AnchoringFinding::new(
            codes::MATERIALIZED_PROJECTION_OBJECT, "domain_anchoring", artifact_id, name,
            pointer,
            format!("domain object type `{name}` computes every non-key property without a write-backed REA, Commitment, or Evidence anchor"),
            FIX_MATERIALIZED_PROJECTION,
        ));
    } else if PROJECTION_SUFFIXES
        .iter()
        .any(|suffix| name.ends_with(suffix))
    {
        out.push(AnchoringFinding::new(
            codes::MATERIALIZED_PROJECTION_OBJECT, HEURISTIC, artifact_id, name,
            "/payload/objectType/name",
            format!("Naming heuristic: `{name}` may be a projection. Confirm it has no independent write-backed state before migrating."),
            FIX_MATERIALIZED_PROJECTION,
        ));
    }
}

/// Exclude operational identity, behavior and relationships even when every
/// displayed value is calculated. Unknown effective definitions have no witness.
fn computed_payload(object: &EffectiveObjectType) -> bool {
    if object.links.is_declared()
        || object.invariants.is_declared()
        || !object.owned_collections.is_empty()
        || !object.lifecycles.is_empty()
        || object.keys.len() > 1
        || object.keys.iter().any(|key| {
            key.naming_series.is_some() || key.match_policy.is_some() || !key.normalize.is_empty()
        })
    {
        return false;
    }
    let keys: BTreeSet<_> = object.keys.iter().flat_map(|key| &key.components).collect();
    let mut computed = false;
    for property in &object.properties {
        if property.is_computed() {
            computed = true;
        } else if !BTreeSet::contains(&keys, &property.id)
            || property.protected()
            || property.origin().is_some()
            || property.default().is_some()
        {
            return false;
        }
    }
    computed
}

impl TypeIndex {
    pub(super) fn index_ledger_evidence(&mut self, artifact: &norn_ir::ArtifactEnvelope) {
        use norn_ir::{ActionRoot, ArtifactPayload, LawIR, LawModality, LawResponse};
        if matches!(artifact.payload, ArtifactPayload::Action(_))
            && let Some(action) = super::payload_json(artifact)
                .and_then(|v| serde_json::from_value::<ActionRoot>(v).ok())
            && action.quantity_effect.is_none()
            && let Some(program) = &action.effect_program
            && program.changes().contains(&norn_ir::WriteChange::Modified)
        {
            let fields = self
                .manual_writers
                .entry(program.target().object_kind.to_owned())
                .or_default();
            match program {
                norn_ir::ActionEffectProgram::UpsertInputObject { .. } => {
                    if let Some(properties) = action
                        .input_schema
                        .get("properties")
                        .and_then(norn_ir::JsonValue::as_object)
                    {
                        fields.extend(properties.keys().cloned());
                    }
                    fields.extend(action.derive.iter().map(|derived| derived.field.clone()));
                }
                norn_ir::ActionEffectProgram::FireTransition { set_fields, .. } => {
                    fields.extend(set_fields.keys().map(|id| id.0.clone()));
                }
                norn_ir::ActionEffectProgram::MutateParentWithRows {
                    parent_values_field,
                    ..
                } => {
                    if let Some(properties) = action
                        .input_schema
                        .get("properties")
                        .and_then(norn_ir::JsonValue::as_object)
                        .and_then(|props| props.get(parent_values_field))
                        .and_then(norn_ir::JsonValue::as_object)
                        .and_then(|schema| schema.get("properties"))
                        .and_then(norn_ir::JsonValue::as_object)
                    {
                        fields.extend(properties.keys().cloned());
                    }
                }
            }
        }
        if matches!(artifact.payload, ArtifactPayload::Law(_))
            && let Some(law) =
                super::payload_json(artifact).and_then(|v| serde_json::from_value::<LawIR>(v).ok())
            && law.condition.is_none()
            && law.exceptions.is_empty()
            && matches!(law.modality, LawModality::Always {})
            && let LawResponse::Predicate { expression } = law.response
            && let Some((input, outputs)) =
                crate::metric::derive::conservation_terms(expression.as_str())
        {
            self.conserved_fields.extend(
                std::iter::once(input)
                    .chain(outputs)
                    .map(|id| (law.subject.clone(), id.0)),
            );
        }
    }
}

fn check_manual_ledger(
    artifact_id: &str,
    def: &ObjectTypeDef,
    index: &TypeIndex,
    out: &mut Vec<AnchoringFinding>,
) {
    let name = def.name.as_str();
    let Some(written) = index.manual_writers.get(name) else {
        return;
    };
    if index.is_mapping_target(name) || index.object_satisfies_any(name, PROJECTION_EXEMPT_ANCHORS)
    {
        return;
    }
    let adjacent_posting = def.links.iter().any(|link| {
        index
            .objects
            .get(link.target.as_str())
            .is_some_and(|target| target.accounting_leg.is_some())
    }) || index.posting_neighbors.contains(name);
    for (i, prop) in def.properties.iter().enumerate() {
        if !BTreeSet::contains(written, prop.id.as_str())
            || prop.immutable_after_create.is_create_only()
            || prop.protected
            || prop.computed.is_some()
            || !matches!(
                prop.property_type.additivity(),
                norn_ir::PropertyAdditivity::SemiAdditive {}
            )
            || !(prop.semantic_unit.is_some()
                || prop
                    .id
                    .as_str()
                    .split('_')
                    .any(|word| matches!(word, "balance" | "quantity")))
            || !(adjacent_posting
                || BTreeSet::contains(
                    &index.conserved_fields,
                    &(name.to_owned(), prop.id.0.clone()),
                ))
        {
            continue;
        }
        out.push(AnchoringFinding::new(codes::MANUAL_CONSERVED_LEDGER, "domain_anchoring", artifact_id, name, format!("/payload/objectType/properties/{i}"),
            format!("actions maintain the semi-additive field {name}.{} alongside conservation or posting declarations", prop.id.as_str()),
            "Declare the accounts and conserving templates with Norn.ledger. Set the writer's quantityEffect to Ledger.post(\"transfer\", { ledgerId: \"stock.book\", postingIdField: \"posting\", balanceVersionsField: \"versions\", parameters: { amount: { field: \"amount\", scale: 0 } } })."));
    }
}

fn is_approval_review_token(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    APPROVAL_REVIEW_TOKENS.contains(&lower.as_str())
}

fn has_approval_or_review_lifecycle(def: &ObjectTypeDef) -> bool {
    for lifecycle in &def.lifecycles {
        if lifecycle
            .initial
            .iter()
            .chain(&lifecycle.terminal)
            .any(|state| is_approval_review_token(state))
        {
            return true;
        }
        if lifecycle.transitions.iter().any(|tr| {
            is_approval_review_token(tr.id.as_str())
                || is_approval_review_token(&tr.to)
                || tr.from.iter().any(|state| is_approval_review_token(state))
        }) {
            return true;
        }
    }
    for prop in &def.properties {
        if WORKFLOW_STATUS_PROPERTIES.contains(&prop.id.as_str())
            && let PropertyType::Enum { values } = &prop.property_type
            && values
                .iter()
                .any(|entry| is_approval_review_token(&entry.value))
        {
            return true;
        }
    }
    false
}
