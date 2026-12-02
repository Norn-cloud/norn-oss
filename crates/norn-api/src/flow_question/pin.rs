//! STEP-PIN-1 full dependency-closure pinning for parked `norn.question@1`
//! flow steps: compares the effective question, resolved [`QuestionPlan`], and
//! full typed dependency closure between run start and dispatch under one
//! `definition_read` epoch, failing closed on any drift or missing evidence.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Display;

use norn_cell::engine::SqlEngine;
use norn_cell::flow_run::QuestionStepPin;
use norn_cell::retained::{RetainedDefinitionRecord, RetainedLifecycle};
use norn_cell::{InstalledDefinitionSet, StoreReader};
use norn_checker::ArtifactRef;
use norn_checker::entity_scopes::ScopedView;
use norn_checker::metric::compute::{QuestionPlan, admit as admit_declared_plan};
use norn_checker::metric::derive::{MetricSpace, derive_metric_space};
use norn_ir::access::PolicyRoot;
use norn_ir::connector::{ConnectorMapping, ConnectorRoot};
use norn_ir::definition_catalog::Member;
use norn_ir::deontic::DeonticIR;
use norn_ir::mapping::MappingDocument;
use norn_ir::source_schema::SourceSchemaIr;
use norn_ir::view::ViewIrPayload;
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, DefinedConceptRoot, EntityRoot, LawIR, LawRoot,
    MetricDefinition, QuestionIR, RelationRoot, UtcTimestamp,
};

use crate::pull::PullProfile;
use crate::refusal::Refusal;
use crate::scope::CellScope;

use super::freshness::{
    ConnectionBindings, MAX_CONNECTION_SCAN, effective_connection_bindings_within,
};
use super::{definition_changed, pin_mismatch, pin_unavailable, question_not_found};

/// Internal host-written sync-report mapping; never a domain dependency.
const HOST_REPORT_MAPPING: &str = "norn.connect.mapping";

fn pin_unavailable_cause(error: impl Display) -> Refusal {
    pin_unavailable().with_cause(error)
}

fn check_explicit_pin(
    pin: Option<&QuestionStepPin>,
    active_ver: u64,
    artifact_ids: (&str, Option<&str>),
    version_str: &str,
    active_digest: &str,
) -> Result<(), Refusal> {
    let Some(pin) = pin else {
        return Ok(());
    };
    let id_mismatch = pin.artifact_id.as_deref().is_some_and(|expected| {
        expected != artifact_ids.0 && artifact_ids.1.is_none_or(|alt| expected != alt)
    });
    if pin.definitions_version.is_some_and(|e| e != active_ver)
        || id_mismatch
        || pin.version.as_deref().is_some_and(|e| e != version_str)
        || pin.digest.as_deref().is_some_and(|e| e != active_digest)
    {
        return Err(pin_mismatch());
    }
    Ok(())
}

fn check_inactive_retained_on<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    question_id: &str,
    run_definitions_version: Option<u64>,
    explicit: Option<&QuestionStepPin>,
) -> Result<(), Refusal> {
    if explicit.is_some() {
        return Err(pin_mismatch());
    }
    let started = run_definitions_version.ok_or_else(pin_unavailable)?;
    let was_active = reader
        .retained_definition_at_version(question_id, started)
        .map_err(Refusal::host)?
        .is_some_and(|prior| {
            prior.definition.kind == "question"
                && prior.definition.lifecycle == RetainedLifecycle::Active
        });
    Err(if was_active {
        definition_changed()
    } else {
        question_not_found()
    })
}

/// Verification coordinates for a retained `"question"` definition checked
/// atomically inside the answer's held `StoreReader` snapshot.
pub(crate) struct RetainedPinTarget<'a> {
    pub(crate) initial: &'a RetainedDefinitionRecord,
    pub(crate) initial_version: Option<u64>,
    pub(crate) plan: &'a QuestionPlan,
    pub(crate) configured: &'a ConnectionBindings,
    pub(crate) run_definitions_version: Option<u64>,
    pub(crate) run_connection_bindings: Option<&'a ConnectionBindings>,
    pub(crate) explicit: Option<&'a QuestionStepPin>,
    pub(crate) as_of_override: Option<&'a str>,
    pub(crate) max_rows: u32,
}

fn check_same_version_bindings<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    scope: &CellScope,
    question_id: &str,
    plan: &QuestionPlan,
    retained: Option<&RetainedDefinitionRecord>,
    active_set: &InstalledDefinitionSet,
    (start_conn_map, active_conn_map, active_digest): (
        &ConnectionBindings,
        &ConnectionBindings,
        &str,
    ),
) -> Result<(), Refusal> {
    if start_conn_map == active_conn_map {
        return Ok(());
    }
    let start_digest = effective_closure_digest(
        reader,
        scope,
        question_id,
        plan,
        retained,
        active_set,
        start_conn_map,
    )?;
    (start_digest == active_digest)
        .then_some(())
        .ok_or_else(definition_changed)
}

