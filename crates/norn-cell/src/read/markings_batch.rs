use std::collections::BTreeMap;

use super::objects::{EffectiveMarkings, ObjectRecord};
use super::{
    EVIDENCE_ROW_BYTES, HostReader, answered_prefix, batch_binding, evidence_budget_binding,
    read_batched, to_u64,
};
use crate::engine::{SqlEngine, SqlRow, params};
use crate::error::CellError;
use crate::marking_evidence::Snapshot;
use crate::system::{FACT_VALUES, MARKING_CURRENT, MARKING_SNAPSHOT, MARKING_SUBJECT, VERSIONS};

impl<E: SqlEngine> HostReader<'_, E> {
    pub fn effective_markings_batch(
        &self,
        world: &str,
        records: &[&ObjectRecord],
    ) -> Result<Vec<Option<EffectiveMarkings>>, CellError> {
        self.conn.read_snapshot(|| {
            if world != crate::MAIN_WORLD {
                return records
                    .iter()
                    .map(|row| self.effective_markings_for_record(world, row))
                    .collect();
            }
            read_batched(
                records,
                &mut |chunk| self.current_marking_chunk(chunk),
                &mut |row| self.effective_markings_for_record(world, row),
            )
        })
    }

    fn effective_markings_for_record(
        &self,
        world: &str,
        record: &ObjectRecord,
    ) -> Result<Option<EffectiveMarkings>, CellError> {
        if self.version(world, &record.object_type, &record.id)? != record.version {
            return Ok(None);
        }
        self.effective_markings(world, &record.object_type, &record.id, None)
    }

    fn current_marking_chunk(
        &self,
        records: &[&ObjectRecord],
    ) -> Result<Option<Vec<Option<EffectiveMarkings>>>, CellError> {
        let keys = records
            .iter()
            .map(|row| Ok((self.root_type(&row.object_type)?, &row.object_type, &row.id)))
            .collect::<Result<Vec<_>, CellError>>()?;
        let Some(binding) = batch_binding(&keys)? else {
            return Ok(None);
        };
        let rows = self.conn.query(
            &current_marking_sql(),
            params![crate::MAIN_WORLD, binding, evidence_budget_binding()],
        )?;
        #[cfg(test)]
        crate::test_door::note_statement(&rows);
        let mut grouped = BTreeMap::<_, Vec<_>>::new();
        for row in rows.into_iter().map(SqlRow) {
            let position = to_u64(row.get(3)?, "marking record position")?;
            grouped.entry(position).or_default().push(row);
        }
        answered_prefix(grouped, records.len())?
            .into_iter()
            .zip(records)
            .map(|(rows, record)| self.decode_current_marking_group(record, rows))
            .collect::<Result<Vec<_>, CellError>>()
            .map(Some)
    }

    fn decode_current_marking_group(
        &self,
        record: &ObjectRecord,
        rows: Vec<SqlRow>,
    ) -> Result<Option<EffectiveMarkings>, CellError> {
        let row = rows.first().ok_or(CellError::OutOfRange("marking group"))?;
        let Some(version) = row.get::<Option<i64>>(4)? else {
            return Ok(None);
        };
        if to_u64(version, "version")? == 0 {
            return Ok(None);
        }
        if to_u64(version, "version")? != record.version {
            return Ok(None);
        }
        let object_type = record.object_type.as_str();
        let Some(marked_version) = row.get::<Option<i64>>(5)? else {
            return self.effective_markings_for_record(crate::MAIN_WORLD, record);
        };
        let Ok(expected_slots) = usize::try_from(row.get::<i64>(6)?) else {
            return Ok(None);
        };
        let Some(snapshot) = Snapshot::bind_snapshot(version, marked_version, expected_slots)
        else {
            return Ok(None);
        };
        let has_slots = row.get::<Option<String>>(0)?.is_some();
        Ok(self
            .decode_marking_slots_with_occurrence(
                object_type,
                snapshot,
                rows.into_iter()
                    .take(if has_slots { usize::MAX } else { 0 }),
            )?
            .map(|(properties, _)| properties))
    }
}

fn current_marking_sql() -> String {
    let joins = format!(
        "LEFT JOIN \"{VERSIONS}\" AS v ON v.world = ?1 AND v.root_type = q.root AND v.id = q.id
        LEFT JOIN \"{MARKING_SNAPSHOT}\" AS s
            ON s.world = ?1 AND s.object_type = q.object_type AND s.id = q.id
            AND s.is_current = 1 AND s.version = (
                SELECT version FROM \"{MARKING_SNAPSHOT}\"
                WHERE world = ?1 AND object_type = q.object_type AND id = q.id AND is_current = 1
                ORDER BY version LIMIT 1
            )
        LEFT JOIN \"{MARKING_SUBJECT}\" AS ms
            ON ms.world = ?1 AND ms.object_type = q.object_type AND ms.id = q.id
        LEFT JOIN \"{MARKING_CURRENT}\" AS m
            ON m.world = ?1 AND m.object_type = q.object_type AND m.subject = ms.subject
            AND v.version > 0 AND (s.version IS NULL OR (s.version = v.version AND s.nonempty_slots >= 0))
        LEFT JOIN \"{FACT_VALUES}\" AS fv
            ON fv.world = ?1 AND fv.root_type = q.root AND fv.id = q.id AND fv.version = v.version"
    );
    format!(
        "SELECT * FROM (WITH requested AS (
            SELECT key AS position, json_extract(value, '$[0]') AS root,
                json_extract(value, '$[1]') AS object_type, json_extract(value, '$[2]') AS id
            FROM json_each(?2)
        ), charged AS (
            SELECT q.position, SUM({EVIDENCE_ROW_BYTES} + COALESCE(octet_length(m.property), 0)
                + COALESCE(octet_length(m.version), 0) + COALESCE(octet_length(m.markings), 0)
                + octet_length(q.position) + COALESCE(octet_length(v.version), 0)
                + COALESCE(octet_length(s.version), 0)
                + COALESCE(octet_length(s.nonempty_slots), 0)) AS bytes
            FROM requested AS q {joins}
            GROUP BY q.position
        ), fitting AS (
            SELECT position FROM (
                SELECT position, SUM(bytes) OVER (ORDER BY position) <= ?3 AS fits FROM charged
            ) WHERE fits
        )
        SELECT m.property, m.version, m.markings, q.position, v.version, s.version, s.nonempty_slots, fv.object_type
        FROM requested AS q JOIN fitting AS z ON z.position = q.position {joins}
        ORDER BY q.position, m.property)"
    )
}
