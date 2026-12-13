//! Ring-0 capability-gated L1/L2 admission and strict domain anchoring analysis.
//!
//! Pure, deterministic analysis over candidate artifacts and their resolved base
//! layer (zero IO, zero wall-clock access). Enforces five capability and
//! foundation-anchoring invariants:
//!
//! 1. **External ingest (`anchoring.capability.mapping_requires_observation`)**:
//!    `MappingIR` object maps must target an object type transitively implementing
//!    `core.Observation`, `core.Evidence`, `norn.SourceEvidence`, or
//!    `norn.SourceDocument`.
//! 2. **Quantity ledger / REA (`anchoring.capability.ledger_requires_rea`)**:
//!    actions with `quantityEffect`, object types with `accountingLeg`, and
//!    embedded quantity-ledger packs must bind objects transitively implementing
//!    `core.EconomicEvent`, `core.ValuedEvent`, `core.LedgerEffect`,
//!    `core.Resource`, `core.Commitment`, or `core.Measure`.
//! 3. **Temporal intervals (`anchoring.capability.interval_requires_time_interval`)**:
//!    actions declaring `interval`, and actions/laws/rules calling
//!    Allen interval builtins (`intervals_overlap`, `interval_gap_seconds`,
//!    `interval_intersection_seconds`), must bind objects transitively
//!    implementing `core.TimeInterval` (or extending `time.WorkingWindow` /
//!    `time.MaterializedWindow`).
//! 4. **Hierarchy acyclicity (`anchoring.capability.hierarchy_requires_acyclic`)**:
//!    self-referential hierarchy/ownership links must declare `acyclic: true`
//!    (unless inherited or anchored to `org.OrgUnit`).
//! 5. **Strict domain anchoring (`anchoring.domain.unanchored_object`)**:
//!    every concrete domain `ObjectTypeDef` outside L1/L2 foundation namespaces
//!    must transitively implement or extend at least one L1/L2 foundation
//!    interface or type.

mod composition;
mod interval;

use crate::entity_scopes::{ScopedView, ScopedViews, scope_key};

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use norn_ir::mapping::MappingIr;
use norn_ir::quantity_ledger::LedgerPackIr;
use norn_ir::{
    ActionRoot, ArtifactEnvelope, ArtifactPayload, EntityRoot, InterfaceDef, Link, ObjectTypeDef,
};
use serde_json::{Value, json};

use crate::entity_artifacts::{Decoded, decode_v2};
use crate::{Diagnostic, DiagnosticCode, DiagnosticRemediation, DiagnosticSeverity, Span};

/// Format tag of [`AnchoringReport::to_json_value`].
pub const ANCHORING_FORMAT: &str = "norn-checker/anchoring@1";

/// Stable `anchoring.*` (T3) diagnostic codes.
pub mod codes {
    /// A `MappingIR` object map targets an object type without observation/evidence ancestry.
    pub const MAPPING_REQUIRES_OBSERVATION: &str =
        "anchoring.capability.mapping_requires_observation";
    /// A quantity-ledger or accounting-leg capability targets an object without REA ancestry.
    pub const LEDGER_REQUIRES_REA: &str = "anchoring.capability.ledger_requires_rea";
    /// An interval binding or Allen interval builtin targets an object without `core.TimeInterval`.
    pub const INTERVAL_REQUIRES_TIME_INTERVAL: &str =
        "anchoring.capability.interval_requires_time_interval";
    /// A self-referential hierarchy/ownership link omits `acyclic: true`.
    pub const HIERARCHY_REQUIRES_ACYCLIC: &str = "anchoring.capability.hierarchy_requires_acyclic";
    /// A domain `ObjectTypeDef` does not transitively implement or extend any L1/L2 foundation.
    pub const UNANCHORED_OBJECT: &str = "anchoring.domain.unanchored_object";
    /// A concrete domain `ObjectTypeDef` anchors solely to bare `core.Process`.
    pub const BARE_PROCESS_ESCAPE: &str = "anchoring.domain.bare_process_escape";
    /// A `core.Observation`-anchored domain object lacks a `MappingIR` ingest, provenance fields, or L2 evidence ancestry.
    pub const UNPROVENANCED_OBSERVATION: &str = "anchoring.domain.unprovenanced_observation";
    /// A bespoke workflow wrapper object duplicates approval/review lifecycles without composing L2 governance/commitment types.
    pub const WORKFLOW_WRAPPER_BLOAT: &str = "anchoring.domain.workflow_wrapper_bloat";
    /// An action maintains a semi-additive field alongside ledger-shaped evidence.
    pub const MANUAL_CONSERVED_LEDGER: &str = "anchoring.domain.manual_conserved_ledger";
    /// A materialized read-only projection/snapshot object lacks a write-backed REA, Commitment, or Evidence anchor.
    pub const MATERIALIZED_PROJECTION_OBJECT: &str =
        "anchoring.domain.materialized_projection_object";
}

