//! Indexed bitemporal as-of candidate selection over committed fact snapshots.
//!
//! `_norn_fact_time_index` indexes parsed UTC `(effective_secs, effective_nanos)`
//! coordinates for every non-tombstone snapshot's temporal properties alongside
//! `commit_seq` and `version`. As-of metric questions select only each bucket's
//! winning candidate via SQLite covering indexes and cryptographically
//! authenticate only those unique winning revisions.

mod maintain;

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::metric::compute::contribution::{
    Contribution, as_of_buckets, instant_key, project_as_of_bucket,
};
use norn_checker::metric::compute::{QuestionPlan, UNSUPPORTED_ENGINE};
use norn_ir::RuntimeValue as Value;

pub(crate) use maintain::{
    DDL, FACT_TIME_INDEX, FACT_TIME_STATE, backfill_fact_time_index, record_fact_snapshot,
};

use super::{
    CellError, FACT_VALUES, HistoryRead, KnowledgeCutoff, SqlEngine, SqlRow, StoreReader, params,
    to_i64, to_u64, unproven_snapshot,
};
use crate::reactive::{BudgetedRead, DecodeBudget};
use crate::read::ObjectRecord;

const FRONTIER_FIRST_LIMIT: usize = 512;

type FrontierCandidate = (String, u64, Option<(i64, u32)>);

#[derive(Clone, Debug, PartialEq, Eq)]
struct Candidate {
    effective_secs: i64,
    effective_nanos: u32,
    version: u64,
    root_type: String,
}

impl Candidate {
    const fn rank(&self) -> (i64, u32, u64) {
        (self.effective_secs, self.effective_nanos, self.version)
    }
}

