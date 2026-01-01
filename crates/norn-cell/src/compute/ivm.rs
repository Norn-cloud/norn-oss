//! QUERY-ENGINE-1: receipt-driven maintenance at the exact cell frontier.
//!
//! A member's contributions are a function of its own record: its current
//! row, every stored version of it for a snapshot sum (METRIC-SNAPSHOT-ASOF-1),
//! or its row at its one linked object's time (METRIC-GRAIN-LINK-1). A changed
//! member is retracted and re-derived exactly as recompute derives it
//! (`subject_contributions`), so `IVM == recompute` holds for every plan
//! shape. A linked time also changes when the link or the linked object does:
//! a receipt that relinks or unlinks a member re-derives it, and one that
//! writes (corrects or deletes) a linked object re-derives exactly the members
//! whose live link reaches it, read through the link table under the plan's
//! decode budget. Shapes recompute refuses (a snapshot at a knowledge cutoff)
//! stay refused here, through the same snapshot; a linked-time plan at a
//! knowledge cutoff is refused too, since a member's link and linked time are
//! read live, not as of the cutoff.
use super::{
    Contributions, Engine, QueryContext, QueryResult, RowVisibilityRole, Totals, VisibilityGate,
    finish, refused, subject_contributions,
};
use crate::{
    CellError, CellStore, ObjectRecord,
    engine::SqlEngine,
    reactive::{BudgetedRead, DecodeBudget, ReactiveLimits},
};
use norn_checker::metric::compute::{QuestionPlan, UNSUPPORTED_ENGINE};
use norn_ir::ResourceLimitProfile;
use std::collections::{BTreeMap, BTreeSet};

/// Private complete generation; restart explicitly rebuilds from the cell.
#[derive(Clone)]
pub struct IncrementalQuestion {
    plan: QuestionPlan,
    contributions: Contributions,
    members: BTreeSet<String>,
    totals: Totals,
    result: QueryResult,
    rebuilt: bool,
    receipt_pin: Option<String>,
    knowledge: Option<crate::KnowledgeCutoff>,
    source_pins: BTreeMap<String, String>,
    finding_members: BTreeSet<String>,
    /// METRIC-GRAIN-LINK-1: members whose optional time link is absent.
    unlinked: BTreeSet<String>,
}
impl IncrementalQuestion {
    /// Rebuild all bounded inputs before publishing a complete generation.
    /// # Errors
    /// Returns the same admission, completeness and scope refusals as cell evaluation.
    pub fn rebuild<E: SqlEngine>(
        store: &CellStore<E>,
        plan: &QuestionPlan,
        context: QueryContext,
        mut visible: impl FnMut(&ObjectRecord) -> Result<bool, CellError>,
    ) -> Result<Self, CellError> {
        Self::rebuild_with_role(store, plan, context, |row, _role| visible(row))
    }
    /// As [`Self::rebuild`], passing each row's explicit [`RowVisibilityRole`]
    /// (`Grain` vs `LinkedTarget`) to `visible`.
    /// # Errors
    /// Returns the same admission, completeness and scope refusals as cell evaluation.
    pub fn rebuild_with_role<E: SqlEngine>(
        store: &CellStore<E>,
        plan: &QuestionPlan,
        context: QueryContext,
        mut visible: impl FnMut(&ObjectRecord, RowVisibilityRole) -> Result<bool, CellError>,
    ) -> Result<Self, CellError> {
        Self::rebuild_at(store, plan, context, None, &mut visible)
    }
    /// RESTATE-HISTORY-1: rebuild a private generation at an authenticated history slice.
    /// # Errors
    /// The same scope, interpretation and budget refusals as historical evaluation.
    pub fn rebuild_known_at<E: SqlEngine>(
        store: &CellStore<E>,
        plan: &QuestionPlan,
        context: QueryContext,
        cutoff: crate::KnowledgeCutoff,
        mut visible: impl FnMut(&ObjectRecord) -> Result<bool, CellError>,
    ) -> Result<Self, CellError> {
        Self::rebuild_known_at_with_role(store, plan, context, cutoff, |row, _role| visible(row))
    }
    /// As [`Self::rebuild_known_at`], passing each row's explicit
    /// [`RowVisibilityRole`] to `visible`.
    /// # Errors
    /// The same scope, interpretation and budget refusals as historical evaluation.
    pub fn rebuild_known_at_with_role<E: SqlEngine>(
        store: &CellStore<E>,
        plan: &QuestionPlan,
        context: QueryContext,
        cutoff: crate::KnowledgeCutoff,
        mut visible: impl FnMut(&ObjectRecord, RowVisibilityRole) -> Result<bool, CellError>,
    ) -> Result<Self, CellError> {
        Self::rebuild_at(store, plan, context, Some(cutoff), &mut visible)
    }
    fn rebuild_at<E: SqlEngine>(
        store: &CellStore<E>,
        plan: &QuestionPlan,
        context: QueryContext,
        knowledge: Option<crate::KnowledgeCutoff>,
        visible: VisibilityGate<'_, '_>,
    ) -> Result<Self, CellError> {
        // METRIC-GRAIN-LINK-1: links and linked times are read live, never as of a cutoff.
        if knowledge.is_some() && plan.time_link().is_some() {
            return Err(refused(UNSUPPORTED_ENGINE));
        }
        let (snapshot, source_pins, receipt_pin) = store.question_snapshot_at_with(
            plan,
            context,
            knowledge,
            false,
            visible,
            |snapshot, _| {
                let reader = store.read();
                let pins = reader.question_source_pins(&snapshot.finding_members)?;
                let receipt = reader
                    .receipt_at(snapshot.result.revision.commits)?
                    .map(|r| r.hash);
                Ok((snapshot, pins, receipt))
            },
        )?;
        let mut totals = Totals::default();
        for (_, value) in snapshot.contributions.values().flatten() {
            totals.adjust(value, false)?;
        }
        let mut result = snapshot.result;
        result.engine = Engine::Ivm;
        Ok(Self {
            plan: plan.clone(),
            contributions: snapshot.contributions,
            members: snapshot.members,
            totals,
            result,
            rebuilt: true,
            receipt_pin,
            knowledge,
            source_pins,
            finding_members: snapshot.finding_members,
            unlinked: snapshot.unlinked_members,
        })
    }
    /// Last atomically published generation.
    #[must_use]
    pub const fn result(&self) -> &QueryResult {
        &self.result
    }
    /// Distinguishes a full restart/rebuild from a receipt-maintained generation.
    #[must_use]
    pub const fn was_rebuilt(&self) -> bool {
        self.rebuilt
    }

