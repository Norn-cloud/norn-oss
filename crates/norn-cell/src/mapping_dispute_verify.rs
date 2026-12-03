//! Cryptographic authentication of `_norn_dispute_resolution` rows against
//! `_norn_receipt`, `_norn_ledger`, and `_norn_export_journal`.

use crate::engine::{SqlEngine, SqlRow, params};
use crate::{CellError, StoreReader};

impl<E: SqlEngine> StoreReader<'_, E> {
    /// OBS-DISPUTE-LOOKUP-1: cryptographically authenticate one
    /// `_norn_dispute_resolution` row against `_norn_receipt`, the hash-chained
    /// `_norn_ledger` span anchored to `receipt.body.ledger_head` (and the prior
    /// receipt's head), `dispute_consumption_valid`, and `_norn_export_journal`
    /// (receipt, storage version, and exact entries) before any live reader
    /// trusts it.
    pub(crate) fn verify_dispute_resolution_record(
        &self,
        rec: &crate::link_claim_frontier::DisputeResolutionRecord,
    ) -> Result<crate::export::ExportRecord, CellError> {
        let Some(record) = crate::export_journal::read_record(self.conn, rec.commit_seq)? else {
            return Err(CellError::LedgerCorrupt {
                seq: rec.commit_seq,
                reason: format!("missing export journal record for {}", rec.dispute_id),
            });
        };
        self.verify_dispute_resolution_against_export(rec, &record)?;
        Ok(record)
    }

    pub(crate) fn verify_dispute_resolution_against_export(
        &self,
        rec: &crate::link_claim_frontier::DisputeResolutionRecord,
        record: &crate::export::ExportRecord,
    ) -> Result<(), CellError> {
        let corrupt = |msg: &str| CellError::LedgerCorrupt {
            seq: rec.commit_seq,
            reason: format!(
                "unverified dispute resolution for {}: {msg}",
                rec.dispute_id
            ),
        };
        if !matches!(
            rec.decision.as_str(),
            "accept-first" | "accept-second-as-correction" | "reject"
        ) {
            return Err(corrupt("invalid decision"));
        }
        let Some(receipt) = self.receipt_at(rec.commit_seq)? else {
            return Err(corrupt("missing receipt"));
        };
        if receipt.hash != rec.receipt_hash
            || receipt.body.world != crate::MAIN_WORLD
            || !crate::link_claim_frontier::dispute_consumption_valid(
                self.conn,
                rec.commit_seq,
                &rec.dispute_id,
                receipt.body.consumed.as_ref(),
            )?
        {
            return Err(corrupt("receipt mismatch"));
        }
        let entries = self.authenticated_commit_entries(&receipt, &corrupt)?;
        if !entries
            .iter()
            .any(|entry| matches_dispute_resolution_event(&entry.event, rec))
        {
            return Err(corrupt("missing authenticated dispute_resolved event"));
        }
        if record.storage_version.unwrap_or(1)
            < crate::link_claim_frontier::FRONTIER_STORAGE_VERSION
            || record.receipt != receipt
            || record.entries != entries
        {
            return Err(corrupt("export journal mismatch"));
        }
        if receipt.body.consumed.is_none() {
            let Some(prev_i64) = self
                .conn
                .query_optional(
                    &format!(
                        "SELECT \"consumed_commit_seq\" FROM \"{}\" WHERE \"observation_id\" = ?1",
                        crate::system::INBOX
                    ),
                    params![&rec.dispute_id],
                    |row| row.get::<Option<i64>>(0),
                )?
                .flatten()
            else {
                return Err(corrupt(
                    "missing prior consumed_commit_seq for legacy resolution",
                ));
            };
            let prev_seq = u64::try_from(prev_i64)
                .map_err(|err| corrupt(&format!("negative prior consumed_commit_seq: {err}")))?;
            if prev_seq >= rec.commit_seq {
                return Err(corrupt(
                    "prior consumed_commit_seq not earlier than resolution",
                ));
            }
            self.authenticated_prior_consumed_observed(&rec.dispute_id, prev_seq)?;
        }
        Ok(())
    }

    /// Authenticate a `_norn_dispute_resolution` row and return the dispute's
    /// hash-authenticated `MappingBundle` bound to `_norn_export_journal`
    /// (`consumed_input`) and cryptographically rechecked against retained
    /// definitions — never trusting unverified `_norn_inbox` bytes.
    pub(crate) fn verified_dispute_resolution_bundle(
        &self,
        rec: &crate::link_claim_frontier::DisputeResolutionRecord,
    ) -> Result<crate::mapping_bundle::MappingBundle, CellError> {
        let corrupt = |msg: &str| CellError::LedgerCorrupt {
            seq: rec.commit_seq,
            reason: format!(
                "unverified dispute resolution for {}: {msg}",
                rec.dispute_id
            ),
        };
        let export = self.verify_dispute_resolution_record(rec)?;
        let observed_val = self.authenticated_dispute_observed(rec, &export, &corrupt)?;
        let observed: norn_kernel::Observed<norn_ir::RuntimeValue> =
            norn_ir::runtime::decode(&observed_val)
                .map_err(|err| corrupt(&format!("invalid dispute Observed: {err}")))?;
        if observed.id.0 != rec.dispute_id {
            return Err(corrupt("observed id mismatch"));
        }
        if rec.dispute_id.starts_with("mapping-conflict:") {
            let conflict: crate::mapping_conflict::MappingConflict =
                norn_ir::runtime::decode(&observed.input)
                    .map_err(|err| corrupt(&format!("invalid conflict evidence: {err}")))?;
            if rec.dispute_id != format!("mapping-conflict:{}", conflict.finding.id) {
                return Err(corrupt("conflict finding id mismatch"));
            }
            self.recheck_mapping_conflict(&conflict)
                .map_err(|err| corrupt(&format!("conflict evidence failed recheck: {err}")))?;
            Ok(conflict.incoming)
        } else if rec.dispute_id.starts_with("mapping-identity:") {
            let guard: crate::mapping_identity::IdentityEvidence =
                norn_ir::runtime::decode(&observed.input)
                    .map_err(|err| corrupt(&format!("invalid identity evidence: {err}")))?;
            self.recheck_identity_evidence(&guard, &rec.dispute_id)
                .map_err(|err| corrupt(&format!("identity evidence failed recheck: {err}")))?;
            Ok(guard.bundle)
        } else {
            Err(corrupt("unknown dispute observation prefix"))
        }
    }

    /// The scoped query uses these inbox bytes to find candidates. On a
    /// scrub, verify that a missing or edited row cannot hide a resolution.
    pub(crate) fn verify_dispute_resolution_scope(
        &self,
        rec: &crate::link_claim_frontier::DisputeResolutionRecord,
        export: &crate::export::ExportRecord,
    ) -> Result<(), CellError> {
        if rec.decision == "accept-first" {
            return Ok(());
        }
        let corrupt = |msg: &str| CellError::LedgerCorrupt {
            seq: rec.commit_seq,
            reason: format!("unverified resolution scope for {}: {msg}", rec.dispute_id),
        };
        let observed = self.authenticated_dispute_observed(rec, export, &corrupt)?;
        let inbox: Option<String> = self.conn.query_optional(
            &format!(
                "SELECT \"observed\" FROM \"{}\" WHERE \"observation_id\" = ?1",
                crate::system::INBOX
            ),
            params![&rec.dispute_id],
            |row| row.get(0),
        )?;
        let expected = crate::codec::canonical_json(&observed)?;
        if inbox.as_deref() != Some(expected.as_str()) {
            return Err(corrupt(
                "inbox disagrees with authenticated dispute evidence",
            ));
        }
        Ok(())
    }

    /// Resolve one exact event across definition pins, or one source record
    /// in a mapping and dataset. The frontier scrub authenticates the inbox
    /// fields before this query uses them to exclude unrelated resolutions.
    pub(crate) fn resolved_bundles_for_source(
        &self,
        keys: &[String; 5],
        scope: Option<&crate::mapping_bundle::MappingInput>,
    ) -> Result<Vec<crate::mapping_bundle::MappingBundle>, CellError> {
        let [connector, partition, source, source_id, event_id] = keys;
        let mapping = scope.map(|input| norn_ir::canonical::nfc(&input.mapping));
        let dataset = scope.map(|input| norn_ir::canonical::nfc(&input.dataset));
        self.read_frontier_consistent(|| {
            let rows = self.conn.query(
                &format!(
                    "WITH candidates AS ( \
                       SELECT r.*, json_extract(i.\"observed\", \
                         CASE WHEN r.\"dispute_id\" LIKE 'mapping-conflict:%' \
                              THEN '$.input.incoming' ELSE '$.input.bundle' END) AS evidence \
                       FROM \"{res}\" r JOIN \"{inbox}\" i ON i.\"observation_id\" = r.\"dispute_id\" \
                       WHERE r.\"decision\" IN ('accept-second-as-correction', 'reject') \
                     ) \
                     SELECT \"dispute_id\", \"decision\", \"actor\", \"reason\", \
                            \"commit_seq\", \"receipt_hash\" FROM candidates \
                     WHERE json_extract(evidence, '$.input.connectorInstance') = ?1 \
                       AND json_extract(evidence, '$.input.partition') = ?2 \
                       AND json_extract(evidence, '$.raw.source') = ?3 \
                       AND json_extract(evidence, '$.raw.source_id') = ?4 \
                       AND ((?6 IS NULL AND json_extract(evidence, '$.raw.event_id') = ?5) \
                         OR (\"decision\" = 'accept-second-as-correction' \
                             AND json_extract(evidence, '$.input.mapping') = ?6 \
                             AND json_extract(evidence, '$.input.dataset') = ?7)) \
                     ORDER BY \"commit_seq\", \"dispute_id\"",
                    res = crate::link_claim_frontier::DISPUTE_RESOLUTION,
                    inbox = crate::system::INBOX,
                ),
                params![connector, partition, source, source_id, event_id, mapping.as_deref(), dataset.as_deref()],
            )?;
            rows.into_iter()
                .map(|row| self.verified_dispute_resolution_bundle(&decode_dispute_resolution_row(&SqlRow(row))?))
                .collect()
        })
    }

    fn authenticated_dispute_observed(
        &self,
        rec: &crate::link_claim_frontier::DisputeResolutionRecord,
        export: &crate::export::ExportRecord,
        corrupt: &dyn Fn(&str) -> CellError,
    ) -> Result<norn_ir::RuntimeValue, CellError> {
        if export.receipt.body.consumed.is_some() {
            let Some(consumed_val) = export.consumed_input.as_ref() else {
                return Err(corrupt("missing consumed_input in export journal"));
            };
            let crate::export_journal::ConsumedInput::Observation {
                observation_id,
                observed,
                ..
            } = crate::export_journal::decode_observation_input(consumed_val)
                .map_err(|err| corrupt(&format!("invalid consumed input: {err}")))?
            else {
                return Err(corrupt("resolution consumed non-observation input"));
            };
            if observation_id != rec.dispute_id {
                return Err(corrupt("consumed observation id mismatch"));
            }
            return Ok(observed);
        }
        // Legacy pre-v13 generically-consumed dispute resolved at v13 without
        // re-consuming: require the prior consuming commit's export journal
        // record and its hash-verified `consumed_input` (never trust raw
        // `_norn_inbox.observed` bytes).
        let Some(consumed_seq) = self.conn.query_optional(
            &format!(
                "SELECT \"consumed_commit_seq\" FROM \"{}\" WHERE \"observation_id\" = ?1",
                crate::system::INBOX
            ),
            params![&rec.dispute_id],
            |row| row.get::<Option<i64>>(0),
        )?
        else {
            return Err(corrupt("missing legacy dispute inbox row"));
        };
        let Some(prev_i64) = consumed_seq else {
            return Err(corrupt(
                "unconsumed dispute resolution lacks consumed_input",
            ));
        };
        let prev_seq = u64::try_from(prev_i64)
            .map_err(|err| corrupt(&format!("negative prior consumed_commit_seq: {err}")))?;
        self.authenticated_prior_consumed_observed(&rec.dispute_id, prev_seq)
    }

    /// Read and authenticate every ledger entry in `receipt`'s exact event span
    /// against both the prior receipt's head (or genesis) and `receipt.body.ledger_head`.
    fn authenticated_commit_entries(
        &self,
        receipt: &crate::store::Receipt,
        corrupt: &dyn Fn(&str) -> CellError,
    ) -> Result<Vec<crate::read::LedgerEntry>, CellError> {
        let mut expected_prev = if receipt.body.commit_seq == 1 {
            if receipt.body.first_event_seq != 1 {
                return Err(corrupt("first commit does not start at seq 1"));
            }
            crate::system::GENESIS_HASH.to_owned()
        } else {
            let Some(prev) = self.receipt_at(receipt.body.commit_seq.saturating_sub(1))? else {
                return Err(corrupt("missing prior receipt"));
            };
            if prev.body.first_event_seq.checked_add(prev.body.event_count)
                != Some(receipt.body.first_event_seq)
            {
                return Err(corrupt("receipt event span does not chain"));
            }
            prev.body.ledger_head
        };
        let end = receipt
            .body
            .first_event_seq
            .checked_add(receipt.body.event_count)
            .ok_or_else(|| corrupt("event span overflow"))?;
        let first_i64 = crate::read::to_i64(receipt.body.first_event_seq, "first_event_seq")?;
        let end_i64 = crate::read::to_i64(end, "end_event_seq")?;
        let rows = self.conn.query(
            &format!(
                "SELECT \"seq\", \"commit_seq\", \"world\", \"event\", \"prev_hash\", \"hash\" \
                 FROM \"{}\" WHERE \"seq\" >= ?1 AND \"seq\" < ?2 ORDER BY \"seq\"",
                crate::system::LEDGER
            ),
            params![first_i64, end_i64],
        )?;
        if u64::try_from(rows.len()).ok() != Some(receipt.body.event_count) {
            return Err(corrupt("ledger event count disagrees with receipt"));
        }
        let mut out = Vec::with_capacity(rows.len());
        let mut expected_seq = receipt.body.first_event_seq;
        for raw in rows {
            let row = crate::engine::SqlRow(raw);
            let seq = crate::read::to_u64(row.get(0)?, "seq")?;
            let commit_seq = crate::read::to_u64(row.get(1)?, "commit_seq")?;
            let world: String = row.get(2)?;
            let event_raw: String = row.get(3)?;
            let prev_hash: String = row.get(4)?;
            let hash: String = row.get(5)?;
            if seq != expected_seq
                || commit_seq != receipt.body.commit_seq
                || world != receipt.body.world
                || prev_hash != expected_prev
            {
                return Err(corrupt("ledger chain mismatch"));
            }
            let event = crate::payload_storage::decode_event(self.conn, seq, &world, &event_raw)?;
            if crate::read::entry_hash_with_pin(
                seq,
                commit_seq,
                &world,
                &event,
                &prev_hash,
                receipt.body.fork_pin.as_ref(),
            )? != hash
            {
                return Err(corrupt("ledger entry hash mismatch"));
            }
            expected_prev.clone_from(&hash);
            expected_seq = expected_seq
                .checked_add(1)
                .ok_or_else(|| corrupt("seq overflow"))?;
            out.push(crate::read::LedgerEntry {
                seq,
                commit_seq,
                world,
                event,
                prev_hash,
                hash,
                fork_pin: receipt.body.fork_pin.clone(),
            });
        }
        if expected_prev != receipt.body.ledger_head {
            return Err(corrupt("ledger head disagrees with receipt"));
        }
        Ok(out)
    }

    /// Look up and authenticate the single `_norn_dispute_resolution` row for
    /// `dispute_id`, returning its verified commit sequence (filtered by
    /// optional `max_seq`).
    pub(crate) fn verified_dispute_resolution_seq(
        &self,
        dispute_id: &str,
        max_seq: Option<i64>,
    ) -> Result<Option<u64>, CellError> {
        let Some(rec) = self.conn.query_optional(
            &format!(
                "SELECT \"dispute_id\", \"decision\", \"actor\", \"reason\", \"commit_seq\", \"receipt_hash\" \
                 FROM \"{}\" WHERE \"dispute_id\" = ?1",
                crate::link_claim_frontier::DISPUTE_RESOLUTION
            ),
            params![dispute_id],
            decode_dispute_resolution_row,
        )?
        else {
            self.ensure_no_missing_dispute_resolution(dispute_id)?;
            return Ok(None);
        };
        self.verify_dispute_resolution_record(&rec)?;
        if let Some(f) = max_seq
            && (f < 0 || rec.commit_seq > u64::try_from(f).unwrap_or(0))
        {
            return Ok(None);
        }
        Ok(Some(rec.commit_seq))
    }

    /// Fail closed if `_norn_ledger` already records a v13+ governed
    /// `dispute_resolved` event for `dispute_id` whose `_norn_dispute_resolution`
    /// index row disappeared while the cell was open.
    pub(crate) fn ensure_no_missing_dispute_resolution(
        &self,
        dispute_id: &str,
    ) -> Result<(), CellError> {
        let rows = self.conn.query(
            &format!(
                "SELECT \"commit_seq\" FROM \"{}\" \
                 WHERE \"world\" = ?1 \
                   AND json_extract(\"event\", '$.op') = 'dispute_resolved' \
                   AND json_extract(\"event\", '$.disputeId') = ?2",
                crate::system::LEDGER
            ),
            params![crate::MAIN_WORLD, dispute_id],
        )?;
        if rows.is_empty() {
            return Ok(());
        }
        let mut journal = crate::link_claim_frontier_verify::JournalPass::new(self.conn)?;
        for raw in rows {
            let seq_i64: i64 = crate::engine::SqlRow(raw).get(0)?;
            let commit_seq = u64::try_from(seq_i64).map_err(|err| CellError::LedgerCorrupt {
                seq: 0,
                reason: format!("invalid ledger commit_seq for {dispute_id}: {err}"),
            })?;
            let is_pre_v13 = match journal.get(self.conn, Some(self), commit_seq)? {
                Some(rec) => {
                    rec.storage_version.unwrap_or(1)
                        < crate::link_claim_frontier::FRONTIER_STORAGE_VERSION
                }
                None => journal.precedes_journal(self.conn, Some(self), commit_seq, true)?,
            };
            if !is_pre_v13 {
                return Err(CellError::LedgerCorrupt {
                    seq: commit_seq,
                    reason: format!(
                        "missing _norn_dispute_resolution index row for resolved dispute {dispute_id}"
                    ),
                });
            }
        }
        Ok(())
    }

    /// Whether `commit_seq` is a verified dispute-resolution commit (failing
    /// closed with `LedgerCorrupt` if any indexed row at `commit_seq` is forged).
    pub(crate) fn commit_is_verified_dispute_resolution(
        &self,
        commit_seq: i64,
    ) -> Result<bool, CellError> {
        let rows = self.conn.query(
            &format!(
                "SELECT \"dispute_id\", \"decision\", \"actor\", \"reason\", \"commit_seq\", \"receipt_hash\" \
                 FROM \"{}\" WHERE \"commit_seq\" = ?1",
                crate::link_claim_frontier::DISPUTE_RESOLUTION
            ),
            params![commit_seq],
        )?;
        let found = !rows.is_empty();
        for raw in rows {
            let rec = decode_dispute_resolution_row(&crate::engine::SqlRow(raw))?;
            self.verify_dispute_resolution_record(&rec)?;
        }
        Ok(found)
    }
}

