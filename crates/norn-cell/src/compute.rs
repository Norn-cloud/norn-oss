//! Result/frontier contracts; producing evaluators must qualify their snapshot pins.
use std::collections::{BTreeMap, BTreeSet};

/// ASOF-KNOWLEDGE-1: cutoff-bound reader for historical evaluation.
mod as_of;
/// VIEW-ENGINE-1: admitted transforms lowered to `DataFusion` (#1765).
#[cfg(feature = "datafusion")]
mod df_transform;
pub mod fork;
/// QUERY-FRESH-1: model-derived required external sources and live freshness.
pub(crate) mod freshness;
mod historical;
/// Receipt-driven query maintenance.
pub mod ivm;
/// Exact result membership and native fact evidence.
pub mod lineage;
/// VIEW-MAT-1: a materialized transform's stored result.
pub mod materialize;
/// VIEW-ENGINE-1: admitted transforms lowered to embedded `DuckDB`.
#[cfg(feature = "duckdb")]
mod olap_transform;
/// Governed native restatement generations.
pub mod restatement;
mod restatement_state;
/// VIEW-ROWS-1 / VIEW-ENGINE-1: admitted transforms over one authorized snapshot.
pub mod transform;
pub(crate) use as_of::{AsOfReader, CollectedMembers};
pub use fork::{
    ForkQuestionResult, WorldCompareDelta, WorldCompareResult, WorldFrontierPin, compare_forks,
    compare_main_and_fork, fork_query_pin, fork_result_pin, main_result_pin,
};
pub use freshness::{RequiredSources, SourceFreshnessSnapshot, mapping_binding_key};
pub use historical::HistoricalQuestionResult;

use crate::{
    CellError, CellStore, LedgerHead, ObjectRecord,
    engine::SqlEngine,
    reactive::{BudgetedRead, DecodeBudget, ReactiveLimits},
};
use norn_checker::metric::compute::{
    QuestionPlan, UNSUPPORTED_ENGINE, arithmetic as math,
    contribution::{
        Contribution, Linked, as_of, matches_grain_predicates, project, project_linked,
    },
};
use norn_ir::{Decimal, ObjectTypeName, RuntimeValue, UtcTimestamp};
use norn_ir::{ResourceLimitProfile, metric::FreshnessPolicy};
use serde::{Deserialize, Serialize};

/// Connector instance → partition → opaque consumed cursor.
pub type Frontier = BTreeMap<String, BTreeMap<String, String>>;
/// Observed source progress, supplied by the trusted connector host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Watermark {
    /// Connector's observed high-water cursor; only equality is used here.
    pub observed: String,
    /// Last authenticated heartbeat; absent means unavailable coverage.
    pub heartbeat_ms: Option<u64>,
    /// Source coverage is known through the consumed cursor.
    pub complete: bool,
}
/// Host-resolved query dependencies and authorized population, never client authority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QueryContext {
    /// Selected execution world.
    pub world: String,
    /// Cell-bound tenant scope.
    pub scope: String,
    /// Authorized population identity and revocation epoch.
    pub population_pin: String,
    /// Server authorization epoch.
    pub authorization_epoch: u64,
    /// Admitted mapping version/digest.
    pub mapping_pin: String,
    /// Host-observed clock, not render time.
    pub now_ms: u64,
    /// Required source frontier; unrelated sources are omitted.
    pub source_cursors: Frontier,
    /// Watermarks for required dependencies.
    pub watermarks: BTreeMap<String, BTreeMap<String, Watermark>>,
}
/// Explicit role of a row passed to a question's visibility gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowVisibilityRole {
    /// A concrete root grain row or grain disagreement version.
    Grain,
    /// Synthetic whole-type probe for the root grain (`ALL_MEMBERS` engine gate).
    GrainProbe,
    /// A concrete linked time target read via `METRIC-GRAIN-LINK-1`.
    LinkedTarget,
    /// Synthetic whole-type probe for a linked time target.
    LinkedTargetProbe,
}
pub(crate) type VisibilityGate<'a, 'g> =
    &'a mut (dyn FnMut(&ObjectRecord, RowVisibilityRole) -> Result<bool, CellError> + 'g);