/// Verify both explicit `pin` and run-start dependency-closure equivalence for
/// a retained `"question"` definition directly on the answer's held snapshot
/// `reader` (zero gap between pin verification and answer evaluation).
pub(crate) fn verify_retained_pin_on<E: SqlEngine>(
    scope: &CellScope,
    reader: &StoreReader<'_, E>,
    target: &RetainedPinTarget<'_>,
) -> Result<(), Refusal> {
    let record = reader
        .retained_definition(&target.initial.definition.id, None)
        .map_err(Refusal::host)?
        .filter(|rec| rec.definition.kind == "question")
        .ok_or_else(question_not_found)?;
    let installed_version = reader.active_definitions_version().map_err(Refusal::host)?;
    if installed_version != target.initial_version
        || record.definition.revision != target.initial.definition.revision
        || record.definition.payload_sha256 != target.initial.definition.payload_sha256
    {
        return Err(definition_changed());
    }
    let active_ver = installed_version.ok_or_else(pin_unavailable)?;
    if record.definition.lifecycle != RetainedLifecycle::Active {
        return check_inactive_retained_on(
            reader,
            &record.definition.id,
            target.run_definitions_version,
            target.explicit,
        );
    }
    let active_set = reader
        .installed_definitions(None)
        .map_err(Refusal::host)?
        .ok_or_else(pin_unavailable)?;
    let active_conn_map =
        effective_connection_bindings_within(reader, target.configured, MAX_CONNECTION_SCAN)?;
    let active_digest = effective_closure_digest(
        reader,
        scope,
        &record.definition.id,
        target.plan,
        Some(&record),
        &active_set,
        &active_conn_map,
    )?;
    check_explicit_pin(
        target.explicit,
        active_ver,
        (&record.definition.id, None),
        &record.definition.revision.to_string(),
        &active_digest,
    )?;
    let started_version = target.run_definitions_version.ok_or_else(pin_unavailable)?;
    let start_conn_map = target.run_connection_bindings.ok_or_else(pin_unavailable)?;
    if started_version == active_ver {
        return check_same_version_bindings(
            reader,
            scope,
            &record.definition.id,
            target.plan,
            Some(&record),
            &active_set,
            (start_conn_map, &active_conn_map, &active_digest),
        );
    }
    verify_retained_cross_version(
        scope,
        reader,
        (&record, started_version, start_conn_map, &active_digest),
        (target.as_of_override, target.max_rows),
    )
}

fn verify_retained_cross_version<E: SqlEngine>(
    scope: &CellScope,
    reader: &StoreReader<'_, E>,
    (record, started_version, start_conn_map, active_digest): (
        &RetainedDefinitionRecord,
        u64,
        &ConnectionBindings,
        &str,
    ),
    (as_of_override, max_rows): (Option<&str>, u32),
) -> Result<(), Refusal> {
    let start_set = reader
        .installed_definitions(Some(started_version))
        .map_err(Refusal::host)?
        .ok_or_else(pin_unavailable)?;
    let start_retained = reader
        .retained_definition_at_version(&record.definition.id, started_version)
        .map_err(Refusal::host)?
        .ok_or_else(definition_changed)?;
    if start_retained.definition.kind != "question"
        || start_retained.definition.lifecycle != RetainedLifecycle::Active
        || start_retained.definition.revision != record.definition.revision
        || start_retained.definition.payload_sha256 != record.definition.payload_sha256
    {
        return Err(definition_changed());
    }
    let mut start_ir: QuestionIR =
        serde_json::from_str(&start_retained.definition.payload).map_err(pin_unavailable_cause)?;
    if let Some(as_of) = as_of_override {
        start_ir.time_window.end = UtcTimestamp(as_of.to_owned());
    }
    let start_plan = resolve_plan_in_set(scope, &start_set, &start_ir, max_rows)?;
    let start_digest = effective_closure_digest(
        reader,
        scope,
        &record.definition.id,
        &start_plan,
        Some(&start_retained),
        &start_set,
        start_conn_map,
    )?;
    if start_digest != active_digest {
        return Err(definition_changed());
    }
    Ok(())
}

/// Verification coordinates for a pre-admitted named question checked
/// atomically inside the answer's held `StoreReader` snapshot.
pub(crate) struct NamedPinTarget<'a> {
    pub(crate) question_id: &'a str,
    pub(crate) plan: &'a QuestionPlan,
    pub(crate) configured: &'a ConnectionBindings,
    pub(crate) run_definitions_version: Option<u64>,
    pub(crate) run_connection_bindings: Option<&'a ConnectionBindings>,
    pub(crate) run_named_question_pin: Option<&'a str>,
    pub(crate) explicit: Option<&'a QuestionStepPin>,
    pub(crate) max_rows: u32,
}

/// Canonical digest of a pre-admitted named [`QuestionPlan`]'s declaration
/// (`question`, `definitions`, `max_items`), pinned at run start for static
/// host-declared named questions outside the installed derived metric space.
pub(crate) fn plan_digest(plan: &QuestionPlan) -> Result<String, Refusal> {
    norn_ir::canonical::domain_hash_hex(
        b"norn.question.plan/1\0",
        &(plan.question(), plan.definitions(), plan.max_items()),
    )
    .map_err(pin_unavailable_cause)
}