impl<E: SqlEngine> StoreReader<'_, E> {
    /// Distinct subject IDs across `kind`'s root type subtree committed on or
    /// before `frontier`, read strictly from the partial `version = 1` covering
    /// index so objects with >10,000 revisions scan one row per distinct ID.
    pub(crate) fn subtree_distinct_ids(
        &self,
        world: &str,
        kind: &str,
        frontier: u64,
        max: usize,
        budget: &mut DecodeBudget,
    ) -> Result<(Vec<String>, bool), CellError> {
        self.check_history("historical distinct ids")?;
        let root = self.root_type(kind)?;
        let cap = max.min(budget.remaining_rows());
        if cap == 0 || budget.remaining_bytes() < 64 {
            return Ok((Vec::new(), false));
        }
        let head = i64::try_from(frontier)
            .map_err(|_n| CellError::ComputeRefused("core.compute.bound_exceeded"))?;
        let limit = i64::try_from(cap.saturating_add(1))
            .map_err(|_n| CellError::ComputeRefused("core.compute.bound_exceeded"))?;
        let mut ids = BTreeSet::new();
        for table in &self.model().schema().object_tables {
            let candidate = table.object_type.as_str();
            if self.root_type(candidate).ok() != Some(root) {
                continue;
            }
            let rows = self.conn.query(
                "SELECT id FROM _norn_fact_values INDEXED BY \"_norn_fact_values/root_first_version\" \
                 WHERE world=?1 AND root_type=?2 AND commit_seq<=?3 AND version=1 \
                 ORDER BY commit_seq, id LIMIT ?4",
                params![world, candidate, head, limit],
            )?;
            if rows.len() > cap {
                return Ok((Vec::new(), false));
            }
            for row in rows {
                ids.insert(SqlRow(row).get::<String>(0)?);
                if ids.len() > cap {
                    return Ok((Vec::new(), false));
                }
            }
        }
        let ids: Vec<String> = ids.into_iter().collect();
        for id in &ids {
            let bytes = u64::try_from(id.len().saturating_add(64))
                .map_err(|_n| CellError::ComputeRefused("core.compute.bound_exceeded"))?;
            if !budget.charge_rows(1) || !budget.charge(bytes) {
                return Ok((Vec::new(), false));
            }
        }
        Ok((ids, true))
    }

    /// O(k log N) authenticated subject record at an already-verified knowledge
    /// frontier, querying `_norn_fact_values/root_id_frontier` per root in
    /// `model.chain(kind)` so objects with >10,000 revisions authenticate only
    /// their frontier winner instead of every historical version.
    pub(crate) fn record_known_at_frontier(
        &self,
        history: &mut HistoryRead<'_, '_, E>,
        (world, kind, id): (&str, &str, &str),
        cutoff: KnowledgeCutoff,
        model_hash: &str,
        budget: &mut DecodeBudget,
    ) -> Result<BudgetedRead, CellError> {
        self.check_history("as-of reads")?;
        if cutoff.frontier == 0 {
            return Ok(BudgetedRead::Missing);
        }
        let frontier = to_i64(cutoff.frontier, "knowledge frontier")?;
        let roots: Vec<String> = match self.model().chain(kind) {
            Ok(chain) => chain.to_vec(),
            Err(CellError::UnknownObjectType(_)) => vec![kind.to_owned()],
            Err(error) => return Err(error),
        };
        let mut winner: Option<super::FactVersionEvidence> = None;
        for root in &roots {
            if !budget.charge_rows(1) || !budget.charge(64) {
                return Ok(BudgetedRead::Exhausted);
            }
            let version: Option<i64> = self.conn.query_optional(
                &format!(
                    "SELECT \"version\" FROM \"{FACT_VALUES}\" \
                     INDEXED BY \"_norn_fact_values/root_id_frontier\" \
                     WHERE \"world\" = ?1 AND \"root_type\" = ?2 AND \"id\" = ?3 AND \"commit_seq\" <= ?4 \
                     ORDER BY \"commit_seq\" DESC, \"version\" DESC LIMIT 1"
                ),
                params![world, root.as_str(), id, frontier],
                |row| row.get(0),
            )?;
            let Some(version) = version else {
                continue;
            };
            let version = to_u64(version, "fact version")?;
            let Some(proof) = history.evidence(world, root, id, version, budget)? else {
                return Ok(BudgetedRead::Exhausted);
            };
            if proof.receipt().body.logical_time > cutoff.recorded_at.as_millis() {
                return Err(CellError::TemporalLeakage);
            }
            if !proof.snapshot().lineage.iter().any(|name| name == kind) {
                continue;
            }
            let replace = winner.as_ref().is_none_or(|current| {
                (proof.receipt().body.commit_seq, proof.snapshot().version)
                    > (
                        current.receipt().body.commit_seq,
                        current.snapshot().version,
                    )
            });
            if replace {
                winner = Some(proof);
            }
        }
        let Some(proof) = winner else {
            return Ok(BudgetedRead::Missing);
        };
        let snapshot = proof.snapshot();
        if snapshot.model_hash != model_hash {
            return Err(CellError::ComputeRefused(UNSUPPORTED_ENGINE));
        }
        Ok(snapshot
            .values
            .clone()
            .map_or(BudgetedRead::Missing, |values| {
                BudgetedRead::Found(ObjectRecord {
                    object_type: snapshot.object_type.clone(),
                    id: snapshot.key.clone(),
                    scope: snapshot.scope.clone(),
                    version: snapshot.version,
                    values,
                })
            }))
    }

    /// METRIC-SNAPSHOT-ASOF-1 + ASOF-KNOWLEDGE-1: select each bucket's winning
    /// candidate revision from `_norn_fact_time_index` (past any 4,096-version
    /// cap), then cryptographically authenticate only the unique winning
    /// revisions before projecting bucket contributions.
    pub(crate) fn as_of_contributions_with_budget(
        &self,
        plan: &QuestionPlan,
        world: &str,
        object_type: &str,
        key: &str,
        cutoff: Option<KnowledgeCutoff>,
        budget: &mut DecodeBudget,
    ) -> Result<Vec<(u64, Contribution)>, CellError> {
        self.check_history("version history")?;
        if let Some(cutoff) = cutoff
            && cutoff.frontier > 0
            && let Some(receipt) = self.receipt_at(cutoff.frontier)?
            && receipt.body.is_incomplete_atomic_frontier()
        {
            return Err(CellError::HistoricalValueUnproven(
                "historical cutoff falls inside an incomplete atomic definition-install backfill"
                    .to_owned(),
            ));
        }
        let spec = as_of_buckets(plan).map_err(CellError::ComputeRefused)?;
        if cutoff.is_some_and(|c| c.frontier == 0) {
            return Ok(Vec::new());
        }
        let through = cutoff.map_or(Ok(crate::engine::MAX_SAFE_INTEGER), |c| {
            to_i64(c.frontier, "commit frontier")
        })?;
        self.verify_time_index_fresh(world, through)?;
        let roots: Vec<String> = match self.model().chain(object_type) {
            Ok(chain) => chain.to_vec(),
            Err(CellError::UnknownObjectType(_)) => vec![object_type.to_owned()],
            Err(error) => return Err(error),
        };
        let selected = if cutoff.is_some()
            && let Some(frontier_rows) = self.load_frontier_candidates(
                world,
                &roots,
                object_type,
                key,
                &spec.time_property,
                through,
            )? {
            self.select_from_frontier(
                world,
                object_type,
                key,
                &spec,
                cutoff,
                frontier_rows,
                budget,
            )?
        } else {
            self.reject_null_time_candidate(
                world,
                &roots,
                object_type,
                key,
                &spec.time_property,
                spec.is_date,
                through,
                cutoff,
                budget,
            )?;
            self.select_all_bucket_candidates(
                world,
                &roots,
                object_type,
                key,
                &spec,
                cutoff.is_some(),
                through,
                budget,
            )?
        };
        let authenticated = self.authenticate_winning_candidates(
            world,
            object_type,
            key,
            &spec,
            cutoff,
            &selected,
            budget,
        )?;
        project_selected_buckets(plan, &spec, &selected, &authenticated)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "bounded frontier-first scan across root ancestry and concrete object type"
    )]
    fn load_frontier_candidates(
        &self,
        world: &str,
        roots: &[String],
        object_type: &str,
        key: &str,
        property: &str,
        through: i64,
    ) -> Result<Option<Vec<FrontierCandidate>>, CellError> {
        let mut seen = BTreeMap::new();
        let mut remaining = FRONTIER_FIRST_LIMIT;
        let mut probes: Vec<(&str, &str, &str)> = roots
            .iter()
            .map(|r| {
                (
                    "_norn_fact_time_index/root_frontier",
                    "root_type",
                    r.as_str(),
                )
            })
            .collect();
        probes.push((
            "_norn_fact_time_index/object_frontier",
            "object_type",
            object_type,
        ));
        for (index, type_col, type_name) in probes {
            let limit = i64::try_from(remaining.saturating_add(1))
                .map_err(|_range| CellError::ComputeRefused("core.compute.bound_exceeded"))?;
            let rows = self.conn.query(
                &format!(
                    "SELECT \"effective_secs\", \"effective_nanos\", \"version\", \"root_type\" \
                     FROM \"{FACT_TIME_INDEX}\" INDEXED BY \"{index}\" \
                     WHERE \"world\" = ?1 AND \"{type_col}\" = ?2 AND \"id\" = ?3 AND \"property\" = ?4 \
                       AND \"commit_seq\" <= ?5 \
                     ORDER BY \"commit_seq\" ASC, \"version\" ASC \
                     LIMIT ?6"
                ),
                params![world, type_name, key, property, through, limit],
            )?;
            if rows.len() > remaining {
                return Ok(None);
            }
            remaining = remaining.saturating_sub(rows.len());
            for raw in rows {
                let row = SqlRow(raw);
                let secs: Option<i64> = row.get(0)?;
                let nanos: Option<i64> = row.get(1)?;
                let version = to_u64(row.get::<i64>(2)?, "fact version")?;
                let root_type: String = row.get(3)?;
                let coord = match (secs, nanos) {
                    (Some(secs), Some(nanos)) => Some((
                        secs,
                        u32::try_from(nanos)
                            .map_err(|_range| CellError::OutOfRange("effective nanos"))?,
                    )),
                    (Some(_) | None, None) | (None, Some(_)) => None,
                };
                seen.insert((root_type, version), coord);
            }
        }
        Ok(Some(
            seen.into_iter()
                .map(|((root_type, version), coord)| (root_type, version, coord))
                .collect(),
        ))
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "projects every bucket candidate from one bounded selective-cutoff frontier"
    )]
    fn select_from_frontier(
        &self,
        world: &str,
        object_type: &str,
        key: &str,
        spec: &norn_checker::metric::compute::contribution::AsOfBuckets,
        cutoff: Option<KnowledgeCutoff>,
        frontier_rows: Vec<FrontierCandidate>,
        budget: &mut DecodeBudget,
    ) -> Result<Vec<Option<Candidate>>, CellError> {
        let mut null_candidate: Option<(u64, String)> = None;
        let mut candidates = Vec::with_capacity(frontier_rows.len());
        for (root_type, version, coord) in frontier_rows {
            match coord {
                Some((effective_secs, effective_nanos)) => candidates.push(Candidate {
                    effective_secs,
                    effective_nanos,
                    version,
                    root_type,
                }),
                None => {
                    if null_candidate
                        .as_ref()
                        .is_none_or(|(best_ver, _)| version < *best_ver)
                    {
                        null_candidate = Some((version, root_type));
                    }
                }
            }
        }
        if let Some((version, root_type)) = null_candidate {
            self.verify_null_time_evidence(
                world,
                &root_type,
                object_type,
                key,
                &spec.time_property,
                spec.is_date,
                version,
                cutoff,
                budget,
            )?;
        }
        candidates.sort_by_key(Candidate::rank);
        let mut selected = Vec::with_capacity(spec.buckets.len());
        for (_, (end_secs, end_nanos)) in &spec.buckets {
            if !budget.charge_rows(1) || !budget.charge(64) {
                return Err(CellError::ComputeRefused("core.compute.bound_exceeded"));
            }
            let pos = candidates.partition_point(|c| {
                (c.effective_secs, c.effective_nanos) < (*end_secs, *end_nanos)
            });
            selected.push(
                pos.checked_sub(1)
                    .and_then(|idx| candidates.get(idx))
                    .cloned(),
            );
        }
        Ok(selected)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "selects one indexed candidate per output bucket across root ancestry"
    )]
    fn select_all_bucket_candidates(
        &self,
        world: &str,
        roots: &[String],
        object_type: &str,
        key: &str,
        spec: &norn_checker::metric::compute::contribution::AsOfBuckets,
        has_cutoff: bool,
        through: i64,
        budget: &mut DecodeBudget,
    ) -> Result<Vec<Option<Candidate>>, CellError> {
        let mut selected = Vec::with_capacity(spec.buckets.len());
        for (_, (end_secs, end_nanos)) in &spec.buckets {
            if !budget.charge_rows(1) || !budget.charge(64) {
                return Err(CellError::ComputeRefused("core.compute.bound_exceeded"));
            }
            selected.push(self.select_bucket_candidate(
                world,
                roots,
                object_type,
                key,
                &spec.time_property,
                (*end_secs, *end_nanos),
                has_cutoff,
                through,
                budget,
            )?);
        }
        Ok(selected)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "authenticates each unique winning candidate revision once against stored proofs"
    )]
    fn authenticate_winning_candidates(
        &self,
        world: &str,
        object_type: &str,
        key: &str,
        spec: &norn_checker::metric::compute::contribution::AsOfBuckets,
        cutoff: Option<KnowledgeCutoff>,
        selected: &[Option<Candidate>],
        budget: &mut DecodeBudget,
    ) -> Result<BTreeMap<u64, BTreeMap<String, Value>>, CellError> {
        let mut unique_winners: BTreeMap<u64, Candidate> = BTreeMap::new();
        for winner in selected.iter().flatten() {
            unique_winners
                .entry(winner.version)
                .or_insert_with(|| winner.clone());
        }
        let mut authenticated = BTreeMap::new();
        for (version, candidate) in unique_winners {
            let Some(evidence) = self.fact_version_evidence_at_root_with_budget(
                world,
                &candidate.root_type,
                object_type,
                key,
                version,
                budget,
            )?
            else {
                return Err(CellError::ComputeRefused("core.compute.bound_exceeded"));
            };
            if let Some(cutoff) = cutoff {
                if evidence.receipt().body.commit_seq > cutoff.frontier {
                    return Err(unproven_snapshot());
                }
                if evidence.receipt().body.logical_time > cutoff.recorded_at.as_millis() {
                    return Err(CellError::TemporalLeakage);
                }
            }
            let Some(values) = &evidence.snapshot().values else {
                return Err(unproven_snapshot());
            };
            let actual = values
                .get(&spec.time_property)
                .and_then(Value::as_str)
                .and_then(|text| instant_key(text, spec.is_date))
                .ok_or_else(unproven_snapshot)?;
            if actual != (candidate.effective_secs, candidate.effective_nanos) {
                return Err(unproven_snapshot());
            }
            authenticated.insert(version, values.clone());
        }
        Ok(authenticated)
    }

    fn verify_time_index_fresh(&self, world: &str, through: i64) -> Result<(), CellError> {
        let indexed: i64 = self
            .conn
            .query_optional(
                &format!("SELECT \"commit_seq\" FROM \"{FACT_TIME_STATE}\" WHERE \"id\" = 1"),
                params![],
                |row| row.get(0),
            )?
            .unwrap_or(0);
        let max_fact: i64 = self
            .conn
            .query_optional(
                &format!(
                    "SELECT \"commit_seq\" FROM \"{FACT_VALUES}\" \
                     INDEXED BY \"_norn_fact_values/commit\" \
                     WHERE \"world\" = ?1 AND \"commit_seq\" <= ?2 \
                     ORDER BY \"commit_seq\" DESC LIMIT 1"
                ),
                params![world, through],
                |row| row.get(0),
            )?
            .unwrap_or(0);
        if indexed < max_fact {
            return Err(CellError::HistoricalValueUnproven(
                "bitemporal time index is out of sync with committed history".to_owned(),
            ));
        }
        Ok(())
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "bounds null-time validation across root ancestry, object type, and knowledge cutoff"
    )]
    fn reject_null_time_candidate(
        &self,
        world: &str,
        roots: &[String],
        object_type: &str,
        key: &str,
        property: &str,
        is_date: bool,
        through: i64,
        cutoff: Option<KnowledgeCutoff>,
        budget: &mut DecodeBudget,
    ) -> Result<(), CellError> {
        let mut null_candidate: Option<(String, u64)> = None;
        for root in roots {
            let found: Option<(String, i64)> = self.conn.query_optional(
                &format!(
                    "SELECT \"root_type\", \"version\" FROM \"{FACT_TIME_INDEX}\" \
                     INDEXED BY \"_norn_fact_time_index/root_effective_commit\" \
                     WHERE \"world\" = ?1 AND \"root_type\" = ?2 AND \"id\" = ?3 AND \"property\" = ?4 \
                       AND \"effective_secs\" IS NULL AND \"effective_nanos\" IS NULL \
                       AND \"commit_seq\" <= ?5 \
                     ORDER BY \"commit_seq\" ASC, \"version\" ASC LIMIT 1"
                ),
                params![world, root.as_str(), key, property, through],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            if let Some((root_type, version)) = found {
                null_candidate = Some((root_type, to_u64(version, "fact version")?));
                break;
            }
        }
        if null_candidate.is_none() {
            let found: Option<(String, i64)> = self.conn.query_optional(
                &format!(
                    "SELECT \"root_type\", \"version\" FROM \"{FACT_TIME_INDEX}\" \
                     INDEXED BY \"_norn_fact_time_index/object_effective_commit\" \
                     WHERE \"world\" = ?1 AND \"object_type\" = ?2 AND \"id\" = ?3 AND \"property\" = ?4 \
                       AND \"effective_secs\" IS NULL AND \"effective_nanos\" IS NULL \
                       AND \"commit_seq\" <= ?5 \
                     ORDER BY \"commit_seq\" ASC, \"version\" ASC LIMIT 1"
                ),
                params![world, object_type, key, property, through],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            if let Some((root_type, version)) = found {
                null_candidate = Some((root_type, to_u64(version, "fact version")?));
            }
        }
        let Some((root_type, version)) = null_candidate else {
            return Ok(());
        };
        self.verify_null_time_evidence(
            world,
            &root_type,
            object_type,
            key,
            property,
            is_date,
            version,
            cutoff,
            budget,
        )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "authenticates one null-time revision against stored snapshot proofs"
    )]
    fn verify_null_time_evidence(
        &self,
        world: &str,
        root_type: &str,
        object_type: &str,
        key: &str,
        property: &str,
        is_date: bool,
        version: u64,
        cutoff: Option<KnowledgeCutoff>,
        budget: &mut DecodeBudget,
    ) -> Result<(), CellError> {
        let Some(evidence) = self.fact_version_evidence_at_root_with_budget(
            world,
            root_type,
            object_type,
            key,
            version,
            budget,
        )?
        else {
            return Err(CellError::ComputeRefused("core.compute.bound_exceeded"));
        };
        if let Some(cutoff) = cutoff
            && evidence.receipt().body.logical_time > cutoff.recorded_at.as_millis()
        {
            return Err(CellError::TemporalLeakage);
        }
        let Some(values) = &evidence.snapshot().values else {
            return Err(unproven_snapshot());
        };
        let valid = values
            .get(property)
            .and_then(Value::as_str)
            .and_then(|text| instant_key(text, is_date))
            .is_some();
        if valid {
            Err(unproven_snapshot())
        } else {
            Err(CellError::ComputeRefused(UNSUPPORTED_ENGINE))
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "queries covering root and object indexes for one bucket upper bound"
    )]
    fn select_bucket_candidate(
        &self,
        world: &str,
        roots: &[String],
        object_type: &str,
        key: &str,
        property: &str,
        (end_secs, end_nanos): (i64, u32),
        has_cutoff: bool,
        through: i64,
        budget: &mut DecodeBudget,
    ) -> Result<Option<Candidate>, CellError> {
        let mut best: Option<Candidate> = None;
        for root in roots {
            if let Some(candidate) = self.query_index_candidate(
                "_norn_fact_time_index/root_effective",
                "_norn_fact_time_index/root_effective_commit",
                "root_type",
                world,
                root,
                key,
                property,
                (end_secs, end_nanos),
                has_cutoff,
                through,
                budget,
            )? && best
                .as_ref()
                .is_none_or(|current| candidate.rank() > current.rank())
            {
                best = Some(candidate);
            }
        }
        if let Some(candidate) = self.query_index_candidate(
            "_norn_fact_time_index/object_effective",
            "_norn_fact_time_index/object_effective_commit",
            "object_type",
            world,
            object_type,
            key,
            property,
            (end_secs, end_nanos),
            has_cutoff,
            through,
            budget,
        )? && best
            .as_ref()
            .is_none_or(|current| candidate.rank() > current.rank())
        {
            best = Some(candidate);
        }
        Ok(best)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "covering-index probe with O(log N) same-effective-time skipping under a cutoff"
    )]
    fn query_index_candidate(
        &self,
        effective_index: &str,
        commit_index: &str,
        type_col: &str,
        world: &str,
        type_name: &str,
        key: &str,
        property: &str,
        (end_secs, end_nanos): (i64, u32),
        has_cutoff: bool,
        through: i64,
        budget: &mut DecodeBudget,
    ) -> Result<Option<Candidate>, CellError> {
        if !has_cutoff {
            let row = self.query_highest_effective(
                effective_index,
                type_col,
                world,
                type_name,
                key,
                property,
                (end_secs, end_nanos),
            )?;
            return row
                .map(|(secs, nanos, version, root_type)| {
                    Ok(Candidate {
                        effective_secs: secs,
                        effective_nanos: u32::try_from(nanos)
                            .map_err(|_range| CellError::OutOfRange("effective nanos"))?,
                        version: to_u64(version, "fact version")?,
                        root_type,
                    })
                })
                .transpose();
        }
        let mut bound = (end_secs, end_nanos);
        loop {
            if !budget.charge_rows(1) {
                return Err(CellError::ComputeRefused("core.compute.bound_exceeded"));
            }
            let Some((cand_secs, cand_nanos)) = self.query_highest_effective_coord(
                commit_index,
                type_col,
                world,
                type_name,
                key,
                property,
                bound,
            )?
            else {
                return Ok(None);
            };
            let found: Option<(i64, String)> = self.conn.query_optional(
                &format!(
                    "SELECT \"version\", \"root_type\" \
                     FROM \"{FACT_TIME_INDEX}\" INDEXED BY \"{commit_index}\" \
                     WHERE \"world\" = ?1 AND \"{type_col}\" = ?2 AND \"id\" = ?3 AND \"property\" = ?4 \
                       AND \"effective_secs\" = ?5 AND \"effective_nanos\" = ?6 \
                       AND \"commit_seq\" <= ?7 \
                     ORDER BY \"commit_seq\" DESC, \"version\" DESC \
                     LIMIT 1"
                ),
                params![world, type_name, key, property, cand_secs, cand_nanos, through],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            let nanos_u32 = u32::try_from(cand_nanos)
                .map_err(|_range| CellError::OutOfRange("effective nanos"))?;
            if let Some((version, root_type)) = found {
                return Ok(Some(Candidate {
                    effective_secs: cand_secs,
                    effective_nanos: nanos_u32,
                    version: to_u64(version, "fact version")?,
                    root_type,
                }));
            }
            bound = (cand_secs, nanos_u32);
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "single covering-index seek for the highest effective coordinate strictly below bound"
    )]
    fn query_highest_effective_coord(
        &self,
        index: &str,
        type_col: &str,
        world: &str,
        type_name: &str,
        key: &str,
        property: &str,
        (end_secs, end_nanos): (i64, u32),
    ) -> Result<Option<(i64, i64)>, CellError> {
        if end_nanos == 0 {
            self.conn.query_optional(
                &format!(
                    "SELECT \"effective_secs\", \"effective_nanos\" \
                     FROM \"{FACT_TIME_INDEX}\" INDEXED BY \"{index}\" \
                     WHERE \"world\" = ?1 AND \"{type_col}\" = ?2 AND \"id\" = ?3 AND \"property\" = ?4 \
                       AND \"effective_secs\" IS NOT NULL \
                       AND \"effective_secs\" < ?5 \
                     ORDER BY \"effective_secs\" DESC, \"effective_nanos\" DESC \
                     LIMIT 1"
                ),
                params![world, type_name, key, property, end_secs],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
        } else {
            self.conn.query_optional(
                &format!(
                    "SELECT \"effective_secs\", \"effective_nanos\" \
                     FROM \"{FACT_TIME_INDEX}\" INDEXED BY \"{index}\" \
                     WHERE \"world\" = ?1 AND \"{type_col}\" = ?2 AND \"id\" = ?3 AND \"property\" = ?4 \
                       AND \"effective_secs\" IS NOT NULL \
                       AND \"effective_secs\" <= ?5 \
                       AND (\"effective_secs\" < ?5 OR \"effective_nanos\" < ?6) \
                     ORDER BY \"effective_secs\" DESC, \"effective_nanos\" DESC \
                     LIMIT 1"
                ),
                params![
                    world,
                    type_name,
                    key,
                    property,
                    end_secs,
                    i64::from(end_nanos)
                ],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "single covering-index seek for the highest effective coordinate strictly below bound"
    )]
    fn query_highest_effective(
        &self,
        index: &str,
        type_col: &str,
        world: &str,
        type_name: &str,
        key: &str,
        property: &str,
        (end_secs, end_nanos): (i64, u32),
    ) -> Result<Option<(i64, i64, i64, String)>, CellError> {
        if end_nanos == 0 {
            self.conn.query_optional(
                &format!(
                    "SELECT \"effective_secs\", \"effective_nanos\", \"version\", \"root_type\" \
                     FROM \"{FACT_TIME_INDEX}\" INDEXED BY \"{index}\" \
                     WHERE \"world\" = ?1 AND \"{type_col}\" = ?2 AND \"id\" = ?3 AND \"property\" = ?4 \
                       AND \"effective_secs\" IS NOT NULL \
                       AND \"effective_secs\" < ?5 \
                     ORDER BY \"effective_secs\" DESC, \"effective_nanos\" DESC, \"version\" DESC \
                     LIMIT 1"
                ),
                params![world, type_name, key, property, end_secs],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
        } else {
            self.conn.query_optional(
                &format!(
                    "SELECT \"effective_secs\", \"effective_nanos\", \"version\", \"root_type\" \
                     FROM \"{FACT_TIME_INDEX}\" INDEXED BY \"{index}\" \
                     WHERE \"world\" = ?1 AND \"{type_col}\" = ?2 AND \"id\" = ?3 AND \"property\" = ?4 \
                       AND \"effective_secs\" IS NOT NULL \
                       AND \"effective_secs\" <= ?5 \
                       AND (\"effective_secs\" < ?5 OR \"effective_nanos\" < ?6) \
                     ORDER BY \"effective_secs\" DESC, \"effective_nanos\" DESC, \"version\" DESC \
                     LIMIT 1"
                ),
                params![
                    world,
                    type_name,
                    key,
                    property,
                    end_secs,
                    i64::from(end_nanos)
                ],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
        }
    }
}

fn project_selected_buckets(
    plan: &QuestionPlan,
    spec: &norn_checker::metric::compute::contribution::AsOfBuckets,
    selected: &[Option<Candidate>],
    authenticated: &BTreeMap<u64, BTreeMap<String, Value>>,
) -> Result<Vec<(u64, Contribution)>, CellError> {
    let mut contributions = Vec::new();
    for ((label, bucket_end), winner) in spec.buckets.iter().zip(selected) {
        let Some(winner) = winner else {
            continue;
        };
        let values = authenticated
            .get(&winner.version)
            .ok_or_else(unproven_snapshot)?;
        if let Some(entry) =
            project_as_of_bucket(plan, label.as_deref(), *bucket_end, winner.version, values)
                .map_err(CellError::ComputeRefused)?
        {
            contributions.push(entry);
        }
    }
    Ok(contributions)
}