impl QueryContext {
    // DATA-QUARANTINE: shared live cell/IVM population selection pins retained evidence.
    fn include_record<E: SqlEngine>(
        &self,
        reader: &crate::StoreReader<'_, E>,
        record: &ObjectRecord,
        exclusions: &mut BTreeMap<String, String>,
        finding_members: &mut BTreeSet<String>,
        visible: VisibilityGate<'_, '_>,
    ) -> Result<bool, CellError> {
        if record.scope != self.scope {
            return Err(refused("core.compute.stale_input"));
        }
        if !visible(record, RowVisibilityRole::Grain)? {
            return Ok(false);
        }
        finding_members.insert(record.id.clone());
        if let Some(finding) = reader.question_findings(&self.world, record)?.first() {
            exclusions.insert(record.id.clone(), finding.id.clone());
            return Ok(false);
        }
        Ok(true)
    }
}
/// Declared execution strategy; qualification belongs to the producing evaluator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Engine {
    /// Exact maintained contribution totals.
    Ivm,
    /// Exact cell snapshot.
    Cell,
    /// Embedded SQL over the exact authorized contribution snapshot.
    Duckdb,
    /// `DataFusion` analytical engine over the exact authorized snapshot.
    #[serde(rename = "datafusion")]
    DataFusion,
}
/// Snapshot freshness, independent of source cursor ordering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Freshness {
    /// Complete analytical coverage with admitted source heartbeat lag.
    Fresh,
    /// Complete coverage with zero heartbeat lag.
    Exact,
    /// Known coverage at an aged frontier.
    Stale,
    /// Missing coverage or explicit exclusions.
    Incomplete,
}
/// One numeric contribution with original object-version identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Member {
    /// Original cell object version.
    pub version: u64,
    /// Operand contributions; a null operand means its predicate excluded this
    /// identity. `None` (wire `null`) when the reader may not see every member
    /// of the bucket's values (DATA-VALUES-1): amounts are row values, and
    /// one withheld member among visible ones would follow from the totals.
    pub amounts: Option<Vec<Option<Decimal>>>,
    /// The reader holds no Values grant on this member.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub restricted: bool,
}
impl Member {
    /// A member whose amounts the evaluation discloses.
    pub(crate) const fn visible(version: u64, amounts: Vec<Option<Decimal>>) -> Self {
        Self {
            version,
            amounts: Some(amounts),
            restricted: false,
        }
    }
}
/// D102: the identity a host's row gate is asked for when it decides every
/// row of a type alike; a bucket whose members are not listed is gated by it.
pub const ALL_MEMBERS: &str = ":all";
impl QueryRow {
    /// DATA-VALUES-1 (D52/D53): mark `restricted` members, withhold amounts, and
    /// suppress below `min_disclosed`; compact buckets use `compact_restricted`.
    pub fn withhold(
        &mut self,
        restricted: impl Fn(&str) -> bool,
        compact_restricted: bool,
        min_disclosed: usize,
    ) {
        let mut any = self.member_count.is_some() && compact_restricted;
        for (id, member) in &mut self.members {
            member.restricted = restricted(id);
            any |= member.restricted;
        }
        if any {
            self.membership_digest = None;
            for member in self.members.values_mut() {
                member.amounts = None;
            }
            let members = self.member_count.map_or(self.members.len(), |n| {
                usize::try_from(n).unwrap_or(usize::MAX)
            });
            if members < min_disclosed {
                self.totals.clear();
                self.null_counts.clear();
                self.value = None;
                self.suppressed = true;
            }
        }
    }
}
/// One output bucket, retaining exact sums beside its ratio.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QueryRow {
    /// Scalar grouping key.
    pub bucket: RuntimeValue,
    /// One sum, or numerator then denominator.
    pub totals: Vec<Decimal>,
    /// Null means a zero-denominator ratio is unavailable, or the bucket is `suppressed`.
    pub value: Option<Decimal>,
    /// Exact aggregate-membership lineage.
    pub members: BTreeMap<String, Member>,
    /// DATA-VALUES-1 (D53): the reader lacks Values on a member and the bucket
    /// has fewer members than the declared minimum, so `totals` is empty and
    /// `value` null. Never set on an unredacted result.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub suppressed: bool,
    /// Per operand, in `totals` order: how many members had a null measured
    /// value, skipped by the sum (never read as 0). Empty when there were none,
    /// and when the bucket is `suppressed`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub null_counts: Vec<u64>,
    /// D102: contributing members, when `members` is not inlined because the
    /// population exceeds the plan's bound (the analytics engine answered).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member_count: Option<u64>,
    /// MEMBERSHIP-DIGEST-1 over the members in identity order, present with
    /// `member_count`; the trace pages the members it commits to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub membership_digest: Option<String>,
}
/// Result envelope for QUERY-ENGINE-1; construction alone grants no authority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryResult {
    /// Content identity of model, declarations, bounds and arithmetic profile.
    pub query_pin: String,
    /// Actual model/definition pin.
    pub definition_pin: String,
    /// Physical evaluator.
    pub engine: Engine,
    /// Actual verified ledger head.
    pub revision: LedgerHead,
    /// Exclusive effective cutoff of the admitted question window.
    pub effective_as_of: UtcTimestamp,
    /// Actual knowledge revision; not a fabricated historical timestamp.
    pub known_as_of: u64,
    /// Root contribution identity type.
    pub grain: ObjectTypeName,
    /// Content-addressed membership and source lineage.
    pub lineage_ref: String,
    /// All output buckets.
    pub rows: BTreeMap<String, QueryRow>,
    /// Source freshness and coverage label.
    pub freshness: Freshness,
    /// Known coverage with no quarantined exclusions.
    pub complete: bool,
    /// Server-resolved scope, mappings, frontier and watermarks.
    #[serde(flatten)]
    pub context: QueryContext,
    /// DATA-QUARANTINE: engine-resolved identity → durable finding ID.
    pub exclusions: BTreeMap<String, String>,
    /// METRIC-GRAIN-LINK-1: rows that would count but whose optional time
    /// link is absent, so they have no time: skipped, never bucketed.
    #[serde(default, skip_serializing_if = "crate::store::is_zero")]
    pub unlinked: u64,
    /// SOURCE-AGREE-1: members two sources disagree on, by partition source,
    /// at this answer's frontier and visible to its reader; never excluded.
    /// Absent when no member is disputed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_disagreements: Option<crate::source_agreement::SourceDisagreementCounts>,
}

