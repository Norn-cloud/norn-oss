use std::collections::BTreeMap;

use super::ClassifiedRecord;
use super::late_markings::SlotMarkings;
use super::objects::{
    EffectiveMarkings, HEADER_COLUMNS, ObjectRecord, SLOT_COLUMNS, evidence_key, marking_header,
};
use super::{
    EVIDENCE_ROW_BYTES, HostReader, answered_prefix, bounded_binding, evidence_budget_binding,
    read_batched, to_i64, to_u64,
};
use crate::engine::{SqlEngine, SqlRow, SqlValue, params};
use crate::error::CellError;
use crate::marking_evidence::{EvidenceKey, Snapshot, same_live_record};
use crate::system::{FACT_VALUES, MARKING_CURRENT, MARKING_SNAPSHOT, MARKING_SUBJECT, VERSIONS};
use norn_projections::sqlite_ddl::{
    ID_COLUMN, SCOPE_COLUMN, TYPE_COLUMN, VERSION_COLUMN, WORLD_COLUMN, quote_identifier,
};

impl<E: SqlEngine> HostReader<'_, E> {
    pub fn effective_markings_batch(
        &self,
        world: &str,
        records: &[&ObjectRecord],
    ) -> Result<Vec<Option<EffectiveMarkings>>, CellError> {
        Ok(self
            .classified_records(world, records)?
            .into_iter()
            .map(|row| row.markings)
            .collect())
    }

    pub fn classified_records<'r>(
        &self,
        world: &str,
        records: &[&'r ObjectRecord],
    ) -> Result<Vec<ClassifiedRecord<'r>>, CellError> {
        self.conn.read_snapshot(|| {
            self.check_live()?;
            if records.is_empty() {
                return Ok(Vec::new());
            }
            self.shared_classes(world, records, |records| {
                self.read_classes(world, records)
            })
        })
    }

    fn read_classes<'r>(
        &self,
        world: &str,
        records: &[&'r ObjectRecord],
    ) -> Result<Vec<ClassifiedRecord<'r>>, CellError> {
        let subjects = self.review_subjects()?;
        self.refresh_record_proofs()?;
        let stored = if world == crate::MAIN_WORLD {
            read_batched(
                records,
                &mut |chunk| self.current_marking_chunk(chunk, &subjects),
                &mut |row| self.classify_record(world, row, &subjects),
            )?
        } else {
            records
                .iter()
                .map(|row| self.classify_record(world, row, &subjects))
                .collect::<Result<_, CellError>>()?
        };
        self.protected_records(world, self.joined_records(world, stored)?)
    }

    fn classify_record<'r>(
        &self,
        world: &str,
        record: &'r ObjectRecord,
        subjects: &[String],
    ) -> Result<ClassifiedRecord<'r, SlotMarkings>, CellError> {
        Ok(classified_record(
            record,
            self.observation_is_quarantined_for(subjects, record),
            self.effective_markings_for_record(world, record)?,
        ))
    }

    fn point_commitment_matches(
        &self,
        world: &str,
        record: &ObjectRecord,
    ) -> Result<bool, CellError> {
        let root = self.root_type(&record.object_type)?;
        let requested = record_key(world, record)?;
        let rows = self.conn.query(
            &format!(
                r#"SELECT world, object_type, id, version, hash FROM "{FACT_VALUES}"
                WHERE world = ?1 AND root_type = ?2 AND object_type = ?3 AND id = ?4
                AND version = ?5 LIMIT 2"#
            ),
            params![
                world,
                root,
                requested.object_type,
                requested.id,
                requested.version
            ],
        )?;
        let [row] = rows.as_slice() else {
            return Ok(false);
        };
        let [key @ .., SqlValue::Text(commitment)] = row.as_slice() else {
            return Ok(false);
        };
        let Some(stored) = evidence_key(key) else {
            return Ok(false);
        };
        Ok(crate::marking_evidence::same_fact(requested, stored)
            && self.current_record_matches(world, record, commitment)?)
    }

    fn effective_markings_for_record(
        &self,
        world: &str,
        record: &ObjectRecord,
    ) -> Result<Option<(SlotMarkings, std::collections::BTreeSet<String>)>, CellError> {
        let Some((concrete, scope, version)) =
            self.root_row(world, &record.object_type, &record.id)?
        else {
            return Ok(None);
        };
        let requested = record_key(world, record)?;
        let stored = EvidenceKey {
            world,
            object_type: &concrete,
            id: &record.id,
            version: to_i64(version, "live version")?,
        };
        if !same_live_record(requested, stored, &record.scope, &scope)
            || !self.point_commitment_matches(world, record)?
        {
            return Ok(None);
        }
        self.effective_and_occurrence_markings(world, &record.object_type, &record.id, None)
    }

    fn current_marking_chunk<'r>(
        &self,
        records: &[&'r ObjectRecord],
        subjects: &[String],
    ) -> Result<Option<Vec<ClassifiedRecord<'r, SlotMarkings>>>, CellError> {
        let keys = records
            .iter()
            .map(|row| Ok((self.root_type(&row.object_type)?, &row.object_type, &row.id)))
            .collect::<Result<Vec<_>, CellError>>()?;
        let Some((root, _, _)) = keys.first() else {
            return Ok(Some(Vec::new()));
        };
        if keys.iter().any(|(other, _, _)| other != root) {
            return Ok(None);
        }
        let table = self.model.table(root)?;
        let Some(binding) = bounded_binding(&keys)? else {
            return Ok(None);
        };
        let rows = self.conn.query(
            &current_marking_sql(&table.table),
            params![crate::MAIN_WORLD, binding, evidence_budget_binding()],
        )?;
        #[cfg(test)]
        crate::test_door::note_statement(&rows);
        let mut grouped = BTreeMap::<_, Vec<_>>::new();
        for row in rows.into_iter().map(SqlRow) {
            let position = to_u64(row.get(SLOT_COLUMNS.len())?, "marking record position")?;
            grouped.entry(position).or_default().push(row);
        }
        answered_prefix(grouped, records.len())?
            .into_iter()
            .zip(records)
            .map(|(rows, record)| {
                Ok(classified_record(
                    record,
                    self.observation_is_quarantined_for(subjects, record),
                    self.decode_current_marking_group(record, rows)?,
                ))
            })
            .collect::<Result<Vec<_>, CellError>>()
            .map(Some)
    }

    fn decode_current_marking_group(
        &self,
        record: &ObjectRecord,
        rows: Vec<SqlRow>,
    ) -> Result<Option<(SlotMarkings, std::collections::BTreeSet<String>)>, CellError> {
        let row = rows.first().ok_or(CellError::OutOfRange("marking group"))?;
        let requested = record_key(crate::MAIN_WORLD, record)?;
        let Some(metadata) = row.0.get(SLOT_COLUMNS.len()..) else {
            return Ok(None);
        };
        let [
            _,
            SqlValue::Integer(version),
            data @ ..,
            SqlValue::Text(scope),
            SqlValue::Text(commitment),
        ] = metadata
        else {
            return Ok(None);
        };
        if *version != requested.version
            || rows
                .iter()
                .any(|r| r.0.get(SLOT_COLUMNS.len()..) != Some(metadata))
        {
            return Ok(None);
        }
        let Some((header, live_columns)) = data.split_at_checked(HEADER_COLUMNS.len()) else {
            return Ok(None);
        };
        let Some(live) = evidence_key(live_columns) else {
            return Ok(None);
        };
        if !same_live_record(requested, live, &record.scope, scope) {
            return Ok(None);
        }
        let Some((fact, marked, expected_slots)) = marking_header(header) else {
            return self.effective_markings_for_record(crate::MAIN_WORLD, record);
        };
        let Some(snapshot) = Snapshot::bind_snapshot(requested, fact, marked, expected_slots)
        else {
            return Ok(None);
        };
        if !self.current_record_matches(crate::MAIN_WORLD, record, commitment)? {
            return Ok(None);
        }
        let has_slots = row.get::<Option<String>>(0)?.is_some();
        if !has_slots && rows.len() != 1 {
            return Ok(None);
        }
        self.decode_marking_slots_with_occurrence(
            requested,
            snapshot,
            rows.into_iter()
                .take(if has_slots { usize::MAX } else { 0 }),
        )
    }
}

