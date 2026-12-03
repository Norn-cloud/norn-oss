//! Rebuild and verify storage v13 indexes from authenticated history.

use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

use norn_ir::{RuntimeValue as Value, mapping::ObservedLinkClaim};

use crate::engine::{ReadIsolation, SqlEngine, SqlRow, params};
use crate::error::CellError;
use crate::export::ExportRecord;
use crate::link_claim_frontier::{
    DISPUTE_RESOLUTION, DisputeResolutionRecord, FRONTIER_STORAGE_VERSION, LINK_CLAIM_FRONTIER,
    claim_source_meta_cached, dispute_consumption_valid, insert_claim_row, parse_claim_from_values,
};
use crate::read::{StoreReader, to_i64, to_u64};
use crate::system::{FACT_VALUES, LEDGER, RECEIPT};

/// Verified records are reusable only inside this pass's stable snapshot.
pub(crate) struct JournalPass {
    has_table: bool,
    records: BTreeMap<u64, Option<ExportRecord>>,
    first_seq: Option<u64>,
}

impl JournalPass {
    pub(crate) fn new(conn: &impl SqlEngine) -> Result<Self, CellError> {
        let has_table = conn
            .query_optional(
                "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = '_norn_export_journal'",
                params![],
                |_| Ok(()),
            )?
            .is_some();
        Ok(Self {
            has_table,
            records: BTreeMap::new(),
            first_seq: None,
        })
    }

    pub(crate) const fn has_table(&self) -> bool {
        self.has_table
    }

    pub(crate) fn get<E: SqlEngine>(
        &mut self,
        conn: &E,
        reader: Option<&StoreReader<'_, E>>,
        commit_seq: u64,
    ) -> Result<Option<&ExportRecord>, CellError> {
        if !self.has_table {
            return Ok(None);
        }
        let record = match self.records.entry(commit_seq) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let record = crate::export_journal::read_record(conn, commit_seq)?;
                if let (Some(record), Some(reader)) = (&record, reader)
                    && reader.receipt_at(commit_seq)?.as_ref() != Some(&record.receipt)
                {
                    return Err(CellError::LedgerCorrupt {
                        seq: commit_seq,
                        reason: "export journal receipt mismatch".to_owned(),
                    });
                }
                entry.insert(record)
            }
        };
        Ok(record.as_ref())
    }

    /// The first export from a pre-journal store records an empty predecessor.
    /// A missing record inside the journal or before a linked head is corruption.
    pub(crate) fn precedes_journal<E: SqlEngine>(
        &mut self,
        conn: &E,
        reader: Option<&StoreReader<'_, E>>,
        commit_seq: u64,
        allow_empty_journal: bool,
    ) -> Result<bool, CellError> {
        if !self.has_table {
            return Ok(allow_empty_journal);
        }
        let first = if let Some(first) = self.first_seq {
            first
        } else {
            let first = conn.query_optional(
                "SELECT \"commit_seq\" FROM \"_norn_export_journal\" ORDER BY \"commit_seq\" LIMIT 1",
                params![],
                |row| to_u64(row.get(0)?, "first export commit_seq"),
            )?;
            let Some(first) = first else {
                return Ok(allow_empty_journal);
            };
            self.first_seq = Some(first);
            first
        };
        Ok(commit_seq < first
            && self
                .get(conn, reader, first)?
                .is_some_and(|record| record.previous.is_empty()))
    }
}

/// Verify `_norn_link_claim_frontier` and `_norn_dispute_resolution` field-for-field
/// against immutable `_norn_fact_values`, `_norn_ledger`, and `_norn_receipt` on store
/// open, rebuilding deterministically if `force_rebuild` is set (upgrade from `< 13`)
/// or any missing, extra, or in-place modified row is detected.
pub(crate) fn verify_or_rebuild_on_open<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    force_rebuild: bool,
) -> Result<(), CellError> {
    let mut journal = JournalPass::new(reader.conn)?;
    crate::export_journal_residue::verify_zero_write_delete_inbox(reader, &mut journal)?;
    if force_rebuild || indexes_have_drift(reader, &mut journal)? {
        rebuild(reader.conn, Some(reader), &mut journal)?;
    }
    Ok(())
}

/// Full field-for-field drift check against immutable snapshots, receipts and
/// ledger events. Authenticate lookup predicates as well as derived rows.
pub(crate) fn frontier_has_drift<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
) -> Result<bool, CellError> {
    let mut journal = JournalPass::new(reader.conn)?;
    crate::export_journal_residue::verify_zero_write_delete_inbox(reader, &mut journal)?;
    indexes_have_drift(reader, &mut journal)
}