#[derive(Serialize)]
pub(crate) struct FindingEvidence<'a> {
    #[serde(flatten)]
    pub(crate) context: &'a QueryContext,
    pub(crate) exclusions: &'a BTreeMap<String, String>,
}

pub(crate) type QuestionPopulation = (QueryContext, BTreeMap<String, String>);

type Bucket = (
    RuntimeValue,
    Vec<norn_ir::ExactSum>,
    BTreeMap<String, Member>,
);

/// Each root identity's versioned contributions: one for an ordinary sum, one
/// per bucket for a snapshot sum (METRIC-SNAPSHOT-ASOF-1).
pub(crate) type Contributions = BTreeMap<String, Vec<(u64, Contribution)>>;
/// ASOF-KNOWLEDGE-1: an `AsOf` plan admits only a cutoff recorded exactly at its declared
/// instant; sub-millisecond declarations never match a millisecond clock.
fn asof_matches(plan: &QuestionPlan, millis: u64) -> bool {
    plan.as_of_instant()
        .is_some_and(|instant| millis_coordinates(millis) == Some(instant))
}
/// A question scans under its own bound (ruling 2026-11-12), not the bound
/// on records a slice returns.
pub(crate) fn question_budget() -> Result<DecodeBudget, CellError> {
    let profile = ResourceLimitProfile::norn_limits_v1();
    let question = profile.question_limits();
    let limits = ReactiveLimits {
        max_scan: usize::try_from(question.max_scanned_records)
            .map_err(|_bound| refused("core.compute.bound_exceeded"))?,
        max_candidate_bytes_per_commit: question.max_scanned_bytes,
        ..ReactiveLimits::from_profile(&profile)
    };
    Ok(DecodeBudget::new(&limits))
}

pub(crate) fn check_question_cutoff(
    plan: &QuestionPlan,
    cutoff: Option<crate::KnowledgeCutoff>,
) -> Result<(), CellError> {
    if cutoff.is_some() && plan.time_link().is_some() {
        return Err(refused(UNSUPPORTED_ENGINE));
    }
    if matches!(plan.question().freshness, FreshnessPolicy::AsOf { .. }) {
        let point = cutoff.ok_or_else(|| refused(UNSUPPORTED_ENGINE))?;
        if !asof_matches(plan, point.recorded_at.as_millis()) {
            return Err(refused("core.compute.stale_input"));
        }
    }
    Ok(())
}
fn millis_coordinates(millis: u64) -> Option<(i64, u32)> {
    let seconds = i64::try_from(millis.div_euclid(1000)).ok()?;
    let nanos = millis.rem_euclid(1000).checked_mul(1_000_000)?;
    Some((seconds, u32::try_from(nanos).ok()?))
}
pub(crate) fn refused(code: &'static str) -> CellError {
    CellError::ComputeRefused(code)
}
impl From<math::BoundExceeded> for CellError {
    fn from(_: math::BoundExceeded) -> Self {
        refused("core.compute.bound_exceeded")
    }
}

pub(crate) fn decimal(n: i128) -> Result<Decimal, CellError> {
    Decimal::parse(&format!("{n}e-6")).map_err(CellError::Value)
}

impl<E: SqlEngine> CellStore<E> {
    /// QUERY-FRESH-1: the bound scope must agree even for an empty population.
    pub(crate) fn check_question_scope(&self, scope: &str) -> Result<(), CellError> {
        let bound = self.conn.query_optional(
            r#"SELECT "value" FROM "_norn_meta" WHERE "key"='binding:scope'"#,
            &[],
            |row| row.get::<String>(0),
        )?;
        if bound.is_some_and(|bound| bound != scope) {
            return Err(refused("core.compute.stale_input"));
        }
        Ok(())
    }

    /// COMPUTE-DETERMINISTIC-1 / QUERY-GRAIN-1: evaluate a full bounded current-world snapshot.
    /// This reads the current world; use [`Self::evaluate_question_known_at`] for a knowledge cutoff.
    /// The envelope reports the actual verified head.
    /// The host supplies server authorization, dependency pins and Core 07 dispositions.
    /// # Errors
    /// Refuses incomplete scans, unsupported semantics, model/scope mismatch or invalid values.
    pub fn evaluate_question(
        &self,
        plan: &QuestionPlan,
        context: QueryContext,
        mut visible: impl FnMut(&ObjectRecord) -> Result<bool, CellError>,
    ) -> Result<QueryResult, CellError> {
        self.evaluate_question_with_role(plan, context, |row, _role| visible(row))
    }

