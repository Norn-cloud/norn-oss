//! OBS-EVIDENCE-1: durable finding identity and explicit authoritative population filtering.
use crate::{
    CellError, CommitBatch, HostReader, ObjectRecord,
    engine::{SqlEngine, SqlRow, SqlValue, params},
    history::{FactSnapshot, decode_snapshot, fact_receipt_matches, unproven_snapshot},
    read::{
        EVIDENCE_ROW_BYTES, answered_prefix, batch_binding, decode_receipts,
        evidence_budget_binding, read_batched, to_i64, to_u64,
    },
    system::{FACT_VALUES, LEDGER, RECEIPT},
};
use norn_ir::{DataQualityFinding, DataQualityFindingStatus, ObjectTypeName, RuntimeValue};
use norn_kernel::{FactKey, TypeCatalog};
use std::collections::{BTreeMap, BTreeSet};

mod inbox_batch;

const FINDING_PAGE: usize = 64;

/// Largest receipt row (every fetched column, plus `EVIDENCE_ROW_BYTES`) one
/// quarantine batch prefetches; a record written by a larger one is proven by
/// the point read under that read's own limits.
const RECEIPT_PREFETCH_BYTES: usize = 16 * 1024;

/// [`RECEIPT_PREFETCH_BYTES`]; a test may lower it to force point reads.
fn receipt_prefetch_bytes() -> usize {
    #[cfg(test)]
    if let Some(bytes) = crate::test_door::batch_budgets().receipt_prefetch_bytes {
        return bytes;
    }
    RECEIPT_PREFETCH_BYTES
}

/// One statement that sizes and reads the candidates' fact evidence (`?1`
/// world, `?2` binding, `?3` evidence budget), so sizing and fetch share one
/// snapshot. `facts`, `prefetched`, `charged` and `fitting` hold only keys and
/// `octet_length`s, over the same joins the fetch runs. Each returned row is
/// charged [`EVIDENCE_ROW_BYTES`] plus the `octet_length` of every column it
/// returns, integer columns included, as the tables are not STRICT: a fact row
/// its position, snapshot, hash, commit seq and one byte for its 0/1 findings
/// flag; a prefetched receipt row its six columns (its NULL tag is 0), once, at
/// the first position that names it, as the fetch returns it once. Only
/// candidates in the longest prefix whose running total fits the budget
/// return rows; the rest return none, and their receipts are not fetched. A
/// fact row probes the same finding subject index as `review_findings_at`; a
/// hit still goes through the bounded authenticated recovery path. Starts
/// with SELECT so exclusive engines recognize a read-only statement.
fn quarantine_evidence_sql(prefetch: usize) -> String {
    let receipt_bytes = "octet_length(r.commit_seq) + octet_length(r.receipt)
        + octet_length(r.receipt_hash) + COALESCE(octet_length(r.world), 0)
        + COALESCE(octet_length(r.idempotency_key), 0) + COALESCE(octet_length(r.request_hash), 0)";
    let fact_join = format!(
        "LEFT JOIN {FACT_VALUES} AS f ON f.world = ?1 AND f.root_type = q.root AND f.id = q.id
            AND f.version = q.version"
    );
    format!(
        "SELECT * FROM (WITH requested AS (
            SELECT key AS position, json_extract(value, '$[0]') AS root,
                json_extract(value, '$[1]') AS id, json_extract(value, '$[2]') AS version,
                json_extract(value, '$[3]') AS lineage FROM json_each(?2)
        ), facts AS (
            SELECT q.position, f.commit_seq, {EVIDENCE_ROW_BYTES} + 1 + octet_length(q.position)
                + COALESCE(octet_length(f.snapshot), 0) + COALESCE(octet_length(f.hash), 0)
                + COALESCE(octet_length(f.commit_seq), 0) AS bytes
            FROM requested AS q {fact_join}
        ), firsts AS (
            SELECT commit_seq, MIN(position) AS first FROM facts WHERE commit_seq > 0
            GROUP BY commit_seq
        ), prefetched AS (
            SELECT commit_seq, first, bytes FROM (
                SELECT c.commit_seq, c.first, {EVIDENCE_ROW_BYTES} + {receipt_bytes} AS bytes
                FROM firsts AS c JOIN {RECEIPT} AS r ON r.commit_seq = c.commit_seq
            ) WHERE bytes <= {prefetch}
        ), charged AS (
            SELECT position, SUM(bytes) AS bytes FROM (
                SELECT position, bytes FROM facts
                UNION ALL SELECT first AS position, bytes FROM prefetched
            ) GROUP BY position
        ), fitting AS (
            SELECT position FROM (
                SELECT position, SUM(bytes) OVER (ORDER BY position) <= ?3 AS fits FROM charged
            ) WHERE fits
        )
        SELECT q.position, f.snapshot, f.hash, f.commit_seq, EXISTS (
            SELECT 1 FROM {LEDGER}
            WHERE world = ?1 AND (event_kind & 1) != 0
            AND json_extract(event, '$.fact.subjects[0].objectType') IN (SELECT value FROM json_each(q.lineage))
            AND json_extract(event, '$.fact.subjects[0].key') = q.id AND seq > 0
        ), NULL, NULL
        FROM requested AS q JOIN fitting AS z ON z.position = q.position {fact_join}
        UNION ALL
        SELECT NULL, r.commit_seq, r.world, r.idempotency_key, r.request_hash, r.receipt, r.receipt_hash
        FROM prefetched AS p JOIN fitting AS z ON z.position = p.first
        JOIN {RECEIPT} AS r ON r.commit_seq = p.commit_seq)"
    )
}

