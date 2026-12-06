//! Indexed bitemporal as-of candidate selection over committed fact snapshots.
//!
//! `_norn_fact_time_index` indexes parsed UTC `(effective_secs, effective_nanos)`
//! coordinates for every non-tombstone snapshot's temporal properties alongside
//! `commit_seq` and `version`. As-of metric questions select only each bucket's
//! winning candidate via SQLite covering indexes and cryptographically
//! authenticate only those unique winning revisions.

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::entity_instance::EffectiveKind;
use norn_checker::metric::compute::contribution::{
    Contribution, as_of_buckets, instant_key, project_as_of_bucket,
};
use norn_checker::metric::compute::{QuestionPlan, UNSUPPORTED_ENGINE};
use norn_ir::{PropertyType, RuntimeValue as Value};

use super::{
    CellError, FACT_VALUES, FactSnapshot, HistoryRead, KnowledgeCutoff, SqlEngine, SqlRow,
    StoreReader, params, to_i64, to_u64, unproven_snapshot,
};
use crate::codec::canonical_json;
use crate::engine::SqlValue;
use crate::model::Model;
use crate::reactive::{BudgetedRead, DecodeBudget};
use crate::read::ObjectRecord;

/// Covering bitemporal candidate index over non-tombstone fact snapshots.
pub(crate) const FACT_TIME_INDEX: &str = "_norn_fact_time_index";
/// Single-row watermark tracking the highest `commit_seq` indexed in [`FACT_TIME_INDEX`].
pub(crate) const FACT_TIME_STATE: &str = "_norn_fact_time_state";

/// Additive DDL for bitemporal as-of candidate selection and frontier lookups.
pub(crate) const DDL: &[&str] = &[
    r#"CREATE TABLE IF NOT EXISTS "_norn_fact_time_index" (
  "world" TEXT NOT NULL,
  "root_type" TEXT NOT NULL,
  "object_type" TEXT NOT NULL,
  "id" TEXT NOT NULL,
  "property" TEXT NOT NULL,
  "version" INTEGER NOT NULL,
  "commit_seq" INTEGER NOT NULL,
  "effective_secs" INTEGER,
  "effective_nanos" INTEGER,
  PRIMARY KEY ("world", "root_type", "id", "property", "version")
)"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_fact_time_index/root_effective"
  ON "_norn_fact_time_index" ("world", "root_type", "id", "property", "effective_secs", "effective_nanos", "version", "commit_seq")"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_fact_time_index/object_effective"
  ON "_norn_fact_time_index" ("world", "object_type", "id", "property", "effective_secs", "effective_nanos", "version", "commit_seq")"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_fact_time_state" (
  "id" INTEGER NOT NULL PRIMARY KEY CHECK ("id" = 1),
  "commit_seq" INTEGER NOT NULL
)"#,
    r#"INSERT OR IGNORE INTO "_norn_fact_time_state" ("id", "commit_seq") VALUES (1, 0)"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_fact_values/root_id_frontier"
  ON "_norn_fact_values" ("world", "root_type", "id", "commit_seq", "version")"#,
];

const BACKFILL_PAGE_LIMIT: i64 = 512;

/// Persist one committed fact snapshot into `_norn_fact_values`, maintain
/// `_norn_fact_time_index` and `_norn_fact_time_state` atomically in the same
/// commit transaction, and return the snapshot's canonical Norn1 hash.
pub(crate) fn record_fact_snapshot<E: SqlEngine>(
    conn: &E,
    model: &Model,
    snapshot: &FactSnapshot,
    commit_seq: i64,
) -> Result<String, CellError> {
    let hash = crate::codec::hash_json(snapshot)?;
    let version = to_i64(snapshot.version, "fact version")?;
    conn.execute(
        &format!(
            "INSERT INTO \"{FACT_VALUES}\" \
             (\"world\", \"root_type\", \"object_type\", \"id\", \"version\", \"commit_seq\", \"snapshot\", \"hash\") \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)"
        ),
        params![
            &snapshot.world,
            &snapshot.root_type,
            &snapshot.object_type,
            &snapshot.key,
            version,
            commit_seq,
            canonical_json(snapshot)?,
            &hash
        ],
    )?;
    index_fact_times(conn, model, snapshot, commit_seq)?;
    Ok(hash)
}

