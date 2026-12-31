use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, Rows, Statement};

use super::{MOST_JOURNAL_BYTES, MOST_WRITES, Rest, Row, SavedWrites, TABLE};
use crate::codec::canonical_json;
use crate::compression::{decode_payload, encode_payload};
use crate::engine::{NativeEngine, SqlEngine, SqlValue, params_ref};
use crate::engine_release::{
    EXPORTS, EngineStamp, LAYOUT_VERSION, OLD_HISTORY, STAMP_KEY, StoredVersion, admit,
};
use crate::error::CellError;
use crate::history::{FactSnapshot, unproven_snapshot};
use crate::open_checkpoint::CHECKPOINT_META_KEY;
use crate::read::{to_i64, to_u64};
use crate::store::{FactWriteRow, has_table, meta_get, meta_insert};
use crate::system::{META, VERSIONS};

const CONVERTING: &str = "converting";
const OPENED: &str = "another process has it open";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConversionStep {
    Locked,
    BackedUp,
    Built,
    Compared,
    Marked,
    Replaced,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Converted {
    pub versions: u64,
    pub backup: PathBuf,
}

struct Moving {
    held: u32,
}

struct Older {
    world: String,
    commit_seq: i64,
    hash: String,
    charge: i64,
    snapshot: FactSnapshot,
}

pub fn convert_store(path: &Path) -> Result<Converted, CellError> {
    convert_store_with(path, &mut |_step| Ok(()))
}

pub fn convert_store_with(
    path: &Path,
    after: &mut dyn FnMut(ConversionStep) -> Result<(), CellError>,
) -> Result<Converted, CellError> {
    let path = &path.canonicalize().map_err(|error| failed(&error))?;
    let from = Moving {
        held: EXPORTS.upgrades_from,
    }
    .locked(path)?;
    let stamp = older_stamp(&from)?;
    let moving = Moving {
        held: serde_json::from_str::<EngineStamp>(&stamp)?.storage,
    };
    after(ConversionStep::Locked)?;
    let backup = moving.back_up(&from, path, &stamp)?;
    after(ConversionStep::BackedUp)?;
    let next = beside(path, ".converting-21");
    let versions = moving.build(&from, &next)?;
    after(ConversionStep::Built)?;
    moving.compare(&from, &next)?;
    std::fs::set_permissions(
        &next,
        std::fs::metadata(path)
            .map_err(|error| failed(&error))?
            .permissions(),
    )
    .map_err(|error| failed(&error))?;
    moving.synced(&next)?;
    after(ConversionStep::Compared)?;
    moving.mark(&from, &stamp)?;
    after(ConversionStep::Marked)?;
    moving.without_sidecars(path)?;
    moving.renamed(&next, path)?;
    after(ConversionStep::Replaced)?;
    drop(from);
    Ok(Converted { versions, backup })
}

fn failed(error: &std::io::Error) -> CellError {
    CellError::Engine(format!("the store was not converted: {error}"))
}

fn stopped(reason: &str) -> CellError {
    CellError::Engine(format!("the store was not converted: {reason}"))
}

fn backwards() -> CellError {
    stopped("its stamp names a newer layout")
}

fn beside(path: &Path, ending: &str) -> PathBuf {
    let mut name = OsString::from(path);
    name.push(ending);
    PathBuf::from(name)
}

fn older_stamp(from: &NativeEngine) -> Result<String, CellError> {
    if !has_table(from, META)? || !has_table(from, OLD_HISTORY)? {
        return Err(stopped("it does not have the older layout"));
    }
    let found = match meta_get(from, CONVERTING)? {
        Some(stamp) => Some(stamp),
        None => meta_get(from, STAMP_KEY)?,
    };
    let stamp = found.ok_or_else(|| stopped("it has no engine stamp"))?;
    admit(&StoredVersion::Stamped(stamp.clone()), EXPORTS)?;
    Ok(stamp)
}

impl Moving {
    fn run(&self, conn: &Connection, sql: &str) -> Result<(), CellError> {
        if crate::marking_evidence::raised_version(self.held, LAYOUT_VERSION) != LAYOUT_VERSION {
            return Err(backwards());
        }
        Ok(conn.execute_batch(sql)?)
    }

    fn change(&self, conn: &Connection, sql: &str, values: &[&str]) -> Result<(), CellError> {
        if crate::marking_evidence::raised_version(self.held, LAYOUT_VERSION) != LAYOUT_VERSION {
            return Err(backwards());
        }
        conn.execute(sql, rusqlite::params_from_iter(values))?;
        Ok(())
    }

    fn one<T: rusqlite::types::FromSql>(
        &self,
        conn: &Connection,
        sql: &str,
    ) -> Result<T, CellError> {
        if crate::marking_evidence::raised_version(self.held, LAYOUT_VERSION) != LAYOUT_VERSION {
            return Err(backwards());
        }
        Ok(conn.query_row(sql, [], |row| row.get(0))?)
    }

    fn rows<'s>(&self, statement: &'s mut Statement<'_>) -> Result<Rows<'s>, CellError> {
        if crate::marking_evidence::raised_version(self.held, LAYOUT_VERSION) != LAYOUT_VERSION {
            return Err(backwards());
        }
        Ok(statement.query([])?)
    }

    fn new_stamp(&self) -> Result<String, CellError> {
        let storage = crate::marking_evidence::raised_version(self.held, LAYOUT_VERSION);
        Ok(serde_json::to_string(&EngineStamp::of(storage))?)
    }

    fn synced(&self, path: &Path) -> Result<(), CellError> {
        if crate::marking_evidence::raised_version(self.held, LAYOUT_VERSION) != LAYOUT_VERSION {
            return Err(backwards());
        }
        let file = OpenOptions::new()
            .read(true)
            .open(path)
            .map_err(|error| failed(&error))?;
        file.sync_all().map_err(|error| failed(&error))
    }

    fn renamed(&self, from: &Path, to: &Path) -> Result<(), CellError> {
        if crate::marking_evidence::raised_version(self.held, LAYOUT_VERSION) != LAYOUT_VERSION {
            return Err(backwards());
        }
        std::fs::rename(from, to).map_err(|error| failed(&error))?;
        to.parent().map_or(Ok(()), |folder| self.synced(folder))
    }

    fn removed(&self, path: &Path) -> Result<(), CellError> {
        if crate::marking_evidence::raised_version(self.held, LAYOUT_VERSION) != LAYOUT_VERSION {
            return Err(backwards());
        }
        match std::fs::remove_file(path) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(failed(&error)),
            Ok(()) | Err(_) => Ok(()),
        }
    }

    fn without_sidecars(&self, path: &Path) -> Result<(), CellError> {
        if crate::marking_evidence::raised_version(self.held, LAYOUT_VERSION) != LAYOUT_VERSION {
            return Err(backwards());
        }
        for ending in ["-wal", "-shm"] {
            if beside(path, ending)
                .try_exists()
                .map_err(|error| failed(&error))?
            {
                return Err(stopped(OPENED));
            }
        }
        let journal = beside(path, "-journal");
        match std::fs::read(&journal) {
            Ok(bytes) if bytes.iter().take(8).all(|byte| *byte == 0) => self.removed(&journal),
            Ok(_) => Err(stopped("a transaction was left open")),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(failed(&error)),
        }
    }

    fn locked(&self, path: &Path) -> Result<NativeEngine, CellError> {
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        self.run(&conn, "PRAGMA busy_timeout = 5000")?;
        let asked: String = self.one(&conn, "PRAGMA journal_mode = DELETE")?;
        self.run(
            &conn,
            "PRAGMA synchronous = EXTRA; PRAGMA locking_mode = EXCLUSIVE; BEGIN EXCLUSIVE; COMMIT",
        )?;
        let held: String = self.one(&conn, "PRAGMA journal_mode")?;
        if [asked, held].iter().any(|mode| mode != "delete") {
            return Err(stopped(OPENED));
        }
        NativeEngine::configured(conn)
    }

    fn set_meta(&self, engine: &NativeEngine, key: &str, value: &str) -> Result<(), CellError> {
        let sql = format!(r#"UPDATE "{META}" SET "value"=?2 WHERE "key"=?1"#);
        self.change(&engine.conn, &sql, &[key, value])
    }

    fn forget_meta(&self, engine: &NativeEngine, key: &str) -> Result<(), CellError> {
        let sql = format!(r#"DELETE FROM "{META}" WHERE "key"=?1"#);
        self.change(&engine.conn, &sql, &[key])
    }

    fn copied(&self, from: &NativeEngine, to: &Path) -> Result<NativeEngine, CellError> {
        for ending in ["", "-journal", "-wal", "-shm"] {
            self.removed(&beside(to, ending))?;
        }
        from.backup_to_file(to)?;
        let copy = NativeEngine::configured(Connection::open(to)?)?;
        self.run(
            &copy.conn,
            "PRAGMA synchronous = FULL; PRAGMA foreign_keys = OFF",
        )?;
        Ok(copy)
    }

    fn back_up(&self, from: &NativeEngine, path: &Path, stamp: &str) -> Result<PathBuf, CellError> {
        let partial = beside(path, ".before-21.partial");
        let copy = self.copied(from, &partial)?;
        if meta_get(&copy, CONVERTING)?.is_some() {
            copy.transaction(|| {
                self.set_meta(&copy, STAMP_KEY, stamp)?;
                self.forget_meta(&copy, CONVERTING)
            })?;
        }
        drop(copy);
        self.synced(&partial)?;
        let mut backup = beside(path, ".before-21");
        let mut copies = 1_u32;
        while backup.try_exists().map_err(|error| failed(&error))? {
            copies = copies.saturating_add(1);
            backup = beside(path, &format!(".before-21-{copies}"));
        }
        self.renamed(&partial, &backup)?;
        Ok(backup)
    }

    fn build(&self, from: &NativeEngine, next: &Path) -> Result<u64, CellError> {
        let to = self.copied(from, next)?;
        let versions = to.transaction(|| {
            self.run(
                &to.conn,
                &format!(
                    r#"CREATE TEMP TABLE "kept_versions" AS SELECT * FROM "{VERSIONS}" ORDER BY rowid; DROP TABLE "{VERSIONS}""#
                ),
            )?;
            crate::system::init_core_tables(&to)?;
            self.run(
                &to.conn,
                &format!(
                    r#"INSERT INTO "{VERSIONS}" ("world","root_type","id","version","subject") SELECT "world","root_type","id","version",ROW_NUMBER() OVER (ORDER BY rowid) FROM "kept_versions""#
                ),
            )?;
            let versions = self.move_versions(&to)?;
            self.run(&to.conn, &format!(r#"DROP TABLE "{OLD_HISTORY}""#))?;
            self.forget_meta(&to, CHECKPOINT_META_KEY)?;
            self.forget_meta(&to, CONVERTING)?;
            self.set_meta(&to, STAMP_KEY, &self.new_stamp()?)?;
            Ok::<_, CellError>(versions)
        })?;
        drop(to);
        self.run(&Connection::open(next)?, "VACUUM")?;
        Ok(versions)
    }

    fn older_places(&self, engine: &NativeEngine) -> Result<Vec<i64>, CellError> {
        let sql = format!(r#"SELECT rowid FROM "{OLD_HISTORY}" ORDER BY "commit_seq", rowid"#);
        let mut statement = engine.conn.prepare(&sql)?;
        let places = self.rows(&mut statement)?.mapped(|row| row.get(0));
        Ok(places.collect::<Result<_, _>>()?)
    }

    fn move_versions(&self, to: &NativeEngine) -> Result<u64, CellError> {
        let mut journal: Option<(i64, Option<SavedWrites>)> = None;
        let mut moved = 0_u64;
        for place in self.older_places(to)? {
            let old = older(to, place)?;
            if journal
                .as_ref()
                .is_none_or(|(commit, _)| *commit != old.commit_seq)
            {
                journal = Some((old.commit_seq, short_writes(to, old.commit_seq)));
            }
            let writes = journal.as_ref().and_then(|(_, writes)| writes.as_ref());
            self.move_version(to, &old, writes)?;
            moved = moved.saturating_add(1);
        }
        Ok(moved)
    }

    fn move_version(
        &self,
        to: &NativeEngine,
        old: &Older,
        writes: Option<&SavedWrites>,
    ) -> Result<(), CellError> {
        if let Some((place, rest)) = writes.and_then(|writes| written_in(old, writes)) {
            insert(to, old, Some(place), rest.as_ref())?;
            if reads_back(to, old)? {
                return Ok(());
            }
            let last =
                format!(r#"DELETE FROM "{TABLE}" WHERE "row"=(SELECT MAX("row") FROM "{TABLE}")"#);
            self.change(&to.conn, &last, &[])?;
        }
        let whole = Rest::Whole(Box::new(old.snapshot.clone()));
        insert(to, old, None, Some(&whole))
    }

    fn compare(&self, from: &NativeEngine, next: &Path) -> Result<(), CellError> {
        let to = NativeEngine::open_read_only(next)?;
        let places = self.older_places(from)?;
        let kept: i64 = self.one(&to.conn, &format!(r#"SELECT COUNT(*) FROM "{TABLE}""#))?;
        if usize::try_from(kept).ok() != Some(places.len()) {
            return Err(stopped("the new file has another number of versions"));
        }
        for place in places {
            if !reads_back(&to, &older(from, place)?)? {
                return Err(stopped("a version reads differently in the new file"));
            }
        }
        self.same_rows(
            from,
            &to,
            &format!(
                r#"SELECT "world","root_type","id","version" FROM "{VERSIONS}" ORDER BY rowid"#
            ),
        )?;
        self.same_rows(
            from,
            &to,
            &format!(
                r#"SELECT "key","value" FROM "{META}" WHERE "key" NOT IN ('{STAMP_KEY}','{CONVERTING}','{CHECKPOINT_META_KEY}') ORDER BY "key""#
            ),
        )?;
        let (old, new) = (self.parts(from)?, self.parts(&to)?);
        for ((kind, name), sql) in &old {
            if new.get(&(kind.clone(), name.clone())) != Some(sql) {
                return Err(stopped(&format!("the new file changes {name}")));
            }
            if kind == "table" && name != META {
                let table = norn_projections::sqlite_ddl::quote_identifier(name);
                self.same_rows(from, &to, &format!("SELECT * FROM {table} NOT INDEXED"))?;
            }
        }
        Ok(())
    }

    fn parts(
        &self,
        engine: &NativeEngine,
    ) -> Result<BTreeMap<(String, String), String>, CellError> {
        let mut statement = engine.conn.prepare(&format!(
            r#"SELECT "type","name","sql" FROM sqlite_master WHERE "sql" IS NOT NULL AND "tbl_name" NOT IN ('{OLD_HISTORY}','{VERSIONS}')"#
        ))?;
        let parts = self
            .rows(&mut statement)?
            .mapped(|row| Ok(((row.get(0)?, row.get(1)?), row.get(2)?)));
        Ok(parts.collect::<Result<_, _>>()?)
    }

    fn same_rows(
        &self,
        from: &NativeEngine,
        to: &NativeEngine,
        sql: &str,
    ) -> Result<(), CellError> {
        let (mut old, mut new) = (from.conn.prepare(sql)?, to.conn.prepare(sql)?);
        let columns = old.column_count();
        let (mut old, mut new) = (self.rows(&mut old)?, self.rows(&mut new)?);
        loop {
            let same = match (old.next()?, new.next()?) {
                (None, None) => return Ok(()),
                (Some(old), Some(new)) => {
                    let mut same = true;
                    for column in 0..columns {
                        same &= old.get_ref(column)? == new.get_ref(column)?;
                    }
                    same
                }
                (Some(_), None) | (None, Some(_)) => false,
            };
            if !same {
                return Err(stopped(&format!("the new file answers another row: {sql}")));
            }
        }
    }

    fn mark(&self, from: &NativeEngine, stamp: &str) -> Result<(), CellError> {
        from.transaction(|| {
            if meta_get(from, CONVERTING)?.is_none() {
                meta_insert(from, CONVERTING, stamp)?;
            }
            self.set_meta(from, STAMP_KEY, &self.new_stamp()?)
        })
    }
}

fn older(engine: &NativeEngine, place: i64) -> Result<Older, CellError> {
    let sql = format!(
        r#"SELECT "world","root_type","object_type","id","version","commit_seq","snapshot","hash",octet_length("snapshot")+octet_length("hash") FROM "{OLD_HISTORY}" WHERE rowid=?1"#
    );
    let found = engine.query_optional_ref(&sql, params_ref![place], |row| {
        let snapshot: FactSnapshot =
            serde_json::from_str(&decode_payload(engine, row.get_ref(6)?)?)
                .map_err(|_err| unproven_snapshot())?;
        let root = crate::history_selection::storage_root(&snapshot.object_type, &snapshot.lineage);
        if root != Some(snapshot.root_type.as_str()) {
            return Err(unproven_snapshot());
        }
        let named = [
            &snapshot.world,
            &snapshot.root_type,
            &snapshot.object_type,
            &snapshot.key,
        ];
        for (at, name) in named.into_iter().enumerate() {
            if row.get::<String>(at)? != *name {
                return Err(unproven_snapshot());
            }
        }
        if to_u64(row.get(4)?, "fact version")? != snapshot.version {
            return Err(unproven_snapshot());
        }
        Ok(Older {
            world: snapshot.world.clone(),
            commit_seq: row.get(5)?,
            hash: row.get(7)?,
            charge: row.get(8)?,
            snapshot,
        })
    })?;
    found.ok_or_else(unproven_snapshot)
}

fn short_writes(engine: &NativeEngine, commit_seq: i64) -> Option<SavedWrites> {
    super::saved_writes(engine, commit_seq)
        .ok()
        .filter(|(writes, bytes)| {
            *bytes <= MOST_JOURNAL_BYTES && writes.batch.writes.len() <= MOST_WRITES
        })
        .map(|(writes, _)| writes)
}

fn written_in(old: &Older, writes: &SavedWrites) -> Option<(usize, Option<Rest>)> {
    let saved = old.snapshot.values.as_ref()?;
    let mut found = None;
    for (place, write) in writes.batch.writes.iter().enumerate() {
        let FactWriteRow::Put { values, .. } = write else {
            continue;
        };
        if write.target() != (&old.snapshot.object_type, &old.snapshot.key) {
            continue;
        }
        let rest = Rest::between(values, saved);
        if rest.is_none() {
            return Some((place, None));
        }
        found = Some((place, rest));
    }
    found
}

fn insert(
    to: &NativeEngine,
    old: &Older,
    place: Option<usize>,
    rest: Option<&Rest>,
) -> Result<(), CellError> {
    let root =
        crate::history_selection::storage_root(&old.snapshot.object_type, &old.snapshot.lineage)
            .ok_or_else(unproven_snapshot)?;
    let place = place
        .map(i64::try_from)
        .transpose()
        .map_err(|_err| CellError::OutOfRange("write place"))?;
    let rest = match rest {
        Some(rest) => encode_payload(&canonical_json(rest)?, None, to.payload_limit())?,
        None => SqlValue::Null,
    };
    to.execute_ref(
        &super::insert(),
        params_ref![
            old.world,
            root,
            old.snapshot.key,
            to_i64(old.snapshot.version, "fact version")?,
            super::kind_id(to, &old.snapshot)?,
            super::root_id(to, &old.snapshot)?,
            old.commit_seq,
            place,
            old.charge,
            old.hash,
            rest
        ],
    )
}

fn reads_back(to: &NativeEngine, old: &Older) -> Result<bool, CellError> {
    let version = to_i64(old.snapshot.version, "fact version")?;
    let root =
        crate::history_selection::storage_root(&old.snapshot.object_type, &old.snapshot.lineage)
            .ok_or_else(unproven_snapshot)?;
    let row = to.query_optional_ref(
        &super::at_version(),
        params_ref![old.world, root, old.snapshot.key, version],
        |row| Row::read(to, row),
    )?;
    let Some(row) = row else { return Ok(false) };
    if row.commit_seq != old.commit_seq || row.hash != old.hash {
        return Ok(false);
    }
    match super::rebuilt(to, &row) {
        Ok(snapshot) => Ok(canonical_json(&snapshot)? == canonical_json(&old.snapshot)?),
        Err(CellError::HistoricalValueUnproven(_)) => Ok(false),
        Err(error) => Err(error),
    }
}