/// A candidate's proven-receipt evidence: its snapshot, the definitions
/// version that wrote it, and whether findings name it.
type QuarantineEvidence = (FactSnapshot, u64, bool);

/// One authoritative page with explicit excluded-row accounting.
#[derive(Debug)]
pub struct AuthoritativePage {
    /// Eligible source records, subject to the caller's access policy.
    pub records: Vec<ObjectRecord>,
    /// Quarantined candidates excluded from this raw page.
    pub quarantine_count: usize,
    /// Last scanned raw identity; use this cursor even for an empty eligible page.
    pub scanned_through: Option<String>,
}

impl<E: SqlEngine> HostReader<'_, E> {
    /// QUERY-ENGINE-1: receipt subjects are invalidation hints, never finding authority.
    /// The shared record read rechecks findings using the same first-subject lookup.
    pub(crate) fn question_finding_keys(
        &self,
        receipt: &crate::Receipt,
    ) -> Result<BTreeSet<String>, CellError> {
        let mut keys = BTreeSet::new();
        if receipt.body.event_count == 0 {
            return Ok(keys);
        }
        let start_seq = to_i64(receipt.body.first_event_seq, "finding first seq")?;
        let end_seq = to_i64(
            receipt
                .body
                .first_event_seq
                .saturating_add(receipt.body.event_count),
            "finding end seq",
        )?;
        let rows = self.conn.query(
            &format!("SELECT json_extract(event, '$.fact.subjects[0].key') FROM {LEDGER} WHERE seq >= ?1 AND seq < ?2 AND commit_seq = ?3 AND world = ?4 AND (\"event_kind\" & 1) != 0 ORDER BY seq"),
            params![start_seq, end_seq, to_i64(receipt.body.commit_seq, "finding receipt")?, &receipt.body.world],
        )?;
        for mut row in rows {
            if let Some(SqlValue::Text(key)) = row.pop() {
                keys.insert(key);
            }
        }
        Ok(keys)
    }

    /// OBS-EVIDENCE-1: quarantine is any open integrity finding under its retained model.
    ///
    /// # Errors
    /// Missing/corrupt historical definitions or unsupported recovery evaluation.
    pub fn observation_is_quarantined(
        &self,
        world: &str,
        record: &ObjectRecord,
    ) -> Result<bool, CellError> {
        if self.source_dispute_at(world, &record.object_type, &record.id)? {
            return Ok(true);
        }
        Ok(findings_quarantine(&self.review_findings(
            world,
            &record.object_type,
            &record.id,
        )?))
    }

    /// Quarantine flags in input order for concrete records read in the same
    /// snapshot. The caller must confirm that snapshot after this read.
    ///
    /// # Errors
    /// As for the single-record quarantine read.
    pub fn observations_quarantined_batch(
        &self,
        world: &str,
        records: &[&ObjectRecord],
    ) -> Result<Vec<bool>, CellError> {
        if world != crate::MAIN_WORLD {
            return records
                .iter()
                .map(|record| self.observation_is_quarantined(world, record))
                .collect();
        }
        read_batched(
            records,
            &mut |chunk| self.main_quarantine_chunk(chunk),
            &mut |record| self.observation_is_quarantined(world, record),
        )
    }

    fn main_quarantine_chunk(
        &self,
        records: &[&ObjectRecord],
    ) -> Result<Option<Vec<bool>>, CellError> {
        let roots = records
            .iter()
            .map(|row| self.root_type(&row.object_type))
            .collect::<Result<Vec<_>, _>>()?;
        let mut flags = self.with_source_dispute_index(|index| {
            records
                .iter()
                .zip(&roots)
                .map(|(row, root)| {
                    index
                        .subjects
                        .get(*root)
                        .is_some_and(|by_key| by_key.contains_key(row.id.as_str()))
                })
                .collect::<Vec<_>>()
        })?;
        let candidates = records
            .iter()
            .zip(roots)
            .zip(&flags)
            .filter_map(|((&row, root), &held)| (!held).then_some((row, root)))
            .collect::<Vec<_>>();
        if candidates.is_empty() {
            return Ok(Some(flags));
        }
        self.check_history("observation quality findings")?;
        let Some(facts) = self.quarantine_evidence(&candidates, receipt_prefetch_bytes())? else {
            return Ok(None);
        };
        let active = self.active_definitions_version()?.unwrap_or(0);
        let mut installed_hash = None;
        let mut facts = facts.into_iter();
        let mut answered = records.len();
        for (index, (row, held)) in records.iter().zip(&mut flags).enumerate() {
            if *held {
                continue;
            }
            let Some(evidence) = facts.next() else {
                answered = index;
                break;
            };
            let Some((snapshot, first, has_findings)) = evidence else {
                #[cfg(test)]
                crate::test_door::note_receipt_point_read();
                *held = self.observation_is_quarantined(crate::MAIN_WORLD, row)?;
                continue;
            };
            if !self.proves_snapshot(&snapshot, first, active, &mut installed_hash, row)? {
                return Err(CellError::UnprovenCorrection);
            }
            if has_findings {
                *held = findings_quarantine(&self.review_findings_at(
                    crate::MAIN_WORLD,
                    &row.object_type,
                    &row.id,
                    Some(row),
                    None,
                )?);
            }
        }
        flags.truncate(answered);
        Ok(Some(flags))
    }

    /// For the longest prefix of `candidates` whose evidence fits the budget,
    /// each one's snapshot, the definitions version that wrote it and whether
    /// findings name it; `None` for one whose receipt exceeds
    /// `RECEIPT_PREFETCH_BYTES`. `None` in all when the binding is too large.
    fn quarantine_evidence(
        &self,
        candidates: &[(&ObjectRecord, &str)],
        receipt_prefetch: usize,
    ) -> Result<Option<Vec<Option<QuarantineEvidence>>>, CellError> {
        let keys = candidates
            .iter()
            .map(|(row, root)| {
                Ok((
                    root,
                    &row.id,
                    to_i64(row.version, "fact version")?,
                    self.finding_subject_types(&row.object_type, Some(row)),
                ))
            })
            .collect::<Result<Vec<_>, CellError>>()?;
        let Some(binding) = batch_binding(&keys)? else {
            return Ok(None);
        };
        let rows = self.conn.query(
            &quarantine_evidence_sql(receipt_prefetch),
            params![crate::MAIN_WORLD, binding, evidence_budget_binding()],
        )?;
        #[cfg(test)]
        crate::test_door::note_statement(&rows);
        let mut facts = BTreeMap::new();
        let mut receipt_rows = Vec::new();
        for values in rows {
            let mut row = SqlRow(values);
            if let Some(position) = row.get::<Option<i64>>(0)? {
                if facts
                    .insert(to_u64(position, "record position")?, row)
                    .is_some()
                {
                    return Err(unproven_snapshot());
                }
            } else {
                let _tag = row.0.remove(0);
                receipt_rows.push(row.0);
            }
        }
        let receipts: BTreeMap<_, _> = decode_receipts(receipt_rows)?
            .into_iter()
            .map(|receipt| (receipt.body.commit_seq, receipt))
            .collect();
        answered_prefix(facts, candidates.len())?
            .iter()
            .zip(candidates)
            .map(|(row, (record, root))| candidate_evidence(record, root, row, &receipts))
            .collect::<Result<Vec<_>, CellError>>()
            .map(Some)
    }

    /// Authoritative projection selection excludes quarantined observations.
    /// Raw `object` reads preserve source truth; callers still enforce visibility/scope.
    ///
    /// # Errors
    /// Raw read failure or unresolved/unsupported governing-law evaluation.
    pub fn authoritative_object(
        &self,
        world: &str,
        object_type: &str,
        key: &str,
    ) -> Result<Option<ObjectRecord>, CellError> {
        if world != crate::MAIN_WORLD {
            self.source_dispute_at(world, object_type, key)?;
        }
        let Some(record) = self.object(world, object_type, key)? else {
            return Ok(None);
        };
        Ok((!self.observation_is_quarantined(world, &record)?).then_some(record))
    }

    /// OBS-EVIDENCE-1: filter one bounded raw page for authoritative aggregates.
    /// The raw cursor advances even when every candidate is quarantined.
    ///
    /// # Errors
    /// Raw read failure or incomplete governing-law evaluation.
    pub fn authoritative_page(
        &self,
        world: &str,
        object_type: &str,
        after: Option<&str>,
        limit: usize,
    ) -> Result<AuthoritativePage, CellError> {
        let raw = self.list_after(world, object_type, after, limit)?;
        let mut page = AuthoritativePage {
            records: Vec::new(),
            quarantine_count: 0,
            scanned_through: raw.last().map(|record| record.id.clone()),
        };
        for record in raw {
            if self.observation_is_quarantined(world, &record)? {
                page.quarantine_count = page
                    .quarantine_count
                    .checked_add(1)
                    .ok_or(CellError::OutOfRange("quarantine count"))?;
            } else {
                page.records.push(record);
            }
        }
        Ok(page)
    }

    /// Quality-review projection folds recovery over immutable finding and correction history.
    /// The original persisted finding remains unchanged.
    ///
    /// # Errors
    /// Failed proof lookup or unsupported laws.
    pub fn observation_findings(
        &self,
        world: &str,
        object_type: &str,
        key: &str,
    ) -> Result<Vec<DataQualityFinding>, CellError> {
        if world != crate::MAIN_WORLD {
            self.source_dispute_at(world, object_type, key)?;
        }
        let mut findings: Vec<_> = self
            .review_findings(world, object_type, key)?
            .into_iter()
            .map(|(finding, _)| finding)
            .collect();
        if world == crate::MAIN_WORLD {
            findings.extend(self.source_conflict_findings(object_type, key)?);
            findings.extend(self.identity_findings(object_type, key)?);
            findings.extend(self.held_link_findings(object_type, key)?);
        }
        Ok(findings)
    }

    /// DATA-QUARANTINE: resolve live exclusion pins for `record`.
    pub(crate) fn question_findings(
        &self,
        world: &str,
        record: &ObjectRecord,
    ) -> Result<Vec<DataQualityFinding>, CellError> {
        self.question_findings_inner(world, record, None)
    }

    /// DATA-QUARANTINE / ASOF-KNOWLEDGE-1: resolve exclusion pins at a specific
    /// knowledge frontier. The caller must supply a receipt-authenticated
    /// record at `frontier`; linked governing-law recovery fails closed rather
    /// than reading live links.
    pub(crate) fn question_findings_at_cutoff(
        &self,
        world: &str,
        record: &ObjectRecord,
        frontier: u64,
    ) -> Result<Vec<DataQualityFinding>, CellError> {
        self.question_findings_inner(world, record, Some(frontier))
    }

    fn question_findings_inner(
        &self,
        world: &str,
        record: &ObjectRecord,
        frontier: Option<u64>,
    ) -> Result<Vec<DataQualityFinding>, CellError> {
        let mut findings: Vec<_> = self
            .review_findings_at(
                world,
                &record.object_type,
                &record.id,
                Some(record),
                frontier,
            )?
            .into_iter()
            .filter_map(|(finding, quarantines)| {
                (quarantines && finding.status == DataQualityFindingStatus::Open).then_some(finding)
            })
            .collect();
        self.source_dispute_at(world, &record.object_type, &record.id)?;
        if world == crate::MAIN_WORLD {
            let mut source = self.source_conflict_findings(&record.object_type, &record.id)?;
            source.extend(self.identity_findings(&record.object_type, &record.id)?);
            if frontier.is_some() && !source.is_empty() {
                return Err(CellError::ComputeRefused(
                    "core.world.source_dispute_unqualified",
                ));
            }
            findings.extend(source);
        }
        findings.retain(|f| f.status == DataQualityFindingStatus::Open);
        findings.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(findings)
    }

    /// Whether the authenticated snapshot of `current`'s version, replayed
    /// through every intervening authenticated definitions install to the
    /// active schema, produces the exact row `current` as read today.
    ///
    /// Replays `materialize_historical_values` step by step from the emitting
    /// receipt's `definitions_version` through the active definitions version
    /// (the same authenticated projection `verify_modified_before` uses), so
    /// every column has one exact expected value: no union of historical and
    /// active defaults, and no blanket null exemption for newly added columns.
    fn proves(
        &self,
        world: &str,
        object_type: &str,
        key: &str,
        current: &ObjectRecord,
    ) -> Result<bool, CellError> {
        let evidence = self.fact_version_evidence(world, object_type, key, current.version)?;
        self.proves_snapshot(
            evidence.snapshot(),
            evidence.receipt().body.definitions_version,
            self.active_definitions_version()?.unwrap_or(0),
            &mut None,
            current,
        )
    }

    fn proves_snapshot(
        &self,
        snapshot: &FactSnapshot,
        first: u64,
        last: u64,
        installed_hash: &mut Option<String>,
        current: &ObjectRecord,
    ) -> Result<bool, CellError> {
        if (
            &snapshot.object_type,
            &snapshot.key,
            &snapshot.scope,
            snapshot.version,
        ) != (
            &current.object_type,
            &current.id,
            &current.scope,
            current.version,
        ) {
            return Ok(false);
        }
        let Some(values) = snapshot.values.as_ref() else {
            return Ok(false);
        };
        if first > last {
            return Ok(false);
        }
        if first == last {
            if first != 0 {
                if installed_hash.is_none() {
                    *installed_hash = self.installed_definition_model_hash(first)?;
                }
                if installed_hash.as_deref() != Some(snapshot.model_hash.as_str()) {
                    return Ok(false);
                }
            }
            return Ok(
                snapshot.model_hash == self.model().model_hash() && values == &current.values
            );
        }
        if first != 0 && self.retained_definition_model(first)?.model_hash() != snapshot.model_hash
        {
            return Ok(false);
        }
        let mut materialized = values.clone();
        let object_type_name = ObjectTypeName(snapshot.object_type.clone());
        let mut previous_hash = snapshot.model_hash.clone();
        for version in first.saturating_add(1)..=last {
            let model = self.retained_definition_model(version)?;
            if version == last && model.model_hash() != self.model().model_hash() {
                return Ok(false);
            }
            if model.model_hash() == previous_hash {
                continue;
            }
            materialized = crate::history::materialize_historical_values(
                &model,
                &object_type_name,
                &materialized,
            )?;
            model.model_hash().clone_into(&mut previous_hash);
        }
        Ok(materialized == current.values)
    }

    fn finding_subject_types(
        &self,
        object_type: &str,
        current: Option<&ObjectRecord>,
    ) -> Vec<String> {
        if let Some(record) = current {
            if let Ok(chain) = self.model().chain(record.object_type.as_str()) {
                return chain.to_vec();
            }
            return vec![record.object_type.clone()];
        }
        let mut matching: Vec<String> = self
            .model()
            .object_types()
            .filter(|def| self.model().is_a(def.name.as_str(), object_type))
            .map(|def| def.name.0.clone())
            .collect();
        if matching.is_empty() {
            matching.push(object_type.to_owned());
        }
        matching
    }

    /// Resolve the object type used to re-evaluate `finding` against its
    /// retained `definitions_version` catalog. When `record` has a subtype
    /// installed after that version, evaluate at the most specific ancestor
    /// known to the retained model so older ancestor findings recover cleanly.
    fn finding_eval_type(
        &self,
        retained: &crate::Model,
        record: &ObjectRecord,
        finding: &DataQualityFinding,
    ) -> String {
        if retained.has_type(record.object_type.as_str()) {
            return record.object_type.clone();
        }
        if let Ok(chain) = self.model().chain(record.object_type.as_str())
            && let Some(ancestor) = chain
                .iter()
                .rev()
                .find(|name| retained.has_type(name.as_str()))
        {
            return ancestor.clone();
        }
        finding.subjects.first().map_or_else(
            || record.object_type.clone(),
            |subject| subject.object_type.as_str().to_owned(),
        )
    }

    pub(crate) fn review_findings(
        &self,
        world: &str,
        object_type: &str,
        key: &str,
    ) -> Result<Vec<(DataQualityFinding, bool)>, CellError> {
        self.check_history("observation quality findings")?;
        let current = self.object(world, object_type, key)?;
        let subject_type = current
            .as_ref()
            .map_or(object_type, |record| record.object_type.as_str());
        if let Some(record) = current.as_ref()
            && !self.proves(world, subject_type, key, record)?
        {
            return Err(CellError::UnprovenCorrection);
        }
        self.review_findings_at(world, subject_type, key, current.as_ref(), None)
    }

    fn review_findings_at(
        &self,
        world: &str,
        object_type: &str,
        key: &str,
        current: Option<&ObjectRecord>,
        frontier: Option<u64>,
    ) -> Result<Vec<(DataQualityFinding, bool)>, CellError> {
        self.review_finding_sequences((world, object_type, key), current, frontier, None)
    }

    /// The optional first sequence page comes from the same locked batch as
    /// the authenticated current row. A single-record caller supplies neither.
    fn review_finding_sequences(
        &self,
        (world, object_type, key): (&str, &str, &str),
        current: Option<&ObjectRecord>,
        frontier: Option<u64>,
        mut prefetched: Option<Vec<i64>>,
    ) -> Result<Vec<(DataQualityFinding, bool)>, CellError> {
        self.check_history("observation quality findings")?;
        let subject_type = current.map_or(object_type, |record| record.object_type.as_str());
        let subject_types =
            serde_json::to_string(&self.finding_subject_types(object_type, current))?;
        let proven = prefetched.is_some();
        let mut seen = BTreeSet::new();
        let mut findings = Vec::new();
        let mut after = 0i64;
        loop {
            let sequences = if let Some(first) = prefetched.take() {
                first
            } else {
                self.conn.query(
                    &format!("SELECT seq FROM {LEDGER} WHERE world = ?1 AND (\"event_kind\" & 1) != 0 AND json_extract(event, '$.fact.subjects[0].objectType') IN (SELECT value FROM json_each(?2)) AND json_extract(event, '$.fact.subjects[0].key') = ?3 AND seq > ?4 AND (?5 IS NULL OR commit_seq <= ?5) ORDER BY seq LIMIT {FINDING_PAGE}"),
                    params![world, &subject_types, key, after, frontier.map(|f| to_i64(f, "finding frontier")).transpose()?],
                )?.into_iter().map(|row| SqlRow(row).get(0)).collect::<Result<Vec<_>, _>>()?
            };
            if sequences.is_empty() {
                break;
            }
            if !proven
                && let Some(record) = current
                && !self.proves(world, subject_type, key, record)?
            {
                return Err(CellError::UnprovenCorrection);
            }
            let last_page = sequences.len() < FINDING_PAGE;
            for seq in sequences {
                after = seq;
                if let Some((event, definitions_version)) =
                    self.verified_finding_at(to_u64(seq, "finding sequence")?)?
                {
                    let mut finding: DataQualityFinding = norn_ir::runtime::decode(
                        event
                            .get("fact")
                            .ok_or(CellError::OutOfRange("finding fact"))?,
                    )
                    .map_err(CellError::Encoding)?;
                    if seen.insert(finding.id.clone()) {
                        let model = self.retained_definition_model(definitions_version)?;
                        let catalog = TypeCatalog::new(model.object_types())
                            .with_interfaces(model.interfaces())
                            .with_property_types(model.property_types())
                            .with_governing_laws(model.law_artifacts());
                        let class = catalog.classify_data_quality_rule(&finding.rule_ref)?;
                        let quarantines = class
                            == norn_kernel::DataQualityRuleClassification::Integrity
                            || (class == norn_kernel::DataQualityRuleClassification::Builtin
                                && finding.severity == norn_ir::DataQualitySeverity::Error);
                        if let Some(record) = current {
                            let eval_type = self.finding_eval_type(&model, record, &finding);
                            let scoped_laws = scoped_finding_laws(model.law_artifacts(), &finding);
                            let eval_catalog = TypeCatalog::new(model.object_types())
                                .with_interfaces(model.interfaces())
                                .with_property_types(model.property_types())
                                .with_governing_laws(&scoped_laws);
                            if !self.finding_is_violated(
                                &eval_catalog,
                                world,
                                eval_type.as_str(),
                                key,
                                record,
                                &finding,
                                frontier,
                            )? {
                                finding.status = if class
                                    == norn_kernel::DataQualityRuleClassification::Unverified
                                {
                                    DataQualityFindingStatus::Superseded
                                } else {
                                    DataQualityFindingStatus::Resolved
                                };
                            }
                        }
                        findings.push((finding, quarantines));
                    }
                }
            }
            if last_page {
                break;
            }
        }
        Ok(findings)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "keeps finding recovery dispatch separate from ledger scan"
    )]
    fn finding_is_violated(
        &self,
        catalog: &TypeCatalog<'_>,
        world: &str,
        object_type: &str,
        key: &str,
        record: &ObjectRecord,
        finding: &DataQualityFinding,
        frontier: Option<u64>,
    ) -> Result<bool, CellError> {
        let fact_key = FactKey::new(object_type, key);
        match frontier {
            None => norn_kernel::snapshot_observe::finding_rule_is_violated(
                catalog,
                &fact_key,
                &record.values,
                finding,
                &mut crate::link_laws::CurrentLinks {
                    reader: self,
                    world,
                    subject: FactKey::new(record.object_type.as_str(), key),
                },
            )
            .map_err(|error| CellError::QualityEvaluation(Box::new(error))),
            Some(cutoff_frontier) => {
                let mut links = crate::link_laws::FailClosedAsOfLinks::new(cutoff_frontier);
                match norn_kernel::snapshot_observe::finding_rule_is_violated(
                    catalog,
                    &fact_key,
                    &record.values,
                    finding,
                    &mut links,
                ) {
                    Ok(violated) => Ok(violated),
                    Err(_error) if links.attempted() => Err(CellError::ComputeRefused(
                        norn_checker::metric::compute::UNSUPPORTED_ENGINE,
                    )),
                    Err(error) => Err(CellError::QualityEvaluation(Box::new(error))),
                }
            }
        }
    }

    fn verified_finding_at(&self, seq: u64) -> Result<Option<(RuntimeValue, u64)>, CellError> {
        let Some(entry) = self
            .ledger_page(seq.saturating_sub(1), 1)?
            .into_iter()
            .find(|entry| entry.seq == seq)
        else {
            return Ok(None);
        };
        let receipt = self
            .receipt_at(entry.commit_seq)?
            .ok_or(CellError::OutOfRange("finding receipt"))?;
        if receipt.body.definitions_version == 0 {
            return Err(CellError::UnpinnedFinding);
        }
        let Some(event) = self.verified_history_event(&entry)? else {
            return Ok(None);
        };
        Ok(Some((event, receipt.body.definitions_version)))
    }
}