fn plans_equivalent(left: &QuestionPlan, right: &QuestionPlan) -> Result<bool, Refusal> {
    let same_link = |a: Option<&norn_checker::metric::compute::LinkedTime>,
                     b: Option<&norn_checker::metric::compute::LinkedTime>| {
        match (a, b) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                a.link == b.link
                    && a.target_type == b.target_type
                    && a.property.id == b.property.id
                    && a.property.same_contract(&b.property)
            }
            _ => false,
        }
    };
    let same_structure = left.max_items() == right.max_items()
        && left.sums().len() == right.sums().len()
        && left.properties().len() == right.properties().len()
        && left.sums().iter().zip(right.sums()).all(|(a, b)| {
            a.name == b.name
                && a.property.id == b.property.id
                && a.property.same_contract(&b.property)
                && a.time_property == b.time_property
                && a.filters == b.filters
                && a.as_of == b.as_of
                && same_link(a.time_link.as_ref(), b.time_link.as_ref())
        })
        && left
            .properties()
            .iter()
            .zip(right.properties())
            .all(|(a, b)| a.id == b.id && a.same_contract(b));
    Ok(same_structure && plan_digest(left)? == plan_digest(right)?)
}

/// Verify explicit `pin` and run-start dependency-closure equivalence for a
/// pre-admitted named question on the answer's held snapshot `reader`.
pub(crate) fn verify_named_pin_on<E: SqlEngine>(
    scope: &CellScope,
    reader: &StoreReader<'_, E>,
    target: &NamedPinTarget<'_>,
) -> Result<(), Refusal> {
    let static_pinned = match target.run_named_question_pin {
        Some(pinned) => {
            if plan_digest(target.plan)? != pinned {
                return Err(definition_changed());
            }
            true
        }
        None => false,
    };
    let active_ver = reader
        .active_definitions_version()
        .map_err(Refusal::host)?
        .ok_or_else(pin_unavailable)?;
    let active_set = reader
        .installed_definitions(None)
        .map_err(Refusal::host)?
        .ok_or_else(pin_unavailable)?;
    let active_conn_map =
        effective_connection_bindings_within(reader, target.configured, MAX_CONNECTION_SCAN)?;
    let (active_plan, active_is_derived) = resolve_named_plan_in_set(
        scope,
        &active_set,
        target.plan,
        target.max_rows,
        static_pinned,
        None,
    )?;
    if !plans_equivalent(&active_plan, target.plan)? {
        return Err(definition_changed());
    }
    let active_digest = effective_closure_digest(
        reader,
        scope,
        target.question_id,
        &active_plan,
        None,
        &active_set,
        &active_conn_map,
    )?;
    check_explicit_pin(
        target.explicit,
        active_ver,
        (
            target.question_id,
            Some(target.plan.question().name.as_str()),
        ),
        &active_ver.to_string(),
        &active_digest,
    )?;
    let started_version = target.run_definitions_version.ok_or_else(pin_unavailable)?;
    let start_conn_map = target.run_connection_bindings.ok_or_else(pin_unavailable)?;
    if started_version == active_ver {
        return check_same_version_bindings(
            reader,
            scope,
            target.question_id,
            &active_plan,
            None,
            &active_set,
            (start_conn_map, &active_conn_map, &active_digest),
        );
    }
    let start_set = reader
        .installed_definitions(Some(started_version))
        .map_err(Refusal::host)?
        .ok_or_else(pin_unavailable)?;
    let (start_plan, _) = resolve_named_plan_in_set(
        scope,
        &start_set,
        target.plan,
        target.max_rows,
        static_pinned,
        Some(active_is_derived),
    )?;
    if !active_is_derived && !plans_equivalent(&start_plan, &active_plan)? {
        return Err(definition_changed());
    }
    let start_digest = effective_closure_digest(
        reader,
        scope,
        target.question_id,
        &start_plan,
        None,
        &start_set,
        start_conn_map,
    )?;
    if start_digest != active_digest {
        return Err(definition_changed());
    }
    Ok(())
}

/// Strictly admit `question` against `set`'s derived metric space (no fallback).
fn resolve_plan_in_set(
    scope: &CellScope,
    set: &InstalledDefinitionSet,
    question: &QuestionIR,
    max_rows: u32,
) -> Result<QuestionPlan, Refusal> {
    let artifacts =
        crate::kernel_set::retained_artifacts(&set.canonical_set).map_err(pin_unavailable_cause)?;
    let space = derive_space(scope, &artifacts)?;
    space
        .admit(question, max_rows)
        .map_err(|_diagnostics| definition_changed())
}

/// Resolve a named question plan in `set` without circular fallback: derived
/// admission must succeed unless `static_pinned` proves an independent
/// run-start ledger pin for a host-declared plan outside the derived space.
fn resolve_named_plan_in_set(
    scope: &CellScope,
    set: &InstalledDefinitionSet,
    plan: &QuestionPlan,
    max_rows: u32,
    static_pinned: bool,
    require_derived: Option<bool>,
) -> Result<(QuestionPlan, bool), Refusal> {
    let artifacts =
        crate::kernel_set::retained_artifacts(&set.canonical_set).map_err(pin_unavailable_cause)?;
    let space = derive_space(scope, &artifacts)?;
    let derived = space.admit(plan.question(), max_rows);
    match (require_derived, derived) {
        (None | Some(true), Ok(resolved)) => Ok((resolved, true)),
        (None | Some(false), Err(_)) if static_pinned => admit_declared_plan(
            plan.definitions(),
            plan.question(),
            space.catalog(),
            max_rows,
        )
        .map(|resolved| (resolved, false))
        .map_err(|_diagnostics| definition_changed()),
        (Some(false), Ok(_)) | (_, Err(_)) => Err(definition_changed()),
    }
}

