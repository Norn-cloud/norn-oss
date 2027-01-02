use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{FactChange, ObjectTypeDef};

use crate::engine::{SqlEngine, SqlRow, params, params_ref};
use crate::error::CellError;
use crate::read::{HostReader, LedgerHead, to_i64, to_u64};
use crate::store::{CommitBatch, FactWriteRow, LinkChange, LinkedRow, WrittenRow};
use crate::system::TYPE_HEAD;
use crate::{MAIN_WORLD, Model};

const EVERY: &str = "";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[doc = "`pub struct TypeHead`"]
pub struct TypeHead {
    #[doc = "`pub written: u64`"]
    pub written: u64,
    #[doc = "`pub unlinked: u64`"]
    pub unlinked: u64,
    #[doc = "`pub defined: u64`"]
    pub defined: u64,
    #[doc = "`pub removed: BTreeSet<String>`"]
    pub removed: BTreeSet<String>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Touched {
    removed: BTreeSet<String>,
    unlinked: bool,
    defined: bool,
}

pub(crate) type Touches = BTreeMap<String, Touched>;

pub(crate) fn of_commit(
    batch: &CommitBatch,
    written: &[WrittenRow],
    linked: &[LinkedRow],
) -> Touches {
    let deleted: BTreeSet<&str> = batch
        .writes
        .iter()
        .filter_map(|write| match write {
            FactWriteRow::Delete { key, .. } => Some(key.as_str()),
            FactWriteRow::Put { .. } => None,
        })
        .chain(batch.facts.iter().filter_map(|fact| match fact {
            FactChange::Delete { key, .. } => Some(key.as_str()),
            FactChange::Create { .. } | FactChange::Set { .. } | FactChange::Transition { .. } => {
                None
            }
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

struct Seen {
    held: Option<(u64, u64)>,
    covered: bool,
    rows: BTreeMap<String, TypeHead>,
}

fn seen<E: SqlEngine>(
    engine: &E,
    object_type: &str,
    (newest, since): (u64, u64),
) -> Result<Seen, CellError> {
    let mut rows = BTreeMap::new();
    let mut held = None;
    for row in engine.query(
        &format!(
            r#"SELECT "object_type","id","written","unlinked","defined" FROM "{TYPE_HEAD}"
            WHERE ("object_type"='' AND "id"='') OR ("object_type"=?1 AND ("id"='' OR "written">?2))"#
        ),
        params![object_type, to_i64(since, "type head")?],
    )? {
        let row = SqlRow(row);
        let number = |at: usize| to_u64(row.get::<i64>(at)?, "type head");
        let (written, unlinked, defined) = (number(2)?, number(3)?, number(4)?);
        if row.get::<String>(0)? == EVERY {
            held = Some((written, unlinked));
        } else {
            let found = TypeHead {
                written,
                unlinked,
                defined,
                removed: BTreeSet::new(),
            };
            rows.insert(row.get(1)?, found);
        }
    }
    Ok(Seen {
        held,
        covered: crate::type_head_core::covers(held, newest, since),
        rows,
    })
}

pub(crate) fn record<E: SqlEngine>(
    engine: &E,
    commit_seq: u64,
    touches: &Touches,
) -> Result<(), CellError> {
    let held = seen(engine, EVERY, (commit_seq, commit_seq))?.held;
    let gap = crate::type_head_core::next_gap(held, commit_seq);
    let at = |happened: bool| if happened { commit_seq } else { 0 };
    let kinds = touches
        .iter()
        .map(|(kind, touched)| (kind.as_str(), "", at(touched.unlinked), at(touched.defined)));
    let removed = touches.iter().flat_map(|(kind, touched)| {
        touched
            .removed
            .iter()
            .map(|id| (kind.as_str(), id.as_str(), 0, 0))
    });
    for (object_type, id, unlinked, defined) in [(EVERY, "", gap, 0)]
        .into_iter()
        .chain(kinds)
        .chain(removed)
    {
        engine.execute_ref(
            &format!(
                r#"INSERT INTO "{TYPE_HEAD}" ("object_type","id","written","unlinked","defined") VALUES (?1,?2,?3,?4,?5)
                ON CONFLICT ("object_type","id") DO UPDATE SET "written"=excluded."written",
                "unlinked"=max("unlinked",excluded."unlinked"),"defined"=max("defined",excluded."defined")"#
            ),
            params_ref![
                object_type,
                id,
                to_i64(commit_seq, "type head")?,
                to_i64(unlinked, "type head")?,
                to_i64(defined, "type head")?
            ],
        )?;
    }
    Ok(())
}

impl<E: SqlEngine> HostReader<'_, E> {
    #[must_use]
    #[doc = "`pub fn kinds_of(&self, object_type: &str) -> BTreeSet<String>`"]
    pub fn kinds_of(&self, object_type: &str) -> BTreeSet<String> {
        let model = self.model();
        model
            .object_types()
            .map(|kind| kind.name.as_str())
            .filter(|kind| *kind == object_type || model.is_a(kind, object_type))
            .map(str::to_owned)
            .collect()
    }

    #[doc = "`pub fn type_head(&self, object_type: &str, since: u64) -> Result<Option<TypeHead>, CellError>`\n\n# Errors\n\n`Result<Option<TypeHead>, CellError>`"]
    pub fn type_head(&self, object_type: &str, since: u64) -> Result<Option<TypeHead>, CellError> {
        self.check_live()?;
        let newest = self.next_commit_seq()?.saturating_sub(1);
        if newest == since {
            return Ok(Some(TypeHead::default()));
        }
        let mut seen = seen(self.conn, object_type, (newest, since))?;
        let head = seen.rows.remove("").unwrap_or_default();
        Ok(seen.covered.then(|| TypeHead {
            removed: seen.rows.into_keys().collect(),
            ..head
        }))
    }

    #[doc = "`pub fn last_written(&self, object_type: &str, id: &str) -> Result<Option<u64>, CellError>`\n\n# Errors\n\n`Result<Option<u64>, CellError>`"]
    pub fn last_written(&self, object_type: &str, id: &str) -> Result<Option<u64>, CellError> {
        self.check_live()?;
        let chain = self.model().chain(object_type)?;
        let root = crate::history_selection::storage_root(object_type, chain)
            .ok_or_else(|| CellError::UnknownObjectType(object_type.to_owned()))?;
        self.conn
            .query_optional(
                &crate::saved_versions::current_commit(),
                params![MAIN_WORLD, root, id],
                |row| row.get::<i64>(0),
            )?
            .map(|commit| to_u64(commit, "commit_seq"))
            .transpose()
    }

    #[doc = "`pub fn ever_saved(&self, object_type: &str) -> Result<bool, CellError>`\n\n# Errors\n\n`Result<bool, CellError>`"]
    pub fn ever_saved(&self, object_type: &str) -> Result<bool, CellError> {
        self.check_live()?;
        let chain = self.model().chain(object_type)?;
        if crate::history_selection::storage_root(object_type, chain).is_none() {
            return Err(CellError::UnknownObjectType(object_type.to_owned()));
        }
        Ok(self
            .conn
            .query_optional(
                crate::saved_versions::ANY_OF_KIND,
                params![object_type],
                |row| row.get::<i64>(0),
            )?
            .is_some())
    }

    #[doc = "`pub fn holds_receipt(&self, base: &LedgerHead) -> Result<bool, CellError>`\n\n# Errors\n\n`Result<bool, CellError>`"]
    pub fn holds_receipt(&self, base: &LedgerHead) -> Result<bool, CellError> {
        Ok(self
            .receipt_at(base.commits)?
            .is_some_and(|receipt| receipt.body.ledger_head == base.hash))
    }
}