    /// As [`Self::evaluate_question`], with explicit [`RowVisibilityRole`].
    /// # Errors
    /// Refuses incomplete scans, unsupported semantics, model/scope mismatch or invalid values.
    pub fn evaluate_question_with_role(
        &self,
        plan: &QuestionPlan,
        context: QueryContext,
        mut visible: impl FnMut(&ObjectRecord, RowVisibilityRole) -> Result<bool, CellError>,
    ) -> Result<QueryResult, CellError> {
        self.question_snapshot(plan, context, &mut visible)
            .map(|snapshot| snapshot.result)
    }

    /// SOURCE-AGREE-1 on an answer another engine computed (D102).
    /// # Errors
    /// Unproven history, an exhausted budget, or a gate's error.
    pub fn answer_source_disagreements(
        &self,
        plan: &QuestionPlan,
        context: &QueryContext,
        frame: (u64, Option<crate::KnowledgeCutoff>),
        visible: &mut dyn FnMut(&ObjectRecord) -> Result<bool, CellError>,
    ) -> Result<Option<crate::source_agreement::SourceDisagreementCounts>, CellError> {
        self.answer_source_disagreements_with_role(plan, context, frame, &mut |row, _| visible(row))
    }

    /// As [`Self::answer_source_disagreements`], with explicit [`RowVisibilityRole`].
    /// # Errors
    /// Unproven history, an exhausted budget, or a gate's error.
    pub fn answer_source_disagreements_with_role<'g>(
        &self,
        plan: &QuestionPlan,
        context: &QueryContext,
        (known_as_of, cutoff): (u64, Option<crate::KnowledgeCutoff>),
        visible: &mut (dyn FnMut(&ObjectRecord, RowVisibilityRole) -> Result<bool, CellError> + 'g),
    ) -> Result<Option<crate::source_agreement::SourceDisagreementCounts>, CellError> {
        self.conn.transaction(|| {
            let reader = self.read();
            reader.check_live()?;
            if cutoff.is_some() && plan.time_link().is_some() {
                return Err(refused(UNSUPPORTED_ENGINE));
            }
            let mut budget = question_budget()?;
            let grain = plan.grain().as_str();
            if let Some(cutoff) = cutoff {
                let mut as_of = AsOfReader::open(&reader, cutoff, context.now_ms, &mut budget)?;
                let mut member = |id: &str,
                                  _gate: VisibilityGate<'_, 'g>|
                 -> Result<bool, CellError> {
                    let record = match as_of.record(&context.world, grain, id, &mut budget)? {
                        BudgetedRead::Found(record) => record,
                        BudgetedRead::Missing => return Ok(false),
                        BudgetedRead::Exhausted => {
                            return Err(refused("core.compute.bound_exceeded"));
                        }
                    };
                    let (entries, _) =
                        as_of.subject_contributions(plan, context, (id, &record), &mut budget)?;
                    Ok(!entries.is_empty())
                };
                reader.answer_disagreements(
                    &context.world,
                    grain,
                    known_as_of,
                    &mut member,
                    visible,
                )
            } else {
                let mut member = |id: &str,
                                  gate: VisibilityGate<'_, 'g>|
                 -> Result<bool, CellError> {
                    let record =
                        match reader.object_with_budget(&context.world, grain, id, &mut budget)? {
                            BudgetedRead::Found(record) => record,
                            BudgetedRead::Missing => return Ok(false),
                            BudgetedRead::Exhausted => {
                                return Err(refused("core.compute.bound_exceeded"));
                            }
                        };
                    let (entries, _) = subject_contributions(
                        &reader,
                        plan,
                        context,
                        (id, &record),
                        gate,
                        &mut budget,
                    )?;
                    Ok(!entries.is_empty())
                };
                reader.answer_disagreements(
                    &context.world,
                    grain,
                    known_as_of,
                    &mut member,
                    visible,
                )
            }
        })
    }

    /// ASOF-KNOWLEDGE-1 for another engine (D102): the head and receipt a
    /// knowledge cutoff is pinned to, read at its own clock `now`.
    ///
    /// # Errors
    /// A clock that is not the cutoff's, or an unproven frontier.
    pub(crate) fn knowledge_frame(
        &self,
        cutoff: crate::KnowledgeCutoff,
        now: u64,
    ) -> Result<(LedgerHead, Option<String>), CellError> {
        let reader = self.read();
        let mut budget = question_budget()?;
        let (head, receipt) = historical::frame(&reader, cutoff, now, &mut budget)?;
        Ok((head, receipt.map(|receipt| receipt.hash)))
    }

    /// The exclusions of `candidates` as known at `cutoff`: each subject's
    /// version then, and its findings committed by the frontier, exactly as
    /// the exact engine reads them at a cutoff. Subjects deleted under
    /// another model are read too: the mirror keeps no deletions, and the
    /// exact engine refuses where such a deletion is the version known then.
    ///
    /// # Errors
    /// A version (or deletion) committed under another model, an exhausted
    /// budget, or a store error.
    pub(crate) fn exclusions_known_at(
        &self,
        world: &str,
        grain: &str,
        candidates: BTreeSet<String>,
        cutoff: crate::KnowledgeCutoff,
        include_findings: bool,
    ) -> Result<BTreeMap<String, String>, CellError> {
        let reader = self.read();
        let mut budget = question_budget()?;
        let mut as_of =
            AsOfReader::open(&reader, cutoff, cutoff.recorded_at.as_millis(), &mut budget)?;
        let mut candidates = candidates;
        candidates.extend(as_of.foreign_model_deletions(world, grain, &budget)?);
        let mut exclusions = BTreeMap::new();
        for key in candidates {
            let record = match as_of.record(world, grain, &key, &mut budget)? {
                BudgetedRead::Found(record) => record,
                BudgetedRead::Missing => continue,
                BudgetedRead::Exhausted => return Err(refused("core.compute.bound_exceeded")),
            };
            if include_findings && let Some(finding) = as_of.findings(world, &record)?.first() {
                exclusions.insert(key, finding.id.clone());
            }
        }
        Ok(exclusions)
    }

