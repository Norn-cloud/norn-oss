//! Same-snapshot `RequiredSources` freshness enforcement and bounded
//! success/error payload construction for `norn.question@1` flow steps.

use std::collections::{BTreeMap, BTreeSet};

use norn_cell::compute::{
    Engine, Freshness, QueryResult, QueryRow, RequiredSources, RowVisibilityRole,
};
use norn_cell::engine::SqlEngine;
use norn_cell::flow_run::{ConnectionBindingPin, QuestionFreshnessGuard, RunQuestionSource};
use norn_cell::{MAIN_WORLD, ObjectRecord, StoreReader};
use norn_checker::metric::compute::QuestionPlan;
use norn_ir::metric::FreshnessPolicy;
use norn_ir::{RuntimeObject, RuntimeValue};
use norn_kernel::flow_turn::StepOutcome;

use crate::authz::ReadCapability;
use crate::refusal::Refusal;

use super::{output_too_large, pin_unavailable, question_step_codes};

/// Maximum `source.Connection` rows scanned while computing the `STEP-PIN-1`
/// dependency closure; exceeding this bound fails closed with
/// `question_step.pin_unavailable` rather than silently omitting bindings.
pub(super) const MAX_CONNECTION_SCAN: usize = 1_024;

/// Snapshot of effective `(connection_id, mapping_id, connector_id)` bindings
/// covering both persisted `source.Connection` records and host-configured
/// `(connection_id -> mapping_id)` bindings (`RequiredSources` parity).
pub(crate) type ConnectionBindings = BTreeSet<ConnectionBindingPin>;

/// Capture the effective connection bindings at run start (persisted
/// `source.Connection` records merged with host-configured `(connection_id ->
/// mapping_id)` bindings, matching `RequiredSources` freshness) so `STEP-PIN-1`
/// detects connection-identity and host-configured binding drift even when
/// definitions versions match. Returns `Ok(None)` if the scan exceeds
/// [`MAX_CONNECTION_SCAN`] so question steps fail closed with `PIN_UNAVAILABLE`.
pub(crate) fn capture_run_start_bindings<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    configured: &ConnectionBindings,
) -> Result<Option<ConnectionBindings>, Refusal> {
    match effective_connection_bindings_within(reader, configured, MAX_CONNECTION_SCAN) {
        Ok(bindings) => Ok(Some(bindings)),
        Err(refusal) if refusal.code == question_step_codes::PIN_UNAVAILABLE => Ok(None),
        Err(refusal) => Err(refusal),
    }
}

pub(super) fn effective_connection_bindings_within<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    configured: &ConnectionBindings,
    max_connections: usize,
) -> Result<ConnectionBindings, Refusal> {
    let mut persisted: BTreeMap<String, (Option<String>, Option<String>)> = BTreeMap::new();
    if reader.model().has_type("source.Connection") {
        let rows = reader
            .list(
                MAIN_WORLD,
                "source.Connection",
                max_connections.saturating_add(1),
            )
            .map_err(Refusal::host)?;
        if rows.len() > max_connections {
            return Err(pin_unavailable().with_cause(format!(
                "source.Connection count exceeds STEP-PIN-1 scan bound ({max_connections})"
            )));
        }
        for row in rows {
            let mapping = row
                .values
                .get("mapping_id")
                .and_then(RuntimeValue::as_str)
                .map(str::to_owned);
            let connector = row
                .values
                .get("connector_id")
                .and_then(RuntimeValue::as_str)
                .map(str::to_owned);
            persisted.insert(row.id, (mapping, connector));
        }
    }
    let mut configured_ids = BTreeSet::new();
    let mut bindings = BTreeSet::new();
    for cfg in configured {
        configured_ids.insert(cfg.connection_id.as_str());
        let connector_id = cfg.connector_id.clone().or_else(|| {
            persisted
                .get(&cfg.connection_id)
                .and_then(|(_, connector)| connector.clone())
        });
        bindings.insert(ConnectionBindingPin {
            connection_id: cfg.connection_id.clone(),
            mapping_id: cfg.mapping_id.clone(),
            connector_id,
        });
    }
    for (conn_id, (mapping_id, connector_id)) in persisted {
        if configured_ids.contains(conn_id.as_str()) {
            continue;
        }
        if let Some(mapping_id) = mapping_id {
            bindings.insert(ConnectionBindingPin {
                connection_id: conn_id,
                mapping_id,
                connector_id,
            });
        }
    }
    Ok(bindings)
}

