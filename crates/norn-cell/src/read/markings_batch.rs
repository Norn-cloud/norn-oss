//! Batched current effective-marking reads for collection grids.

use std::collections::BTreeMap;

use super::objects::{EffectiveMarkings, ObjectRecord};
use super::{
    EVIDENCE_ROW_BYTES, StoreReader, answered_prefix, batch_binding, evidence_budget_binding,
    read_batched, to_u64,
};
use crate::engine::{SqlEngine, SqlRow, params};
use crate::error::CellError;
use crate::system::{MARKING_CURRENT, MARKING_SNAPSHOT, MARKING_SUBJECT, VERSIONS};

impl<E: SqlEngine> StoreReader<'_, E> {
    /// Current effective markings for concrete records in input order. The
    /// caller must keep the batch at the same snapshot as the selected rows.
    /// An incomplete current snapshot has no effective markings result.
    ///
    /// # Errors
    /// As for the single-record effective markings read.
    pub fn effective_markings_batch(
        &self,
        world: &str,
        records: &[&ObjectRecord],
    ) -> Result<Vec<Option<EffectiveMarkings>>, CellError> {
        if world != crate::MAIN_WORLD {
            return records
                .iter()
                .map(|row| self.effective_markings(world, &row.object_type, &row.id, None))
                .collect();
        }
        read_batched(
            records,
            &mut |chunk| self.current_marking_chunk(chunk),
            &mut |row| self.effective_markings(world, &row.object_type, &row.id, None),
        )
    }

    /// The current markings of the longest prefix of `records` whose marking
    /// slots fit the evidence budget, sized and read in one statement so both
    /// see one snapshot; `None` when the binding is too large.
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
            .map(|(rows, record)| self.decode_current_marking_group(&record.object_type, rows))
            .collect::<Result<Vec<_>, CellError>>()
            .map(Some)
    }

    fn decode_current_marking_group(
        &self,
        object_type: &str,
        rows: Vec<SqlRow>,
    ) -> Result<Option<EffectiveMarkings>, CellError> {
        let row = rows.first().ok_or(CellError::OutOfRange("marking group"))?;
        let Some(version) = row.get::<Option<i64>>(4)? else {
            return Ok(None);
        };
        if to_u64(version, "version")? == 0 {
            return Ok(None);
        }
        let Some(marked_version) = row.get::<Option<i64>>(5)? else {
            return Ok(None);
        };
        let Ok(expected_slots) = usize::try_from(row.get::<i64>(6)?) else {
            return Ok(None);
        };
        if marked_version != version {
            return Ok(None);
        }
        // A missing subject or one without slots yields a null row from the
        // left join. A real slot always has a non-null property.
        let has_slots = row.get::<Option<String>>(0)?.is_some();
        self.decode_marking_slots(
            object_type,
            version,
            expected_slots,
            rows.into_iter()
                .take(if has_slots { usize::MAX } else { 0 }),
        )
    }
}

/// One statement that sizes and reads the requested records' current marking
/// slots (`?1` world, `?2` binding, `?3` evidence budget). `charged` runs the
/// same joins as the fetch and holds only positions and `octet_length`s: each
/// row the fetch would return is charged [`EVIDENCE_ROW_BYTES`] plus the
/// `octet_length` of every column it returns, integer columns included, as the
/// tables are not STRICT. Only records in the longest prefix whose running
/// total fits the budget return rows; the rest return none. Starts with SELECT
/// so exclusive engines recognize a read-only statement.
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
            AND s.version = v.version AND s.nonempty_slots >= 0 AND v.version > 0"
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
        SELECT m.property, m.version, m.markings, q.position, v.version, s.version, s.nonempty_slots
        FROM requested AS q JOIN fitting AS z ON z.position = q.position {joins}
        ORDER BY q.position, m.property)"
    )
}