pub(crate) fn decode_dispute_resolution_row(
    row: &crate::engine::SqlRow,
) -> Result<crate::link_claim_frontier::DisputeResolutionRecord, CellError> {
    let dispute_id: String = row.get(0)?;
    let decision: String = row.get(1)?;
    let actor: String = row.get(2)?;
    let reason: String = row.get(3)?;
    let seq_i64: i64 = row.get(4)?;
    let receipt_hash: String = row.get(5)?;
    let Ok(commit_seq) = u64::try_from(seq_i64) else {
        return Err(CellError::LedgerCorrupt {
            seq: 0,
            reason: format!("unverified dispute resolution for {dispute_id}: negative commit_seq"),
        });
    };
    Ok(crate::link_claim_frontier::DisputeResolutionRecord {
        dispute_id,
        decision,
        actor,
        reason,
        commit_seq,
        receipt_hash,
    })
}

fn matches_dispute_resolution_event(
    event: &norn_ir::RuntimeValue,
    rec: &crate::link_claim_frontier::DisputeResolutionRecord,
) -> bool {
    event.get("op").and_then(norn_ir::RuntimeValue::as_str) == Some("dispute_resolved")
        && event
            .get("disputeId")
            .and_then(norn_ir::RuntimeValue::as_str)
            == Some(rec.dispute_id.as_str())
        && event
            .get("decision")
            .and_then(norn_ir::RuntimeValue::as_str)
            == Some(rec.decision.as_str())
        && event.get("actor").and_then(norn_ir::RuntimeValue::as_str) == Some(rec.actor.as_str())
        && event.get("reason").and_then(norn_ir::RuntimeValue::as_str) == Some(rec.reason.as_str())
}