    fn question_snapshot(
        &self,
        plan: &QuestionPlan,
        context: QueryContext,
        visible: VisibilityGate<'_, '_>,
    ) -> Result<Snapshot, CellError> {
        self.question_snapshot_at(plan, context, None, visible)
    }
    fn question_snapshot_in_fork(
        &self,
        plan: &QuestionPlan,
        context: QueryContext,
        visible: VisibilityGate<'_, '_>,
    ) -> Result<Snapshot, CellError> {
        self.question_snapshot_inner(plan, context, None, false, true, visible, |snapshot, _| {
            Ok(snapshot)
        })
    }
    fn question_snapshot_at(
        &self,
        plan: &QuestionPlan,
        context: QueryContext,
        cutoff: Option<crate::KnowledgeCutoff>,
        visible: VisibilityGate<'_, '_>,
    ) -> Result<Snapshot, CellError> {
        self.question_snapshot_at_with(plan, context, cutoff, false, visible, |snapshot, _| {
            Ok(snapshot)
        })
    }
    /// The question's snapshot, read live or as of `cutoff`. An `answered`
    /// read is a live answer recomputed from the commit it was given at: its
    /// rows are read as of `cutoff`, but it is pinned as the live answer was
    /// (no slice pin, no historical receipt), so it reproduces that answer's
    /// lineage pin exactly when nothing it read has changed since.
    ///
    /// Refuses forked stores so main-world live, historical, trace, and IVM
    /// entry points can never return main-labelled answers or fork-minted
    /// receipts; fork reads go exclusively through [`Self::evaluate_question_in_fork`].
    fn question_snapshot_at_with<T>(
        &self,
        plan: &QuestionPlan,
        context: QueryContext,
        cutoff: Option<crate::KnowledgeCutoff>,
        answered: bool,
        visible: VisibilityGate<'_, '_>,
        consume: impl FnOnce(Snapshot, &mut DecodeBudget) -> Result<T, CellError>,
    ) -> Result<T, CellError> {
        self.question_snapshot_inner(plan, context, cutoff, answered, false, visible, consume)
    }
    #[allow(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "one snapshot: read, gate, project, pin, in order"
    )]
    fn question_snapshot_inner<T>(
        &self,
        plan: &QuestionPlan,
        context: QueryContext,
        cutoff: Option<crate::KnowledgeCutoff>,
        answered: bool,
        allow_fork: bool,
        visible: VisibilityGate<'_, '_>,
        consume: impl FnOnce(Snapshot, &mut DecodeBudget) -> Result<T, CellError>,
    ) -> Result<T, CellError> {
        if !allow_fork && self.fork_pin().is_some() {
            return Err(CellError::ForkInvalidWorld);
        }
        self.conn.transaction(|| {
            self.check_question_scope(&context.scope)?;
            check_question_cutoff(plan, cutoff)?;
            let max = self.check_question_plan(plan)?;
            // Preserve full ledger-span integrity verification before any live or historical read.
            let live_head = self.verified_head()?;
            let reader = self.read();
            // S7 (#1551): gate historical/as-of compute before population selection.
            if cutoff.is_some() || plan.as_of() {
                reader.check_history("historical compute")?;
            }
            let mut budget = question_budget()?;
            let (revision, historical_receipt, collected) = if let Some(cutoff) = cutoff {
                let mut as_of = AsOfReader::open(&reader, cutoff, context.now_ms, &mut budget)?;
                let revision = as_of.revision().clone();
                let historical_receipt = (!answered)
                    .then(|| as_of.receipt_hash().map(str::to_owned))
                    .flatten();
                let collected = as_of.collect_members(plan, &context, max, visible, &mut budget)?;
                (revision, historical_receipt, collected)
            } else {
                let collected =
                    collect_live_members(&reader, plan, &context, max, visible, &mut budget)?;
                (live_head, None, collected)
            };
            let (query_pin, definition_pin) =
                self.question_pins(plan, cutoff.filter(|_| !answered))?;
            let required = self.required_sources_for_plan_in_tx(
                &context.world,
                plan,
                cutoff,
                context.now_ms,
                &BTreeMap::new(),
            )?;
            let mut result = materialize(
                plan,
                (context, collected.exclusions),
                &required,
                revision,
                (query_pin, definition_pin),
                &collected.contributions,
            )?;
            result.unlinked = collected.unlinked;
            // SOURCE-AGREE-1: the members two sources disagree on, at this
            // answer's own frontier, as the reader may see them.
            result.source_disagreements = reader.answer_disagreements(
                &result.context.world,
                plan.grain().as_str(),
                result.known_as_of,
                &mut |id, _| Ok(collected.contributions.contains_key(id)),
                visible,
            )?;
            consume(
                Snapshot {
                    historical_receipt,
                    result,
                    contributions: collected.contributions,
                    members: collected.members,
                    finding_members: collected.finding_members,
                    unlinked_members: collected.unlinked_members,
                },
                &mut budget,
            )
        })
    }
    pub(crate) fn check_question_plan(&self, plan: &QuestionPlan) -> Result<usize, CellError> {
        let model = self.model().query_contract(plan.grain().as_str())?;
        if plan.properties().iter().any(|p| {
            model
                .property(p.id.as_str())
                .is_none_or(|actual| !p.same_contract(actual))
        }) {
            return Err(refused(UNSUPPORTED_ENGINE));
        }
        usize::try_from(plan.max_items()).map_err(|_bound| refused("core.compute.bound_exceeded"))
    }
    pub(crate) fn current_definition_pin(&self) -> Result<String, CellError> {
        let reader = self.read();
        match reader.active_definitions_version()? {
            Some(version) => Ok(reader
                .installed_definitions(Some(version))?
                .ok_or_else(|| refused("core.compute.stale_input"))?
                .receipt_sha256),
            None => Ok(self.model().model_hash().to_owned()),
        }
    }
    pub(crate) fn question_pins(
        &self,
        plan: &QuestionPlan,
        cutoff: Option<crate::KnowledgeCutoff>,
    ) -> Result<(String, String), CellError> {
        let definition_pin = self.current_definition_pin()?;
        let pin = historical::query_pin(self.model().model_hash(), plan, &definition_pin, cutoff)?;
        Ok((pin, definition_pin))
    }
}