    /// QUERY-ENGINE-1 / COMPUTE-DETERMINISTIC-1: retract old contributions and add new ones once.
    /// The host must keep authorization decisions stable within its population pin and epoch.
    /// # Errors
    /// Refuses skipped receipts, changed dependency pins, incomplete reads or arithmetic failure.
    /// Refusal leaves the previous generation intact.
    pub fn advance<E: SqlEngine>(
        &mut self,
        store: &CellStore<E>,
        context: QueryContext,
        mut visible: impl FnMut(&ObjectRecord) -> Result<bool, CellError>,
    ) -> Result<&QueryResult, CellError> {
        self.advance_with_role(store, context, |row, _role| visible(row))
    }

    /// As [`Self::advance`], passing each row's explicit [`RowVisibilityRole`]
    /// (`Grain` vs `LinkedTarget`) to `visible`.
    /// # Errors
    /// As [`Self::advance`].
    pub fn advance_with_role<E: SqlEngine>(
        &mut self,
        store: &CellStore<E>,
        context: QueryContext,
        mut visible: impl FnMut(&ObjectRecord, RowVisibilityRole) -> Result<bool, CellError>,
    ) -> Result<&QueryResult, CellError> {
        if store.fork_pin().is_some() {
            return Err(CellError::ForkInvalidWorld);
        }
        if self.knowledge.is_some() {
            return Err(refused("core.world.invalid_restatement"));
        }
        let mut staged = self.clone();
        store
            .conn
            .transaction(|| staged.apply(store, context, &mut visible))?;
        *self = staged;
        Ok(&self.result)
    }

    /// RESTATE-HISTORY-1: retract/replace only receipt-changed members at the next slice.
    /// ASOF-KNOWLEDGE-1: maintenance retains the declared `AsOf` instant.
    /// This maintains a private cache; governed activation and durable outputs are separate.
    /// # Errors
    /// Backward/skipped frontiers, changed authority/interpretation or any source refusal.
    pub fn advance_known_at<E: SqlEngine>(
        &mut self,
        store: &CellStore<E>,
        context: QueryContext,
        cutoff: crate::KnowledgeCutoff,
        mut visible: impl FnMut(&ObjectRecord) -> Result<bool, CellError>,
    ) -> Result<&QueryResult, CellError> {
        self.advance_known_at_with_role(store, context, cutoff, |row, _role| visible(row))
    }