/// Concrete-row and synthetic-probe disclosure state collected across one
/// question evaluation. Synthetic `GrainProbe` Values denials are tracked in
/// `probe_withheld` rather than `withheld` so a probe denial never marks an
/// independently authorized concrete record named `ALL_MEMBERS` (`":all"`) as
/// restricted if evaluation falls back to concrete rows.
#[derive(Debug, Default)]
pub(crate) struct RowDisclosureState {
    /// Concrete grain row IDs that passed `Population` and failed `Values`.
    pub(crate) withheld: BTreeSet<String>,
    /// Whether a synthetic `GrainProbe` passed `Population` and failed `Values`.
    /// Applies only to compact or sidecar answers governed by the probe.
    pub(crate) probe_withheld: bool,
    /// Whether a concrete `LinkedTarget` failed `Population` or `Values`.
    linked: LinkedDisclosure,
}

#[derive(Debug, Default, PartialEq, Eq)]
enum LinkedDisclosure {
    #[default]
    Clear,
    Denied,
}

impl RowDisclosureState {
    /// Whether a linked target was withheld from the question.
    pub(crate) fn linked_denied(&self) -> bool {
        self.linked == LinkedDisclosure::Denied
    }

    /// Whether a synthetic `GrainProbe` Values denial applies to `result`.
    /// Exact concrete-row `Engine::Cell` answers without compact buckets never
    /// inherit a prior probe denial.
    pub(crate) fn probe_applies_to(&self, result: &QueryResult) -> bool {
        self.probe_withheld
            && (result.rows.values().any(|row| row.member_count.is_some())
                || matches!(result.engine, Engine::Duckdb | Engine::DataFusion))
    }

    /// Whether any concrete row or applicable probe Values denial applies to
    /// `result`.
    pub(crate) fn has_withheld_for(&self, result: &QueryResult) -> bool {
        !self.withheld.is_empty() || self.probe_applies_to(result)
    }
}

/// Population decides grain membership; a concrete grain member without
/// `Values` is recorded in `state.withheld` (DATA-VALUES-1), while a synthetic
/// `RowVisibilityRole::GrainProbe` without `Values` sets `state.probe_withheld`
/// separately so `:all` never enters the concrete withheld-ID set. A linked
/// time target (`RowVisibilityRole::LinkedTarget`) requires BOTH `Population`
/// and `Values` (and inherited clearance via `permits`); denial records
/// a linked denial and hides the linked row so its timestamp is never
/// read, even when the linked target has the same type as (or is a subtype of)
/// the grain.
pub(crate) fn visible_with_linked(
    row: &ObjectRecord,
    role: RowVisibilityRole,
    permits: &dyn Fn(&ObjectRecord, ReadCapability) -> Result<bool, norn_cell::CellError>,
    state: &mut RowDisclosureState,
) -> Result<bool, norn_cell::CellError> {
    match role {
        RowVisibilityRole::Grain => {
            if !permits(row, ReadCapability::Population)? {
                return Ok(false);
            }
            if !permits(row, ReadCapability::Values)? {
                state.withheld.insert(row.id.clone());
            }
            Ok(true)
        }
        RowVisibilityRole::GrainProbe => {
            if !permits(row, ReadCapability::Population)? {
                return Ok(false);
            }
            if !permits(row, ReadCapability::Values)? {
                state.probe_withheld = true;
            }
            Ok(true)
        }
        RowVisibilityRole::LinkedTarget => {
            if !permits(row, ReadCapability::Population)? || !permits(row, ReadCapability::Values)?
            {
                state.linked = LinkedDisclosure::Denied;
                return Ok(false);
            }
            Ok(true)
        }
        RowVisibilityRole::LinkedTargetProbe => Ok(false),
    }
}

pub(crate) fn type_and_descendants(model: &norn_cell::Model, object_type: &str) -> Vec<String> {
    let mut names = BTreeSet::from([object_type.to_owned()]);
    for declared in model.object_types() {
        let candidate = declared.name.as_str();
        if model.is_a(candidate, object_type) {
            names.insert(candidate.to_owned());
        }
    }
    names.into_iter().collect()
}