fn derive_space(scope: &CellScope, artifacts: &[ArtifactEnvelope]) -> Result<MetricSpace, Refusal> {
    let view = ScopedView::bound(&scope.as_scope_ref(), artifacts, &[], &BTreeSet::new());
    derive_metric_space(&view, &LawRoot::Cell(scope.key())).map_err(|findings| {
        pin_unavailable_cause(format!(
            "metric space derivation failed with {} finding(s)",
            findings.len()
        ))
    })
}

/// Canonical 64-hex digest of the effective question, its resolved plan, and
/// its full typed dependency closure in `set`.
pub(crate) fn effective_closure_digest<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    scope: &CellScope,
    question_id: &str,
    plan: &QuestionPlan,
    retained: Option<&RetainedDefinitionRecord>,
    set: &InstalledDefinitionSet,
    conn_map: &ConnectionBindings,
) -> Result<String, Refusal> {
    let artifacts =
        crate::kernel_set::retained_artifacts(&set.canonical_set).map_err(pin_unavailable_cause)?;
    let model = crate::kernel_set::recorded_model(reader, set).map_err(pin_unavailable_cause)?;
    let space = derive_space(scope, &artifacts)?;
    let touched = collect_seed_types(&model, plan);
    let (closure_refs, matched_connections) =
        collect_closure_artifact_refs(&model, &artifacts, touched, conn_map)?;
    let metric_names = referenced_metric_names(plan);
    let mut derived_metrics: Vec<MetricDefinition> = space
        .candidates()
        .iter()
        .filter(|candidate| metric_names.contains(&candidate.definition.name))
        .map(|candidate| candidate.definition.clone())
        .collect();
    derived_metrics.sort_by(|left, right| left.name.cmp(&right.name));
    let retained_pin = retained.map(|rec| {
        (
            rec.definition.id.as_str(),
            rec.definition.revision,
            rec.definition.payload_sha256.as_str(),
        )
    });
    let payload = (
        question_id,
        retained_pin,
        plan.question(),
        plan.definitions(),
        derived_metrics,
        closure_refs,
        matched_connections,
    );
    norn_ir::canonical::domain_hash_hex(b"norn.question.step.pin/1\0", &payload)
        .map_err(pin_unavailable_cause)
}

fn collect_seed_types(model: &norn_cell::Model, plan: &QuestionPlan) -> BTreeSet<String> {
    let mut seeds = BTreeSet::from([plan.grain().as_str().to_owned()]);
    for sum in plan.sums() {
        if let Some(link) = &sum.time_link {
            seeds.insert(link.target_type.as_str().to_owned());
        }
    }
    for def in plan.definitions() {
        if let Some(agg) = &def.type_params.metric_aggregation_params {
            seeds.insert(agg.semantic_model.0.clone());
        }
    }
    expand_subtypes(model, &mut seeds);
    seeds
}

fn expand_subtypes(model: &norn_cell::Model, types: &mut BTreeSet<String>) {
    let mut extra = BTreeSet::new();
    for declared in model.object_types() {
        let name = declared.name.as_str();
        if types
            .iter()
            .any(|seed| model.is_a(name, seed) || model.is_a(seed, name))
        {
            extra.insert(name.to_owned());
        }
    }
    types.extend(extra);
}

fn referenced_metric_names(plan: &QuestionPlan) -> BTreeSet<String> {
    let mut names: BTreeSet<String> = plan
        .question()
        .metrics
        .iter()
        .map(|m| m.metric.clone())
        .collect();
    for def in plan.definitions() {
        names.insert(def.name.clone());
        if let Some(num) = &def.type_params.numerator {
            names.insert(num.clone());
        }
        if let Some(den) = &def.type_params.denominator {
            names.insert(den.clone());
        }
    }
    names
}

/// Typed dependency-closure graph state updated to fixed point.
struct ClosureGraph {
    touched_types: BTreeSet<String>,
    touched_interfaces: BTreeSet<String>,
    included_indices: BTreeSet<usize>,
    included_ids: BTreeSet<String>,
    source_schemas: BTreeSet<String>,
    source_systems: BTreeSet<String>,
    required_datasets: BTreeSet<String>,
    mapping_ids: BTreeSet<String>,
    bound_connectors: BTreeSet<String>,
}

impl ClosureGraph {
    fn new(touched_types: BTreeSet<String>) -> Self {
        Self {
            touched_types,
            touched_interfaces: BTreeSet::new(),
            included_indices: BTreeSet::new(),
            included_ids: BTreeSet::new(),
            source_schemas: BTreeSet::new(),
            source_systems: BTreeSet::new(),
            required_datasets: BTreeSet::new(),
            mapping_ids: BTreeSet::new(),
            bound_connectors: BTreeSet::new(),
        }
    }