/// Maintain `_norn_fact_time_index` and `_norn_fact_time_state` for one
/// committed snapshot. Tombstones (`values == None`) are intentionally omitted.
pub(crate) fn index_fact_times<E: SqlEngine>(
    conn: &E,
    model: &Model,
    snapshot: &FactSnapshot,
    commit_seq: i64,
) -> Result<(), CellError> {
    conn.execute(
        &format!(
            "UPDATE \"{FACT_TIME_STATE}\" SET \"commit_seq\" = ?1 WHERE \"id\" = 1 AND \"commit_seq\" < ?1"
        ),
        params![commit_seq],
    )?;
    let Some(values) = &snapshot.values else {
        return Ok(());
    };
    let contract = model.query_contract(&snapshot.object_type)?;
    let version = to_i64(snapshot.version, "fact version")?;
    for property in &contract.properties {
        let is_date = match property.kind {
            EffectiveKind::Base(PropertyType::Date {}) => true,
            EffectiveKind::Base(PropertyType::Timestamp { .. }) => false,
            EffectiveKind::Base(_) | EffectiveKind::Registry(_) | EffectiveKind::Unresolved => {
                continue;
            }
        };
        let coord = values
            .get(property.id.as_str())
            .and_then(Value::as_str)
            .and_then(|text| instant_key(text, is_date));
        insert_time_row(
            conn,
            snapshot,
            property.id.as_str(),
            version,
            commit_seq,
            coord,
        )?;
    }
    Ok(())
}

/// Backfill `_norn_fact_time_index` from `_norn_fact_values` on store open for
/// pre-existing stores created before this index existed. O(1) when up to date.
pub(crate) fn backfill_fact_time_index<E: SqlEngine>(conn: &E) -> Result<(), CellError> {
    let indexed: i64 = conn
        .query_optional(
            &format!("SELECT \"commit_seq\" FROM \"{FACT_TIME_STATE}\" WHERE \"id\" = 1"),
            params![],
            |row| row.get(0),
        )?
        .unwrap_or(0);
    let max_commit: i64 = conn
        .query_optional(
            &format!("SELECT COALESCE(MAX(\"commit_seq\"), 0) FROM \"{FACT_VALUES}\""),
            params![],
            |row| row.get(0),
        )?
        .unwrap_or(0);
    if indexed >= max_commit {
        return Ok(());
    }
    let mut after_rowid = 0_i64;
    loop {
        let rows = conn.query(
            &format!(
                "SELECT rowid, \"commit_seq\", \"snapshot\" FROM \"{FACT_VALUES}\" \
                 WHERE \"commit_seq\" > ?1 AND rowid > ?2 ORDER BY rowid ASC LIMIT ?3"
            ),
            params![indexed, after_rowid, BACKFILL_PAGE_LIMIT],
        )?;
        if rows.is_empty() {
            break;
        }
        for raw in rows {
            let row = SqlRow(raw);
            after_rowid = row.get(0)?;
            let commit_seq: i64 = row.get(1)?;
            let encoded: String = row.get(2)?;
            let Ok(snapshot) = serde_json::from_str::<FactSnapshot>(&encoded) else {
                continue;
            };
            let Some(values) = &snapshot.values else {
                continue;
            };
            let version = to_i64(snapshot.version, "fact version")?;
            for (property, value) in values {
                let coord = match value {
                    Value::String(text) => parse_backfill_temporal(text).map(Some),
                    Value::Null => Some(None),
                    Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::Object(_) => None,
                };
                if let Some(coord) = coord {
                    insert_time_row(conn, &snapshot, property, version, commit_seq, coord)?;
                }
            }
        }
    }
    conn.execute(
        &format!(
            "UPDATE \"{FACT_TIME_STATE}\" SET \"commit_seq\" = ?1 WHERE \"id\" = 1 AND \"commit_seq\" < ?1"
        ),
        params![max_commit],
    )
}

fn parse_backfill_temporal(text: &str) -> Option<(i64, u32)> {
    let bytes = text.as_bytes();
    if bytes.len() == 10 && bytes.get(4) == Some(&b'-') && bytes.get(7) == Some(&b'-') {
        instant_key(text, true)
    } else if bytes.len() >= 19 && matches!(bytes.get(10), Some(b'T' | b't' | b' ')) {
        instant_key(text, false)
    } else {
        None
    }
}