fn resolve_member_type_at_version<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    world: &str,
    base_type: &str,
    id: &str,
    version: u64,
) -> Result<Option<String>, Refusal> {
    if let Some(rec) = reader.object(world, base_type, id).map_err(Refusal::host)?
        && rec.version == version
    {
        return Ok(Some(rec.object_type));
    }
    match reader.object_at_version(world, base_type, id, version) {
        Ok(Some(rec)) => Ok(Some(rec.object_type)),
        Ok(None) | Err(_) => Ok(None),
    }
}

fn merge_sources(merged: &mut BTreeMap<String, bool>, items: Vec<RunQuestionSource>) {
    for req in items {
        *merged.entry(req.source_type).or_insert(false) |= req.requires_sources;
    }
}

fn add_descendants_sources<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    world: &str,
    base_type: &str,
    concrete_types: &mut BTreeSet<String>,
    merged: &mut BTreeMap<String, bool>,
) -> Result<(), Refusal> {
    for desc in type_and_descendants(reader.model(), base_type) {
        concrete_types.insert(desc.clone());
        let inherited = reader
            .object_type_question_source_types(world, &desc)
            .map_err(Refusal::host)?;
        merge_sources(merged, inherited);
    }
    Ok(())
}

fn collect_member_sources<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    world: &str,
    plan: &QuestionPlan,
    cutoff: Option<norn_cell::KnowledgeCutoff>,
    (id, version): (&str, u64),
    (concrete_types, merged): (&mut BTreeSet<String>, &mut BTreeMap<String, bool>),
) -> Result<(), Refusal> {
    let grain = plan.grain().as_str();
    if let Some(member_type) = resolve_member_type_at_version(reader, world, grain, id, version)? {
        concrete_types.insert(member_type.clone());
        let inherited = reader
            .run_question_source_types(world, &member_type, id)
            .map_err(Refusal::host)?;
        merge_sources(merged, inherited);
    } else {
        add_descendants_sources(reader, world, grain, concrete_types, merged)?;
    }
    if let Some(link) = plan.time_link() {
        let target_type = link.target_type.as_str();
        let resolved_target = if cutoff.is_none()
            && let Some(targets) = reader
                .link_targets(world, grain, link.link.as_str(), id, 2, 65_536)
                .map_err(Refusal::host)?
            && let [target_id] = targets.as_slice()
        {
            reader
                .object(world, target_type, target_id)
                .map_err(Refusal::host)?
        } else {
            None
        };
        if let Some(target_rec) = resolved_target {
            concrete_types.insert(target_rec.object_type.clone());
            let inherited = reader
                .run_question_source_types(world, &target_rec.object_type, &target_rec.id)
                .map_err(Refusal::host)?;
            merge_sources(merged, inherited);
        } else {
            add_descendants_sources(reader, world, target_type, concrete_types, merged)?;
        }
    }
    Ok(())
}

fn collect_exclusions_and_unlinked<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    world: &str,
    plan: &QuestionPlan,
    result: &QueryResult,
    cutoff: Option<norn_cell::KnowledgeCutoff>,
    (concrete_types, merged): (&mut BTreeSet<String>, &mut BTreeMap<String, bool>),
) -> Result<(), Refusal> {
    let grain = plan.grain().as_str();
    for excluded_id in result.exclusions.keys() {
        if cutoff.is_none()
            && let Some(rec) = reader
                .object(world, grain, excluded_id)
                .map_err(Refusal::host)?
        {
            concrete_types.insert(rec.object_type.clone());
            let inherited = reader
                .run_question_source_types(world, &rec.object_type, excluded_id)
                .map_err(Refusal::host)?;
            merge_sources(merged, inherited);
        } else {
            add_descendants_sources(reader, world, grain, concrete_types, merged)?;
        }
    }
    if result.unlinked > 0 {
        add_descendants_sources(reader, world, grain, concrete_types, merged)?;
        if let Some(link) = plan.time_link() {
            add_descendants_sources(
                reader,
                world,
                link.target_type.as_str(),
                concrete_types,
                merged,
            )?;
        }
    }
    Ok(())
}

