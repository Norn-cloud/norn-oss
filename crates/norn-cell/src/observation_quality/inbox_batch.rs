//! Inbox candidates share the quarantine proof and the first finding lookup.

use super::{FINDING_PAGE, findings_quarantine, unproven_snapshot};
use crate::engine::{SqlEngine, SqlRow, params};
use crate::read::{batch_binding, evidence_budget_binding, read_batched};
use crate::system::LEDGER;
use crate::{CellError, MAIN_WORLD, ObjectRecord, StoreReader};
use norn_ir::{DataQualityFinding, DataQualityFindingStatus};

type Findings = Vec<DataQualityFinding>;

enum InboxEvidence {
    Point(Findings),
    Batch(Vec<(DataQualityFinding, bool)>),
}

fn append_open_source_findings(findings: &mut Findings, source: &[(bool, DataQualityFinding)]) {
    for identity in [false, true] {
        let mut seen = std::collections::BTreeSet::new();
        findings.extend(
            source
                .iter()
                .filter(|(kind, finding)| {
                    *kind == identity
                        && seen.insert(finding.id.as_str())
                        && finding.status == DataQualityFindingStatus::Open
                })
                .map(|(_, finding)| finding.clone()),
        );
    }
}

impl<E: SqlEngine> StoreReader<'_, E> {
    /// Open findings for held-back records of one inbox batch, in input order.
    /// The batch admits bounded proof preimages and finding sequence pages.
    /// Actual findings are still authenticated and evaluated against the current row.
    ///
    /// # Errors
    /// SQL, proof, or quality evaluation errors.
    pub fn inbox_findings_batch(&self, rows: &[&ObjectRecord]) -> Result<Vec<Findings>, CellError> {
        read_batched(
            rows,
            &mut |chunk| self.inbox_findings_chunk(chunk),
            &mut |row| self.inbox_findings_point(row),
        )
    }

    fn inbox_findings_point(&self, row: &ObjectRecord) -> Result<Findings, CellError> {
        if !self.observation_is_quarantined(MAIN_WORLD, row)? {
            return Ok(Vec::new());
        }
        let mut findings = self.observation_findings(MAIN_WORLD, &row.object_type, &row.id)?;
        findings.retain(|finding| finding.status == DataQualityFindingStatus::Open);
        Ok(findings)
    }

    fn inbox_findings_chunk(
        &self,
        rows: &[&ObjectRecord],
    ) -> Result<Option<Vec<Findings>>, CellError> {
        self.check_history("observation quality findings")?;
        let candidates = rows
            .iter()
            .map(|&row| Ok((row, self.root_type(&row.object_type)?)))
            .collect::<Result<Vec<_>, CellError>>()?;
        let prefetch = usize::try_from(evidence_budget_binding()).unwrap_or_default() / 2;
        let Some(evidence) = self.quarantine_evidence(&candidates, prefetch)? else {
            return Ok(None);
        };
        let matching = rows
            .iter()
            .zip(&evidence)
            .filter_map(|(&row, proof)| {
                proof
                    .as_ref()
                    .and_then(|(_, _, found)| found.then_some(row))
            })
            .collect::<Vec<_>>();
        let Some(first_pages) = self.inbox_finding_sequences(&matching)? else {
            return Ok(None);
        };
        let mut first_pages = first_pages.into_iter();
        let active = self.active_definitions_version()?.unwrap_or(0);
        let mut installed = None;
        let mut recovered = Vec::with_capacity(evidence.len());
        for ((row, _), proof) in candidates.iter().zip(evidence) {
            let Some((snapshot, version, found)) = proof else {
                recovered.push(InboxEvidence::Point(self.inbox_findings_point(row)?));
                continue;
            };
            if !self.proves_snapshot(&snapshot, version, active, &mut installed, row)? {
                return Err(CellError::UnprovenCorrection);
            }
            let findings = if found {
                self.review_finding_sequences(
                    (MAIN_WORLD, &row.object_type, &row.id),
                    Some(row),
                    None,
                    Some(first_pages.next().ok_or_else(unproven_snapshot)?),
                )?
            } else {
                Vec::new()
            };
            recovered.push(InboxEvidence::Batch(findings));
        }
        let source_findings = self.with_source_dispute_index(|index| {
            candidates
                .into_iter()
                .zip(recovered)
                .map(|((row, root), evidence)| {
                    let recovered = match evidence {
                        InboxEvidence::Point(findings) => return Ok(findings),
                        InboxEvidence::Batch(recovered) => recovered,
                    };
                    let source = index
                        .subjects
                        .get(root)
                        .and_then(|by_key| by_key.get(&row.id));
                    if source.is_none() && !findings_quarantine(&recovered) {
                        return Ok(Vec::new());
                    }
                    let mut findings: Findings = recovered
                        .into_iter()
                        .map(|(finding, _)| finding)
                        .filter(|finding| finding.status == DataQualityFindingStatus::Open)
                        .collect();
                    if let Some(source) = source {
                        append_open_source_findings(&mut findings, source);
                        findings.extend(
                            self.held_link_findings_in_index(&row.object_type, &row.id, index)?
                                .into_iter()
                                .filter(|finding| finding.status == DataQualityFindingStatus::Open),
                        );
                    }
                    Ok(findings)
                })
                .collect::<Result<Vec<_>, CellError>>()
        })?;
        source_findings.map(Some)
    }

    fn inbox_finding_sequences(
        &self,
        rows: &[&ObjectRecord],
    ) -> Result<Option<Vec<Vec<i64>>>, CellError> {
        if rows.is_empty() {
            return Ok(Some(Vec::new()));
        }
        let keys = rows
            .iter()
            .map(|row| {
                (
                    &row.id,
                    self.finding_subject_types(&row.object_type, Some(row)),
                )
            })
            .collect::<Vec<_>>();
        let Some(binding) = batch_binding(&keys)? else {
            return Ok(None);
        };
        let sequences = self.conn.query(
            &format!(
                "SELECT (SELECT json_group_array(seq) FROM (
                SELECT seq FROM {LEDGER}
                WHERE world = ?1 AND json_extract(event, '$.op') = 'data_quality_finding'
                  AND json_extract(event, '$.fact.subjects[0].objectType') IN
                      (SELECT value FROM json_each(q.value, '$[1]'))
                  AND json_extract(event, '$.fact.subjects[0].key') = json_extract(q.value, '$[0]')
                  AND seq > 0 ORDER BY seq LIMIT {FINDING_PAGE}
                )) FROM json_each(?2) AS q ORDER BY q.key"
            ),
            params![MAIN_WORLD, binding],
        )?;
        sequences
            .into_iter()
            .map(|row| {
                let encoded: String = SqlRow(row).get(0)?;
                Ok(serde_json::from_str(&encoded)?)
            })
            .collect::<Result<Vec<_>, CellError>>()
            .map(Some)
    }
}