    /// As [`Self::advance_known_at`], passing each row's explicit
    /// [`RowVisibilityRole`] to `visible`.
    /// # Errors
    /// As [`Self::advance_known_at`].
    pub fn advance_known_at_with_role<E: SqlEngine>(
        &mut self,
        store: &CellStore<E>,
        context: QueryContext,
        cutoff: crate::KnowledgeCutoff,
        mut visible: impl FnMut(&ObjectRecord, RowVisibilityRole) -> Result<bool, CellError>,
    ) -> Result<&QueryResult, CellError> {
        if store.fork_pin().is_some() {
            return Err(CellError::ForkInvalidWorld);
        }
        let prior = self
            .knowledge
            .ok_or_else(|| refused("core.world.invalid_restatement"))?;
        if matches!(
            self.plan.question().freshness,
            norn_ir::metric::FreshnessPolicy::AsOf { .. }
        ) && !super::asof_matches(&self.plan, cutoff.recorded_at.as_millis())
        {
            return Err(refused("core.compute.stale_input"));
        }
        if cutoff.frontier < prior.frontier || cutoff.recorded_at < prior.recorded_at {
            return Err(refused("core.world.invalid_restatement"));
        }
        let mut staged = self.clone();
        staged.knowledge = Some(cutoff);
        store
            .conn
            .transaction(|| staged.apply(store, context, &mut visible))?;
        *self = staged;
        Ok(&self.result)
    }

    fn check_binding<E: SqlEngine>(
        &self,
        store: &CellStore<E>,
        context: &QueryContext,
    ) -> Result<String, CellError> {
        store.check_question_scope(&context.scope)?;
        let old = &self.result.context;
        let stale = || refused("core.compute.stale_input");
        if (
            &old.world,
            &old.scope,
            &old.population_pin,
            old.authorization_epoch,
            &old.mapping_pin,
        ) != (
            &context.world,
            &context.scope,
            &context.population_pin,
            context.authorization_epoch,
            &context.mapping_pin,
        ) {
            return Err(stale());
        }
        let reader = store.read();
        if reader
            .receipt_at(self.result.revision.commits)?
            .map(|r| r.hash)
            != self.receipt_pin
        {
            return Err(stale());
        }
        let definition_pin = reader.installed_definitions(None)?.map_or_else(
            || store.model().model_hash().to_owned(),
            |d| d.receipt_sha256,
        );
        if definition_pin != self.result.definition_pin {
            return Err(stale());
        }
        Ok(definition_pin)
    }

    fn changed_keys<E: SqlEngine>(
        &self,
        store: &CellStore<E>,
        context: &QueryContext,
        target_frontier: u64,
        budget: &mut DecodeBudget,
    ) -> Result<BTreeSet<String>, CellError> {
        let reader = store.read();
        let mismatch = || {
            if self.knowledge.is_some() {
                refused("core.world.invalid_restatement")
            } else {
                refused("core.compute.stale_input")
            }
        };
        let prior_frontier = self.result.revision.commits;
        let mut changed = BTreeSet::new();
        if target_frontier == prior_frontier {
            return Ok(changed);
        }
        if target_frontier < prior_frontier {
            return Err(mismatch());
        }
        let next = prior_frontier.checked_add(1).ok_or_else(mismatch)?;
        let first = reader
            .receipt_at_with_budget(next, budget)?
            .ok_or_else(|| refused("core.compute.bound_exceeded"))?;
        let expected_end = first.body.atomic_through.unwrap_or(next);
        let candidate = (expected_end >= next).then_some(expected_end);
        if !crate::history_selection::next_visible_slice(
            prior_frontier,
            0,
            candidate,
            target_frontier,
            0,
        ) {
            return Err(mismatch());
        }
        let mut first_slot = Some(first);
        for seq in next..=expected_end {
            let receipt = if let Some(head_receipt) = first_slot.take() {
                head_receipt
            } else {
                let span_receipt = reader
                    .receipt_at_with_budget(seq, budget)?
                    .ok_or_else(|| refused("core.compute.bound_exceeded"))?;
                if span_receipt.body.atomic_through != Some(expected_end) {
                    return Err(mismatch());
                }
                span_receipt
            };
            self.collect_receipt_changes(store, context, &receipt, budget, &mut changed)?;
        }
        Ok(changed)
    }