/// Resolve concrete contributing grain & linked-target types (from each
/// member's contributing version) and inherited upstream Run sources.
/// Compact analytics buckets and empty results fail closed to full descendant
/// coverage of every declared plan source type.
pub(crate) fn collect_step_sources<E: SqlEngine>(
    store: &norn_cell::CellStore<E>,
    world: &str,
    plan: &QuestionPlan,
    result: &QueryResult,
    cutoff: Option<norn_cell::KnowledgeCutoff>,
) -> Result<(BTreeSet<String>, Vec<RunQuestionSource>), Refusal> {
    let storage_world = if store.fork_pin().is_some() {
        MAIN_WORLD
    } else {
        world
    };
    let reader = store.read();
    let mut concrete_types = BTreeSet::new();
    let mut merged: BTreeMap<String, bool> = BTreeMap::new();
    let grain = plan.grain().as_str();
    let has_compact = result
        .rows
        .values()
        .any(|row| row.member_count.is_some() && row.members.is_empty());
    if has_compact || result.rows.is_empty() {
        for ty in plan_source_types(plan) {
            add_descendants_sources(
                &reader,
                storage_world,
                &ty,
                &mut concrete_types,
                &mut merged,
            )?;
        }
    } else {
        let link_target = plan.time_link().map(|l| l.target_type.as_str());
        for ty in plan_source_types(plan) {
            if ty != grain && link_target != Some(ty.as_str()) {
                let inherited = reader
                    .object_type_question_source_types(storage_world, &ty)
                    .map_err(Refusal::host)?;
                merge_sources(&mut merged, inherited);
            }
        }
        for row in result.rows.values() {
            for (id, member) in &row.members {
                collect_member_sources(
                    &reader,
                    storage_world,
                    plan,
                    cutoff,
                    (id, member.version),
                    (&mut concrete_types, &mut merged),
                )?;
            }
        }
        collect_exclusions_and_unlinked(
            &reader,
            storage_world,
            plan,
            result,
            cutoff,
            (&mut concrete_types, &mut merged),
        )?;
    }
    let inherited = merged
        .into_iter()
        .map(|(source_type, requires_sources)| RunQuestionSource {
            source_type,
            requires_sources,
        })
        .collect();
    Ok((concrete_types, inherited))
}

pub(crate) fn plan_source_types(plan: &QuestionPlan) -> Vec<String> {
    let mut types = BTreeSet::from([plan.grain().as_str().to_owned()]);
    for sum in plan.sums() {
        if let Some(link) = &sum.time_link {
            types.insert(link.target_type.as_str().to_owned());
        }
    }
    for def in plan.definitions() {
        if let Some(agg) = &def.type_params.metric_aggregation_params {
            types.insert(agg.semantic_model.0.clone());
        }
    }
    types.into_iter().collect()
}

#[derive(Clone, Copy)]
pub(super) enum DispatchSourceEvidence {
    Omitted,
    Reported { includes_connection: bool },
}

pub(super) fn merge_dispatch_sources(
    plan: &QuestionPlan,
    concrete_source_types: BTreeSet<String>,
    inherited: Vec<RunQuestionSource>,
    evidence: DispatchSourceEvidence,
) -> Vec<RunQuestionSource> {
    let requires_sources = matches!(evidence, DispatchSourceEvidence::Reported { .. });
    let mut merged: BTreeMap<String, bool> = BTreeMap::new();
    for ty in plan_source_types(plan)
        .into_iter()
        .chain(concrete_source_types)
    {
        *merged.entry(ty).or_insert(false) |= requires_sources;
    }
    if matches!(
        evidence,
        DispatchSourceEvidence::Reported {
            includes_connection: true
        }
    ) {
        merged.insert("source.Connection".to_owned(), true);
    }
    for req in inherited {
        *merged.entry(req.source_type).or_insert(false) |= req.requires_sources;
    }
    merged
        .into_iter()
        .map(|(source_type, req_sources)| RunQuestionSource {
            source_type,
            requires_sources: req_sources,
        })
        .collect()
}

