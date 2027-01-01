use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{FactChange, ObjectTypeDef};

use crate::{MAIN_WORLD, Model};
use crate::engine::{SqlEngine, SqlRow, params, params_ref};
use crate::error::CellError;
use crate::read::{HostReader, LedgerHead, to_i64, to_u64};
use crate::store::{CommitBatch, FactWriteRow, LinkChange, LinkedRow, WrittenRow};
use crate::system::{TYPE_HEAD, TYPE_REMOVED};

const EVERY: &str = "";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[doc = "`pub struct TypeHead`"]
pub struct TypeHead {
    #[doc = "`pub written: u64`"]
    pub written: u64,
    #[doc = "`pub unlinked: u64`"]
    pub unlinked: u64,
    #[doc = "`pub defined: u64`"]
    pub defined: u64,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Touched {
    removed: BTreeSet<String>,
    unlinked: bool,
    defined: bool,
}

pub(crate) type Touches = BTreeMap<String, Touched>;

pub(crate) fn of_commit(batch: &CommitBatch, written: &[WrittenRow], linked: &[LinkedRow]) -> Touches {
    let deleted: BTreeSet<&str> = batch
        .writes
        .iter()
        .filter_map(|write| match write {
            FactWriteRow::Delete { key, .. } => Some(key.as_str()),
            FactWriteRow::Put { .. } => None,
        })
        .chain(batch.facts.iter().filter_map(|fact| match fact {
            FactChange::Delete { key, .. } => Some(key.as_str()),
            FactChange::Create { .. }
            | FactChange::Set { .. }
            | FactChange::Transition { .. } => None,
        }))
        .collect();
    let unlinked: BTreeSet<(&str, &str, &str)> = batch
        .links
        .iter()
        .filter_map(|change| match change {
            LinkChange::Remove {
                link,
                source,
                target,
                ..
            } => Some((link.as_str(), source.as_str(), target.as_str())),
            LinkChange::Add { .. } => None,
        })
        .collect();
    let mut touches = Touches::new();
    for row in written {
        let held = touches.entry(row.object_type.clone()).or_default();
        if deleted.contains(row.key.as_str()) {
            held.removed.insert(row.key.clone());
        }
    }
    let mut touch = |object_type: &str, unlinked: bool| {
        touches.entry(object_type.to_owned()).or_default().unlinked |= unlinked;
    };
    for row in linked {
        let gone =
            unlinked.contains(&(row.link.as_str(), row.source.as_str(), row.target.as_str()));
        touch(&row.object_type, gone);
        touch(&row.target_type, gone);
    }
    for change in &batch.marking_declassifications {
        touch(&change.object_type, false);
    }
    touches
}

pub(crate) fn redefine(touches: &mut Touches, before: &Model, after: &Model) {
    let shared = before.property_types() == after.property_types()
        && before.interfaces().eq(after.interfaces());
    let held: BTreeMap<&str, &ObjectTypeDef> = before
        .object_types()
        .map(|object_type| (object_type.name.as_str(), object_type))
        .collect();
    let changed: BTreeSet<&str> = after
        .object_types()
        .filter(|object_type| {
            !shared || held.get(object_type.name.as_str()).copied() != Some(*object_type)
        })
        .map(|object_type| object_type.name.as_str())
        .collect();
    for object_type in after.object_types() {
        let name = object_type.name.as_str();
        if changed.iter().any(|parent| after.is_a(name, parent)) {
            touches.entry(name.to_owned()).or_default().defined = true;
        }
    }
}

fn head<E: SqlEngine>(engine: &E, object_type: &str) -> Result<Option<TypeHead>, CellError> {
    engine
        .query_optional(
            &format!(
                r#"SELECT "written","unlinked","defined" FROM "{TYPE_HEAD}" WHERE "object_type"=?1"#
            ),
            params![object_type],
            |row| Ok((row.get::<i64>(0)?, row.get::<i64>(1)?, row.get::<i64>(2)?)),
        )?
        .map(|(written, unlinked, defined)| {
            Ok(TypeHead {
                written: to_u64(written, "type head")?,
                unlinked: to_u64(unlinked, "type head")?,
                defined: to_u64(defined, "type head")?,
            })
        })
        .transpose()
}

fn keep<E: SqlEngine>(engine: &E, object_type: &str, head: TypeHead) -> Result<(), CellError> {
    engine.execute_ref(
        &format!(
            r#"INSERT INTO "{TYPE_HEAD}" ("object_type","written","unlinked","defined") VALUES (?1,?2,?3,?4)
            ON CONFLICT ("object_type") DO UPDATE SET "written"=excluded."written",
            "unlinked"=max("unlinked",excluded."unlinked"),"defined"=max("defined",excluded."defined")"#
        ),
        params_ref![
            object_type,
            to_i64(head.written, "type head")?,
            to_i64(head.unlinked, "type head")?,
            to_i64(head.defined, "type head")?
        ],
    )
}

pub(crate) fn record<E: SqlEngine>(
    engine: &E,
    commit_seq: u64,
    touches: &Touches,
) -> Result<(), CellError> {
    let unbroken = head(engine, EVERY)?
        .is_some_and(|held| held.written.checked_add(1) == Some(commit_seq));
    let at = |happened: bool| if happened { commit_seq } else { 0 };
    keep(
        engine,
        EVERY,
        TypeHead {
            written: commit_seq,
            unlinked: at(!unbroken),
            defined: 0,
        },
    )?;
    for (object_type, touched) in touches {
        keep(
            engine,
            object_type,
            TypeHead {
                written: commit_seq,
                unlinked: at(touched.unlinked),
                defined: at(touched.defined),
            },
        )?;
        for id in &touched.removed {
            engine.execute_ref(
                &format!(
                    r#"INSERT INTO "{TYPE_REMOVED}" ("object_type","id","commit_seq") VALUES (?1,?2,?3)
                    ON CONFLICT ("object_type","id") DO UPDATE SET "commit_seq"=excluded."commit_seq""#
                ),
                params_ref![object_type, id, to_i64(commit_seq, "type head")?],
            )?;
        }
    }
    Ok(())
}

impl<E: SqlEngine> HostReader<'_, E> {
    #[doc = "`pub fn type_head(&self, object_type: &str, since: u64) -> Result<Option<TypeHead>, CellError>`\n\n# Errors\n\n`Result<Option<TypeHead>, CellError>`"]
    pub fn type_head(&self, object_type: &str, since: u64) -> Result<Option<TypeHead>, CellError> {
        self.check_live()?;
        let newest = self.next_commit_seq()?.saturating_sub(1);
        if newest == since {
            return Ok(Some(TypeHead::default()));
        }
        let covered = head(self.conn, EVERY)?
            .is_some_and(|held| held.written == newest && held.unlinked <= since.saturating_add(1));
        if !covered {
            return Ok(None);
        }
        Ok(Some(head(self.conn, object_type)?.unwrap_or_default()))
    }

