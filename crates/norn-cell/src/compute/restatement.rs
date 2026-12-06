//! RESTATE-HISTORY-1 / OUTPUT-ATOMIC: private rebuild, governed atomic selection.
//!
//! The native restatement lifecycle owns approval/activation. This host adapter
//! only stages candidates; it cannot approve them. One receipt-bound fact holds
//! every output, so an activation never exposes a partially rebuilt generation.
use super::{
    Engine, HistoricalQuestionResult, QueryContext, QueryResult, QueryRow, historical,
    ivm::IncrementalQuestion, refused,
};
use crate::{
    CellError, CellStore, CommitPoint, FactWriteRow, KnowledgeCutoff, ObjectRecord, StoreReader,
    engine::SqlEngine,
    reactive::{DecodeBudget, ReactiveLimits},
};
use norn_checker::metric::compute::QuestionPlan;
use norn_ir::{ResourceLimitProfile, RuntimeValue};
use norn_kernel::LogicalTime;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// S2c: refuse any restatement slice whose grouped or filtered fields
/// carry a marking in current or retained history.
fn check_restatement_markings<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    slices: &[(QuestionPlan, String)],
) -> Result<(), CellError> {
    for (plan, world) in slices {
        if let Some(marked) = reader.check_question_markings(
            plan,
            world,
            crate::read::QuestionMarkingScope::Historical,
            crate::read::MarkingCatalogHint::Unknown,
        )? {
            return Err(match marked {
                crate::MarkedQuestionPath::History { .. } => refused("question.marked_history"),
                crate::MarkedQuestionPath::Live { .. } => refused("question.refused"),
            });
        }
    }
    Ok(())
}

fn validate_restatement_slices(
    build: &RestatementBuild,
    slices: &[RestatementSlice<'_>],
) -> Result<(Option<Generation>, String), CellError> {
    let expected: BTreeSet<String> = serde_json::from_str(text(&build.values, "slice_ids")?)
        .map_err(|_invalid| refused(INVALID))?;
    if expected.is_empty()
        || expected.len() > MAX_SLICES
        || expected.iter().any(String::is_empty)
        || slices.len() != expected.len()
        || slices
            .iter()
            .map(|s| s.id.to_owned())
            .collect::<BTreeSet<_>>()
            != expected
    {
        return Err(refused(INVALID));
    }
    if slices
        .iter()
        .any(|slice| !authorized(&build.context, &slice.context))
    {
        return Err(refused("core.compute.stale_input"));
    }
    let (encoded, previous_digest) = selected(&build.values)?;
    let previous = decode(encoded, previous_digest)?;
    if previous.as_ref().is_some_and(|g| {
        g.outputs.keys().cloned().collect::<BTreeSet<_>>() != expected
            || g.outputs
                .values()
                .any(|a| !authorized(&build.context, &a.result.context))
    }) {
        return Err(refused(INVALID));
    }
    Ok((previous, previous_digest.to_owned()))
}

/// Native concept whose declared actions own restatement approval and activation.
pub const RESTATEMENT_TYPE: &str = "core.analytics.Restatement";
const INVALID: &str = "core.world.invalid_restatement";
const MAX_SLICES: usize = 16;

/// A declared question at one effective/knowledge-time slice.
pub struct RestatementSlice<'a> {
    /// Stable output identity within the generation.
    pub id: &'a str,
    /// The same admitted bounded plan used by exact and incremental execution.
    pub plan: QuestionPlan,
    /// Trusted current authorization and retained source frontier evidence.
    pub context: QueryContext,
    /// Inclusive authenticated knowledge coordinate.
    pub cutoff: KnowledgeCutoff,
}
/// Previous slice interpretation, pins, and frontier carried by a [`RestatementDelta`].
///
/// All five coordinates appear together whenever a prior generation existed,
/// keeping half-populated prior slice references unrepresentable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviousRestatementSlice {
    /// Previous interpretation, mapping and source frontier.
    pub query: String,
    /// Previous admitted definition pin.
    pub definition: String,
    /// Previous mapping pin.
    pub mapping: String,
    /// Inclusive old source frontier.
    pub frontier: u64,
    /// Inclusive previous knowledge clock, paired with the source frontier.
    pub knowledge_time_ms: u64,
}