/// Maximum number of source identifiers surfaced in `StaleSource.sources`.
const MAX_STALE_SOURCES: usize = 32;
/// Maximum UTF-8 byte length of any single source identifier in `StaleSource.sources`.
const MAX_SOURCE_ID_BYTES: usize = 128;
/// Maximum UTF-8 byte length of a refusal `code` in `Refused.code`.
const MAX_REFUSAL_CODE_BYTES: usize = 128;
/// Maximum canonical JSON size of any typed failure payload (`StaleSource` /
/// `Denied` / `Refused`), strictly below `MAX_RECEIPT_SUMMARY_BYTES`.
const MAX_ERROR_PAYLOAD_BYTES: usize = 4 * 1024;
/// Fixed conservative overhead for top-level `Answered` metadata keys/syntax.
const BASE_ANSWERED_OVERHEAD_BYTES: usize = 256;
/// Fixed conservative overhead per encoded `rows[]` object.
const PER_ROW_OVERHEAD_BYTES: usize = 72;

fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    text.get(..end).unwrap_or_default().to_owned()
}

pub(crate) fn refused_failure(code: &str) -> StepOutcome {
    let bounded_code = truncate_utf8(code, MAX_REFUSAL_CODE_BYTES);
    bound_failure(BTreeMap::from([
        (
            "_tag".to_owned(),
            RuntimeValue::String("Refused".to_owned()),
        ),
        ("code".to_owned(), RuntimeValue::String(bounded_code)),
    ]))
}

pub(crate) fn denied_failure() -> StepOutcome {
    StepOutcome::Failure(BTreeMap::from([(
        "_tag".to_owned(),
        RuntimeValue::String("Denied".to_owned()),
    )]))
}

pub(crate) fn stale_failure(
    freshness: &str,
    complete: bool,
    disclosed_sources: impl IntoIterator<Item = String>,
) -> StepOutcome {
    let mut bounded_sources: Vec<_> = disclosed_sources
        .into_iter()
        .take(MAX_STALE_SOURCES)
        .map(|id| RuntimeValue::String(truncate_utf8(&id, MAX_SOURCE_ID_BYTES)))
        .collect();
    loop {
        let wrapped = RuntimeValue::Object(BTreeMap::from([
            (
                "_tag".to_owned(),
                RuntimeValue::String("StaleSource".to_owned()),
            ),
            (
                "code".to_owned(),
                RuntimeValue::String(question_step_codes::STALE_SOURCE.to_owned()),
            ),
            (
                "freshness".to_owned(),
                RuntimeValue::String(freshness.to_owned()),
            ),
            ("complete".to_owned(), RuntimeValue::Bool(complete)),
            (
                "sources".to_owned(),
                RuntimeValue::Array(bounded_sources.clone()),
            ),
        ]));
        if within_error_bound(&wrapped) || bounded_sources.is_empty() {
            return bound_failure_value(wrapped);
        }
        bounded_sources.pop();
    }
}

fn within_error_bound(value: &RuntimeValue) -> bool {
    value
        .canonical_json()
        .is_ok_and(|bytes| bytes.len() <= MAX_ERROR_PAYLOAD_BYTES)
}

fn bound_failure(map: RuntimeObject) -> StepOutcome {
    bound_failure_value(RuntimeValue::Object(map))
}

fn bound_failure_value(val: RuntimeValue) -> StepOutcome {
    let within = within_error_bound(&val);
    match val {
        RuntimeValue::Object(object) if within => StepOutcome::Failure(object),
        RuntimeValue::Null
        | RuntimeValue::Bool(_)
        | RuntimeValue::Number(_)
        | RuntimeValue::String(_)
        | RuntimeValue::Array(_)
        | RuntimeValue::Object(_) => StepOutcome::Failure(BTreeMap::from([
            (
                "_tag".to_owned(),
                RuntimeValue::String("Refused".to_owned()),
            ),
            (
                "code".to_owned(),
                RuntimeValue::String(question_step_codes::OUTPUT_TOO_LARGE.to_owned()),
            ),
        ])),
    }
}

/// Record one offending source/partition identifier into `bad` without
/// allocating beyond `MAX_STALE_SOURCES` entries or `MAX_SOURCE_ID_BYTES` per
/// entry.
fn record_bad_source(bad: &mut BTreeSet<String>, source: &str, partition: Option<&str>) {
    if bad.len() >= MAX_STALE_SOURCES {
        return;
    }
    let entry = match partition {
        Some(part) => truncate_utf8(&format!("{source}/{part}"), MAX_SOURCE_ID_BYTES),
        None => truncate_utf8(source, MAX_SOURCE_ID_BYTES),
    };
    bad.insert(entry);
}