const MAPPING_OBSERVATION_ANCESTORS: &[&str] = &[
    "core.Observation",
    "core.Evidence",
    "norn.SourceEvidence",
    "norn.SourceDocument",
];
const REA_ANCESTORS: &[&str] = &[
    "core.EconomicEvent",
    "core.ValuedEvent",
    "core.LedgerEffect",
    "core.Resource",
    "core.Commitment",
    "core.Measure",
];
const ORG_UNIT_ANCESTORS: &[&str] = &["org.OrgUnit"];
const HIERARCHY_LINK_IDS: &[&str] = &[
    "parent",
    "parent_id",
    "parent_unit",
    "parent_org",
    "owner",
    "reports_to",
    "manager",
    "org_unit",
    "ancestor",
    "supersedes",
    "replaced_by",
];
const FOUNDATION_NAMESPACE_PREFIXES: &[&str] = &[
    "core.",
    "org.",
    "location.",
    "time.",
    "gov.",
    "agree.",
    "data.",
    "goals.",
    "source.",
    "canon.",
    "norn.",
    "identity.",
    "party.",
];

const FIX_MAPPING: &str = "Have the mapped target object type transitively implement core.Observation, core.Evidence, norn.SourceEvidence, or norn.SourceDocument so external ingests enforce source provenance and immutability laws (C1/C2/C4).";
const FIX_LEDGER: &str = "Have the ledger-bound object type transitively implement core.EconomicEvent, core.ValuedEvent, core.LedgerEffect, core.Resource, core.Commitment, or core.Measure so quantity conservation and REA laws (C5) apply.";
const FIX_HIERARCHY: &str = "Set acyclic: true on the self-referential hierarchy or ownership link (or inherit it by extending org.OrgUnit) so cyclic reporting or ownership chains are refused at commit.";
const FIX_UNANCHORED: &str = "Implement an L1/L2 foundation interface (such as core.Observation, core.EconomicEvent, core.Resource, core.Agent, core.Commitment, core.TimeInterval, canon.LineItem, data.Dataset, or location.GeoLocated) or extend an L2 foundation type (such as gov.Approval, org.OrgUnit, location.Site, canon.Party, agree.Agreement, or core.TaxonomyTerm), or move static lookup tables to shared PropertyType enums or Setting artifacts.";

/// One structured capability-gating or domain-anchoring finding.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct AnchoringFinding {
    /// Registered `anchoring.*` diagnostic code.
    pub code: String,
    /// Engine capability or anchoring family (`mapping_ingest`, `quantity_ledger`,
    /// `temporal_interval`, `hierarchy_acyclicity`, `domain_anchoring`, `composition_heuristic`).
    pub capability: String,
    /// Candidate artifact id where the violation was declared.
    pub artifact_id: String,
    /// Target object type name involved in the violation.
    pub target: String,
    /// JSON pointer inside the artifact envelope.
    pub pointer: String,
    /// Human-readable explanation.
    pub message: String,
    /// Actionable remediation text.
    pub remediation: String,
}

impl AnchoringFinding {
    pub(super) fn new(
        code: &str,
        capability: &str,
        artifact_id: &str,
        target: impl Into<String>,
        pointer: impl Into<String>,
        message: impl Into<String>,
        remediation: &str,
    ) -> Self {
        Self {
            code: code.to_owned(),
            capability: capability.to_owned(),
            artifact_id: artifact_id.to_owned(),
            target: target.into(),
            pointer: pointer.into(),
            message: message.into(),
            remediation: remediation.to_owned(),
        }
    }

    /// Canonical JSON representation of this finding.
    #[must_use]
    pub fn to_json_value(&self) -> Value {
        json!({
            "code": self.code,
            "capability": self.capability,
            "artifactId": self.artifact_id,
            "target": self.target,
            "pointer": self.pointer,
            "message": self.message,
            "remediation": self.remediation,
        })
    }

    /// Standard checker [`Diagnostic`] projection of this finding.
    #[must_use]
    pub fn to_diagnostic(&self) -> Diagnostic {
        Diagnostic {
            code: DiagnosticCode::new(self.code.clone()),
            severity: if self.code == codes::MANUAL_CONSERVED_LEDGER {
                DiagnosticSeverity::Warning
            } else {
                DiagnosticSeverity::Error
            },
            message: self.message.clone(),
            span: Some(Span::pointer(self.pointer.clone())),
            artifact_id: Some(self.artifact_id.clone()),
            remediation: crate::RemediationHint::Suggested(DiagnosticRemediation::FixDefinition),
            witness: None,
        }
    }
}