fn insert_time_row<E: SqlEngine>(
    conn: &E,
    snapshot: &FactSnapshot,
    property: &str,
    version: i64,
    commit_seq: i64,
    coord: Option<(i64, u32)>,
) -> Result<(), CellError> {
    let (secs, nanos) = match coord {
        Some((secs, nanos)) => (SqlValue::Integer(secs), SqlValue::Integer(i64::from(nanos))),
        None => (SqlValue::Null, SqlValue::Null),
    };
    conn.execute(
        &format!(
            "INSERT OR REPLACE INTO \"{FACT_TIME_INDEX}\" \
             (\"world\", \"root_type\", \"object_type\", \"id\", \"property\", \"version\", \"commit_seq\", \"effective_secs\", \"effective_nanos\") \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)"
        ),
        &[
            SqlValue::from(snapshot.world.as_str()),
            SqlValue::from(snapshot.root_type.as_str()),
            SqlValue::from(snapshot.object_type.as_str()),
            SqlValue::from(snapshot.key.as_str()),
            SqlValue::from(property),
            SqlValue::Integer(version),
            SqlValue::Integer(commit_seq),
            secs,
            nanos,
        ],
    )
}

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
        let selected = self.select_all_bucket_candidates(
            world,
            &roots,
            object_type,
            key,
            &spec,
            through,
            budget,
        )?;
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
        reason = "selects one indexed candidate per output bucket across root ancestry"
    )]
    fn select_all_bucket_candidates(
        &self,
        world: &str,
        roots: &[String],
        object_type: &str,
        key: &str,
        spec: &norn_checker::metric::compute::contribution::AsOfBuckets,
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
                through,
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
                    "SELECT COALESCE(MAX(\"commit_seq\"), 0) FROM \"{FACT_VALUES}\" \
                     INDEXED BY \"_norn_fact_values/commit\" \
                     WHERE \"world\" = ?1 AND \"commit_seq\" <= ?2"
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
                     INDEXED BY \"_norn_fact_time_index/root_effective\" \
                     WHERE \"world\" = ?1 AND \"root_type\" = ?2 AND \"id\" = ?3 AND \"property\" = ?4 \
                       AND \"effective_secs\" IS NULL AND \"commit_seq\" <= ?5 \
                     ORDER BY \"version\" ASC LIMIT 1"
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
                     INDEXED BY \"_norn_fact_time_index/object_effective\" \
                     WHERE \"world\" = ?1 AND \"object_type\" = ?2 AND \"id\" = ?3 AND \"property\" = ?4 \
                       AND \"effective_secs\" IS NULL AND \"commit_seq\" <= ?5 \
                     ORDER BY \"version\" ASC LIMIT 1"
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
        let Some(evidence) = self.fact_version_evidence_at_root_with_budget(
            world,
            &root_type,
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
        through: i64,
    ) -> Result<Option<Candidate>, CellError> {
        let mut best: Option<Candidate> = None;
        for root in roots {
            if let Some(candidate) = self.query_index_candidate(
                "_norn_fact_time_index/root_effective",
                "root_type",
                world,
                root,
                key,
                property,
                (end_secs, end_nanos),
                through,
            )? && best
                .as_ref()
                .is_none_or(|current| candidate.rank() > current.rank())
            {
                best = Some(candidate);
            }
        }
        if let Some(candidate) = self.query_index_candidate(
            "_norn_fact_time_index/object_effective",
            "object_type",
            world,
            object_type,
            key,
            property,
            (end_secs, end_nanos),
            through,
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
        reason = "one covering-index probe parameterized by index name and column"
    )]
    fn query_index_candidate(
        &self,
        index: &str,
        type_col: &str,
        world: &str,
        type_name: &str,
        key: &str,
        property: &str,
        (end_secs, end_nanos): (i64, u32),
        through: i64,
    ) -> Result<Option<Candidate>, CellError> {
        let row: Option<(i64, i64, i64, String)> = if end_nanos == 0 {
            self.conn.query_optional(
                &format!(
                    "SELECT \"effective_secs\", \"effective_nanos\", \"version\", \"root_type\" \
                     FROM \"{FACT_TIME_INDEX}\" INDEXED BY \"{index}\" \
                     WHERE \"world\" = ?1 AND \"{type_col}\" = ?2 AND \"id\" = ?3 AND \"property\" = ?4 \
                       AND \"effective_secs\" IS NOT NULL \
                       AND \"effective_secs\" < ?5 \
                       AND \"commit_seq\" <= ?6 \
                     ORDER BY \"effective_secs\" DESC, \"effective_nanos\" DESC, \"version\" DESC \
                     LIMIT 1"
                ),
                params![world, type_name, key, property, end_secs, through],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )?
        } else {
            self.conn.query_optional(
                &format!(
                    "SELECT \"effective_secs\", \"effective_nanos\", \"version\", \"root_type\" \
                     FROM \"{FACT_TIME_INDEX}\" INDEXED BY \"{index}\" \
                     WHERE \"world\" = ?1 AND \"{type_col}\" = ?2 AND \"id\" = ?3 AND \"property\" = ?4 \
                       AND \"effective_secs\" IS NOT NULL \
                       AND \"effective_secs\" <= ?5 \
                       AND (\"effective_secs\" < ?5 OR \"effective_nanos\" < ?6) \
                       AND \"commit_seq\" <= ?7 \
                     ORDER BY \"effective_secs\" DESC, \"effective_nanos\" DESC, \"version\" DESC \
                     LIMIT 1"
                ),
                params![
                    world,
                    type_name,
                    key,
                    property,
                    end_secs,
                    i64::from(end_nanos),
                    through
                ],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )?
        };
        row.map(|(secs, nanos, version, root_type)| {
            Ok(Candidate {
                effective_secs: secs,
                effective_nanos: u32::try_from(nanos)
                    .map_err(|_range| CellError::OutOfRange("effective nanos"))?,
                version: to_u64(version, "fact version")?,
                root_type,
            })
        })
        .transpose()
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