/// Evaluate the `RequiredSources` freshness guard strictly against the
/// SAME authenticated snapshot (`result` and `required`) used for the answer
/// evaluation. Any incomplete, missing, quarantined, or lagging required source
/// returns typed `(StaleSource, emitted_sources)` even if `result.freshness`
/// was labeled `Exact`.
pub(crate) fn evaluate_freshness_guard(
    policy: &FreshnessPolicy,
    result: &QueryResult,
    required: &RequiredSources,
    guard: Option<&QuestionFreshnessGuard>,
    sources_authorized: bool,
) -> Option<(StepOutcome, bool)> {
    let require_exact = guard.and_then(|g| g.require_exact).unwrap_or(false);
    let plan_age = match policy {
        FreshnessPolicy::Live { max_age_ms } | FreshnessPolicy::Delayed { max_age_ms } => {
            Some(max_age_ms.0)
        }
        FreshnessPolicy::AsOf { .. } => None,
    };
    let effective_age = match (plan_age, guard.and_then(|g| g.max_age_ms)) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };

    let mut incomplete = !result.complete
        || !result.exclusions.is_empty()
        || matches!(result.freshness, Freshness::Incomplete);
    let mut stale = matches!(result.freshness, Freshness::Stale);
    let mut not_exact = require_exact && result.freshness != Freshness::Exact;
    let mut bad = BTreeSet::new();

    for (source, datasets) in &required.0 {
        if datasets.is_empty() {
            incomplete = true;
            record_bad_source(&mut bad, source, None);
            continue;
        }
        let provided = result.context.source_cursors.get(source);
        for dataset in datasets {
            let Some(consumed) = provided.and_then(|parts| parts.get(dataset)) else {
                incomplete = true;
                record_bad_source(&mut bad, source, Some(dataset));
                continue;
            };
            check_watermark(
                result,
                (source, dataset, consumed),
                (require_exact, effective_age),
                (&mut incomplete, &mut stale, &mut not_exact, &mut bad),
            );
        }
    }

    for (source, partitions) in &result.context.source_cursors {
        if partitions.is_empty() {
            incomplete = true;
            record_bad_source(&mut bad, source, None);
            continue;
        }
        for (partition, consumed) in partitions {
            check_watermark(
                result,
                (source, partition, consumed),
                (require_exact, effective_age),
                (&mut incomplete, &mut stale, &mut not_exact, &mut bad),
            );
        }
    }

    check_watermarks_map(
        result,
        (require_exact, effective_age),
        (&mut incomplete, &mut stale, &mut not_exact, &mut bad),
    );

    if !(incomplete || stale || not_exact || !bad.is_empty()) {
        return None;
    }
    let (label, complete_flag) = if incomplete {
        ("incomplete", false)
    } else if stale {
        ("stale", result.complete)
    } else {
        ("fresh", result.complete)
    };
    let emitted = sources_authorized && !bad.is_empty();
    Some((
        stale_failure(
            label,
            complete_flag,
            sources_authorized.then_some(bad).into_iter().flatten(),
        ),
        emitted,
    ))
}

fn check_watermarks_map(
    result: &QueryResult,
    (require_exact, effective_age): (bool, Option<u64>),
    (incomplete, stale, not_exact, bad): (&mut bool, &mut bool, &mut bool, &mut BTreeSet<String>),
) {
    for (source, partitions) in &result.context.watermarks {
        for (partition, wm) in partitions {
            let Some(at) = wm.heartbeat_ms.filter(|_| wm.complete) else {
                *incomplete = true;
                record_bad_source(bad, source, Some(partition));
                continue;
            };
            check_lag(
                result.context.now_ms,
                at,
                (source, partition),
                (require_exact, effective_age),
                (stale, not_exact, bad),
            );
        }
    }
}

fn check_watermark(
    result: &QueryResult,
    (source, partition, consumed): (&str, &str, &str),
    (require_exact, effective_age): (bool, Option<u64>),
    (incomplete, stale, not_exact, bad): (&mut bool, &mut bool, &mut bool, &mut BTreeSet<String>),
) {
    let wm = result
        .context
        .watermarks
        .get(source)
        .and_then(|map| map.get(partition));
    let Some(at) = wm
        .filter(|w| w.complete && w.observed == consumed)
        .and_then(|w| w.heartbeat_ms)
    else {
        *incomplete = true;
        record_bad_source(bad, source, Some(partition));
        return;
    };
    check_lag(
        result.context.now_ms,
        at,
        (source, partition),
        (require_exact, effective_age),
        (stale, not_exact, bad),
    );
}