/// Deterministic capability-gating and domain-anchoring analysis report.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AnchoringReport {
    /// Structured findings sorted canonically.
    pub findings: Vec<AnchoringFinding>,
    /// Matching checker diagnostics in identical order.
    pub diagnostics: Vec<Diagnostic>,
}

impl AnchoringReport {
    /// Whether the report permits admission, including reports with advisory findings.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        !self.diagnostics.iter().any(Diagnostic::is_error)
    }

    /// Canonical `norn-checker/anchoring@1` JSON value.
    #[must_use]
    pub fn to_json_value(&self) -> Value {
        let mut by_code: BTreeMap<&str, usize> = BTreeMap::new();
        for finding in &self.findings {
            let slot = by_code.entry(finding.code.as_str()).or_default();
            *slot = slot.saturating_add(1);
        }
        let findings: Vec<Value> = self
            .findings
            .iter()
            .map(AnchoringFinding::to_json_value)
            .collect();
        let diagnostics: Vec<Value> = self.diagnostics.iter().map(Diagnostic::to_json).collect();
        json!({
            "format": ANCHORING_FORMAT,
            "count": self.findings.len(),
            "byCode": by_code,
            "findings": findings,
            "diagnostics": diagnostics,
        })
    }
}

/// Analyze candidate `artifacts` against `base` for all five capability-gated
/// L1/L2 admission and strict domain-anchoring invariants.
#[must_use]
pub fn analyze_anchoring(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> AnchoringReport {
    let views = ScopedViews::new(artifacts, base, &BTreeSet::new());
    let scopes: BTreeMap<_, _> = artifacts.iter().map(|a| (scope_key(&a.scope), a)).collect();
    let mut report = AnchoringReport::default();
    for owner in scopes.into_values() {
        let local = analyze_scope(views.known(owner), &owner.scope);
        report.findings.extend(local.findings);
        report.diagnostics.extend(local.diagnostics);
    }
    report
}

/// Resolve through the consumer's visible pool, but emit only for this scope's owners.
pub(crate) fn analyze_scope(view: &ScopedView<'_>, scope: &norn_ir::ScopeRef) -> AnchoringReport {
    let index = TypeIndex::build(view);
    let mut catalogs = Vec::new();
    let mut findings = Vec::new();
    for artifact in view
        .candidates()
        .iter()
        .copied()
        .filter(|a| &a.scope == scope)
    {
        match &artifact.payload {
            ArtifactPayload::Entity(_) => {
                check_entity_artifact(artifact, &index, &mut findings, &mut catalogs);
            }
            ArtifactPayload::Mapping(_) => check_mapping_ingest(artifact, &index, &mut findings),
            ArtifactPayload::Action(_) => check_action_artifact(artifact, &index, &mut findings),
            ArtifactPayload::Law(_) => {
                interval::check_law_artifact(artifact, &index, &mut findings);
            }
            ArtifactPayload::Rule(_) => {
                interval::check_rule_artifact(artifact, &index, &mut findings);
            }
            ArtifactPayload::BusinessPack(_)
            | ArtifactPayload::Setting(_)
            | ArtifactPayload::Derived(_) => {
                check_ledger_pack_artifact(artifact, &index, &mut findings);
            }
            ArtifactPayload::Relation(_)
            | ArtifactPayload::Connector(_)
            | ArtifactPayload::Widget(_)
            | ArtifactPayload::Customization(_)
            | ArtifactPayload::Policy(_)
            | ArtifactPayload::SourceSchema(_)
            | ArtifactPayload::DefinedConcept(_)
            | ArtifactPayload::Labels(_)
            | ArtifactPayload::Model(_) => {}
        }
    }
    crate::cardinality::check_catalog_anchors(view.pool(), &catalogs, &mut findings);
    findings.sort_by(|left, right| {
        (
            &left.artifact_id,
            &left.pointer,
            &left.code,
            &left.target,
            &left.message,
        )
            .cmp(&(
                &right.artifact_id,
                &right.pointer,
                &right.code,
                &right.target,
                &right.message,
            ))
    });
    findings.dedup_by(|left, right| {
        left.code == right.code
            && left.artifact_id == right.artifact_id
            && left.target == right.target
            && left.pointer == right.pointer
    });
    let diagnostics = findings
        .iter()
        .map(AnchoringFinding::to_diagnostic)
        .collect();
    AnchoringReport {
        findings,
        diagnostics,
    }
}

pub(super) struct TypeIndex {
    objects: BTreeMap<String, ObjectTypeDef>,
    interfaces: BTreeMap<String, InterfaceDef>,
    object_by_artifact_id: BTreeMap<String, String>,
    interface_by_artifact_id: BTreeMap<String, String>,
    approval_gates: BTreeMap<String, String>,
    projections: BTreeSet<String>,
    mapping_targets: BTreeSet<String>,
    manual_writers: BTreeMap<String, BTreeSet<String>>,
    posting_neighbors: BTreeSet<String>,
    conserved_fields: BTreeSet<(String, String)>,
}

impl TypeIndex {
    fn build(view: &ScopedView<'_>) -> Self {
        let mut index = Self {
            objects: BTreeMap::new(),
            interfaces: BTreeMap::new(),
            object_by_artifact_id: BTreeMap::new(),
            interface_by_artifact_id: BTreeMap::new(),
            approval_gates: BTreeMap::new(),
            projections: BTreeSet::new(),
            mapping_targets: BTreeSet::new(),
            manual_writers: BTreeMap::new(),
            posting_neighbors: BTreeSet::new(),
            conserved_fields: BTreeSet::new(),
        };
        for artifact in view.pool() {
            if let Decoded::Root(root) = decode_v2(artifact) {
                match *root {
                    EntityRoot::V2(entity) => {
                        let name = entity.object_type.name.as_str().to_owned();
                        index
                            .object_by_artifact_id
                            .insert(artifact.artifact_id.clone(), name.clone());
                        if entity.object_type.accounting_leg.is_some() {
                            index.posting_neighbors.extend(
                                entity
                                    .object_type
                                    .links
                                    .iter()
                                    .map(|link| link.target.0.clone()),
                            );
                        }
                        index.objects.insert(name, entity.object_type);
                    }
                    EntityRoot::V2Interface(iface) => {
                        let name = iface.interface.name.as_str().to_owned();
                        index
                            .interface_by_artifact_id
                            .insert(artifact.artifact_id.clone(), name.clone());
                        index.interfaces.insert(name, iface.interface);
                    }
                    EntityRoot::V2Extension(_)
                    | EntityRoot::V2PropertyTypes(_)
                    | EntityRoot::V2Markings(_)
                    | EntityRoot::V1(_) => {}
                }
            }
        }
        index.index_composition(view);
        for artifact in view.pool() {
            index.index_ledger_evidence(artifact);
            if matches!(artifact.payload, ArtifactPayload::Mapping(_))
                && let Some(mapping) =
                    payload_json(artifact).and_then(|v| serde_json::from_value::<MappingIr>(v).ok())
            {
                for map in &mapping.maps {
                    index
                        .mapping_targets
                        .insert(index.resolve_object_name(&map.target.entity));
                }
            }
        }
        index
    }

    pub(super) fn is_mapping_target(&self, object_name: &str) -> bool {
        self.mapping_targets.contains(object_name)
    }

    pub(super) fn extends_foundation_object(&self, def: &ObjectTypeDef) -> bool {
        let mut visited = BTreeSet::from([def.name.as_str().to_owned()]);
        let mut current = def.extends.as_ref().map(|p| p.as_str().to_owned());
        while let Some(name) = current {
            if !visited.insert(name.clone()) {
                break;
            }
            if is_foundation_namespace(&name) {
                return true;
            }
            current = self
                .objects
                .get(&name)
                .and_then(|obj| obj.extends.as_ref())
                .map(|p| p.as_str().to_owned());
        }
        false
    }

    pub(super) fn effective_property_ids(&self, object_name: &str) -> BTreeSet<String> {
        let mut ids = BTreeSet::new();
        let mut visited = BTreeSet::new();
        let mut current = Some(object_name.to_owned());
        while let Some(name) = current {
            if !visited.insert(name.clone()) {
                break;
            }
            let Some(def) = self.objects.get(&name) else {
                break;
            };
            ids.extend(def.properties.iter().map(|p| p.id.as_str().to_owned()));
            current = def.extends.as_ref().map(|p| p.as_str().to_owned());
        }
        ids
    }

    fn resolve_object_name(&self, raw: &str) -> String {
        self.object_by_artifact_id
            .get(raw)
            .cloned()
            .unwrap_or_else(|| {
                if self.objects.contains_key(raw) {
                    raw.to_owned()
                } else {
                    raw.strip_suffix(".entity").unwrap_or(raw).to_owned()
                }
            })
    }

    fn resolve_interface_name(&self, raw: &str) -> String {
        self.interface_by_artifact_id
            .get(raw)
            .cloned()
            .unwrap_or_else(|| {
                if self.interfaces.contains_key(raw) {
                    raw.to_owned()
                } else {
                    raw.strip_suffix(".interface").unwrap_or(raw).to_owned()
                }
            })
    }

    fn transitive_ancestors_of_object(&self, object_name: &str) -> BTreeSet<String> {
        let mut ancestors = BTreeSet::new();
        let mut queue = VecDeque::new();
        if let Some(def) = self.objects.get(object_name) {
            if let Some(parent) = &def.extends {
                queue.push_back(parent.as_str().to_owned());
            }
            queue.extend(def.implements.iter().map(|i| i.as_str().to_owned()));
        }
        while let Some(current) = queue.pop_front() {
            if current == object_name || !ancestors.insert(current.clone()) {
                continue;
            }
            if let Some(def) = self.objects.get(&current) {
                if let Some(parent) = &def.extends {
                    queue.push_back(parent.as_str().to_owned());
                }
                queue.extend(def.implements.iter().map(|i| i.as_str().to_owned()));
            }
            if let Some(iface) = self.interfaces.get(&current) {
                queue.extend(iface.extends.iter().map(|p| p.as_str().to_owned()));
            }
        }
        ancestors
    }

    pub(super) fn object_satisfies_any(&self, object_name: &str, allowed: &[&str]) -> bool {
        allowed.contains(&object_name)
            || self
                .transitive_ancestors_of_object(object_name)
                .iter()
                .any(|anc| allowed.contains(&anc.as_str()))
    }

    fn interface_satisfies_any(&self, interface_name: &str, allowed: &[&str]) -> bool {
        let mut visited = BTreeSet::new();
        let mut queue = VecDeque::from([interface_name.to_owned()]);
        while let Some(current) = queue.pop_front() {
            if allowed.contains(&current.as_str()) {
                return true;
            }
            if visited.insert(current.clone())
                && let Some(iface) = self.interfaces.get(&current)
            {
                queue.extend(iface.extends.iter().map(|p| p.as_str().to_owned()));
            }
        }
        false
    }

    fn inherits_acyclic_link(&self, object_name: &str, link_id: &str) -> bool {
        let mut visited = BTreeSet::from([object_name.to_owned()]);
        let mut current = self
            .objects
            .get(object_name)
            .and_then(|def| def.extends.as_ref())
            .map(|parent| parent.as_str().to_owned());
        while let Some(name) = current {
            if !visited.insert(name.clone()) {
                break;
            }
            let Some(def) = self.objects.get(&name) else {
                break;
            };
            if def
                .links
                .iter()
                .any(|link| link.id.as_str() == link_id && link.acyclic)
            {
                return true;
            }
            current = def.extends.as_ref().map(|p| p.as_str().to_owned());
        }
        false
    }
}

pub(super) fn is_foundation_namespace(name: &str) -> bool {
    FOUNDATION_NAMESPACE_PREFIXES
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

fn is_hierarchy_link_id(link_id: &str) -> bool {
    let base = link_id
        .rsplit_once("__")
        .map_or(link_id, |(_, suffix)| suffix);
    HIERARCHY_LINK_IDS.contains(&base)
}

pub(super) fn payload_json(artifact: &ArtifactEnvelope) -> Option<Value> {
    serde_json::to_value(artifact.payload.to_json_value()).ok()
}

fn push_ledger(
    out: &mut Vec<AnchoringFinding>,
    artifact_id: &str,
    source: &str,
    target: &str,
    pointer: &str,
) {
    out.push(AnchoringFinding::new(
        codes::LEDGER_REQUIRES_REA,
        "quantity_ledger",
        artifact_id,
        target,
        pointer,
        format!(
            "ledger capability in `{source}` targets object type `{target}` without REA core ancestry"
        ),
        FIX_LEDGER,
    ));
}

fn check_entity_artifact(
    artifact: &ArtifactEnvelope,
    index: &TypeIndex,
    out: &mut Vec<AnchoringFinding>,
    catalogs: &mut Vec<crate::cardinality::SeedDeclaration>,
) {
    let Decoded::Root(root) = decode_v2(artifact) else {
        return;
    };
    match *root {
        EntityRoot::V2(entity) => {
            let def = &entity.object_type;
            let name = def.name.as_str();
            if entity
                .extensions
                .as_ref()
                .and_then(|ext| ext.get("norn.v2/1.0.0"))
                .and_then(norn_ir::JsonValue::as_object)
                .and_then(|v2| v2.get("object"))
                .and_then(norn_ir::JsonValue::as_object)
                .is_some_and(|obj| obj.contains_key("catalog"))
            {
                catalogs.push(crate::cardinality::SeedDeclaration {
                    source: artifact.artifact_id.clone(),
                    pointer: "/payload/extensions/norn.v2~11.0.0/object/catalog".to_owned(),
                    object_type: name.to_owned(),
                });
            }
            if def.accounting_leg.is_some() && !index.object_satisfies_any(name, REA_ANCESTORS) {
                push_ledger(
                    out,
                    &artifact.artifact_id,
                    &artifact.artifact_id,
                    name,
                    "/payload/objectType/accountingLeg",
                );
            }
            check_hierarchy_links(
                artifact,
                name,
                &def.links,
                "/payload/objectType/links",
                index,
                out,
            );
            check_domain_anchoring(artifact, def, index, out);
        }
        EntityRoot::V2Extension(ext) => {
            let ext = &ext.object_type_extension;
            check_hierarchy_links(
                artifact,
                ext.target.as_str(),
                &ext.links,
                "/payload/objectTypeExtension/links",
                index,
                out,
            );
        }
        EntityRoot::V2Interface(_)
        | EntityRoot::V2PropertyTypes(_)
        | EntityRoot::V2Markings(_)
        | EntityRoot::V1(_) => {}
    }
}

/// Check 1: external ingest mappings require `core.Observation` / `core.Evidence` ancestry.
fn check_mapping_ingest(
    artifact: &ArtifactEnvelope,
    index: &TypeIndex,
    out: &mut Vec<AnchoringFinding>,
) {
    let Some(mapping) =
        payload_json(artifact).and_then(|v| serde_json::from_value::<MappingIr>(v).ok())
    else {
        return;
    };
    for (idx, map) in mapping.maps.iter().enumerate() {
        let target_name = index.resolve_object_name(&map.target.entity);
        let target_iface = index.resolve_interface_name(&map.target.interface);
        if index.object_satisfies_any(&target_name, MAPPING_OBSERVATION_ANCESTORS)
            || index.interface_satisfies_any(&target_iface, MAPPING_OBSERVATION_ANCESTORS)
        {
            continue;
        }
        out.push(AnchoringFinding::new(
            codes::MAPPING_REQUIRES_OBSERVATION,
            "mapping_ingest",
            &artifact.artifact_id,
            target_name.clone(),
            format!("/payload/maps/{idx}/target/entity"),
            format!(
                "mapping `{}` map `{}` targets object type `{target_name}` without `core.Observation` or `core.Evidence` ancestry",
                artifact.artifact_id, map.id
            ),
            FIX_MAPPING,
        ));
    }
}

/// Check 2 (pack): embedded or standalone `LedgerPackIr` payloads require REA-anchored targets.
fn check_ledger_pack_artifact(
    artifact: &ArtifactEnvelope,
    index: &TypeIndex,
    out: &mut Vec<AnchoringFinding>,
) {
    let Ok(payload) = serde_json::to_value(artifact.payload.to_json_value()) else {
        return;
    };
    let Some(obj) = payload.as_object() else {
        return;
    };
    let is_ledger_pack = serde_json::from_value::<LedgerPackIr>(payload.clone()).is_ok()
        || obj.contains_key("quantityLedger")
        || obj.contains_key("ledgerPack")
        || obj.get("packKind").and_then(Value::as_str) == Some("quantity_ledger");
    if !is_ledger_pack {
        return;
    }
    let mut targets = BTreeSet::new();
    for key in ["targetObjectType", "targetEntity", "objectType"] {
        if let Some(raw) = obj.get(key).and_then(Value::as_str) {
            targets.insert(index.resolve_object_name(raw));
        }
    }
    if let Some(items) = obj.get("objectTypes").and_then(Value::as_array) {
        for raw in items.iter().filter_map(Value::as_str) {
            targets.insert(index.resolve_object_name(raw));
        }
    }
    if targets.is_empty() {
        let has_rea = index
            .objects
            .keys()
            .any(|name| index.object_satisfies_any(name, REA_ANCESTORS));
        if !has_rea {
            push_ledger(
                out,
                &artifact.artifact_id,
                &artifact.artifact_id,
                &artifact.artifact_id,
                "/payload",
            );
        }
        return;
    }
    for target in targets {
        if !index.object_satisfies_any(&target, REA_ANCESTORS) {
            push_ledger(
                out,
                &artifact.artifact_id,
                &artifact.artifact_id,
                &target,
                "/payload",
            );
        }
    }
}

/// Checks 2 & 3 on candidate `Action` artifacts.
fn check_action_artifact(
    artifact: &ArtifactEnvelope,
    index: &TypeIndex,
    out: &mut Vec<AnchoringFinding>,
) {
    let Some(action) =
        payload_json(artifact).and_then(|v| serde_json::from_value::<ActionRoot>(v).ok())
    else {
        return;
    };
    let mut write_targets = BTreeSet::new();
    if let Some(program) = &action.effect_program {
        write_targets.insert(program.target().object_kind.to_owned());
    }
    write_targets.extend(action.writes.iter().map(|w| w.entity_kind.clone()));

    if action.quantity_effect.is_some() {
        for target in &write_targets {
            if !index.object_satisfies_any(target, REA_ANCESTORS) {
                push_ledger(
                    out,
                    &artifact.artifact_id,
                    &action.action_id,
                    target,
                    "/payload/quantityEffect",
                );
            }
        }
    }
    interval::check_action_interval(artifact, &action, &write_targets, index, out);
}

/// Check 4: self-referential hierarchy/ownership links must declare `acyclic: true`.
fn check_hierarchy_links(
    artifact: &ArtifactEnvelope,
    target_name: &str,
    links: &[Link],
    pointer_prefix: &str,
    index: &TypeIndex,
    out: &mut Vec<AnchoringFinding>,
) {
    if index.object_satisfies_any(target_name, ORG_UNIT_ANCESTORS) {
        return;
    }
    for (idx, link) in links.iter().enumerate() {
        let link_id = link.id.as_str();
        if link.target.as_str() != target_name
            || !is_hierarchy_link_id(link_id)
            || link.acyclic
            || index.inherits_acyclic_link(target_name, link_id)
        {
            continue;
        }
        out.push(AnchoringFinding::new(
            codes::HIERARCHY_REQUIRES_ACYCLIC,
            "hierarchy_acyclicity",
            &artifact.artifact_id,
            target_name,
            format!("{pointer_prefix}/{idx}"),
            format!(
                "object type `{target_name}` declares self-referential hierarchy link `{link_id}` without `acyclic: true`"
            ),
            FIX_HIERARCHY,
        ));
    }
}

/// Check 5: domain `ObjectTypeDef` outside L1/L2 namespaces must anchor to an L1/L2 foundation
/// and satisfy Ring-0 L2 composition rules.
fn check_domain_anchoring(
    artifact: &ArtifactEnvelope,
    def: &ObjectTypeDef,
    index: &TypeIndex,
    out: &mut Vec<AnchoringFinding>,
) {
    let name = def.name.as_str();
    if is_foundation_namespace(name) {
        return;
    }
    let ancestors = index.transitive_ancestors_of_object(name);
    if !ancestors.iter().any(|anc| is_foundation_namespace(anc)) {
        out.push(AnchoringFinding::new(
            codes::UNANCHORED_OBJECT,
            "domain_anchoring",
            &artifact.artifact_id,
            name,
            "/payload/objectType/implements",
            format!(
                "domain object type `{name}` does not transitively implement or extend any L1/L2 foundation interface or type"
            ),
            FIX_UNANCHORED,
        ));
    }
    composition::check_l2_composition_guards(&artifact.artifact_id, def, &ancestors, index, out);
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;
    type Variants = BTreeMap<String, (String, Value)>;
    type Inputs = BTreeMap<String, (String, String, Value)>;
    type Case = (Vec<String>, Vec<String>, Vec<String>);
    const FIXTURES: &str = include_str!("../../../verification/ontology/fixtures/anchoring.json");

    fn env(id: &str, kind: &str, payload: &Value) -> Value {
        json!({"irVersion":"0.1","artifactId":id,"kind":kind,"namespace":"acme","name":id,
            "version":"0.1.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},
            "dependencies":[],"provenance":{"source":"authoring_sdk","sourcePath":"t.ts"},"payload":payload})
    }

    fn objects(data: &Value) -> Result<Value, Box<dyn std::error::Error>> {
        let mut pool = json!({});
        for (name, fields) in data["objects"].as_object().ok_or("missing objects")? {
            let mut def = fields.clone();
            def["name"] = json!(name);
            if def.get("properties").is_none() {
                def["properties"] = json!([{"id":"id","type":{"kind":"text"}}]);
                def["identity"] = json!([{"name":"primary","properties":["id"]}]);
            }
            let payload = json!({"entityVersion":"2.0","objectType":def});
            pool[name] = env(&format!("{name}.entity"), "entity", &payload);
        }
        let inputs: Inputs = serde_json::from_value(data["artifacts"].clone())?;
        for (alias, (id, kind, payload)) in inputs {
            pool[alias] = env(&id, &kind, &payload);
        }
        Ok(pool)
    }

    /// Rows select candidates and base by alias and specify the complete sorted list of codes.
    fn assert_cases(pool: &Value, rows: Value, basis: Option<&str>) -> TestResult {
        let cases: BTreeMap<String, Case> = serde_json::from_value(rows)?;
        assert!(!cases.is_empty());
        let load = |keys: Vec<String>| {
            let items = keys.into_iter().map(|k| pool[k].clone()).collect();
            serde_json::from_value::<Vec<ArtifactEnvelope>>(Value::Array(items))
        };
        for (label, (items, base, expected)) in cases {
            let report = analyze_anchoring(&load(items)?, &load(base)?);
            assert_eq!(report.to_json_value()["format"], ANCHORING_FORMAT);
            let mut got: Vec<_> = report.findings.iter().map(|f| f.code.as_str()).collect();
            got.sort_unstable();
            assert_eq!(got, expected, "{label}: {report:?}");
            for finding in &report.findings {
                assert!(basis.is_none_or(|b| finding.capability == b), "{label}");
            }
            let clean = expected.iter().all(|c| c == codes::MANUAL_CONSERVED_LEDGER);
            assert_eq!(report.is_clean(), clean);
        }
        Ok(())
    }

    #[test]
    fn capability_gates_strict_anchoring_and_manual_ledger_controls() -> TestResult {
        use interval::uses_allen_interval_builtin as uses_interval;
        assert!(!uses_interval("'intervals_overlap(a,b,c,d)'"));
        assert!(uses_interval("interval_gap_seconds(a,b,c,d)>0"));
        let data: Value = serde_json::from_str(FIXTURES)?;
        let pool = objects(&data)?;
        assert_cases(&pool, data["capabilities"].clone(), None)?;
        assert_cases(&pool, data["ledger"].clone(), None)
    }

    #[test]
    fn composition_depends_on_bindings_and_payload_across_renames() -> TestResult {
        let data: Value = serde_json::from_str(FIXTURES)?;
        let mut pool = objects(&data)?;
        let mut pairs = Vec::new();
        for (name, snapshot) in [
            ("acme.LeaveRequest", "acme.MarginSnapshot"),
            ("acme.X", "acme.Y"),
        ] {
            for (key, suffix, anchor) in [
                (name, "Approval", "gov.Approval"),
                (snapshot, "Evidence", "core.Evidence"),
            ] {
                pairs.push(pool[key].clone());
                let mut anchored = pool[key].clone();
                anchored["payload"]["objectType"]["implements"] = json!([anchor]);
                pool[format!("{key}{suffix}")] = anchored;
            }
            let mut single = pool[name].clone();
            let def = &mut single["payload"]["objectType"];
            let state = &mut def["properties"][1]["type"];
            state["values"].as_array_mut().ok_or("states")?.truncate(2);
            let machine = &mut def["lifecycles"][0];
            for edge in ["terminal", "transitions"] {
                machine[edge].as_array_mut().ok_or("lifecycle")?.truncate(1);
            }
            pool[format!("{name}Single")] = single;
            let mut writable = pool[snapshot].clone();
            let fields = &mut writable["payload"]["objectType"]["properties"];
            fields[1].as_object_mut().ok_or("field")?.remove("computed");
            pool[format!("{snapshot}Writable")] = writable;
        }
        let remote: BTreeMap<String, String> = serde_json::from_value(data["foreign"].clone())?;
        for (alias, key) in remote {
            let mut foreign = pool[key].clone();
            foreign["scope"]["environmentId"] = json!("other");
            pool[alias] = foreign;
        }
        let mut gate = pool["opaqueGate"].clone();
        gate["payload"]["ux"]["semanticAnchors"][1]["slot"] = json!("operational");
        pool["otherSlot"] = gate;
        let variants: Variants = serde_json::from_value(data["operational"].clone())?;
        for (alias, (key, value)) in variants {
            let mut operational = pool["acme.Y"].clone();
            operational["payload"]["objectType"][key] = value;
            pool[alias] = operational;
        }
        assert_cases(&pool, data["typed"].clone(), Some("domain_anchoring"))?;
        let legacy = data["heuristic"].clone();
        assert_cases(&pool, legacy, Some("composition_heuristic"))?;
        assert_cases(&pool, data["controls"].clone(), None)?;
        for entry in pairs.iter_mut().skip(1).step_by(2) {
            let props = entry["payload"]["objectType"]["properties"]
                .as_array_mut()
                .ok_or("properties")?;
            props.push(json!({"id":"other","type":{"kind":"text"}}));
        }
        let mut pairs = Value::Array(pairs);
        let path = "/3/payload/objectType/properties/1/computed/body/lets/0/op/path/property";
        for (field, expected) in [("k", 2), ("other", 1)] {
            *pairs.pointer_mut(path).ok_or("read")? = json!(field);
            let inputs: Vec<ArtifactEnvelope> = serde_json::from_value(pairs.clone())?;
            let report = crate::structural::analyze_structural(&inputs);
            assert_eq!(report.exact_clusters.len(), expected);
        }
        Ok(())
    }
}