fn indexes_have_drift<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    journal: &mut JournalPass,
) -> Result<bool, CellError> {
    let (expected_claims, expected_superseded) =
        decode_claims_from_fact_values(reader.conn, Some(reader))?;
    let stored_claims = reader.conn.query(
        &format!(
            "SELECT \"claim_id\", \"contribution_id\", \"source_scope\", \"source_type\", \
                    \"source_key\", \"role\", \"target_type\", \"target_key\", \"observation_id\", \
                    \"commit_seq\", \"claim_ordinal\", \"source_version\", \"version_kind\", \
                    \"event_keys_json\", \"active\", \"claim_json\" \
             FROM \"{LINK_CLAIM_FRONTIER}\" ORDER BY \"claim_id\""
        ),
        params![],
    )?;
    if stored_claims.len() != expected_claims.len() {
        return Ok(true);
    }
    let mut expected_by_id = BTreeMap::new();
    for (id, commit_seq, ordinal, claim) in expected_claims {
        expected_by_id.insert(id, (commit_seq, ordinal, claim));
    }
    for raw in stored_claims {
        let row = SqlRow(raw);
        let Ok(id) = row.get::<String>(0) else {
            return Ok(true);
        };
        let Some((exp_seq, exp_ordinal, exp_claim)) = expected_by_id.get(&id) else {
            return Ok(true);
        };
        let exp_meta = claim_source_meta_cached(
            reader.conn,
            Some(reader),
            *exp_seq,
            Some(&id),
            &exp_claim.observation_id,
            true,
            journal,
        )?;
        let exp_contrib = exp_claim.contribution_id()?;
        let exp_active = i64::from(!expected_superseded.contains(&id));
        let exp_event_keys_json = serde_json::to_string(&exp_meta.event_keys)?;
        let exp_json = serde_json::to_string(exp_claim)?;
        let matches = (|| -> Result<bool, CellError> {
            Ok(row.get::<String>(1)? == exp_contrib
                && row.get::<String>(2)? == exp_claim.source_scope
                && row.get::<String>(3)? == exp_claim.source_type.as_str()
                && row.get::<String>(4)? == exp_claim.source_key
                && row.get::<String>(5)? == exp_claim.role.as_str()
                && row.get::<Option<String>>(6)?.as_deref()
                    == exp_claim.target.as_ref().map(|t| t.object_type.as_str())
                && row.get::<Option<String>>(7)?.as_deref()
                    == exp_claim.target.as_ref().map(|t| t.key.as_str())
                && row.get::<String>(8)? == exp_claim.observation_id
                && u64::try_from(row.get::<i64>(9)?).ok() == Some(*exp_seq)
                && u64::try_from(row.get::<i64>(10)?).ok() == Some(*exp_ordinal)
                && row.get::<String>(11)? == exp_meta.source_version
                && row.get::<String>(12)? == exp_meta.version_kind.as_str()
                && row.get::<String>(13)? == exp_event_keys_json
                && row.get::<i64>(14)? == exp_active
                && row.get::<String>(15)? == exp_json)
        })();
        if !matches.unwrap_or(false) {
            return Ok(true);
        }
    }

    let expected = expected_dispute_resolutions(reader.conn, Some(reader), journal)?;
    let rows = reader.conn.query(
        &format!(
            "SELECT \"dispute_id\", \"decision\", \"actor\", \"reason\", \"commit_seq\", \"receipt_hash\" \
             FROM \"{DISPUTE_RESOLUTION}\" ORDER BY \"commit_seq\", \"dispute_id\""
        ),
        params![],
    )?;
    let stored: Result<Vec<_>, _> = rows
        .into_iter()
        .map(|row| crate::mapping_dispute_verify::decode_dispute_resolution_row(&SqlRow(row)))
        .collect();
    Ok(!stored.is_ok_and(|stored| stored == expected))
}