fn check_lag(
    now_ms: u64,
    heartbeat_ms: u64,
    (source, partition): (&str, &str),
    (require_exact, effective_age): (bool, Option<u64>),
    (stale, not_exact, bad): (&mut bool, &mut bool, &mut BTreeSet<String>),
) {
    match now_ms.checked_sub(heartbeat_ms) {
        None => {
            *stale = true;
            record_bad_source(bad, source, Some(partition));
        }
        Some(lag) if effective_age.is_some_and(|max_age| lag > max_age) => {
            *stale = true;
            record_bad_source(bad, source, Some(partition));
        }
        Some(lag) if require_exact && lag > 0 => {
            *not_exact = true;
            record_bad_source(bad, source, Some(partition));
        }
        Some(_) => {}
    }
}

const fn engine_str(engine: Engine) -> &'static str {
    match engine {
        Engine::Cell => "cell",
        Engine::Ivm => "ivm",
        Engine::Duckdb => "duckdb",
        Engine::DataFusion => "datafusion",
    }
}

const fn freshness_str(freshness: Freshness) -> &'static str {
    match freshness {
        Freshness::Exact => "exact",
        Freshness::Fresh => "fresh",
        Freshness::Stale => "stale",
        Freshness::Incomplete => "incomplete",
    }
}

fn encode_u64(n: u64) -> Result<RuntimeValue, Refusal> {
    norn_ir::runtime::encode(&n).map_err(Refusal::host)
}

fn encode_query_row(
    bucket_key: &str,
    row: &QueryRow,
    estimated_bytes: &mut usize,
    max_bytes: usize,
) -> Result<RuntimeValue, Refusal> {
    let member_count = row
        .member_count
        .unwrap_or_else(|| u64::try_from(row.members.len()).unwrap_or(u64::MAX));
    *estimated_bytes = estimated_bytes
        .saturating_add(PER_ROW_OVERHEAD_BYTES)
        .saturating_add(bucket_key.len())
        .saturating_add(row.totals.len().saturating_mul(3));
    if *estimated_bytes > max_bytes {
        return Err(output_too_large());
    }
    let mut totals = Vec::with_capacity(row.totals.len());
    for total in &row.totals {
        let text = total.to_string();
        *estimated_bytes = estimated_bytes.saturating_add(text.len());
        if *estimated_bytes > max_bytes {
            return Err(output_too_large());
        }
        totals.push(RuntimeValue::String(text));
    }
    let value = match row.value.as_ref() {
        None => RuntimeValue::Null,
        Some(d) => {
            let text = d.to_string();
            *estimated_bytes = estimated_bytes.saturating_add(text.len());
            if *estimated_bytes > max_bytes {
                return Err(output_too_large());
            }
            RuntimeValue::String(text)
        }
    };
    Ok(RuntimeValue::Object(BTreeMap::from([
        (
            "bucketKey".to_owned(),
            RuntimeValue::String(bucket_key.to_owned()),
        ),
        ("value".to_owned(), value),
        ("totals".to_owned(), RuntimeValue::Array(totals)),
        ("memberCount".to_owned(), encode_u64(member_count)?),
        ("suppressed".to_owned(), RuntimeValue::Bool(row.suppressed)),
    ])))
}

fn encode_rows_bounded(
    result: &QueryResult,
    mut estimated_bytes: usize,
    max_bytes: usize,
) -> Result<Vec<RuntimeValue>, Refusal> {
    if result.rows.len().saturating_mul(PER_ROW_OVERHEAD_BYTES) > max_bytes
        || estimated_bytes > max_bytes
    {
        return Err(output_too_large());
    }
    let mut rows = Vec::with_capacity(result.rows.len());
    for (bucket_key, row) in &result.rows {
        rows.push(encode_query_row(
            bucket_key,
            row,
            &mut estimated_bytes,
            max_bytes,
        )?);
    }
    Ok(rows)
}