    #[doc = "`pub fn removed_since(&self, object_type: &str, since: u64) -> Result<BTreeSet<String>, CellError>`\n\n# Errors\n\n`Result<BTreeSet<String>, CellError>`"]
    pub fn removed_since(
        &self,
        object_type: &str,
        since: u64,
    ) -> Result<BTreeSet<String>, CellError> {
        self.check_live()?;
        self.conn
            .query(
                &format!(
                    r#"SELECT "id" FROM "{TYPE_REMOVED}" WHERE "object_type"=?1 AND "commit_seq">?2"#
                ),
                params![object_type, to_i64(since, "type head")?],
            )?
            .into_iter()
            .map(|row| SqlRow(row).get(0))
            .collect()
    }

    #[doc = "`pub fn last_written(&self, object_type: &str, id: &str) -> Result<Option<u64>, CellError>`\n\n# Errors\n\n`Result<Option<u64>, CellError>`"]
    pub fn last_written(&self, object_type: &str, id: &str) -> Result<Option<u64>, CellError> {
        self.check_live()?;
        let root = self.root_type(object_type)?;
        self.conn
            .query_optional(
                &crate::saved_versions::current_commit(),
                params![MAIN_WORLD, root, id],
                |row| row.get::<i64>(0),
            )?
            .map(|commit| to_u64(commit, "commit_seq"))
            .transpose()
    }

    #[doc = "`pub fn holds_receipt(&self, base: &LedgerHead) -> Result<bool, CellError>`\n\n# Errors\n\n`Result<bool, CellError>`"]
    pub fn holds_receipt(&self, base: &LedgerHead) -> Result<bool, CellError> {
        Ok(self
            .receipt_at(base.commits)?
            .is_some_and(|receipt| receipt.body.ledger_head == base.hash))
    }
}