    fn collect_receipt_changes<E: SqlEngine>(
        &self,
        store: &CellStore<E>,
        context: &QueryContext,
        receipt: &crate::Receipt,
        budget: &mut DecodeBudget,
        changed: &mut BTreeSet<String>,
    ) -> Result<(), CellError> {
        if receipt.body.world != context.world {
            return Ok(());
        }
        let reader = store.read();
        let stale = || refused("core.compute.stale_input");
        let max = usize::try_from(self.plan.max_items()).map_err(|_n| stale())?;
        changed.extend(
            receipt
                .body
                .written
                .iter()
                .filter(|w| {
                    store
                        .model()
                        .is_a(&w.object_type, self.plan.grain().as_str())
                })
                .map(|w| w.key.clone()),
        );
        changed.extend(
            reader
                .question_finding_keys(receipt)?
                .into_iter()
                .filter(|id| self.members.contains(id)),
        );
        // METRIC-GRAIN-LINK-1: a relinked or unlinked member, and the
        // members linked to a written (corrected or deleted) target.
        if let Some(link) = self.plan.time_link() {
            let model = store.model();
            let related = |a: &str, b: &str| model.is_a(a, b) || model.is_a(b, a);
            let grain = self.plan.grain().as_str();
            changed.extend(
                receipt
                    .body
                    .linked
                    .iter()
                    .filter(|l| l.link == link.link.as_str() && related(&l.object_type, grain))
                    .map(|l| l.source.clone()),
            );
            for written in receipt
                .body
                .written
                .iter()
                .filter(|w| related(&w.object_type, link.target_type.as_str()))
            {
                match reader.link_sources_to_with_budget(
                    &context.world,
                    grain,
                    link.link.as_str(),
                    &written.key,
                    max,
                    budget,
                )? {
                    crate::reactive::BudgetedLinksRead::Complete(sources) => {
                        changed.extend(sources);
                    }
                    crate::reactive::BudgetedLinksRead::Exhausted => {
                        return Err(refused("core.compute.bound_exceeded"));
                    }
                }
            }
        }
        Ok(())
    }