struct Snapshot {
    historical_receipt: Option<String>,
    result: QueryResult,
    contributions: Contributions,
    members: BTreeSet<String>,
    finding_members: BTreeSet<String>,
    /// METRIC-GRAIN-LINK-1: the members counted as `unlinked`.
    unlinked_members: BTreeSet<String>,
}

/// Exact sums per bucket, and per operand the count of null measured values skipped.
#[derive(Clone, Default)]
pub(crate) struct Totals(
    BTreeMap<String, Vec<norn_ir::ExactSum>>,
    BTreeMap<String, Vec<u64>>,
);
impl Totals {
    /// COMPUTE-DETERMINISTIC-1: apply one signed identity contribution with checked exact arithmetic.
    pub(crate) fn adjust(&mut self, value: &Contribution, retract: bool) -> Result<(), CellError> {
        let key = bucket_key(value)?;
        let nulls = self
            .1
            .entry(key.clone())
            .or_insert_with(|| vec![0; value.amounts.len()]);
        for (count, null) in nulls.iter_mut().zip(&value.nulls) {
            if *null {
                *count = if retract {
                    count.checked_sub(1)
                } else {
                    count.checked_add(1)
                }
                .ok_or_else(|| refused("core.compute.bound_exceeded"))?;
            }
        }
        let totals = self
            .0
            .entry(key)
            .or_insert_with(|| vec![norn_ir::ExactSum::ZERO; value.amounts.len()]);
        for (total, amount) in totals.iter_mut().zip(&value.amounts) {
            let amount = amount.unwrap_or(0);
            *total = if retract {
                total.retract(i128::from(amount)).ok_or(math::BoundExceeded)
            } else {
                math::add(*total, amount)
            }?;
        }
        Ok(())
    }
}
/// A bucket's skipped-null counts, or none when nothing was null: answers over
/// complete data are unchanged.
fn null_counts(counts: Option<&Vec<u64>>) -> Vec<u64> {
    counts
        .filter(|counts| counts.iter().any(|count| *count > 0))
        .cloned()
        .unwrap_or_default()
}

fn collect_live_members<E: SqlEngine>(
    reader: &crate::read::StoreReader<'_, E>,
    plan: &QuestionPlan,
    context: &QueryContext,
    max: usize,
    visible: VisibilityGate<'_, '_>,
    budget: &mut DecodeBudget,
) -> Result<CollectedMembers, CellError> {
    let (rows, complete) =
        reader.root_rows_with_budget(&context.world, plan.grain().as_str(), max, budget)?;
    if !complete {
        return Err(refused("core.compute.bound_exceeded"));
    }
    let mut collected = CollectedMembers::default();
    for (id, _) in rows {
        let record =
            match reader.object_with_budget(&context.world, plan.grain().as_str(), &id, budget)? {
                BudgetedRead::Found(record) => record,
                BudgetedRead::Missing | BudgetedRead::Exhausted => {
                    return Err(refused("core.compute.bound_exceeded"));
                }
            };
        collected.members.insert(id.clone());
        if !context.include_record(
            reader,
            &record,
            &mut collected.exclusions,
            &mut collected.finding_members,
            visible,
        )? {
            continue;
        }
        let (entries, timeless) =
            subject_contributions(reader, plan, context, (&id, &record), visible, budget)?;
        collected.unlinked = collected.unlinked.saturating_add(u64::from(timeless));
        if timeless {
            collected.unlinked_members.insert(id.clone());
        }
        if !entries.is_empty() {
            collected.contributions.insert(id, entries);
        }
    }
    Ok(collected)
}