/// Exact dry-run difference; numeric membership stays separate from enrichment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestatementDelta {
    /// Previous slice pins and frontier, when a prior generation existed.
    pub previous: Option<PreviousRestatementSlice>,
    /// Exact old buckets, including versioned numeric contributions to retract.
    pub retract: BTreeMap<String, QueryRow>,
    /// Exact replacement buckets; unchanged contributions retain their identities.
    pub replace: BTreeMap<String, QueryRow>,
}

impl Serialize for RestatementDelta {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct as _;
        let mut state = serializer.serialize_struct("RestatementDelta", 7)?;
        state.serialize_field(
            "previousQuery",
            &self.previous.as_ref().map(|prev| prev.query.as_str()),
        )?;
        state.serialize_field(
            "previousDefinition",
            &self.previous.as_ref().map(|prev| prev.definition.as_str()),
        )?;
        state.serialize_field(
            "previousMapping",
            &self.previous.as_ref().map(|prev| prev.mapping.as_str()),
        )?;
        state.serialize_field(
            "previousFrontier",
            &self.previous.as_ref().map(|prev| prev.frontier),
        )?;
        state.serialize_field(
            "previousKnowledgeTimeMs",
            &self.previous.as_ref().map(|prev| prev.knowledge_time_ms),
        )?;
        state.serialize_field("retract", &self.retract)?;
        state.serialize_field("replace", &self.replace)?;
        state.end()
    }
}

const DELTA_FIELDS: &[&str] = &[
    "previousQuery",
    "previousDefinition",
    "previousMapping",
    "previousFrontier",
    "previousKnowledgeTimeMs",
    "retract",
    "replace",
];

fn set_unique_delta<T, E: serde::de::Error>(
    slot: &mut Option<T>,
    field: &'static str,
    value: T,
) -> Result<(), E> {
    if slot.replace(value).is_some() {
        return Err(serde::de::Error::duplicate_field(field));
    }
    Ok(())
}

struct DeltaVisitor;

impl<'de> serde::de::Visitor<'de> for DeltaVisitor {
    type Value = RestatementDelta;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("struct RestatementDelta")
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        use serde::de;
        let mut previous_query: Option<Option<String>> = None;
        let mut previous_definition: Option<Option<String>> = None;
        let mut previous_mapping: Option<Option<String>> = None;
        let mut previous_frontier: Option<Option<u64>> = None;
        let mut previous_knowledge_time_ms: Option<Option<u64>> = None;
        let mut retract = None;
        let mut replace = None;
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "previousQuery" => {
                    set_unique_delta(&mut previous_query, "previousQuery", map.next_value()?)?;
                }
                "previousDefinition" => set_unique_delta(
                    &mut previous_definition,
                    "previousDefinition",
                    map.next_value()?,
                )?,
                "previousMapping" => {
                    set_unique_delta(&mut previous_mapping, "previousMapping", map.next_value()?)?;
                }
                "previousFrontier" => set_unique_delta(
                    &mut previous_frontier,
                    "previousFrontier",
                    map.next_value()?,
                )?,
                "previousKnowledgeTimeMs" => set_unique_delta(
                    &mut previous_knowledge_time_ms,
                    "previousKnowledgeTimeMs",
                    map.next_value()?,
                )?,
                "retract" => set_unique_delta(&mut retract, "retract", map.next_value()?)?,
                "replace" => set_unique_delta(&mut replace, "replace", map.next_value()?)?,
                other => return Err(de::Error::unknown_field(other, DELTA_FIELDS)),
            }
        }
        let previous_query =
            previous_query.ok_or_else(|| de::Error::missing_field("previousQuery"))?;
        let previous_definition =
            previous_definition.ok_or_else(|| de::Error::missing_field("previousDefinition"))?;
        let previous_mapping =
            previous_mapping.ok_or_else(|| de::Error::missing_field("previousMapping"))?;
        let previous_frontier =
            previous_frontier.ok_or_else(|| de::Error::missing_field("previousFrontier"))?;
        let previous_knowledge_time_ms = previous_knowledge_time_ms
            .ok_or_else(|| de::Error::missing_field("previousKnowledgeTimeMs"))?;
        let retract = retract.ok_or_else(|| de::Error::missing_field("retract"))?;
        let replace = replace.ok_or_else(|| de::Error::missing_field("replace"))?;
        let previous = match (
            previous_query,
            previous_definition,
            previous_mapping,
            previous_frontier,
            previous_knowledge_time_ms,
        ) {
            (
                Some(query),
                Some(definition),
                Some(mapping),
                Some(frontier),
                Some(knowledge_time_ms),
            ) => Some(PreviousRestatementSlice {
                query,
                definition,
                mapping,
                frontier,
                knowledge_time_ms,
            }),
            (None, None, None, None, None) => None,
            (_q, _d, _m, _f, _t) => {
                return Err(de::Error::custom(
                    "partial previous restatement slice coordinates are invalid",
                ));
            }
        };
        Ok(RestatementDelta {
            previous,
            retract,
            replace,
        })
    }
}