/// Decode every committed `norn.ObservedLinkClaim` from immutable
/// `_norn_fact_values` along with the exact set of superseded claim ids.
#[allow(
    clippy::type_complexity,
    reason = "internal frontier verification tuple"
)]
pub(crate) fn decode_claims_from_fact_values<E: SqlEngine>(
    conn: &E,
    reader: Option<&StoreReader<'_, E>>,
) -> Result<(Vec<(String, u64, u64, ObservedLinkClaim)>, BTreeSet<String>), CellError> {
    let rows = conn.query(
        &format!(
            "SELECT \"id\", \"commit_seq\", \"snapshot\" FROM \"{FACT_VALUES}\" \
             WHERE \"world\" = ?1 AND \"object_type\" = ?2 AND \"version\" = 1 \
             ORDER BY \"commit_seq\", \"rowid\""
        ),
        params![
            crate::MAIN_WORLD,
            norn_ir::mapping::OBSERVED_LINK_CLAIM_TYPE
        ],
    )?;
    let mut decoded = Vec::with_capacity(rows.len());
    let mut superseded_ids = BTreeSet::new();
    let mut last_commit_seq: Option<u64> = None;
    let mut ordinal: u64 = 0;
    for raw in rows {
        let row = SqlRow(raw);
        let id: String = row.get(0)?;
        let commit_seq = to_u64(row.get(1)?, "claim commit_seq")?;
        let snapshot_text: String = row.get(2)?;
        if last_commit_seq == Some(commit_seq) {
            ordinal = ordinal.saturating_add(1);
        } else {
            last_commit_seq = Some(commit_seq);
            ordinal = 0;
        }
        let snapshot_val = Value::from_json_text(&snapshot_text).map_err(|error| {
            CellError::Encoding(format!("invalid claim snapshot JSON for {id}: {error}"))
        })?;
        let snapshot: crate::history::FactSnapshot = norn_ir::runtime::decode(&snapshot_val)
            .map_err(|error| {
                CellError::Encoding(format!("invalid claim FactSnapshot for {id}: {error}"))
            })?;
        let Some(values) = snapshot.values else {
            continue;
        };
        // Verify canonical equality against immutable `_norn_fact_values` and
        // decode live exact Unicode spelling (for resealing) when `reader` is
        // available; fail closed if the immutable live claim is missing or tampered.
        let claim_values = if let Some(reader) = reader {
            let Some(live) = reader.object(
                crate::MAIN_WORLD,
                norn_ir::mapping::OBSERVED_LINK_CLAIM_TYPE,
                &id,
            )?
            else {
                return Err(CellError::LedgerCorrupt {
                    seq: commit_seq,
                    reason: format!("missing live claim {id} referenced by _norn_fact_values"),
                });
            };
            if crate::codec::canonical_json(&live.values)? != crate::codec::canonical_json(&values)?
            {
                return Err(CellError::LedgerCorrupt {
                    seq: commit_seq,
                    reason: format!("live claim {id} disagrees with _norn_fact_values"),
                });
            }
            live.values
        } else {
            values
        };
        let claim = parse_claim_from_values(&id, &claim_values)?;
        superseded_ids.extend(claim.supersedes.iter().cloned());
        decoded.push((id, commit_seq, ordinal, claim));
    }
    Ok((decoded, superseded_ids))
}

fn expected_dispute_resolutions<E: SqlEngine>(
    conn: &E,
    reader: Option<&StoreReader<'_, E>>,
    journal: &mut JournalPass,
) -> Result<Vec<DisputeResolutionRecord>, CellError> {
    let has_ledger = conn
        .query_optional(
            &format!("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = '{LEDGER}'"),
            params![],
            |row| row.get::<i64>(0),
        )?
        .is_some();
    if !has_ledger {
        return Ok(Vec::new());
    }
    let rows = conn.query(
        &format!(
            "SELECT l.\"commit_seq\", l.\"event\", r.\"receipt_hash\", r.\"receipt\" \
             FROM \"{LEDGER}\" l \
             LEFT JOIN \"{RECEIPT}\" r ON r.\"commit_seq\" = l.\"commit_seq\" \
             WHERE l.\"world\" = ?1 AND json_extract(l.\"event\", '$.op') = 'dispute_resolved' \
             ORDER BY l.\"commit_seq\", json_extract(l.\"event\", '$.disputeId')"
        ),
        params![crate::MAIN_WORLD],
    )?;
    let mut out = Vec::with_capacity(rows.len());
    for raw in rows {
        let row = SqlRow(raw);
        let commit_seq = to_u64(row.get(0)?, "dispute resolution commit_seq")?;
        let event_text: String = row.get(1)?;
        let receipt_hash: String = row.get(2)?;
        let receipt_text: String = row.get(3)?;
        let Some(record) = journal.get(conn, reader, commit_seq)? else {
            if journal.precedes_journal(conn, reader, commit_seq, true)? {
                continue;
            }
            return Err(CellError::LedgerCorrupt {
                seq: commit_seq,
                reason: "missing export journal record for dispute_resolved event".to_owned(),
            });
        };
        if record.storage_version.unwrap_or(1) < FRONTIER_STORAGE_VERSION {
            continue;
        }
        let event = Value::from_json_text(&event_text).map_err(|error| {
            CellError::Encoding(format!("invalid dispute_resolved ledger event: {error}"))
        })?;
        let body: crate::store::ReceiptBody = serde_json::from_str(&receipt_text)?;
        let corrupt = |reason: &str| CellError::LedgerCorrupt {
            seq: commit_seq,
            reason: format!("invalid governed dispute resolution: {reason}"),
        };
        let field = |name| {
            event
                .get(name)
                .and_then(Value::as_str)
                .ok_or_else(|| corrupt(name))
        };
        let dispute_id = field("disputeId")?;
        if !(dispute_id.starts_with("mapping-conflict:")
            || dispute_id.starts_with("mapping-identity:"))
            || !dispute_consumption_valid(conn, commit_seq, dispute_id, body.consumed.as_ref())?
        {
            return Err(corrupt("dispute id or consumption mismatch"));
        }
        let decision = field("decision")?;
        if !matches!(
            decision,
            "accept-first" | "accept-second-as-correction" | "reject"
        ) {
            return Err(corrupt("unknown decision"));
        }
        let resolution = DisputeResolutionRecord {
            dispute_id: dispute_id.to_owned(),
            decision: decision.to_owned(),
            actor: field("actor")?.to_owned(),
            reason: field("reason")?.to_owned(),
            commit_seq,
            receipt_hash,
        };
        if let Some(reader) = reader {
            reader.verify_dispute_resolution_against_export(&resolution, record)?;
            reader.verify_dispute_resolution_scope(&resolution, record)?;
        }
        out.push(resolution);
    }
    Ok(out)
}