/// Record governed dispute resolutions for a committed v13+ main-world batch.
pub(crate) fn record_commit_dispute_resolutions<E: SqlEngine>(
    conn: &E,
    batch: &crate::store::CommitBatch,
    commit_seq: u64,
    receipt_hash: &str,
    storage_version: Option<u32>,
    allow_dispute_resolution: bool,
    entries: &[crate::read::LedgerEntry],
) -> Result<(), CellError> {
    if batch.world == crate::MAIN_WORLD
        && storage_version
            .is_some_and(|v| v >= crate::link_claim_frontier::FRONTIER_STORAGE_VERSION)
    {
        crate::link_claim_frontier::record_dispute_resolutions_in_tx(
            conn,
            commit_seq,
            receipt_hash,
            batch.consumes.as_ref(),
            allow_dispute_resolution,
            entries,
        )?;
    }
    Ok(())
}

impl<E: SqlEngine> StoreReader<'_, E> {
    /// Every recorded `mapping.dispute.resolve` decision.
    ///
    /// # Errors
    /// Store query failures or unverified resolution index rows.
    pub fn dispute_resolutions(
        &self,
    ) -> Result<Vec<crate::link_claim_frontier::DisputeResolutionRecord>, CellError> {
        self.check_live()?;
        let rows = self.conn.query(
            &format!(
                "SELECT \"dispute_id\", \"decision\", \"actor\", \"reason\", \"commit_seq\", \"receipt_hash\" \
                 FROM \"{}\" ORDER BY \"commit_seq\", \"dispute_id\"",
                crate::link_claim_frontier::DISPUTE_RESOLUTION
            ),
            params![],
        )?;
        rows.into_iter()
            .map(|raw| {
                let rec = decode_dispute_resolution_row(&SqlRow(raw))?;
                self.verify_dispute_resolution_record(&rec)?;
                Ok(rec)
            })
            .collect()
    }
}

pub(crate) fn has_newer_landed_correction<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    bundle: &crate::mapping_bundle::MappingBundle,
    source: &str,
    source_id: &str,
    incoming_version: &norn_ir::SourceVersion,
    deletes_only: bool,
) -> Result<bool, CellError> {
    use crate::mapping_delete::{bundle_is_delete, landed_bundle_is_newer};

    let keys = crate::mapping_identity::keys(&bundle.raw, &bundle.input)?
        .map(|key| norn_ir::canonical::nfc(&key));
    for landed in reader.resolved_bundles_for_source(&keys, Some(&bundle.input))? {
        if landed.input.mapping == bundle.input.mapping
            && landed.input.dataset == bundle.input.dataset
            && landed.input.connector_instance == bundle.input.connector_instance
            && landed.input.partition == bundle.input.partition
            && landed
                .raw
                .get("source")
                .and_then(norn_ir::RuntimeValue::as_str)
                == Some(source)
            && landed
                .raw
                .get("source_id")
                .and_then(norn_ir::RuntimeValue::as_str)
                == Some(source_id)
            && (!deletes_only || bundle_is_delete(&landed))
            && landed_bundle_is_newer(reader, &landed, incoming_version)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}
