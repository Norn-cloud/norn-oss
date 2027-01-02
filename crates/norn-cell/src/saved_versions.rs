#[cfg(feature = "native")]
mod older_layout;

use std::collections::BTreeMap;
use std::sync::Arc;

use norn_ir::RuntimeValue as Value;
use serde::{Deserialize, Serialize};
use transparency_sha2::{Digest as _, Sha256};

use crate::codec::{canonical_json, canonical_json_and_hash, hash_json};
use crate::commit_log::Entry;
use crate::compression::{PackDictionary, decode_entry, encode_wrapped, stored_bytes};
use crate::engine::{SqlEngine, SqlRow, SqlValue, params, params_ref};
use crate::error::CellError;
use crate::history::{FactSnapshot, unproven_snapshot};
use crate::read::{HostReader, to_i64, to_u64};
use crate::store::FactWriteRow;
use crate::system::{DEFINITION_ACTIVE, DEFINITION_VERSION, META, VERSIONS};
use crate::write::Writer;

#[cfg(feature = "native")]
pub use older_layout::{ConversionStep, Converted, convert_store, convert_store_with};

#[cfg(not(test))]
const TABLE: &str = "_norn_saved_row";
#[cfg(test)]
pub(crate) const TABLE: &str = "_norn_saved_row";
const KIND: &str = "_norn_saved_kind";
pub(crate) const ANY_OF_KIND: &str =
    r#"SELECT 1 FROM "_norn_saved_kind" WHERE "object_type"=?1 LIMIT 1"#;
const ROOT: &str = "_norn_saved_root";
const NAME: &str = "_norn_saved_name";
const NAME_BYTES: usize = 16;

macro_rules! hash_text {
    ($row:literal) => {
        concat!(
            r#"CASE typeof("#,
            $row,
            r#"."hash") WHEN 'blob' THEN lower(hex("#,
            $row,
            r#"."hash")) END"#
        )
    };
}

pub(crate) const JOINED_HASH: &str = hash_text!("fv");

pub(crate) const DDL: [&str; 7] = [
    r#"CREATE TABLE IF NOT EXISTS "_norn_saved_name" ("name" BLOB NOT NULL, "subject" INTEGER NOT NULL, PRIMARY KEY ("name", "subject")) WITHOUT ROWID"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_saved_root" ("id" INTEGER NOT NULL PRIMARY KEY, "name" TEXT NOT NULL UNIQUE)"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_saved_kind" ("id" INTEGER NOT NULL PRIMARY KEY, "object_type" TEXT NOT NULL, "lineage" TEXT NOT NULL, "model" TEXT NOT NULL, "scope" TEXT NOT NULL, "fields" TEXT NOT NULL, UNIQUE ("object_type", "lineage", "model", "scope", "fields"))"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_saved_row" ("row" INTEGER NOT NULL PRIMARY KEY, "subject" INTEGER NOT NULL, "version" INTEGER NOT NULL, "kind" INTEGER NOT NULL, "root" INTEGER NOT NULL, "commit_seq" INTEGER NOT NULL, "place" INTEGER, "charge" INTEGER NOT NULL, "hash" BLOB NOT NULL, "rest" TEXT)"#,
    r#"CREATE UNIQUE INDEX IF NOT EXISTS "_norn_saved_row/version" ON "_norn_saved_row" ("subject", "version")"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_saved_row/commit" ON "_norn_saved_row" ("subject", "commit_seq")"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_saved_row/root" ON "_norn_saved_row" ("root", "commit_seq", "subject")"#,
];

const ROW: &str = concat!(
    r#"v."world", v."root_type", v."id", r."version", r."commit_seq", "#,
    hash_text!("r"),
    r#", r."place", r."rest", k."object_type", k."lineage", k."model", k."scope", k."fields""#
);

#[derive(Debug, Clone)]
pub(crate) struct Pending {
    pub(crate) hash: String,
    pub(crate) snapshot: Option<FactSnapshot>,
}

pub(crate) struct SavedVersion {
    pub(crate) root: String,
    pub(crate) commit_seq: i64,
    pub(crate) snapshot: Hashed,
    pub(crate) hash: String,
    pub(crate) version: u64,
}

pub(crate) struct Hashed {
    snapshot: FactSnapshot,
    hash: String,
}