    fn include(&mut self, idx: usize, artifact: &ArtifactEnvelope) -> bool {
        let added = self.included_indices.insert(idx);
        self.included_ids.insert(artifact.artifact_id.clone());
        added
    }

    fn matches_type(&self, model: &norn_cell::Model, candidate: &str) -> bool {
        self.touched_types.contains(candidate)
            || self
                .touched_types
                .iter()
                .any(|t| model.is_a(candidate, t) || model.is_a(t, candidate))
    }
}

fn decode_payload<T: serde::de::DeserializeOwned>(
    artifact: &ArtifactEnvelope,
) -> Result<T, Refusal> {
    let wire =
        serde_json::to_value(artifact.payload.to_json_value()).map_err(pin_unavailable_cause)?;
    serde_json::from_value::<T>(wire).map_err(pin_unavailable_cause)
}

/// Build the full typed dependency closure over `artifacts` to fixed point:
/// follows explicit `ArtifactEnvelope.dependencies` AND every typed IR
/// reference across entities, interfaces, extensions, property types,
/// markings, relations, derived views, defined concepts, mappings, source
/// schemas, connectors, laws, and policies.
type ClosureResult = (Vec<(String, String, String)>, ConnectionBindings);

fn collect_closure_artifact_refs(
    model: &norn_cell::Model,
    artifacts: &[ArtifactEnvelope],
    seed_types: BTreeSet<String>,
    conn_map: &ConnectionBindings,
) -> Result<ClosureResult, Refusal> {
    let id_to_idx: BTreeMap<&str, usize> = artifacts
        .iter()
        .enumerate()
        .map(|(idx, a)| (a.artifact_id.as_str(), idx))
        .collect();
    let entity_id_to_type = entity_artifact_types(artifacts)?;
    let mut graph = ClosureGraph::new(seed_types);

    // Fixed-point graph traversal bounded by artifact count + 2 passes.
    let max_passes = artifacts.len().saturating_add(2);
    for _ in 0..max_passes {
        let mut changed = false;

        // 1. Follow explicit `ArtifactEnvelope.dependencies` from every
        //    already-included artifact.
        let current_indices: Vec<usize> = graph.included_indices.iter().copied().collect();
        for idx in current_indices {
            if let Some(artifact) = artifacts.get(idx) {
                for dep in &artifact.dependencies {
                    if let Some(&dep_idx) = id_to_idx.get(dep.artifact_id.as_str())
                        && let Some(dep_art) = artifacts.get(dep_idx)
                        && graph.include(dep_idx, dep_art)
                    {
                        changed = true;
                    }
                }
            }
        }

        // 2. Inspect every artifact via its typed IR root to discover edges
        //    into/out of the current closure.
        for (idx, artifact) in artifacts.iter().enumerate() {
            if visit_artifact(
                model,
                idx,
                artifact,
                &entity_id_to_type,
                conn_map,
                &mut graph,
            )? {
                changed = true;
            }
        }

        if !changed {
            break;
        }
        expand_subtypes(model, &mut graph.touched_types);
    }
    let mut refs = Vec::with_capacity(graph.included_indices.len());
    for idx in graph.included_indices {
        if let Some(artifact) = artifacts.get(idx) {
            let pin = ArtifactRef::of(artifact).map_err(pin_unavailable_cause)?;
            refs.push((pin.artifact_id, pin.version, pin.sha256));
        }
    }
    refs.sort();
    let matched_connections: ConnectionBindings = conn_map
        .iter()
        .filter(|binding| graph.mapping_ids.contains(&binding.mapping_id))
        .cloned()
        .collect();
    Ok((refs, matched_connections))
}

fn entity_artifact_types(
    artifacts: &[ArtifactEnvelope],
) -> Result<BTreeMap<&str, String>, Refusal> {
    let mut map = BTreeMap::new();
    for artifact in artifacts
        .iter()
        .filter(|a| a.kind() == ArtifactKind::Entity)
    {
        if let Some(kind) = decode_payload::<EntityRoot>(artifact)?.object_kind() {
            map.insert(artifact.artifact_id.as_str(), kind.to_owned());
        }
    }
    Ok(map)
}

fn member_type_name(member: &Member) -> Option<&str> {
    match member {
        Member::Type { type_name }
        | Member::Property { type_name, .. }
        | Member::Link { type_name, .. }
        | Member::State { type_name, .. }
        | Member::Transition { type_name, .. } => Some(type_name.as_str()),
        Member::Artifact {} | Member::ObjectMap { .. } | Member::Law { .. } => None,
    }
}