pub(crate) fn rebuild<E: SqlEngine>(
    conn: &E,
    reader: Option<&StoreReader<'_, E>>,
    journal: &mut JournalPass,
) -> Result<(), CellError> {
    conn.execute(&format!("DELETE FROM \"{LINK_CLAIM_FRONTIER}\""), params![])?;
    conn.execute(&format!("DELETE FROM \"{DISPUTE_RESOLUTION}\""), params![])?;

    let (decoded, superseded_ids) = decode_claims_from_fact_values(conn, reader)?;
    for (id, commit_seq, ord, claim) in &decoded {
        let meta = claim_source_meta_cached(
            conn,
            reader,
            *commit_seq,
            Some(id),
            &claim.observation_id,
            true,
            journal,
        )?;
        let active = !superseded_ids.contains(id);
        insert_claim_row(conn, *commit_seq, *ord, id, claim, &meta, active)?;
    }
    for rec in expected_dispute_resolutions(conn, reader, journal)? {
        conn.execute(
            &format!(
                "INSERT INTO \"{DISPUTE_RESOLUTION}\" \
                 (\"dispute_id\", \"decision\", \"actor\", \"reason\", \"commit_seq\", \"receipt_hash\") \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)"
            ),
            params![
                rec.dispute_id,
                rec.decision,
                rec.actor,
                rec.reason,
                to_i64(rec.commit_seq, "dispute resolution commit_seq")?,
                rec.receipt_hash,
            ],
        )?;
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FrontierRevision {
    Exclusive,
    InTransaction,
    External(u64),
    Database((u64, u64)),
}

impl<E: SqlEngine> StoreReader<'_, E> {
    fn frontier_revision(&self) -> Result<FrontierRevision, CellError> {
        if self.conn.read_isolation() == ReadIsolation::ExclusiveSynchronous {
            return Ok(FrontierRevision::Exclusive);
        }
        if let Some(revision) = self.conn.external_data_version()? {
            return Ok(FrontierRevision::External(revision));
        }
        if let Some(revision) = self.conn.read_cache_revision()? {
            return Ok(FrontierRevision::Database(revision));
        }
        if self.source_disputes.is_in_transaction() || self.verified_receipts.is_in_transaction() {
            return Ok(FrontierRevision::InTransaction);
        }
        Err(CellError::ComputeRefused("object.snapshot_unavailable"))
    }

    fn ensure_frontier_consistent(&self, revision: FrontierRevision) -> Result<(), CellError> {
        self.check_live()?;
        let Some(scrub) = self.live_scrub else {
            return Ok(());
        };
        match revision {
            FrontierRevision::Exclusive => return Ok(()),
            FrontierRevision::External(dv) if scrub.borrow().frontier_checked_dv() == Some(dv) => {
                return Ok(());
            }
            FrontierRevision::InTransaction
            | FrontierRevision::External(_)
            | FrontierRevision::Database(_) => {}
        }
        if frontier_has_drift(self)? {
            return Err(CellError::LedgerCorrupt {
                seq: 0,
                reason: "link claim frontier drifted on open cell".to_owned(),
            });
        }
        if let FrontierRevision::External(dv) = revision
            && self.frontier_revision()? == revision
        {
            scrub.borrow_mut().set_frontier_checked_dv(dv);
        }
        Ok(())
    }

    pub(crate) fn read_frontier_consistent<T>(
        &self,
        mut query: impl FnMut() -> Result<T, CellError>,
    ) -> Result<T, CellError> {
        for _ in 0..4 {
            let before = self.frontier_revision()?;
            let result = self
                .ensure_frontier_consistent(before)
                .and_then(|()| query());
            if self.frontier_revision()? == before {
                return result;
            }
        }
        Err(CellError::SourceEvidenceChanged)
    }
}