impl Hashed {
    fn of(snapshot: FactSnapshot) -> Result<Self, CellError> {
        let hash = hash_json(&snapshot)?;
        Ok(Self { snapshot, hash })
    }

    pub(crate) fn hash(&self) -> &str {
        &self.hash
    }

    pub(crate) fn into_snapshot(self) -> FactSnapshot {
        self.snapshot
    }
}

impl std::ops::Deref for Hashed {
    type Target = FactSnapshot;

    fn deref(&self) -> &FactSnapshot {
        &self.snapshot
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Kind {
    object_type: String,
    lineage: Vec<String>,
    model: String,
    scope: String,
    fields: Option<Vec<String>>,
}

struct Row {
    world: String,
    root: String,
    key: String,
    version: u64,
    commit_seq: i64,
    hash: String,
    place: Option<i64>,
    rest: Option<Rest>,
    kind: Option<Kind>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
enum Rest {
    Whole(Box<FactSnapshot>),
    Changed {
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        with: BTreeMap<String, Value>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        without: Vec<String>,
    },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SavedWrites {
    #[serde(default)]
    context_id: Option<i64>,
    #[serde(default)]
    model_hash: Option<String>,
    batch: SavedBatch,
}

impl SavedWrites {
    pub(crate) fn of(journal: &str) -> Result<Self, CellError> {
        serde_json::from_str(journal).map_err(|_err| unproven_snapshot())
    }

    pub(crate) fn at(engine: &impl SqlEngine, commit_seq: u64) -> Result<Arc<Self>, CellError> {
        let journal =
            crate::commit_log::journal_at(engine, commit_seq)?.ok_or_else(unproven_snapshot)?;
        Self::of(&journal).map(Arc::new)
    }
}

#[derive(Debug, Deserialize)]
struct SavedBatch {
    scope: String,
    #[serde(default)]
    writes: Vec<FactWriteRow>,
}

impl Kind {
    fn of(snapshot: &FactSnapshot) -> Self {
        Self {
            object_type: snapshot.object_type.clone(),
            lineage: snapshot.lineage.clone(),
            model: snapshot.model_hash.clone(),
            scope: snapshot.scope.clone(),
            fields: snapshot
                .values
                .as_ref()
                .map(|values| values.keys().cloned().collect()),
        }
    }
}

impl Rest {
    fn between(written: &BTreeMap<String, Value>, saved: &BTreeMap<String, Value>) -> Option<Self> {
        let with: BTreeMap<_, _> = saved
            .iter()
            .filter(|(name, value)| written.get(*name) != Some(*value))
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        let without: Vec<_> = written
            .keys()
            .filter(|name| !saved.contains_key(*name))
            .cloned()
            .collect();
        (!with.is_empty() || !without.is_empty()).then_some(Self::Changed { with, without })
    }
}

impl Row {
    fn read(engine: &impl SqlEngine, row: &SqlRow) -> Result<Self, CellError> {
        let rest = match row.get_ref(7)? {
            SqlValue::Null => None,
            stored => Some(
                serde_json::from_str(&decode_entry(engine, stored)?)
                    .map_err(|_err| unproven_snapshot())?,
            ),
        };
        let texts: [Option<String>; 5] = [
            row.get(8)?,
            row.get(9)?,
            row.get(10)?,
            row.get(11)?,
            row.get(12)?,
        ];
        let kind = match texts {
            [
                Some(object_type),
                Some(lineage),
                Some(model),
                Some(scope),
                Some(fields),
            ] => serde_json::from_str(&lineage)
                .ok()
                .zip(serde_json::from_str(&fields).ok())
                .map(|(lineage, fields)| Kind {
                    object_type,
                    lineage,
                    model,
                    scope,
                    fields,
                }),
            _ => None,
        };
        Ok(Self {
            world: row.get(0)?,
            root: row.get(1)?,
            key: row.get(2)?,
            version: to_u64(row.get(3)?, "fact version")?,
            commit_seq: row.get(4)?,
            hash: row
                .get::<Option<String>>(5)?
                .ok_or_else(unproven_snapshot)?,
            place: row.get(6)?,
            rest,
            kind,
        })
    }

    fn snapshot(&self, kind: Kind, values: Option<BTreeMap<String, Value>>) -> FactSnapshot {
        FactSnapshot {
            world: self.world.clone(),
            root_type: self.root.clone(),
            object_type: kind.object_type,
            lineage: kind.lineage,
            model_hash: kind.model,
            key: self.key.clone(),
            scope: kind.scope,
            version: self.version,
            values,
        }
    }

    fn values(&self, written: &FactWriteRow) -> Option<BTreeMap<String, Value>> {
        let FactWriteRow::Put { values, .. } = written else {
            return None;
        };
        let mut values = values.clone();
        if let Some(Rest::Changed { with, without }) = &self.rest {
            values.extend(with.clone());
            values.retain(|name, _| !without.contains(name));
        }
        Some(values)
    }
}

impl<E: SqlEngine> HostReader<'_, E> {
    pub(crate) fn saved_version(&self, row: &SqlRow) -> Result<SavedVersion, CellError> {
        let row = Row::read(self.conn, row)?;
        let snapshot = match self.pending_snapshot(&row)? {
            Some(snapshot) => Hashed::of(snapshot)?,
            None => self.rebuilt(&row)?,
        };
        Ok(SavedVersion {
            root: row.root,
            commit_seq: row.commit_seq,
            snapshot,
            hash: row.hash,
            version: row.version,
        })
    }

    fn rebuilt(&self, row: &Row) -> Result<Hashed, CellError> {
        rebuilt(self.conn, row, |commit| self.writes_of(commit))
    }

    fn pending_snapshot(&self, row: &Row) -> Result<Option<FactSnapshot>, CellError> {
        let Some((commit, digests)) = self.pending_digests else {
            return Ok(None);
        };
        if to_i64(commit, "commit seq")? != row.commit_seq {
            return Ok(None);
        }
        Ok(digests
            .get(&(row.root.clone(), row.key.clone(), row.version))
            .and_then(|pending| pending.snapshot.clone()))
    }
}

fn rebuilt(
    engine: &impl SqlEngine,
    row: &Row,
    writes: impl FnOnce(u64) -> Result<Arc<SavedWrites>, CellError>,
) -> Result<Hashed, CellError> {
    if let Some(Rest::Whole(snapshot)) = &row.rest {
        return Hashed::of(snapshot.as_ref().clone());
    }
    let writes = writes(to_u64(row.commit_seq, "fact commit")?)?;
    let written = written_at(&writes, row.place)?;
    let values = row.values(written).ok_or_else(unproven_snapshot)?;
    if let Some(kind) = &row.kind {
        let snapshot = Hashed::of(row.snapshot(kind.clone(), Some(values.clone())))?;
        if snapshot.hash() == row.hash {
            return Ok(snapshot);
        }
    }
    let kind = kind_again(engine, row, &writes)?;
    Hashed::of(row.snapshot(kind, Some(values)))
}

fn kind_again(engine: &impl SqlEngine, row: &Row, writes: &SavedWrites) -> Result<Kind, CellError> {
    let (object_type, _) = written_at(writes, row.place)?.target();
    let model = match (writes.context_id, &writes.model_hash) {
        (Some(context), _) => context_model(engine, context)?,
        (None, Some(model)) => model.clone(),
        (None, None) => return Err(unproven_snapshot()),
    };
    let definitions = crate::store::definitions_in_force(engine, row.commit_seq)?;
    let lineage = crate::migration::storage_chains(&definitions, |name| name == object_type)
        .remove(object_type)
        .flatten()
        .ok_or_else(unproven_snapshot)?;
    if crate::history_selection::storage_root(object_type, &lineage) != Some(row.root.as_str()) {
        return Err(unproven_snapshot());
    }
    Ok(Kind {
        object_type: object_type.to_owned(),
        lineage,
        model,
        scope: writes.batch.scope.clone(),
        fields: None,
    })
}

fn written_at(writes: &SavedWrites, place: Option<i64>) -> Result<&FactWriteRow, CellError> {
    place
        .and_then(|place| usize::try_from(place).ok())
        .and_then(|place| writes.batch.writes.get(place))
        .ok_or_else(unproven_snapshot)
}

fn context_model(engine: &impl SqlEngine, context: i64) -> Result<String, CellError> {
    engine
        .query_optional_ref(
            r#"SELECT "id", "model_hash" FROM "_norn_export_context" WHERE "id" = ?1"#,
            params_ref![context],
            |row| {
                crate::history_selection::decode_high_water(Some(row.get(0)?), context)
                    .ok_or_else(unproven_snapshot)?;
                row.get(1)
            },
        )?
        .ok_or_else(unproven_snapshot)
}

pub(crate) struct Header {
    pub(crate) commit_seq: i64,
    pub(crate) hash: String,
    pub(crate) object_type: String,
    pub(crate) lineage: Vec<String>,
    pub(crate) model_hash: String,
    pub(crate) scope: String,
    pub(crate) fields: Option<Vec<String>>,
}

impl<E: SqlEngine> HostReader<'_, E> {
    pub(crate) fn saved_header(
        &self,
        (world, root, key): (&str, &str, &str),
        version: u64,
    ) -> Result<Option<Header>, CellError> {
        let Some(row) = self.conn.query_optional(
            &at_version(),
            params![world, root, key, to_i64(version, "fact version")?],
            |row| Row::read(self.conn, row),
        )?
        else {
            return Ok(None);
        };
        let kind = match (&row.rest, &row.kind) {
            (Some(Rest::Whole(snapshot)), _) => Kind::of(snapshot),
            (_, Some(kind)) => kind.clone(),
            (_, None) => {
                let pending = self.pending_snapshot(&row)?;
                let rebuilt = || self.rebuilt(&row).map(Hashed::into_snapshot);
                Kind::of(&pending.map_or_else(rebuilt, Ok)?)
            }
        };
        if crate::history_selection::storage_root(&kind.object_type, &kind.lineage) != Some(root) {
            return Err(unproven_snapshot());
        }
        Ok(Some(Header {
            commit_seq: row.commit_seq,
            hash: row.hash,
            object_type: kind.object_type,
            lineage: kind.lineage,
            model_hash: kind.model,
            scope: kind.scope,
            fields: kind.fields,
        }))
    }
}

fn name_of(world: &str, key: &str) -> Vec<u8> {
    let mut digest = Sha256::new();
    digest.update(Sha256::digest(world));
    digest.update(key);
    let digest = digest.finalize();
    digest.iter().copied().take(NAME_BYTES).collect()
}

pub(crate) fn no_name_is_lost(
    engine: &impl SqlEngine,
    world: &str,
    key: &str,
) -> Result<(), CellError> {
    let lost = engine.query_optional_ref(
        &format!(
            r#"SELECT COUNT(*) FROM "{NAME}" AS n LEFT JOIN "{VERSIONS}" AS v ON v."subject"=n."subject" WHERE n."name"=?1 AND (v."world" IS NOT ?2 OR v."id" IS NOT ?3 OR v."root_type" IS NOT (SELECT o."name" FROM "{TABLE}" AS r JOIN "{ROOT}" AS o ON o."id"=r."root" WHERE r."subject"=n."subject" AND r."version"=1))"#
        ),
        params_ref![name_of(world, key), world, key],
        |row| row.get::<i64>(0),
    )?;
    if crate::history_selection::decode_high_water(lost, 0) == Some(0) {
        Ok(())
    } else {
        Err(unproven_snapshot())
    }
}

pub(crate) fn keep_name(
    engine: &impl SqlEngine,
    (world, root, key): (&str, &str, &str),
    version: i64,
) -> Result<(), CellError> {
    if crate::history_selection::decode_high_water(Some(version), 1) != Some(1) {
        return Ok(());
    }
    no_name_is_lost(engine, world, key)?;
    engine.execute_ref(
        &format!(
            r#"INSERT INTO "{NAME}" ("name","subject") SELECT ?1,"subject" FROM "{VERSIONS}" WHERE "world"=?2 AND "root_type"=?3 AND "id"=?4"#
        ),
        params_ref![name_of(world, key), world, root, key],
    )
}

fn root_id(engine: &impl SqlEngine, snapshot: &FactSnapshot) -> Result<i64, CellError> {
    let root = crate::history_selection::storage_root(&snapshot.object_type, &snapshot.lineage)
        .filter(|root| *root == snapshot.root_type)
        .ok_or_else(unproven_snapshot)?;
    engine.execute_ref(
        &format!(r#"INSERT OR IGNORE INTO "{ROOT}" ("name") VALUES (?1)"#),
        params_ref![root],
    )?;
    engine
        .query_optional_ref(
            &format!(r#"SELECT "id" FROM "{ROOT}" WHERE "name" = ?1"#),
            params_ref![root],
            |row| row.get(0),
        )?
        .ok_or_else(unproven_snapshot)
}

fn kind_id(engine: &impl SqlEngine, snapshot: &FactSnapshot) -> Result<i64, CellError> {
    let kind = Kind::of(snapshot);
    if crate::history_selection::storage_root(&kind.object_type, &kind.lineage)
        != Some(snapshot.root_type.as_str())
    {
        return Err(unproven_snapshot());
    }
    let lineage = canonical_json(&kind.lineage)?;
    let fields = canonical_json(&kind.fields)?;
    engine.execute_ref(
        &format!(
            r#"INSERT OR IGNORE INTO "{KIND}" ("object_type","lineage","model","scope","fields") VALUES (?1,?2,?3,?4,?5)"#
        ),
        params_ref![kind.object_type, lineage, kind.model, kind.scope, fields],
    )?;
    engine
        .query_optional_ref(
            &format!(
                r#"SELECT "id" FROM "{KIND}" WHERE "object_type"=?1 AND "lineage"=?2 AND "model"=?3 AND "scope"=?4 AND "fields"=?5"#
            ),
            params_ref![kind.object_type, lineage, kind.model, kind.scope, fields],
            |row| row.get(0),
        )?
        .ok_or_else(unproven_snapshot)
}

pub(crate) struct NewRow {
    pub(crate) hash: String,
    pub(crate) pending: Option<FactSnapshot>,
    pub(crate) kind: i64,
    pub(crate) root: i64,
    pub(crate) place: Option<i64>,
    pub(crate) charge: i64,
    pub(crate) rest: SqlValue,
}

impl<E: SqlEngine> Writer<'_, E> {
    pub(crate) fn new_row(
        &self,
        snapshot: FactSnapshot,
        place: Option<usize>,
    ) -> Result<NewRow, CellError> {
        let dictionary = self.model.pack_dictionary();
        let (encoded, hash) = canonical_json_and_hash(&snapshot)?;
        let charge = stored_bytes(&encoded, dictionary, self.conn.payload_limit())?;
        let written = place
            .filter(|_| self.batch().writes.len() <= crate::commit_log::MOST_WRITES)
            .and_then(|place| self.batch().writes.get(place));
        let (place, rest) = match (written, &snapshot.values) {
            (Some(FactWriteRow::Put { values, .. }), Some(saved)) => {
                (place, Rest::between(values, saved))
            }
            _ => (None, Some(Rest::Whole(Box::new(snapshot.clone())))),
        };
        let rest = rest
            .map(|rest| self.stored_rest(&rest))
            .transpose()?
            .unwrap_or(SqlValue::Null);
        Ok(NewRow {
            kind: kind_id(self.conn, &snapshot)?,
            root: root_id(self.conn, &snapshot)?,
            charge: i64::try_from(charge.saturating_add(hash.len()))
                .map_err(|_err| CellError::OutOfRange("snapshot bytes"))?,
            place: place
                .map(i64::try_from)
                .transpose()
                .map_err(|_err| CellError::OutOfRange("write place"))?,
            pending: place.is_some().then_some(snapshot),
            hash,
            rest,
        })
    }

    fn stored_rest(&self, rest: &Rest) -> Result<SqlValue, CellError> {
        encode_wrapped(
            self.conn,
            &canonical_json(rest)?,
            Some(self.model.journal_dictionary()),
        )
    }

    pub(crate) fn check_versions(&self, entry: &Entry) -> Result<(), CellError> {
        let waiting = self.pending_snapshots();
        if waiting.is_empty() {
            return Ok(());
        }
        let writes: SavedWrites = serde_json::from_str(entry.journal())?;
        let long = entry.saves_hashes_here()?;
        for snapshot in waiting {
            let Some(root) =
                crate::history_selection::storage_root(&snapshot.object_type, &snapshot.lineage)
            else {
                return Err(unproven_snapshot());
            };
            let version = to_i64(snapshot.version, "snapshot version")?;
            let row = self
                .conn
                .query_optional(
                    &at_version(),
                    params![self.world, root, snapshot.key.as_str(), version],
                    |row| Row::read(self.conn, row),
                )?
                .ok_or_else(unproven_snapshot)?;
            let reads_back = !long
                && written_at(&writes, row.place)
                    .ok()
                    .and_then(|written| row.values(written))
                    .zip(row.kind.clone())
                    .map(|(values, kind)| hash_json(&row.snapshot(kind, Some(values))))
                    .transpose()?
                    .is_some_and(|hash| hash == row.hash);
            if !reads_back {
                self.save_whole(snapshot)?;
            }
        }
        Ok(())
    }

    fn save_whole(&self, snapshot: &FactSnapshot) -> Result<(), CellError> {
        save_whole(self.conn, snapshot, Some(self.model.journal_dictionary()))
    }
}

fn save_whole(
    engine: &impl SqlEngine,
    snapshot: &FactSnapshot,
    dictionary: Option<&PackDictionary>,
) -> Result<(), CellError> {
    let root = crate::history_selection::storage_root(&snapshot.object_type, &snapshot.lineage)
        .ok_or_else(unproven_snapshot)?;
    let rest = Rest::Whole(Box::new(snapshot.clone()));
    let rest = encode_wrapped(engine, &canonical_json(&rest)?, dictionary)?;
    let version = to_i64(snapshot.version, "snapshot version")?;
    engine.execute_ref(
            &format!(
                r#"UPDATE "{TABLE}" SET "place"=NULL, "rest"=?5 WHERE "version"=?4 AND "subject"=(SELECT "subject" FROM "{VERSIONS}" WHERE "world"=?1 AND "root_type"=?2 AND "id"=?3)"#
            ),
            params_ref![snapshot.world, root, snapshot.key, version, rest],
        )
}

fn from_key() -> String {
    format!(
        r#"FROM "{VERSIONS}" AS v JOIN "{TABLE}" AS r ON r."subject" = v."subject" LEFT JOIN "{KIND}" AS k ON k."id" = r."kind""#
    )
}

pub(crate) fn keep_version() -> String {
    format!(
        r#"INSERT INTO "{VERSIONS}" ("world","root_type","id","version","subject") VALUES (?1,?2,?3,?4,1+MAX(COALESCE((SELECT MAX("subject") FROM "{VERSIONS}"),0),COALESCE((SELECT MAX("subject") FROM "{TABLE}"),0))) ON CONFLICT ("world","root_type","id") DO UPDATE SET "version"=excluded."version""#
    )
}

pub(crate) fn insert() -> String {
    format!(
        r#"INSERT INTO "{TABLE}" ("subject","version","kind","root","commit_seq","place","charge","hash","rest") VALUES ((SELECT "subject" FROM "{VERSIONS}" WHERE "world"=?1 AND "root_type"=?2 AND "id"=?3),?4,?5,?6,?7,?8,?9,?10,?11)"#
    )
}

pub(crate) fn at_version() -> String {
    let from = from_key();
    format!(
        r#"SELECT {ROW} {from} WHERE v."world"=?1 AND v."root_type"=?2 AND v."id"=?3 AND r."version"=?4"#
    )
}

fn in_any_root() -> String {
    format!(r#"v."world"=?1 AND v."root_type" IN (SELECT "name" FROM "{ROOT}") AND v."id"=?2"#)
}

pub(crate) fn at_version_in_any_root() -> String {
    let (from, place) = (from_key(), in_any_root());
    format!(r#"SELECT {ROW} {from} WHERE {place} AND r."version"=?3"#)
}

pub(crate) fn current_commit() -> String {
    format!(
        r#"SELECT fv."commit_seq" FROM "{VERSIONS}" AS v JOIN "{TABLE}" AS fv ON fv."subject"=v."subject" AND fv."version"=v."version" WHERE v."world"=?1 AND v."root_type"=?2 AND v."id"=?3"#
    )
}

pub(crate) fn of_commit() -> String {
    let from = from_key();
    format!(
        r#"SELECT {ROW} {from} WHERE v."world"=?1 AND r."commit_seq"=?2 AND v."root_type"=?3 AND v."id"=?4 ORDER BY r."version" LIMIT 4097"#
    )
}

pub(crate) fn of_commit_in_any_root() -> String {
    let (from, place) = (from_key(), in_any_root());
    format!(
        r#"SELECT {ROW} {from} WHERE {place} AND r."commit_seq"=?3 ORDER BY r."version",v."root_type" LIMIT 4097"#
    )
}

fn charged(frontier: &str) -> String {
    format!(
        r#"SELECT v."root_type",r."version",r."commit_seq",r."charge"+128,v."version" FROM "{VERSIONS}" AS v LEFT JOIN "{TABLE}" AS r ON r."subject"=v."subject" AND r."commit_seq"<={frontier}"#
    )
}

pub(crate) fn charged_through() -> String {
    let charged = charged("?4");
    format!(
        r#"{charged} WHERE v."world"=?1 AND v."root_type"=?2 AND v."id"=?3 ORDER BY r."commit_seq" DESC,r."version" DESC"#
    )
}

pub(crate) fn charged_through_in_any_root() -> String {
    let (charged, place) = (charged("?3"), in_any_root());
    format!(
        r#"{charged} WHERE {place} ORDER BY r."commit_seq" DESC,r."version" DESC,v."root_type" ASC"#
    )
}

pub(crate) fn marking_state() -> String {
    let from = from_key();
    format!(
        r#"SELECT k."object_type", r."commit_seq", (SELECT "value" FROM "{META}" WHERE "key"=?5), COALESCE((SELECT "commit_seq" FROM "_norn_clock" WHERE "id"=1),0) {from} WHERE v."world"=?1 AND v."root_type"=?2 AND v."id"=?3 AND r."version"=?4"#
    )
}

pub(crate) fn commitments() -> String {
    let (from, hash) = (from_key(), hash_text!("r"));
    format!(
        r#"SELECT v."world", k."object_type", v."id", r."version", {hash} {from}
        WHERE v."world" = ?1 AND v."root_type" = ?2 AND k."object_type" = ?3 AND v."id" = ?4
        AND r."version" = ?5 LIMIT 2"#
    )
}

pub(crate) fn joined([world, root, key, version]: [&str; 4]) -> String {
    format!(
        r#"LEFT JOIN "{VERSIONS}" AS fs ON fs.world = {world} AND fs.root_type = {root}
            AND fs.id = {key}
        LEFT JOIN "{TABLE}" AS fv ON fv.subject = fs.subject AND fv.version = {version}
        LEFT JOIN "{KIND}" AS fk ON fk.id = fv.kind"#
    )
}

pub(crate) fn lives_or_lost_a_version(table: &str, world_column: &str) -> String {
    format!(
        r#"SELECT 1 WHERE EXISTS (SELECT 1 FROM {table} WHERE {world_column}=?1) OR EXISTS (SELECT 1 FROM "{VERSIONS}" AS held WHERE held."world"=?1 AND held."root_type"=?2 AND (SELECT count(*) FROM "{TABLE}" AS kept JOIN "{KIND}" AS k ON k."id"=kept."kind" WHERE kept."subject"=held."subject" AND kept."version">=1 AND kept."version"<=held."version" AND k."object_type" IN (SELECT value FROM json_each(?3))) < held."version")"#
    )
}

pub(crate) fn any_of_type() -> String {
    let (held, root) = (held_worlds(), root_of("held.world", "?1"));
    format!(
        r#"{held}
        SELECT 1 FROM "{TABLE}" AS r LEFT JOIN "{KIND}" AS k ON k."id" = r."kind"
        WHERE r."root" IN (SELECT {root} FROM held WHERE held.world IS NOT NULL)
            AND (k."id" IS NULL OR k."object_type" = ?2) LIMIT 1"#
    )
}

fn held_worlds() -> String {
    format!(
        r#"WITH RECURSIVE held(world) AS (
            SELECT MIN(world) FROM "{VERSIONS}"
            UNION ALL SELECT (SELECT MIN(world) FROM "{VERSIONS}" WHERE world > held.world)
            FROM held WHERE held.world IS NOT NULL)"#
    )
}

pub(crate) fn charge_at_version() -> String {
    format!(
        r#"SELECT r."commit_seq", r."charge"+128, v."version" FROM "{VERSIONS}" AS v JOIN "{TABLE}" AS r ON r."subject"=v."subject" WHERE v."world"=?1 AND v."root_type"=?2 AND v."id"=?3 AND r."version"=?4"#
    )
}

pub(crate) fn worlds() -> String {
    let held = held_worlds();
    format!(
        r#"{held}
        SELECT held.world FROM held WHERE EXISTS (SELECT 1 FROM "{VERSIONS}" AS v
            WHERE v.world = held.world AND v.root_type = ?1)"#
    )
}

fn root_of(world: &str, root: &str) -> String {
    format!(
        r#"COALESCE((SELECT "id" FROM "{ROOT}" WHERE "name" = {root}), (SELECT r2."root" FROM "{VERSIONS}" AS v2 JOIN "{TABLE}" AS r2 ON r2."subject" = v2."subject" WHERE v2."world" = {world} AND v2."root_type" = {root} LIMIT 1))"#
    )
}

fn in_root() -> String {
    let root = root_of("?1", "?2");
    format!(
        r#"FROM "{TABLE}" AS r JOIN "{VERSIONS}" AS v ON v."subject" = r."subject" LEFT JOIN "{KIND}" AS k ON k."id" = r."kind" WHERE v."world" = ?1 AND r."root" = {root}"#
    )
}

pub(crate) fn after() -> String {
    let from = in_root();
    format!(
        r#"SELECT k."object_type", r."commit_seq", r."subject", r."version" {from}
            AND (r."commit_seq", r."subject", r."version") > (?3, ?4, ?5)
        ORDER BY r."commit_seq", r."subject", r."version" LIMIT ?6"#
    )
}

pub(crate) fn changed_since(most: usize) -> String {
    let from = in_root();
    format!(r#"SELECT DISTINCT v."id" {from} AND r."commit_seq" > ?3 LIMIT {most}"#)
}

pub(crate) fn any_rewritten_since() -> String {
    let (main, other) = (root_of("?1", "?3"), root_of("?2", "?3"));
    format!(
        r#"SELECT 1 FROM "{TABLE}" AS r JOIN "{VERSIONS}" AS v ON v."subject" = r."subject"
        WHERE v."world" IN (?1,?2) AND r."root" = COALESCE({main}, {other})
            AND r."commit_seq" > ?4 AND r."version" > 1 LIMIT 1"#
    )
}

pub(crate) fn older_records() -> String {
    format!(
        r#"SELECT v.id, v.version, (
            SELECT f.commit_seq FROM "{TABLE}" AS f
            WHERE f.subject = v.subject AND f.version = v.version), (
            SELECT d.commit_seq FROM "{DEFINITION_ACTIVE}" AS a
            JOIN "{DEFINITION_VERSION}" AS d ON d.version = a.version WHERE a.id = 1)
        FROM "{VERSIONS}" AS v
        WHERE v.world = ?1 AND v.root_type = ?2 AND v.id > ?3 ORDER BY v.id LIMIT ?4"#
    )
}

pub(crate) fn older_hashes() -> String {
    let hash = hash_text!("f");
    format!(
        r#"SELECT v.id, {hash} FROM json_each(?3) AS q
        CROSS JOIN "{VERSIONS}" AS v ON v.world = ?1 AND v.root_type = ?2
            AND v.id = json_extract(q.value, '$[0]')
        CROSS JOIN "{TABLE}" AS f ON f.subject = v.subject
            AND f.version = json_extract(q.value, '$[1]')"#
    )
}

pub(crate) fn newest_row(engine: &impl SqlEngine) -> Result<i64, CellError> {
    to_i64(
        crate::commit_log::highest(engine, TABLE, "row")?,
        "saved row",
    )
}

pub(crate) fn hashes_of_rows() -> String {
    let hash = hash_text!("r");
    format!(
        r#"SELECT r."row", {hash} FROM json_each(?1) AS q CROSS JOIN "{TABLE}" AS r
        WHERE r."row" >= json_extract(q.value, '$[0]')
            AND r."row" < json_extract(q.value, '$[0]') + json_extract(q.value, '$[1]')
            AND r."commit_seq" = json_extract(q.value, '$[2]')"#
    )
}