fn visit_artifact(
    model: &norn_cell::Model,
    idx: usize,
    artifact: &ArtifactEnvelope,
    entity_id_to_type: &BTreeMap<&str, String>,
    conn_map: &ConnectionBindings,
    graph: &mut ClosureGraph,
) -> Result<bool, Refusal> {
    match artifact.kind() {
        ArtifactKind::Entity => visit_entity(model, idx, artifact, graph),
        ArtifactKind::Relation => {
            let rel: RelationRoot = decode_payload(artifact)?;
            Ok(
                (graph.matches_type(model, &rel.from) || graph.matches_type(model, &rel.to))
                    && graph.include(idx, artifact),
            )
        }
        ArtifactKind::Derived => {
            let view: ViewIrPayload = decode_payload(artifact)?;
            let touches = graph.included_indices.contains(&idx)
                || view
                    .inputs
                    .iter()
                    .any(|input| graph.included_ids.contains(&input.artifact_id));
            Ok(touches && graph.include(idx, artifact))
        }
        ArtifactKind::DefinedConcept => {
            let concept: DefinedConceptRoot = decode_payload(artifact)?;
            let touches = graph.included_indices.contains(&idx)
                || graph.included_ids.contains(&concept.base.artifact_id)
                || member_type_name(&concept.base.member)
                    .is_some_and(|ty| graph.matches_type(model, ty))
                || concept.dependencies.iter().any(|dep| {
                    graph.included_ids.contains(&dep.artifact_id)
                        || member_type_name(&dep.member)
                            .is_some_and(|ty| graph.matches_type(model, ty))
                });
            Ok(touches && graph.include(idx, artifact))
        }
        ArtifactKind::Mapping if artifact.artifact_id != HOST_REPORT_MAPPING => {
            visit_mapping(model, idx, artifact, entity_id_to_type, conn_map, graph)
        }
        ArtifactKind::SourceSchema => {
            if graph.source_schemas.contains(&artifact.artifact_id)
                || graph.included_indices.contains(&idx)
            {
                let schema: SourceSchemaIr = decode_payload(artifact)?;
                Ok(
                    graph.include(idx, artifact)
                        | graph.source_systems.insert(schema.source.system),
                )
            } else {
                Ok(false)
            }
        }
        ArtifactKind::Connector => visit_connector(model, idx, artifact, graph),
        ArtifactKind::Law => visit_law(model, idx, artifact, graph),
        ArtifactKind::Policy => visit_policy(model, idx, artifact, graph),
        ArtifactKind::Mapping
        | ArtifactKind::Action
        | ArtifactKind::Rule
        | ArtifactKind::Widget
        | ArtifactKind::Customization
        | ArtifactKind::Setting
        | ArtifactKind::BusinessPack
        | ArtifactKind::Labels
        | ArtifactKind::Model => Ok(false),
    }
}

fn visit_entity(
    model: &norn_cell::Model,
    idx: usize,
    artifact: &ArtifactEnvelope,
    graph: &mut ClosureGraph,
) -> Result<bool, Refusal> {
    let root: EntityRoot = decode_payload(artifact)?;
    let mut changed = false;
    match root {
        EntityRoot::V2(v2) => {
            if graph.matches_type(model, v2.object_type.name.as_str())
                || graph.included_indices.contains(&idx)
            {
                changed |= graph.include(idx, artifact);
                changed |= graph
                    .touched_types
                    .insert(v2.object_type.name.as_str().to_owned());
                for iface in v2.object_type.implements {
                    changed |= graph.touched_interfaces.insert(iface.0);
                }
            }
        }
        EntityRoot::V1(v1) => {
            if graph.matches_type(model, v1.object_kind.as_str())
                || graph.included_indices.contains(&idx)
            {
                changed |= graph.include(idx, artifact);
                changed |= graph.touched_types.insert(v1.object_kind);
            }
        }
        EntityRoot::V2Interface(iface) => {
            if graph
                .touched_interfaces
                .contains(iface.interface.name.as_str())
                || graph.included_indices.contains(&idx)
            {
                changed |= graph.include(idx, artifact);
            }
        }
        EntityRoot::V2Extension(ext) => {
            if graph.matches_type(model, ext.object_type_extension.target.as_str())
                || graph.included_indices.contains(&idx)
            {
                changed |= graph.include(idx, artifact);
            }
        }
        EntityRoot::V2Markings(_) => {
            // Marking catalogs govern cell-wide disclosure on every read.
            changed |= graph.include(idx, artifact);
        }
        EntityRoot::V2PropertyTypes(_) => {
            // Included via explicit `ArtifactEnvelope.dependencies` edges from
            // referencing entities.
        }
    }
    Ok(changed)
}

fn visit_mapping(
    model: &norn_cell::Model,
    idx: usize,
    artifact: &ArtifactEnvelope,
    entity_id_to_type: &BTreeMap<&str, String>,
    conn_map: &ConnectionBindings,
    graph: &mut ClosureGraph,
) -> Result<bool, Refusal> {
    let doc: MappingDocument = decode_payload(artifact)?;
    let mut changed = false;
    match doc {
        MappingDocument::SourceRecord(mapping) => {
            let matching_datasets: Vec<String> = mapping
                .maps
                .iter()
                .filter(|map| {
                    entity_id_to_type
                        .get(map.target.entity.as_str())
                        .is_some_and(|target| graph.matches_type(model, target))
                })
                .map(|map| map.source.dataset.clone())
                .collect();
            if !matching_datasets.is_empty() || graph.included_indices.contains(&idx) {
                changed |= graph.include(idx, artifact);
                changed |= graph.source_schemas.insert(mapping.source.schema_id);
                changed |= graph.mapping_ids.insert(artifact.artifact_id.clone());
                for dataset in matching_datasets {
                    changed |= graph.required_datasets.insert(dataset);
                }
                for binding in conn_map
                    .iter()
                    .filter(|b| b.mapping_id == artifact.artifact_id)
                {
                    if let Some(conn_id) = &binding.connector_id {
                        changed |= graph.bound_connectors.insert(conn_id.clone());
                    }
                }
            }
        }
        MappingDocument::LawInterpretation(interp) => {
            let ids = &graph.included_ids;
            let touches = graph.included_indices.contains(&idx)
                || ids.contains(&interp.source_layer.artifact_id)
                || ids.contains(&interp.target_layer.artifact_id)
                || interp.members.iter().any(|m| {
                    ids.contains(&m.source.artifact_id)
                        || ids.contains(&m.target.artifact_id)
                        || member_type_name(&m.source.member)
                            .is_some_and(|ty| graph.matches_type(model, ty))
                        || member_type_name(&m.target.member)
                            .is_some_and(|ty| graph.matches_type(model, ty))
                });
            changed |= touches && graph.include(idx, artifact);
        }
    }
    Ok(changed)
}