/// One fitting candidate's evidence from its fact row, proven against its
/// prefetched emitting receipt; `None` when that receipt was not prefetched
/// (too large, or absent), so the point read authenticates it or refuses.
fn candidate_evidence(
    record: &ObjectRecord,
    root: &str,
    row: &SqlRow,
    receipts: &BTreeMap<u64, crate::Receipt>,
) -> Result<Option<QuarantineEvidence>, CellError> {
    let encoded: String = row
        .get::<Option<String>>(1)?
        .ok_or_else(unproven_snapshot)?;
    let hash: String = row.get(2)?;
    let snapshot = decode_snapshot(
        crate::MAIN_WORLD,
        &record.object_type,
        &record.id,
        record.version,
        &encoded,
        &hash,
    )?;
    let commit = to_u64(row.get(3)?, "fact commit seq")?;
    let Some(receipt) = receipts.get(&commit) else {
        return Ok(None);
    };
    if snapshot.root_type != root || !fact_receipt_matches(&snapshot, &hash, receipt) {
        return Err(unproven_snapshot());
    }
    Ok(Some((
        snapshot,
        receipt.body.definitions_version,
        row.get::<i64>(4)? != 0,
    )))
}

fn findings_quarantine(findings: &[(DataQualityFinding, bool)]) -> bool {
    findings.iter().any(|(finding, quarantines)| {
        *quarantines && finding.status == DataQualityFindingStatus::Open
    })
}