fn classified_record(
    record: &ObjectRecord,
    held: bool,
    evidence: Option<(SlotMarkings, std::collections::BTreeSet<String>)>,
) -> ClassifiedRecord<'_, SlotMarkings> {
    let (markings, occurrence) = evidence.map_or_else(
        || (None, std::collections::BTreeSet::new()),
        |(markings, occurrence)| (Some(markings), occurrence),
    );
    ClassifiedRecord {
        record,
        held,
        markings,
        occurrence,
    }
}

fn record_key<'a>(world: &'a str, record: &'a ObjectRecord) -> Result<EvidenceKey<'a>, CellError> {
    Ok(EvidenceKey {
        world,
        object_type: &record.object_type,
        id: &record.id,
        version: to_i64(record.version, "marking record version")?,
    })
}

fn current_marking_sql(table: &str) -> String {
    let table = quote_identifier(table);
    let [world, object_type, id, revision, scope] = [
        WORLD_COLUMN,
        TYPE_COLUMN,
        ID_COLUMN,
        VERSION_COLUMN,
        SCOPE_COLUMN,
    ]
    .map(|column| format!("o.{}", quote_identifier(column)));
    let fields = SLOT_COLUMNS
        .into_iter()
        .chain(["q.position", "v.version"])
        .chain(HEADER_COLUMNS)
        .chain([
            world.as_str(),
            object_type.as_str(),
            id.as_str(),
            revision.as_str(),
            scope.as_str(),
            "fv.hash",
        ])
        .collect::<Vec<_>>();
    let projection = fields.join(", ");
    let charge = fields
        .iter()
        .map(|column| format!("COALESCE(octet_length({column}), 0)"))
        .collect::<Vec<_>>()
        .join(" + ");
    let joins = format!(
        r#"LEFT JOIN "{VERSIONS}" AS v ON v.world = ?1 AND v.root_type = q.root AND v.id = q.id
        LEFT JOIN {table} AS o ON {world} = ?1 AND {id} = q.id
        LEFT JOIN "{MARKING_SNAPSHOT}" AS s
            ON s.world = ?1 AND s.object_type = q.object_type AND s.id = q.id AND s.is_current = 1
        LEFT JOIN "{MARKING_SUBJECT}" AS ms
            ON ms.world = ?1 AND ms.object_type = q.object_type AND ms.id = q.id
        LEFT JOIN "{MARKING_CURRENT}" AS m
            ON m.world = ?1 AND m.object_type = q.object_type AND m.subject = ms.subject
            AND v.version > 0 AND s.version = v.version AND s.nonempty_slots >= 0
        LEFT JOIN "{FACT_VALUES}" AS fv
            ON fv.world = ?1 AND fv.root_type = q.root AND fv.id = q.id AND fv.version = v.version"#
    );
    format!(
        "SELECT * FROM (WITH requested AS (
            SELECT key AS position, json_extract(value, '$[0]') AS root,
                json_extract(value, '$[1]') AS object_type, json_extract(value, '$[2]') AS id
            FROM json_each(?2)
        ), charged AS (
            SELECT q.position, SUM({EVIDENCE_ROW_BYTES} + {charge}) AS bytes
            FROM requested AS q {joins}
            GROUP BY q.position
        ), fitting AS (
            SELECT position FROM (
                SELECT position, SUM(bytes) OVER (ORDER BY position) <= ?3 AS fits FROM charged
            ) WHERE fits
        )
        SELECT {projection}
        FROM requested AS q JOIN fitting AS z ON z.position = q.position {joins}
        ORDER BY q.position, m.property)"
    )
}