/// One live root identity's contributions: its current row's, one per bucket
/// from every stored version for a snapshot sum (METRIC-SNAPSHOT-ASOF-1), or
/// its row's at its linked object's time (METRIC-GRAIN-LINK-1); `true` when
/// the row would count but its optional time link is absent.
pub(crate) fn subject_contributions<E: SqlEngine>(
    reader: &crate::read::StoreReader<'_, E>,
    plan: &QuestionPlan,
    context: &QueryContext,
    (id, record): (&str, &ObjectRecord),
    visible: VisibilityGate<'_, '_>,
    budget: &mut DecodeBudget,
) -> Result<(Vec<(u64, Contribution)>, bool), CellError> {
    if let Some(link) = plan.time_link() {
        if !matches_grain_predicates(plan, &record.values).map_err(refused)? {
            return Ok((Vec::new(), false));
        }
        let targets = match reader.link_targets_with_budget(
            &context.world,
            plan.grain().as_str(),
            link.link.as_str(),
            id,
            budget,
        )? {
            crate::reactive::BudgetedLinksRead::Complete(targets) => targets,
            crate::reactive::BudgetedLinksRead::Exhausted => {
                return Err(refused("core.compute.bound_exceeded"));
            }
        };
        let linked = match targets.as_slice() {
            [] => None,
            [target] => match reader.object_with_budget(
                &context.world,
                link.target_type.as_str(),
                target,
                budget,
            )? {
                BudgetedRead::Found(linked) => {
                    if linked.scope != context.scope {
                        return Err(refused("core.compute.stale_input"));
                    }
                    visible(&linked, RowVisibilityRole::LinkedTarget)?.then_some(linked)
                }
                BudgetedRead::Missing => None,
                BudgetedRead::Exhausted => return Err(refused("core.compute.bound_exceeded")),
            },
            _ => return Err(refused(UNSUPPORTED_ENGINE)),
        };
        let projected = project_linked(plan, &record.values, linked.as_ref().map(|l| &l.values))
            .map_err(refused)?;
        return Ok(match projected {
            Linked::Contribution(value) => (vec![(record.version, value)], false),
            Linked::Excluded => (Vec::new(), false),
            Linked::Unlinked => (Vec::new(), true),
        });
    }
    if !plan.as_of() {
        return Ok((
            project(plan, &record.values)
                .map_err(refused)?
                .map_or_default(|value| vec![(record.version, value)]),
            false,
        ));
    }
    let versions = reader
        .object_versions_with_budget(&context.world, plan.grain().as_str(), id, None, budget)?
        .ok_or_else(|| refused("core.compute.bound_exceeded"))?
        .into_iter()
        .map(|version| (version.version, version.values))
        .collect::<Vec<_>>();
    Ok((as_of(plan, &versions).map_err(refused)?, false))
}

/// Every `(root identity, versioned contribution)` pair.
fn entries(contributions: &Contributions) -> impl Iterator<Item = (&String, &(u64, Contribution))> {
    contributions
        .iter()
        .flat_map(|(id, entries)| entries.iter().map(move |entry| (id, entry)))
}

pub(crate) fn bucket_key(value: &Contribution) -> Result<String, CellError> {
    String::from_utf8(value.bucket.canonical_json()?)
        .map_err(|e| CellError::Encoding(e.to_string()))
}

pub(crate) fn materialize(
    plan: &QuestionPlan,
    population: QuestionPopulation,
    required: &RequiredSources,
    revision: LedgerHead,
    pins: (String, String),
    contributions: &Contributions,
) -> Result<QueryResult, CellError> {
    let mut totals = Totals::default();
    for (_, value) in contributions.values().flatten() {
        totals.adjust(value, false)?;
    }
    finish(
        plan,
        population,
        required,
        revision,
        pins,
        contributions,
        &totals,
    )
}