/// Filter retained governing-law artifacts to the single law referenced by
/// `finding`, or none when `finding` references a built-in or entity invariant.
fn scoped_finding_laws(
    laws: &[norn_ir::ArtifactEnvelope],
    finding: &DataQualityFinding,
) -> Vec<norn_ir::ArtifactEnvelope> {
    match &finding.rule_ref {
        norn_ir::DataQualityRuleRef::Law { artifact_id, .. } => laws
            .iter()
            .filter(|law| law.artifact_id == *artifact_id)
            .cloned()
            .collect(),
        norn_ir::DataQualityRuleRef::Invariant { .. }
        | norn_ir::DataQualityRuleRef::Builtin { .. } => Vec::new(),
    }
}

/// Normalize findings inside the same capture transaction, before hashing and append.
/// The retry cutoff preserves the exact first request's normalized bytes.
pub(crate) fn deduplicate<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    batch: &mut CommitBatch,
    before_commit: u64,
) -> Result<(), CellError> {
    let events = std::mem::take(&mut batch.events);
    let mut seen = BTreeSet::new();
    for event in events {
        let finding = (event.get("op").and_then(RuntimeValue::as_str)
            == Some("data_quality_finding"))
        .then(|| {
            event
                .get("fact")
                .and_then(|fact| norn_ir::runtime::decode::<DataQualityFinding>(fact).ok())
        })
        .flatten();
        let mut known = false;
        if let Some(finding) = finding {
            if !seen.insert(finding.id.clone()) {
                continue;
            }
            let mut after = 0i64;
            loop {
                let rows = reader.conn.query(
                    &format!("SELECT seq FROM {LEDGER} WHERE world = ?1 AND (\"event_kind\" & 1) != 0 AND json_extract(event, '$.fact.id') = ?2 AND commit_seq < ?3 AND seq > ?4 ORDER BY seq LIMIT 64"),
                    params![&batch.world, &finding.id, to_i64(before_commit, "finding cutoff")?, after],
                )?;
                if rows.is_empty() {
                    break;
                }
                for values in rows {
                    after = crate::engine::SqlRow(values).get(0)?;
                    if reader
                        .verified_finding_at(crate::read::to_u64(after, "finding sequence")?)?
                        .is_some()
                    {
                        known = true;
                        break;
                    }
                }
                if known {
                    break;
                }
            }
        }
        if !known {
            batch.events.push(event);
        }
    }
    Ok(())
}