fn visit_connector(
    model: &norn_cell::Model,
    idx: usize,
    artifact: &ArtifactEnvelope,
    graph: &mut ClosureGraph,
) -> Result<bool, Refusal> {
    let wire =
        serde_json::to_value(artifact.payload.to_json_value()).map_err(pin_unavailable_cause)?;
    let connector: ConnectorRoot =
        serde_json::from_value(wire.clone()).map_err(pin_unavailable_cause)?;
    let dep_hit = artifact.dependencies.iter().any(|dep| {
        graph.included_ids.contains(&dep.artifact_id)
            || graph.source_schemas.contains(&dep.artifact_id)
            || graph.mapping_ids.contains(&dep.artifact_id)
    });
    let mapping_hit = connector.mappings.iter().any(|map| match map {
        ConnectorMapping::Field {
            target_object_kind, ..
        }
        | ConnectorMapping::ExternalId {
            target_object_kind, ..
        } => graph.matches_type(model, target_object_kind),
    });
    let pull_hit = match PullProfile::from_connector(&wire) {
        Ok(Some(profile)) => {
            graph.source_systems.contains(&profile.source)
                && profile
                    .feeds
                    .iter()
                    .any(|feed| graph.required_datasets.contains(&feed.dataset))
        }
        Ok(None) => false,
        Err(error) => return Err(pin_unavailable_cause(error)),
    };
    let hit = dep_hit
        || mapping_hit
        || pull_hit
        || graph.bound_connectors.contains(&artifact.artifact_id)
        || graph.included_indices.contains(&idx);
    Ok(hit && graph.include(idx, artifact))
}

fn visit_law(
    model: &norn_cell::Model,
    idx: usize,
    artifact: &ArtifactEnvelope,
    graph: &mut ClosureGraph,
) -> Result<bool, Refusal> {
    let wire =
        serde_json::to_value(artifact.payload.to_json_value()).map_err(pin_unavailable_cause)?;
    let touches = if let Ok(law) = serde_json::from_value::<LawIR>(wire.clone()) {
        graph.matches_type(model, &law.subject)
    } else if let Ok(deontic) = serde_json::from_value::<DeonticIR>(wire) {
        deontic
            .rules
            .iter()
            .any(|rule| graph.matches_type(model, &rule.law.subject))
    } else {
        return Err(pin_unavailable_cause(format!(
            "law artifact {} failed to decode as LawIR or DeonticIR",
            artifact.artifact_id
        )));
    };
    Ok((touches || graph.included_indices.contains(&idx)) && graph.include(idx, artifact))
}

fn visit_policy(
    model: &norn_cell::Model,
    idx: usize,
    artifact: &ArtifactEnvelope,
    graph: &mut ClosureGraph,
) -> Result<bool, Refusal> {
    let policy: PolicyRoot = decode_payload(artifact)?;
    let touches = match policy {
        PolicyRoot::Access(access) => {
            !access.generic_rules.is_empty()
                || access
                    .rules
                    .iter()
                    .any(|rule| graph.matches_type(model, rule.resource_type.as_str()))
        }
        PolicyRoot::Obligations(ob) => {
            ob.applies_to
                .as_deref()
                .is_some_and(|target| graph.matches_type(model, target))
                || ob
                    .obligations
                    .iter()
                    .any(|item| graph.matches_type(model, &item.applies_to))
        }
        PolicyRoot::Approval(app) => graph.matches_type(model, &app.applies_to),
    };
    Ok((touches || graph.included_indices.contains(&idx)) && graph.include(idx, artifact))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "STEP-PIN-1 connection binding unit tests"
)]
mod tests {
    use super::super::freshness::capture_run_start_bindings;
    use super::*;
    use crate::flow_question::question_step_codes;
    use norn_cell::engine::NativeEngine;
    use norn_cell::flow_run::ConnectionBindingPin;
    use norn_cell::{CellStore, MAIN_WORLD, Model, SqliteCell};
    use norn_ir::RuntimeValue;
    use norn_kernel::cell_host::JsonObject;
    use norn_kernel::{
        CellCommit, CellHost as _, FactKey, FactMutation, FactVersion, FactWrite, LogicalTime,
    };