impl<'de> Deserialize<'de> for RestatementDelta {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_struct("RestatementDelta", DELTA_FIELDS, DeltaVisitor)
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Generation {
    previous: Option<String>,
    reason: String,
    outputs: BTreeMap<String, HistoricalQuestionResult>,
    deltas: BTreeMap<String, RestatementDelta>,
}
/// A complete analytical generation selected by the native lifecycle.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestatementView {
    /// Content identity of the entire output bundle and dry-run differences.
    pub generation: String,
    /// Prior complete generation, retained for drill-through.
    pub previous_generation: Option<String>,
    /// Recorded analytical reason.
    pub reason: String,
    /// Always `restated`; no posted-book reconciliation is implied.
    pub label: &'static str,
    /// A replacement is building or awaiting governed approval/activation.
    pub stale: bool,
    /// All declared bitemporal slices from the same complete generation.
    pub outputs: BTreeMap<String, HistoricalQuestionResult>,
    /// Exact dry-run changes retained with that generation.
    pub deltas: BTreeMap<String, RestatementDelta>,
}
/// Opaque writer token bound to the exact native slot incarnation.
pub struct RestatementBuild {
    instance: Arc<()>,
    id: String,
    context: QueryContext,
    version: u64,
    values: BTreeMap<String, RuntimeValue>,
}
/// A fully computed candidate; construction alone does not grant approval.
pub struct PreparedRestatement {
    build: RestatementBuild,
    encoded: String,
    digest: String,
    checked_slices: Vec<(QuestionPlan, String)>,
}
impl PreparedRestatement {
    pub(crate) fn matches_context(&self, world: &str, scope: &str) -> bool {
        self.build.context.world == world && self.build.context.scope == scope
    }
}
fn check_slot_size(values: &BTreeMap<String, RuntimeValue>) -> Result<(), CellError> {
    let bound = ResourceLimitProfile::norn_limits_v1()
        .slice
        .max_canonical_bytes
        .saturating_sub(8192);
    if u64::try_from(crate::codec::canonical_json(values)?.len())
        .map_err(|_size| refused(INVALID))?
        > bound
    {
        return Err(refused("core.compute.bound_exceeded"));
    }
    Ok(())
}
fn candidate_values(
    build: &RestatementBuild,
    encoded: &str,
    digest: &str,
) -> BTreeMap<String, RuntimeValue> {
    let mut values = build.values.clone();
    values.insert("candidate".into(), RuntimeValue::from(encoded));
    values.insert("candidate_digest".into(), RuntimeValue::from(digest));
    values.insert("status".into(), RuntimeValue::from("building"));
    values
}
fn text<'a>(values: &'a BTreeMap<String, RuntimeValue>, key: &str) -> Result<&'a str, CellError> {
    values
        .get(key)
        .and_then(RuntimeValue::as_str)
        .ok_or_else(|| refused(INVALID))
}
fn decode(encoded: &str, digest: &str) -> Result<Option<Generation>, CellError> {
    if encoded.is_empty() && digest.is_empty() {
        return Ok(None);
    }
    let generation: Generation =
        serde_json::from_str(encoded).map_err(|_invalid| refused(INVALID))?;
    if crate::codec::hash_json(&generation)? != digest
        || generation.outputs.is_empty()
        || generation.outputs.values().any(|a| !a.result.complete)
        || generation.outputs.keys().ne(generation.deltas.keys())
    {
        return Err(refused(INVALID));
    }
    Ok(Some(generation))
}
fn selected(values: &BTreeMap<String, RuntimeValue>) -> Result<(&str, &str), CellError> {
    use super::restatement_state::{Phase, Selection, SlotPresence, select};
    let phase = match text(values, "status")? {
        "building" => Phase::Building,
        "ready" => Phase::Ready,
        "approved" => Phase::Approved,
        "active" => Phase::Active,
        _other => return Err(refused(INVALID)),
    };
    let old = (text(values, "active")?, text(values, "active_digest")?);
    let new = (
        text(values, "candidate")?,
        text(values, "candidate_digest")?,
    );
    match select(
        phase,
        SlotPresence::from_populated(!old.0.is_empty() && !old.1.is_empty()),
        SlotPresence::from_populated(!new.0.is_empty() && !new.1.is_empty()),
    ) {
        Some(Selection::Previous) => Ok(old),
        Some(Selection::Candidate) => Ok(new),
        None if phase == Phase::Building && old.0.is_empty() && old.1.is_empty() => Ok(old),
        None => Err(refused(INVALID)),
    }
}
fn authorized(context: &QueryContext, candidate: &QueryContext) -> bool {
    (
        &context.world,
        &context.scope,
        &context.population_pin,
        context.authorization_epoch,
    ) == (
        &candidate.world,
        &candidate.scope,
        &candidate.population_pin,
        candidate.authorization_epoch,
    )
}
fn slot<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    context: &QueryContext,
    id: &str,
    version: u64,
) -> Result<BTreeMap<String, RuntimeValue>, CellError> {
    let limits = ReactiveLimits::from_profile(&ResourceLimitProfile::norn_limits_v1());
    let proof = reader
        .fact_version_evidence_with_budget(
            &context.world,
            RESTATEMENT_TYPE,
            id,
            version,
            &mut DecodeBudget::new(&limits),
        )?
        .ok_or_else(|| refused("core.compute.bound_exceeded"))?;
    let snapshot = proof.snapshot();
    if snapshot.scope != context.scope {
        return Err(refused("core.compute.stale_input"));
    }
    snapshot.values.clone().ok_or_else(|| refused(INVALID))
}
impl<E: SqlEngine> CellStore<E> {
    /// OUTPUT-ATOMIC: retain the complete visible bundle before starting any work.
    /// A failed/interrupted rebuild remains visible as stale across restart.
    /// # Errors
    /// Scope/version conflict, an in-progress build, empty reason or unbounded output set.
    pub fn begin_restatement(
        &mut self,
        id: &str,
        context: QueryContext,
        expected_version: u64,
        reason: &str,
        slice_ids: &BTreeSet<String>,
    ) -> Result<RestatementBuild, CellError> {
        self.check_question_scope(&context.scope)?;
        if id.is_empty()
            || reason.trim().is_empty()
            || slice_ids.is_empty()
            || slice_ids.len() > MAX_SLICES
            || slice_ids.iter().any(String::is_empty)
        {
            return Err(refused(INVALID));
        }
        let mut values = BTreeMap::from([
            ("id".into(), RuntimeValue::from(id)),
            ("status".into(), RuntimeValue::from("building")),
            ("reason".into(), RuntimeValue::from(reason)),
            (
                "slice_ids".into(),
                RuntimeValue::from(serde_json::to_string(slice_ids)?),
            ),
            ("active".into(), RuntimeValue::from("")),
            ("active_digest".into(), RuntimeValue::from("")),
            ("candidate".into(), RuntimeValue::from("")),
            ("candidate_digest".into(), RuntimeValue::from("")),
        ]);
        if expected_version != 0 {
            let old = slot(&self.read(), &context, id, expected_version)?;
            if text(&old, "status")? != "active" {
                return Err(refused(INVALID));
            }
            let (encoded, digest) = selected(&old)?;
            let prior = decode(encoded, digest)?.ok_or_else(|| refused(INVALID))?;
            if prior.outputs.keys().ne(slice_ids.iter()) {
                return Err(refused(INVALID));
            }
            if prior
                .outputs
                .values()
                .any(|answer| !authorized(&context, &answer.result.context))
            {
                return Err(refused("core.compute.stale_input"));
            }
            values.insert("active".into(), RuntimeValue::from(encoded));
            values.insert("active_digest".into(), RuntimeValue::from(digest));
        }
        let mut write = values.clone();
        let transition = if expected_version == 0 {
            None
        } else {
            write.insert("status".into(), RuntimeValue::from("active"));
            Some("rebuild")
        };
        let version = self.write_restatement(
            id,
            &context,
            expected_version,
            write,
            (transition, &[]),
            &mut |_| Ok(()),
        )?;
        Ok(RestatementBuild {
            instance: Arc::clone(&self.instance_identity),
            id: id.into(),
            context,
            version,
            values,
        })
    }
    /// Resume only the private build; approval is still a declared native action.
    /// # Errors
    /// Missing/unproven slot, scope mismatch or a slot that is not building.
    pub fn resume_restatement(
        &self,
        id: &str,
        context: QueryContext,
    ) -> Result<RestatementBuild, CellError> {
        self.check_question_scope(&context.scope)?;
        self.conn.transaction(|| {
            let version = self.read().version(&context.world, RESTATEMENT_TYPE, id)?;
            let values = slot(&self.read(), &context, id, version)?;
            if text(&values, "status")? != "building" {
                return Err(refused(INVALID));
            }
            Ok(RestatementBuild {
                instance: Arc::clone(&self.instance_identity),
                id: id.into(),
                context,
                version,
                values,
            })
        })
    }
    /// RESTATE-HISTORY-1: compute every slice privately and compare receipt deltas
    /// with the exact evaluator before a candidate can be staged for approval.
    /// Failure writes no candidate or slot state; the separately committed build
    /// remains resumable through `resume_restatement`, including after restart.
    /// # Errors
    /// Missing/duplicate/incomplete slices, authorization changes or correspondence failure.
    pub fn prepare_restatement(
        &self,
        build: RestatementBuild,
        slices: Vec<RestatementSlice<'_>>,
        mut visible: impl FnMut(&ObjectRecord) -> Result<bool, CellError>,
    ) -> Result<PreparedRestatement, CellError> {
        if !Arc::ptr_eq(&self.instance_identity, &build.instance) {
            return Err(refused(INVALID));
        }
        let (previous, previous_digest) = validate_restatement_slices(&build, &slices)?;
        let checked_slices: Vec<(QuestionPlan, String)> = slices
            .iter()
            .map(|slice| (slice.plan.clone(), slice.context.world.clone()))
            .collect();
        let before = {
            let reader = self.read();
            let version = reader.snapshot_version()?;
            check_restatement_markings(&reader, &checked_slices)?;
            version
        };
        let mut generation = Generation {
            previous: previous.as_ref().map(|_| previous_digest),
            reason: text(&build.values, "reason")?.into(),
            outputs: BTreeMap::new(),
            deltas: BTreeMap::new(),
        };
        for slice in slices {
            let answer = self.evaluate_question_known_at(
                &slice.plan,
                slice.context.clone(),
                slice.cutoff,
                &mut visible,
            )?;
            if !answer.result.complete {
                return Err(refused(INVALID));
            }
            let old = previous.as_ref().and_then(|g| g.outputs.get(slice.id));
            if let Some(old) = old {
                self.check_restatement_delta(old, &slice, &answer.result, &mut visible)?;
            }
            generation.deltas.insert(
                slice.id.into(),
                RestatementDelta {
                    previous: old.map(|a| PreviousRestatementSlice {
                        query: a.result.query_pin.clone(),
                        definition: a.result.definition_pin.clone(),
                        mapping: a.result.context.mapping_pin.clone(),
                        frontier: a.result.known_as_of,
                        knowledge_time_ms: a.knowledge_time_ms,
                    }),
                    retract: old.map_or_else(BTreeMap::new, |a| a.result.rows.clone()),
                    replace: answer.result.rows.clone(),
                },
            );
            generation.outputs.insert(slice.id.into(), answer);
        }
        {
            let reader = self.read();
            if reader.snapshot_version()? != before {
                check_restatement_markings(&reader, &checked_slices)?;
                return Err(refused("core.projection.answer_moved"));
            }
        }
        let digest = crate::codec::hash_json(&generation)?;
        let encoded = serde_json::to_string(&generation)?;
        check_slot_size(&candidate_values(&build, &encoded, &digest))?;
        Ok(PreparedRestatement {
            build,
            encoded,
            digest,
            checked_slices,
        })
    }
    fn check_restatement_delta(
        &self,
        old: &HistoricalQuestionResult,
        slice: &RestatementSlice<'_>,
        exact: &QueryResult,
        visible: &mut impl FnMut(&ObjectRecord) -> Result<bool, CellError>,
    ) -> Result<(), CellError> {
        let prior = KnowledgeCutoff {
            recorded_at: LogicalTime::from_millis(old.knowledge_time_ms),
            frontier: old.result.known_as_of,
        };
        if slice.cutoff.frontier < prior.frontier || slice.cutoff.recorded_at < prior.recorded_at {
            return Err(refused(INVALID));
        }
        let pin = historical::query_pin(
            self.model().model_hash(),
            &slice.plan,
            &old.result.definition_pin,
            Some(prior),
        )?;
        if pin != old.result.query_pin
            || old.result.context.mapping_pin != slice.context.mapping_pin
        {
            return Ok(());
        }
        if slice.cutoff.frontier.saturating_sub(prior.frontier) > 10_000 {
            return Err(refused("core.compute.bound_exceeded"));
        }
        let mut ivm = IncrementalQuestion::rebuild_known_at(
            self,
            &slice.plan,
            old.result.context.clone(),
            prior,
            &mut *visible,
        )?;
        let limits = ReactiveLimits::from_profile(&ResourceLimitProfile::norn_limits_v1());
        let mut step_budget = DecodeBudget::new(&limits);
        let mut cursor = prior.frontier;
        let mut clock_ms = prior.recorded_at.as_millis();
        while cursor < slice.cutoff.frontier {
            let (frontier, step_clock) = super::ivm::peek_next_visible_step(
                &self.read(),
                cursor,
                slice.cutoff.frontier,
                &mut step_budget,
            )?;
            clock_ms = step_clock.max(clock_ms);
            let mut context = slice.context.clone();
            context.now_ms = clock_ms;
            let cutoff = KnowledgeCutoff {
                recorded_at: LogicalTime::from_millis(clock_ms),
                frontier,
            };
            ivm.advance_known_at(self, context, cutoff, &mut *visible)?;
            cursor = frontier;
        }
        ivm.advance_known_at(self, slice.context.clone(), slice.cutoff, &mut *visible)?;
        let mut actual = ivm.result().clone();
        actual.engine = Engine::Cell;
        if &actual != exact {
            return Err(refused(INVALID));
        }
        Ok(())
    }
    /// Stage a complete candidate without changing which output readers see.
    /// # Errors
    /// A stale build token or any transactional failure; the prior bundle remains visible.
    pub fn stage_restatement(&mut self, prepared: PreparedRestatement) -> Result<(), CellError> {
        self.stage_restatement_probed(prepared, &mut |_| Ok(()))
    }
    /// Fault-injectable staging; [`CommitPoint`] models interruption before/after durability.
    /// # Errors
    /// Same as staging, plus the probe's error.
    pub fn stage_restatement_probed(
        &mut self,
        prepared: PreparedRestatement,
        probe: &mut dyn FnMut(CommitPoint) -> Result<(), CellError>,
    ) -> Result<(), CellError> {
        if !Arc::ptr_eq(&self.instance_identity, &prepared.build.instance) {
            return Err(refused(INVALID));
        }
        let PreparedRestatement {
            build,
            encoded,
            digest,
            checked_slices,
        } = prepared;
        let values = candidate_values(&build, &encoded, &digest);
        self.write_restatement(
            &build.id,
            &build.context,
            build.version,
            values,
            (Some("stage"), &checked_slices),
            probe,
        )
        .map(|_version| ())
    }
    fn write_restatement(
        &mut self,
        id: &str,
        context: &QueryContext,
        expected: u64,
        values: BTreeMap<String, RuntimeValue>,
        (transition, checked_slices): (Option<&str>, &[(QuestionPlan, String)]),
        probe: &mut dyn FnMut(CommitPoint) -> Result<(), CellError>,
    ) -> Result<u64, CellError> {
        check_slot_size(&values)?;
        let at = crate::store::At {
            world: &context.world,
            scope: &context.scope,
            logical_time: context.now_ms.max(self.read().clock_floor()?),
        };
        let write = crate::store::SystemWrite::RestatementSlot {
            write: Box::new(FactWriteRow::Put {
                object_type: RESTATEMENT_TYPE.into(),
                key: id.into(),
                values,
            }),
            transition: transition.map(|transition| {
                Box::new(norn_ir::FactChange::Transition {
                    object_type: norn_ir::ObjectTypeName(RESTATEMENT_TYPE.into()),
                    key: id.into(),
                    lifecycle: norn_ir::PropertyId("status".into()),
                    transition: norn_ir::TransitionId(transition.into()),
                })
            }),
        };
        let outcome = self.apply_system_guarded(
            &at,
            write,
            |reader| {
                if reader.version(&context.world, RESTATEMENT_TYPE, id)? != expected {
                    return Err(refused(INVALID));
                }
                check_restatement_markings(reader, checked_slices)?;
                Ok(())
            },
            probe,
        )?;
        outcome
            .receipt()
            .body
            .written
            .iter()
            .rfind(|row| row.object_type == RESTATEMENT_TYPE && row.key == id)
            .map(|row| row.version)
            .ok_or_else(|| refused(INVALID))
    }
    /// OUTPUT-ATOMIC: authenticate one slot incarnation, then select all outputs.
    /// Current authorization is required even when reading a retained generation.
    /// # Errors
    /// No complete generation, corrupt/unbound evidence or revoked population authority.
    pub fn read_restatement(
        &self,
        id: &str,
        context: &QueryContext,
    ) -> Result<RestatementView, CellError> {
        self.conn.transaction(|| {
            self.read_restatement_at_version(
                id,
                self.read().version(&context.world, RESTATEMENT_TYPE, id)?,
                context,
            )
        })
    }
    /// Reproduce a prior complete answer from its immutable receipt-bound slot version.
    /// # Errors
    /// Same integrity and current-authorization refusals as the live read.
    pub fn read_restatement_at_version(
        &self,
        id: &str,
        version: u64,
        context: &QueryContext,
    ) -> Result<RestatementView, CellError> {
        self.check_question_scope(&context.scope)?;
        let values = slot(&self.read(), context, id, version)?;
        let (encoded, digest) = selected(&values)?;
        let generation = decode(encoded, digest)?.ok_or_else(|| refused(INVALID))?;
        if generation
            .outputs
            .values()
            .any(|a| !authorized(context, &a.result.context))
        {
            return Err(refused("core.compute.stale_input"));
        }
        Ok(RestatementView {
            generation: digest.into(),
            previous_generation: generation.previous,
            reason: generation.reason,
            label: "restated",
            stale: text(&values, "status")? != "active",
            outputs: generation.outputs,
            deltas: generation.deltas,
        })
    }
}