fn answered_object(
    question_id: &str,
    result: &QueryResult,
    authority_pin: String,
    rows: Vec<RuntimeValue>,
) -> Result<RuntimeValue, Refusal> {
    let scalar_value = if result.rows.len() == 1 {
        result
            .rows
            .values()
            .next()
            .and_then(|row| row.value.as_ref())
            .map_or(RuntimeValue::Null, |d| RuntimeValue::String(d.to_string()))
    } else {
        RuntimeValue::Null
    };
    let revision = RuntimeValue::Object(BTreeMap::from([
        ("seq".to_owned(), encode_u64(result.revision.seq)?),
        (
            "hash".to_owned(),
            RuntimeValue::String(result.revision.hash.clone()),
        ),
        ("commits".to_owned(), encode_u64(result.revision.commits)?),
    ]));
    let row_count = u64::try_from(result.rows.len()).unwrap_or(u64::MAX);
    Ok(RuntimeValue::Object(BTreeMap::from([
        (
            "status".to_owned(),
            RuntimeValue::String("Answered".to_owned()),
        ),
        (
            "question".to_owned(),
            RuntimeValue::String(question_id.to_owned()),
        ),
        (
            "grain".to_owned(),
            RuntimeValue::String(result.grain.0.clone()),
        ),
        (
            "engine".to_owned(),
            RuntimeValue::String(engine_str(result.engine).to_owned()),
        ),
        (
            "freshness".to_owned(),
            RuntimeValue::String(freshness_str(result.freshness).to_owned()),
        ),
        ("complete".to_owned(), RuntimeValue::Bool(result.complete)),
        (
            "queryPin".to_owned(),
            RuntimeValue::String(result.query_pin.clone()),
        ),
        (
            "definitionPin".to_owned(),
            RuntimeValue::String(result.definition_pin.clone()),
        ),
        (
            "authorityPin".to_owned(),
            RuntimeValue::String(authority_pin),
        ),
        (
            "readToken".to_owned(),
            RuntimeValue::String(result.lineage_ref.clone()),
        ),
        ("revision".to_owned(), revision),
        (
            "effectiveAsOf".to_owned(),
            RuntimeValue::String(result.effective_as_of.0.clone()),
        ),
        ("knownAsOf".to_owned(), encode_u64(result.known_as_of)?),
        ("nowMs".to_owned(), encode_u64(result.context.now_ms)?),
        ("rowCount".to_owned(), encode_u64(row_count)?),
        ("value".to_owned(), scalar_value),
        ("rows".to_owned(), RuntimeValue::Array(rows)),
    ])))
}

/// Build the bounded `Answered` output, enforcing `MAX_RECEIPT_SUMMARY_BYTES`
/// incrementally before full row encoding and checking exact canonical JSON
/// length without cloning `output`.
pub(crate) fn build_answered_output(
    question_id: &str,
    result: &QueryResult,
) -> Result<StepOutcome, Refusal> {
    let max_bytes =
        usize::try_from(norn_ir::function::MAX_RECEIPT_SUMMARY_BYTES).unwrap_or(usize::MAX);
    let authority_pin = format!(
        "{}@{}",
        result.context.population_pin, result.context.authorization_epoch
    );
    let estimated_bytes = BASE_ANSWERED_OVERHEAD_BYTES
        .saturating_add(question_id.len())
        .saturating_add(result.grain.0.len())
        .saturating_add(result.query_pin.len())
        .saturating_add(result.definition_pin.len())
        .saturating_add(authority_pin.len())
        .saturating_add(result.lineage_ref.len())
        .saturating_add(result.revision.hash.len())
        .saturating_add(result.effective_as_of.0.len());
    let rows = encode_rows_bounded(result, estimated_bytes, max_bytes)?;
    let wrapped = answered_object(question_id, result, authority_pin, rows)?;
    let encoded_size = wrapped.canonical_json().map_err(Refusal::host)?.len();
    if !u64::try_from(encoded_size)
        .is_ok_and(|size| size <= norn_ir::function::MAX_RECEIPT_SUMMARY_BYTES)
    {
        return Err(output_too_large());
    }
    match wrapped {
        RuntimeValue::Object(output) => Ok(StepOutcome::Output(output)),
        RuntimeValue::Null
        | RuntimeValue::Bool(_)
        | RuntimeValue::Number(_)
        | RuntimeValue::String(_)
        | RuntimeValue::Array(_) => Err(Refusal::host("question output is not an object")),
    }
}
