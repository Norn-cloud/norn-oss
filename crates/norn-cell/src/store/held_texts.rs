use std::collections::BTreeSet;

use norn_projections::sqlite_ddl::{WORLD_COLUMN, quote_identifier};

use super::marking_changes::holds_commit;
use super::{HostStore, MAIN_WORLD};
use crate::engine::{SqlEngine, SqlRow, params};
use crate::error::CellError;
use crate::read::to_i64;
use crate::system::FACT_VALUES;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct ReadAt {
    file: Option<u64>,
    head: Option<(u64, String)>,
}

impl ReadAt {
    pub(super) fn now<E: SqlEngine>(engine: &E) -> Result<Self, CellError> {
        Ok(Self {
            file: engine.external_data_version()?,
            head: crate::export_journal::head_hash(engine)?,
        })
    }

    pub(super) fn commits_kept<E: SqlEngine>(
        &self,
        engine: &E,
        now: &Self,
    ) -> Result<Option<i64>, CellError> {
        if self.file != now.file {
            return Ok(None);
        }
        let (Some(known), Some((newest, _hash))) = (&self.head, &now.head) else {
            return Ok((self.head == now.head).then_some(0));
        };
        let kept = self.head == now.head || holds_commit(engine, known, *newest)?;
        kept.then(|| to_i64(known.0, "commit_seq")).transpose()
    }
}

#[derive(Debug, Default)]
pub struct HeldTexts {
    texts: BTreeSet<String>,
    through: i64,
    last_world: String,
    read_at: Option<ReadAt>,
}

impl HeldTexts {
    #[must_use]
    pub const fn texts(&self) -> &BTreeSet<String> {
        &self.texts
    }
}

fn only_added<E: SqlEngine>(
    engine: &E,
    root: &str,
    held: &HeldTexts,
    now: &ReadAt,
) -> Result<bool, CellError> {
    let Some(before) = &held.read_at else {
        return Ok(false);
    };
    let Some(since) = before.commits_kept(engine, now)? else {
        return Ok(false);
    };
    if before.head == now.head {
        return Ok(true);
    }
    let newest = now.head.as_ref().map_or(0, |(newest, _hash)| *newest);
    let newest = to_i64(newest, "commit_seq")?;
    if crate::history_selection::decode_high_water(Some(since), newest).is_none() {
        return Ok(false);
    }
    let changed = engine.query_optional(
        &format!(
            r#"SELECT 1 FROM "{FACT_VALUES}" WHERE "world" IN (?1,?2) AND "root_type"=?3 AND "commit_seq">?4 AND "version">1 LIMIT 1"#
        ),
        params![MAIN_WORLD, held.last_world.as_str(), root, since],
        |row| row.get::<i64>(0),
    )?;
    Ok(changed.is_none())
}

impl<E: SqlEngine> HostStore<E> {
    pub fn read_held_texts(
        &self,
        (object_type, property): (&str, &str),
        held: &mut HeldTexts,
        limit: u32,
    ) -> Result<u64, CellError> {
        self.read().check_live()?;
        let root =
            crate::history_selection::storage_root(object_type, self.model.chain(object_type)?)
                .ok_or_else(|| CellError::UnknownObjectType(object_type.to_owned()))?;
        let found = self.model.column(root, property)?;
        let column = found
            .column
            .column
            .as_deref()
            .map(quote_identifier)
            .ok_or(CellError::OutOfRange("a lookup needs a physical column"))?;
        let table = quote_identifier(&found.table.table);
        let now = ReadAt::now(&self.conn)?;
        if !only_added(&self.conn, root, held, &now)? {
            *held = HeldTexts::default();
        }
        held.read_at = None;
        let rows = self.conn.query(
            &format!(
                "SELECT rowid,{},{column} FROM {table} WHERE rowid>?1 ORDER BY rowid LIMIT ?2",
                quote_identifier(WORLD_COLUMN),
            ),
            params![held.through, i64::from(limit)],
        )?;
        for row in rows {
            let row = SqlRow(row);
            let world: String = row.get(1)?;
            let text: Option<String> = row.get(2)?;
            held.texts.extend(text.filter(|_text| world == MAIN_WORLD));
            held.through = row.get(0)?;
            held.last_world = world;
        }
        let newest: Option<i64> = self.conn.query_row(
            &format!("SELECT MAX(rowid) FROM {table}"),
            params![],
            |row| row.get(0),
        )?;
        held.read_at = Some(now);
        let left = newest.unwrap_or(0).saturating_sub(held.through);
        Ok(u64::try_from(left).unwrap_or(0))
    }
}