#[allow(
    clippy::too_many_lines,
    reason = "one envelope: buckets, ratios, null counts, coverage and lineage"
)]
pub(crate) fn finish(
    plan: &QuestionPlan,
    population: QuestionPopulation,
    required: &RequiredSources,
    revision: LedgerHead,
    pins: (String, String),
    contributions: &Contributions,
    totals: &Totals,
) -> Result<QueryResult, CellError> {
    let (query_pin, definition_pin) = pins;
    let (context, exclusions) = population;
    let totals_in = totals;
    let mut grouped: BTreeMap<String, Bucket> = BTreeMap::new();
    for (id, (version, contribution)) in entries(contributions) {
        let key = bucket_key(contribution)?;
        let bucket = grouped.entry(key.clone()).or_insert_with(|| {
            (
                contribution.bucket.clone(),
                totals.0.get(&key).cloned().unwrap_or_default(),
                BTreeMap::new(),
            )
        });
        let amounts = contribution
            .amounts
            .iter()
            .map(|n| n.map(|v| decimal(i128::from(v))).transpose())
            .collect::<Result<_, _>>()?;
        bucket
            .2
            .insert(id.clone(), Member::visible(*version, amounts));
    }
    let rows = grouped
        .into_iter()
        .map(|(key, (bucket, totals, members))| {
            let totals = totals
                .into_iter()
                .map(math::decide)
                .collect::<Result<Vec<_>, _>>()?;
            let value = match totals.as_slice() {
                [sum] => Some(decimal(*sum)?),
                [_, 0] => None,
                [n, d] => Some(decimal(
                    math::ratio(*n, *d).ok_or_else(|| refused("core.compute.bound_exceeded"))?,
                )?),
                _ => return Err(refused(UNSUPPORTED_ENGINE)),
            };
            let null_counts = null_counts(totals_in.1.get(&key));
            Ok((
                key,
                QueryRow {
                    bucket,
                    totals: totals.into_iter().map(decimal).collect::<Result<_, _>>()?,
                    value,
                    members,
                    suppressed: false,
                    null_counts,
                    member_count: None,
                    membership_digest: None,
                },
            ))
        })
        .collect::<Result<_, CellError>>()?;
    let (freshness, complete) =
        freshness::evaluate_freshness(plan, &context, required, !exclusions.is_empty());
    let evidence = FindingEvidence {
        context: &context,
        exclusions: &exclusions,
    };
    let lineage_ref = crate::codec::hash_json(&(&query_pin, &revision, evidence, &rows))?;
    Ok(QueryResult {
        query_pin,
        definition_pin,
        engine: Engine::Cell,
        known_as_of: revision.commits,
        revision,
        effective_as_of: plan.question().time_window.end.clone(),
        grain: plan.grain().clone(),
        lineage_ref,
        rows,
        freshness,
        complete,
        unlinked: 0,
        source_disagreements: None,
        context,
        exclusions,
    })
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "bounded delta property assertions")]
mod tests {
    use super::*;
    proptest::proptest! {
        #[test]
        fn asof_millisecond_coordinates_are_exact(offset in 0u32..86_400_000) {
            let millis=1_792_972_800_000u64.checked_add(u64::from(offset)).expect("bounded timestamp");
            let at=jiff::Timestamp::from_millisecond(i64::try_from(millis).expect("bounded")).expect("valid timestamp");
            let expected=(at.as_second(),u32::try_from(at.subsec_nanosecond()).expect("post-epoch"));
            proptest::prop_assert_eq!(millis_coordinates(millis),Some(expected));
            proptest::prop_assert_ne!(millis_coordinates(millis.checked_add(1).expect("bounded successor")),Some(expected));
        }
    }

    proptest::proptest! {
        #[test]
        fn delta_retraction_restores_exact_totals(values in proptest::collection::vec(proptest::option::of(proptest::num::i32::ANY), 0..100)) {
            let mut totals = Totals::default();
            for value in &values {
                totals.adjust(&Contribution { bucket: RuntimeValue::Null, amounts: vec![value.map(i64::from)], nulls: vec![false] }, false).expect("bounded add");
            }
            for value in values.iter().rev() {
                totals.adjust(&Contribution { bucket: RuntimeValue::Null, amounts: vec![value.map(i64::from)], nulls: vec![false] }, true).expect("bounded retract");
            }
            proptest::prop_assert!(totals.0.values().all(|sums| sums.iter().all(|sum| *sum == norn_ir::ExactSum::ZERO)));
        }
    }

    #[test]
    fn withhold_clears_membership_digest_on_restricted_large_compact_bucket() {
        let hundred = "100".parse::<Decimal>().expect("decimal");
        let make_row = |count: u64| QueryRow {
            bucket: RuntimeValue::String("2026-08-06".to_owned()),
            totals: vec![hundred],
            value: Some(hundred),
            members: BTreeMap::new(),
            suppressed: false,
            null_counts: Vec::new(),
            member_count: Some(count),
            membership_digest: Some("sha256:value-bearing-digest".to_owned()),
        };

        let mut large_restricted = make_row(10);
        large_restricted.withhold(|_| false, true, 3);
        assert!(
            !large_restricted.suppressed,
            "bucket with count >= min_disclosed keeps totals disclosed"
        );
        assert_eq!(large_restricted.value, Some(hundred));
        assert_eq!(large_restricted.totals, vec![hundred]);
        assert!(
            large_restricted.membership_digest.is_none(),
            "restricted compact bucket must clear value-bearing membership_digest even when totals are disclosed"
        );

        let mut small_restricted = make_row(2);
        small_restricted.withhold(|_| false, true, 3);
        assert!(small_restricted.suppressed);
        assert!(small_restricted.value.is_none());
        assert_eq!(small_restricted.totals, Vec::new());
        assert!(small_restricted.membership_digest.is_none());

        let mut large_unrestricted = make_row(10);
        large_unrestricted.withhold(|_| false, false, 3);
        assert!(!large_unrestricted.suppressed);
        assert_eq!(large_unrestricted.value, Some(hundred));
        assert_eq!(
            large_unrestricted.membership_digest.as_deref(),
            Some("sha256:value-bearing-digest")
        );
    }
}