    #[allow(
        clippy::too_many_lines,
        reason = "receipt and source invalidation publish one staged generation"
    )]
    fn apply<E: SqlEngine>(
        &mut self,
        store: &CellStore<E>,
        context: QueryContext,
        visible: VisibilityGate<'_, '_>,
    ) -> Result<(), CellError> {
        let mut exclusions = self.result.exclusions.clone();
        let definition_pin = self.check_binding(store, &context)?;
        let stale = || refused("core.compute.stale_input");
        let reader = store.read();
        let verified = store.verified_head()?;
        let limits = ReactiveLimits::from_profile(&ResourceLimitProfile::norn_limits_v1());
        let mut budget = DecodeBudget::new(&limits);
        let target_frontier = self
            .knowledge
            .map_or(verified.commits, |cutoff| cutoff.frontier);
        if self.knowledge.is_some() && target_frontier > verified.commits {
            return Err(refused("core.world.invalid_restatement"));
        }
        let mut changed = self.changed_keys(store, &context, target_frontier, &mut budget)?;
        let (head, mut as_of) = if let Some(cutoff) = self.knowledge {
            let as_of = super::AsOfReader::open(&reader, cutoff, context.now_ms, &mut budget)?;
            (as_of.revision().clone(), Some(as_of))
        } else {
            (verified, None)
        };
        let receipt_changed = changed.clone();
        let mut source_pins = BTreeMap::new();
        for refresh_source in [false, true] {
            if refresh_source {
                // QUERY-ENGINE-1: inbox evidence can change without a canonical receipt.
                source_pins = reader.question_source_pins(&self.finding_members)?;
                changed.extend(
                    self.source_pins
                        .keys()
                        .chain(source_pins.keys())
                        .filter(|id| {
                            !receipt_changed.contains(*id)
                                && self.finding_members.contains(*id)
                                && self.source_pins.get(*id) != source_pins.get(*id)
                        })
                        .cloned(),
                );
            }
            for id in std::mem::take(&mut changed) {
                self.finding_members.remove(&id);
                self.unlinked.remove(&id);
                exclusions.remove(&id);
                for (_, previous) in self.contributions.remove(&id).unwrap_or_default() {
                    self.totals.adjust(&previous, true)?;
                }
                let selected = if let Some(as_of) = as_of.as_mut() {
                    as_of.record(&context.world, self.plan.grain().as_str(), &id, &mut budget)?
                } else {
                    reader.object_with_budget(
                        &context.world,
                        self.plan.grain().as_str(),
                        &id,
                        &mut budget,
                    )?
                };
                match selected {
                    BudgetedRead::Found(record) => {
                        let authorized = if let Some(as_of) = as_of.as_ref() {
                            as_of.include_record(
                                &context,
                                &record,
                                &mut exclusions,
                                &mut self.finding_members,
                                visible,
                            )?
                        } else {
                            context.include_record(
                                &reader,
                                &record,
                                &mut exclusions,
                                &mut self.finding_members,
                                visible,
                            )?
                        };
                        self.members.insert(id.clone());
                        if authorized {
                            // The member's contributions exactly as recompute derives them.
                            let (entries, timeless) = if let Some(as_of) = as_of.as_ref() {
                                as_of.subject_contributions(
                                    &self.plan,
                                    &context,
                                    (&id, &record),
                                    &mut budget,
                                )?
                            } else {
                                subject_contributions(
                                    &reader,
                                    &self.plan,
                                    &context,
                                    (&id, &record),
                                    visible,
                                    &mut budget,
                                )?
                            };
                            for (_, value) in &entries {
                                self.totals.adjust(value, false)?;
                            }
                            if timeless {
                                self.unlinked.insert(id.clone());
                            }
                            if !entries.is_empty() {
                                self.contributions.insert(id, entries);
                            }
                        }
                    }
                    BudgetedRead::Missing => {
                        self.members.remove(&id);
                    }
                    BudgetedRead::Exhausted => return Err(refused("core.compute.bound_exceeded")),
                }
            }
        }
        if self.members.len() > usize::try_from(self.plan.max_items()).map_err(|_n| stale())? {
            return Err(refused("core.compute.bound_exceeded"));
        }
        let required = store.required_sources_for_plan_in_tx(
            &context.world,
            &self.plan,
            self.knowledge,
            context.now_ms,
            &BTreeMap::new(),
        )?;
        let query_pin = super::historical::query_pin(
            store.model().model_hash(),
            &self.plan,
            &definition_pin,
            self.knowledge,
        )?;
        let mut result = finish(
            &self.plan,
            (context, exclusions),
            &required,
            head,
            (query_pin, definition_pin),
            &self.contributions,
            &self.totals,
        )?;
        result.engine = Engine::Ivm;
        result.unlinked = u64::try_from(self.unlinked.len()).map_err(|_n| stale())?;
        // SOURCE-AGREE-1: keep open source disagreements identical to exact
        // recompute (`compute.rs::question_snapshot_at_with`) at this frontier.
        result.source_disagreements = reader.answer_disagreements(
            &result.context.world,
            self.plan.grain().as_str(),
            result.known_as_of,
            &mut |id, _| Ok(self.contributions.contains_key(id)),
            visible,
        )?;
        self.totals.0.retain(|key, _| result.rows.contains_key(key));
        self.totals.1.retain(|key, _| result.rows.contains_key(key));
        self.receipt_pin = reader.receipt_at(result.revision.commits)?.map(|r| r.hash);
        source_pins.retain(|id, _| self.members.contains(id));
        self.source_pins = source_pins;
        self.result = result;
        self.rebuilt = false;
        Ok(())
    }
}

/// RESTATE-HISTORY-1: resolve the next visible frontier `(frontier, logical_time)`
/// after `prior_frontier` within `max_frontier`, charging every decoded receipt
/// against `budget` and refusing immediately without scanning if an atomic span
/// extends past `max_frontier`.
pub(super) fn peek_next_visible_step<E: SqlEngine>(
    reader: &crate::StoreReader<'_, E>,
    prior_frontier: u64,
    max_frontier: u64,
    budget: &mut DecodeBudget,
) -> Result<(u64, u64), CellError> {
    let invalid = || refused("core.world.invalid_restatement");
    let start = prior_frontier.checked_add(1).ok_or_else(invalid)?;
    if start > max_frontier {
        return Err(invalid());
    }
    let first = reader
        .receipt_at_with_budget(start, budget)?
        .ok_or_else(|| refused("core.compute.bound_exceeded"))?;
    let end = first.body.atomic_through.unwrap_or(start);
    if end < start || end > max_frontier {
        return Err(invalid());
    }
    if end == start {
        return Ok((start, first.body.logical_time));
    }
    let closing = reader
        .receipt_at_with_budget(end, budget)?
        .ok_or_else(|| refused("core.compute.bound_exceeded"))?;
    if closing.body.atomic_through != Some(end) {
        return Err(invalid());
    }
    Ok((end, closing.body.logical_time))
}
