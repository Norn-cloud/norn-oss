use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{FactChange, ObjectTypeDef};

use crate::Model;
use crate::engine::{SqlEngine, params, params_ref};
use crate::error::CellError;
use crate::read::{HostReader, LedgerHead, to_i64, to_u64};
use crate::store::{CommitBatch, FactWriteRow, LinkChange, LinkedRow, WrittenRow};
use crate::system::TYPE_HEAD;

const EVERY: &str = "";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[doc = "`pub struct TypeHead`"]
pub struct TypeHead {
    #[doc = "`pub written: u64`"]
    pub written: u64,
    #[doc = "`pub removed: u64`"]
    pub removed: u64,
    #[doc = "`pub defined: u64`"]
    pub defined: u64,
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Touched {
    pub(crate) removed: bool,
    pub(crate) defined: bool,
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
    let mut touch = |object_type: &str, removed: bool| {
        let held = touches.entry(object_type.to_owned()).or_default();
        held.removed |= removed;
    };
    for row in written {
        touch(&row.object_type, deleted.contains(row.key.as_str()));
    }
    for row in linked {
        let removed =
            unlinked.contains(&(row.link.as_str(), row.source.as_str(), row.target.as_str()));
        touch(&row.object_type, removed);
        touch(&row.target_type, removed);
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
                r#"SELECT "written","removed","defined" FROM "{TYPE_HEAD}" WHERE "object_type"=?1"#
            ),
            params![object_type],
            |row| Ok((row.get::<i64>(0)?, row.get::<i64>(1)?, row.get::<i64>(2)?)),
        )?
        .map(|(written, removed, defined)| {
            Ok(TypeHead {
                written: to_u64(written, "type head")?,
                removed: to_u64(removed, "type head")?,
                defined: to_u64(defined, "type head")?,
            })
        })
        .transpose()
}

fn keep<E: SqlEngine>(engine: &E, object_type: &str, head: TypeHead) -> Result<(), CellError> {
    engine.execute_ref(
        &format!(
            r#"INSERT INTO "{TYPE_HEAD}" ("object_type","written","removed","defined") VALUES (?1,?2,?3,?4)
            ON CONFLICT ("object_type") DO UPDATE SET "written"=excluded."written",
            "removed"=max("removed",excluded."removed"),"defined"=max("defined",excluded."defined")"#
        ),
        params_ref![
            object_type,
            to_i64(head.written, "type head")?,
            to_i64(head.removed, "type head")?,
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
            removed: at(!unbroken),
            defined: 0,
        },
    )?;
    for (object_type, touched) in touches {
        keep(
            engine,
            object_type,
            TypeHead {
                written: commit_seq,
                removed: at(touched.removed),
                defined: at(touched.defined),
            },
        )?;
    }
    Ok(())
}

impl<E: SqlEngine> HostReader<'_, E> {
    #[doc = "`pub fn type_head(&self, object_type: &str, since: u64) -> Result<Option<TypeHead>, CellError>`\n\n# Errors\n\n`Result<Option<TypeHead>, CellError>`"]
    pub fn type_head(&self, object_type: &str, since: u64) -> Result<Option<TypeHead>, CellError> {
        self.check_live()?;
        let newest = self.next_commit_seq()?.saturating_sub(1);
        let covered = head(self.conn, EVERY)?
            .is_some_and(|held| held.written == newest && held.removed <= since.saturating_add(1));
        if !covered {
            return Ok(None);
        }
        Ok(Some(head(self.conn, object_type)?.unwrap_or_default()))
    }

    #[doc = "`pub fn holds_receipt(&self, base: &LedgerHead) -> Result<bool, CellError>`\n\n# Errors\n\n`Result<bool, CellError>`"]
    pub fn holds_receipt(&self, base: &LedgerHead) -> Result<bool, CellError> {
        Ok(self
            .receipt_at(base.commits)?
            .is_some_and(|receipt| receipt.body.ledger_head == base.hash))
    }
}