    type TestCell = SqliteCell<RuntimeValue, JsonObject, JsonObject, NativeEngine>;

    fn connection_model() -> Model {
        let def: norn_ir::ObjectTypeDef = serde_json::from_value(serde_json::json!({
            "name": "source.Connection",
            "properties": [
                {"id": "id", "type": {"kind": "text"}},
                {"id": "mapping_id", "type": {"kind": "text"}},
                {"id": "connector_id", "type": {"kind": "text"}}
            ]
        }))
        .unwrap();
        Model::from_definitions(&[def], &[]).unwrap()
    }

    fn open_connection_cell() -> TestCell {
        let store = CellStore::open_in_memory(connection_model()).unwrap();
        SqliteCell::new(
            store,
            "org_demo/dev".to_owned(),
            |cmd: &norn_kernel::Command<JsonObject>| cmd.payload.clone(),
        )
        .unwrap()
    }

    fn put_connection(
        cell: &mut TestCell,
        id: &str,
        mapping_id: &str,
        connector_id: &str,
        at_ms: u64,
    ) {
        let expected = FactVersion(
            cell.store()
                .read()
                .version(MAIN_WORLD, "source.Connection", id)
                .unwrap(),
        );
        cell.advance_to(LogicalTime::from_millis(at_ms));
        cell.commit(CellCommit {
            writes: vec![FactWrite {
                key: FactKey::new("source.Connection", id),
                expected,
                mutation: FactMutation::Put {
                    values: BTreeMap::from([
                        ("id".to_owned(), RuntimeValue::String(id.to_owned())),
                        (
                            "mapping_id".to_owned(),
                            RuntimeValue::String(mapping_id.to_owned()),
                        ),
                        (
                            "connector_id".to_owned(),
                            RuntimeValue::String(connector_id.to_owned()),
                        ),
                    ]),
                },
            }],
            ..CellCommit::empty()
        })
        .unwrap();
    }

    #[test]
    fn connection_connectors_reads_mapping_id_and_connector_id_and_fails_closed_on_truncation() {
        let mut cell = open_connection_cell();
        put_connection(
            &mut cell,
            "conn-1",
            "erpnext.rest.mapping",
            "erpnext.bound.connector",
            1_000,
        );
        put_connection(
            &mut cell,
            "conn-2",
            "other.mapping",
            "other.connector",
            2_000,
        );

        let empty_configured = BTreeSet::new();
        let bindings =
            effective_connection_bindings_within(&cell.store().read(), &empty_configured, 10)
                .unwrap();
        assert_eq!(
            bindings,
            BTreeSet::from([
                ConnectionBindingPin {
                    connection_id: "conn-1".to_owned(),
                    mapping_id: "erpnext.rest.mapping".to_owned(),
                    connector_id: Some("erpnext.bound.connector".to_owned()),
                },
                ConnectionBindingPin {
                    connection_id: "conn-2".to_owned(),
                    mapping_id: "other.mapping".to_owned(),
                    connector_id: Some("other.connector".to_owned()),
                },
            ])
        );
        assert_eq!(
            capture_run_start_bindings(&cell.store().read(), &empty_configured).unwrap(),
            Some(bindings.clone())
        );

        // Second connection to the same connector changes the effective pin set.
        put_connection(
            &mut cell,
            "conn-1b",
            "erpnext.rest.mapping",
            "erpnext.bound.connector",
            3_000,
        );
        let with_second =
            effective_connection_bindings_within(&cell.store().read(), &empty_configured, 10)
                .unwrap();
        assert_ne!(with_second, bindings);
        assert!(with_second.contains(&ConnectionBindingPin {
            connection_id: "conn-1b".to_owned(),
            mapping_id: "erpnext.rest.mapping".to_owned(),
            connector_id: Some("erpnext.bound.connector".to_owned()),
        }));

        // Host-configured bindings carry configured connector_id even without
        // persisted rows, and override persisted mapping_id / connector_id.
        let configured = BTreeSet::from([
            ConnectionBindingPin {
                connection_id: "cfg-only".to_owned(),
                mapping_id: "erpnext.rest.mapping".to_owned(),
                connector_id: Some("erpnext.cfg.connector".to_owned()),
            },
            ConnectionBindingPin {
                connection_id: "conn-1".to_owned(),
                mapping_id: "override.mapping".to_owned(),
                connector_id: None,
            },
        ]);
        let with_configured =
            effective_connection_bindings_within(&cell.store().read(), &configured, 10).unwrap();
        assert!(with_configured.contains(&ConnectionBindingPin {
            connection_id: "cfg-only".to_owned(),
            mapping_id: "erpnext.rest.mapping".to_owned(),
            connector_id: Some("erpnext.cfg.connector".to_owned()),
        }));
        assert!(with_configured.contains(&ConnectionBindingPin {
            connection_id: "conn-1".to_owned(),
            mapping_id: "override.mapping".to_owned(),
            connector_id: Some("erpnext.bound.connector".to_owned()),
        }));

        let err = effective_connection_bindings_within(&cell.store().read(), &empty_configured, 1)
            .expect_err("truncated connection scan must fail closed");
        assert_eq!(err.code, question_step_codes::PIN_UNAVAILABLE);
    }
}
