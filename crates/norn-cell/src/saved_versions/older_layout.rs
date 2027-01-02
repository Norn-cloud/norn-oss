use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use norn_ir::canonical::nfc;
use serde::Deserialize;

use rusqlite::{Connection, OpenFlags, Rows, Statement};

use super::{Kind, NAME, ROOT, Rest, Row, TABLE};
use crate::action_sight::Sight;
use crate::codec::{canonical_json, hash_json};
use crate::commit_log::stored_rows;
use crate::compression::{PackDictionary, decode_payload, encode_wrapped};
use crate::engine::{NativeEngine, SqlEngine, SqlRow, SqlValue, SqlValueRef, params_ref};
use crate::engine_release::{
    Admission, CONVERTING, EXPORTS, EngineStamp, EngineVersion, FIRST_LAYOUT_VERSION,
    LAYOUT_VERSION, OLD_HISTORY, STAMP_KEY, StoredVersion, THIS_ENGINE, admit,
};
use crate::error::CellError;
use crate::export::ExportRecord;
use crate::export_journal::{Around, Contexts};
use crate::history::{FactSnapshot, unproven_snapshot};
use crate::open_checkpoint::CHECKPOINT_META_KEY;
use crate::read::{LedgerEntry, entry_hash_with_pin, to_i64, to_u64};
use crate::store::{FactWriteRow, Receipt, ReceiptBody, has_table, meta_get, meta_insert};
use crate::system::{GENESIS_HASH, LEDGER, MARKING_SNAPSHOT, META, PACK_DICT, VERSIONS};

const OLD_RECEIPT: &str = "_norn_receipt";
const OLD_JOURNAL: &str = "_norn_export_journal";
const OLD_SIGHT: &str = "_norn_action_sight";
const CONTEXT: &str = "_norn_export_context";
const OPENED: &str = "another process has it open";
const ANY_LAYOUT: EngineVersion = EngineVersion {
    storage: LAYOUT_VERSION,
    reads_through: THIS_ENGINE.reads_through,
    upgrades_from: EXPORTS.upgrades_from,
};
const WITH_THE_LOG: EngineVersion = EngineVersion {
    storage: LAYOUT_VERSION,
    reads_through: THIS_ENGINE.reads_through,
    upgrades_from: FIRST_LAYOUT_VERSION,
};
const CLOCK: &str = "_norn_clock";
const OLD_NODES: &str = "_norn_merkle_node";
const OLD_COMMIT_INDEX: &str = "_norn_saved_row/commit";
const KEYED: [Rebuilt; 2] = [
    Rebuilt {
        table: MARKING_SNAPSHOT,
        columns: r#""world","object_type","id","version","is_current","nonempty_slots""#,
        filled: "",
        order: "1,2,3,4,5",
    },
    Rebuilt {
        table: CLOCK,
        columns: r#""id","logical_time","commit_seq","receipt_hash""#,
        filled: r#","peaks""#,
        order: "1",
    },
];
const SUBJECTS: Rebuilt = Rebuilt {
    table: VERSIONS,
    columns: r#""world","root_type","id","version","subject""#,
    filled: "",
    order: "5",
};
const ROWS: &str =
    r#""row","subject","version","kind","root","commit_seq","place","charge","rest""#;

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

struct Rebuilt {
    table: &'static str,
    columns: &'static str,
    filled: &'static str,
    order: &'static str,
}

impl Rebuilt {
    fn in_order(&self) -> String {
        let Self {
            table,
            columns,
            order,
            ..
        } = self;
        format!(r#"SELECT {columns} FROM "{table}" ORDER BY {order}"#)
    }

    fn refill(&self) -> String {
        let Self {
            table,
            columns,
            filled,
            order,
        } = self;
        let empty = if filled.is_empty() { "" } else { ",x''" };
        format!(
            r#"DELETE FROM "{table}"; INSERT INTO "{table}" ({columns}{filled}) SELECT {columns}{empty} FROM temp."kept{table}" ORDER BY {order}"#
        )
    }
}

struct OlderCommit {
    record: ExportRecord,
    hash: String,
    charge: u32,
    sight: Sight,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OlderPrevious {
    #[serde(default)]
    previous: Option<String>,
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
    for layout in FIRST_LAYOUT_VERSION..LAYOUT_VERSION {
        for ending in [
            format!(".converting-{layout}"),
            format!(".before-{layout}.partial"),
        ] {
            moving.removed_with_sidecars(&beside(path, &ending))?;
        }
    }
    after(ConversionStep::Locked)?;
    let without = |copies: &[&Path], error| {
        for copy in copies {
            let _removed = moving.removed_with_sidecars(copy);
        }
        error
    };
    let partial = beside(path, ".before-23.partial");
    let backup = moving
        .back_up(&from, path, &stamp)
        .map_err(|error| without(&[&partial], error))?;
    after(ConversionStep::BackedUp)?;
    let next = beside(path, ".converting-23");
    let refused = |error| without(&[&next, &backup], error);
    let versions = moving.build(&from, &next).map_err(refused)?;
    after(ConversionStep::Built)?;
    moving
        .compare(&from, &next)
        .and_then(|()| rights_of(path, &next).map_err(|error| failed(&error)))
        .and_then(|()| moving.synced(&next))
        .map_err(refused)?;
    after(ConversionStep::Compared)?;
    moving.mark(&from, &stamp)?;
    after(ConversionStep::Marked)?;
    #[cfg(windows)]
    from.close()?;
    moving.without_sidecars(path)?;
    moving.renamed(&next, path)?;
    after(ConversionStep::Replaced)?;
    #[cfg(not(windows))]
    drop(from);
    Ok(Converted { versions, backup })
}

fn failed(error: &std::io::Error) -> CellError {
    CellError::Engine(format!("the store was not converted: {error}"))
}

fn stopped(reason: &str) -> CellError {
    CellError::Engine(format!("the store was not converted: {reason}"))
}

fn damaged(reason: &str) -> CellError {
    CellError::HistoricalValueUnproven(format!("the store was not converted: {reason}"))
}

fn backwards() -> CellError {
    stopped("its stamp names a newer layout")
}

fn only_for_the_owner(path: &Path) -> Result<(), CellError> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
        .open(path)
        .map(|_file| ())
        .map_err(|error| failed(&error))
}

#[cfg(windows)]
fn not_opened_elsewhere(path: &Path) -> Result<(), CellError> {
    const SHARING_VIOLATION: i32 = 32;
    const LOCK_VIOLATION: i32 = 33;
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 0);
    match options.open(path) {
        Ok(_file) => Ok(()),
        Err(error)
            if matches!(
                error.raw_os_error(),
                Some(SHARING_VIOLATION | LOCK_VIOLATION)
            ) =>
        {
            Err(stopped(OPENED))
        }
        Err(error) => Err(failed(&error)),
    }
}

fn rights_of(path: &Path, next: &Path) -> std::io::Result<()> {
    let wanted = std::fs::metadata(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let made = std::fs::metadata(next)?;
        if (made.uid(), made.gid()) != (wanted.uid(), wanted.gid()) {
            std::os::unix::fs::chown(next, Some(wanted.uid()), Some(wanted.gid()))?;
        }
    }
    std::fs::set_permissions(next, wanted.permissions())
}

fn beside(path: &Path, ending: &str) -> PathBuf {
    let mut name = OsString::from(path);
    name.push(ending);
    PathBuf::from(name)
}

fn older_stamp(from: &NativeEngine) -> Result<String, CellError> {
    let has_log = has_table(from, crate::commit_log::LOG)?;
    let other = || stopped("it does not have an older layout");
    if !has_table(from, META)? || has_table(from, OLD_HISTORY)? == has_log {
        return Err(other());
    }
    let newest = meta_get(from, STAMP_KEY)?.ok_or_else(|| stopped("it has no engine stamp"))?;
    let _admitted = admit(&StoredVersion::Stamped(newest.clone()), ANY_LAYOUT)?;
    let stamp = meta_get(from, CONVERTING)?.unwrap_or(newest);
    let window = if has_log { WITH_THE_LOG } else { EXPORTS };
    let admitted = admit(&StoredVersion::Stamped(stamp.clone()), window)?;
    if has_log && admitted == Admission::Current {
        return Err(other());
    }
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
        #[cfg(windows)]
        if path.is_dir() {
            return Ok(());
        }
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        options.write(true);
        let file = options.open(path).map_err(|error| failed(&error))?;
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

    fn removed_with_sidecars(&self, path: &Path) -> Result<(), CellError> {
        for ending in ["", "-journal", "-wal", "-shm"] {
            self.removed(&beside(path, ending))?;
        }
        Ok(())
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
        #[cfg(windows)]
        not_opened_elsewhere(path)?;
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
        self.removed_with_sidecars(to)?;
        only_for_the_owner(to)?;
        from.backup_to_file(to)?;
        let copy = NativeEngine::configured(Connection::open(to)?)?;
        self.run(
            &copy.conn,
            "PRAGMA synchronous = FULL; PRAGMA foreign_keys = OFF",
        )?;
        Ok(copy)
    }

    fn back_up(&self, from: &NativeEngine, path: &Path, stamp: &str) -> Result<PathBuf, CellError> {
        let partial = beside(path, ".before-23.partial");
        let copy = self.copied(from, &partial)?;
        if meta_get(&copy, CONVERTING)?.is_some() {
            copy.transaction(|| {
                self.set_meta(&copy, STAMP_KEY, stamp)?;
                self.forget_meta(&copy, CONVERTING)
            })?;
        }
        drop(copy);
        self.synced(&partial)?;
        let mut backup = beside(path, ".before-23");
        let mut copies = 1_u32;
        while backup.try_exists().map_err(|error| failed(&error))? {
            copies = copies.saturating_add(1);
            backup = beside(path, &format!(".before-23-{copies}"));
        }
        self.renamed(&partial, &backup)?;
        Ok(backup)
    }

    fn build(&self, from: &NativeEngine, next: &Path) -> Result<u64, CellError> {
        let to = self.copied(from, next)?;
        let versions = to.transaction(|| {
            for Rebuilt { table, .. } in KEYED {
                self.set_aside(&to, table)?;
            }
            self.run(&to.conn, &format!(r#"DROP TABLE "{OLD_NODES}""#))?;
            let versions = if self.has_the_log() {
                self.move_rows(&to)?
            } else {
                self.move_history(from, &to)?
            };
            for rebuilt in KEYED {
                self.run(&to.conn, &rebuilt.refill())?;
            }
            let receipts = crate::transparency::from_receipts(&to)?;
            let peaks = hex::encode(receipts.kept());
            self.run(
                &to.conn,
                &format!(r#"UPDATE "{CLOCK}" SET "peaks"=x'{peaks}'"#),
            )?;
            self.forget_meta(&to, CHECKPOINT_META_KEY)?;
            self.forget_meta(&to, CONVERTING)?;
            self.set_meta(&to, STAMP_KEY, &self.new_stamp()?)?;
            Ok::<_, CellError>(versions)
        })?;
        drop(to);
        self.run(&Connection::open(next)?, "VACUUM")?;
        Ok(versions)
    }

    const fn has_the_log(&self) -> bool {
        self.held >= FIRST_LAYOUT_VERSION
    }

    const fn hashes_are_text(&self) -> bool {
        self.held == FIRST_LAYOUT_VERSION
    }

    fn set_aside(&self, to: &NativeEngine, table: &str) -> Result<(), CellError> {
        self.run(
            &to.conn,
            &format!(
                r#"CREATE TEMP TABLE "kept{table}" AS SELECT * FROM "{table}"; DROP TABLE "{table}""#
            ),
        )
    }

    fn move_rows(&self, to: &NativeEngine) -> Result<u64, CellError> {
        let (unreadable, hash) = if self.hashes_are_text() {
            (
                r#"typeof("hash") <> 'text' OR octet_length("hash") <> 64 OR "hash" GLOB '*[^0-9a-f]*'"#,
                r#"unhex("hash")"#,
            )
        } else {
            (
                r#"typeof("hash") <> 'blob' OR octet_length("hash") <> 32"#,
                r#""hash""#,
            )
        };
        let unreadable: i64 = self.one(
            &to.conn,
            &format!(r#"SELECT COUNT(*) FROM "{TABLE}" WHERE {unreadable}"#),
        )?;
        if unreadable != 0 {
            return Err(damaged("a version has an unreadable hash"));
        }
        self.set_aside(to, TABLE)?;
        self.set_aside(to, VERSIONS)?;
        crate::system::init_core_tables(to)?;
        self.run(&to.conn, &SUBJECTS.refill())?;
        self.run(
            &to.conn,
            &format!(
                r#"INSERT INTO "{TABLE}" ({ROWS},"hash") SELECT {ROWS},{hash} FROM temp."kept{TABLE}" ORDER BY "row""#
            ),
        )?;
        let moved: i64 = self.one(&to.conn, &format!(r#"SELECT COUNT(*) FROM "{TABLE}""#))?;
        to_u64(moved, "moved versions")
    }

    fn move_history(&self, from: &NativeEngine, to: &NativeEngine) -> Result<u64, CellError> {
        self.run(
            &to.conn,
            &format!(
                r#"CREATE TEMP TABLE "kept_versions" AS SELECT * FROM "{VERSIONS}" ORDER BY rowid; DROP TABLE "{VERSIONS}""#
            ),
        )?;
        for table in [OLD_HISTORY, OLD_RECEIPT, OLD_JOURNAL, OLD_SIGHT, LEDGER] {
            self.run(&to.conn, &format!(r#"DROP TABLE IF EXISTS "{table}""#))?;
        }
        crate::system::init_core_tables(to)?;
        crate::export_journal::init(to)?;
        self.run(
            &to.conn,
            &format!(
                r#"INSERT INTO "{VERSIONS}" ("world","root_type","id","version","subject") SELECT "world","root_type","id","version",ROW_NUMBER() OVER (ORDER BY rowid) FROM "kept_versions""#
            ),
        )?;
        self.move_commits(from, to)
    }

    fn commits(&self, from: &NativeEngine) -> Result<u64, CellError> {
        let clock: i64 = self.one(
            &from.conn,
            r#"SELECT "commit_seq" FROM "_norn_clock" WHERE "id" = 1"#,
        )?;
        for table in [OLD_RECEIPT, OLD_JOURNAL] {
            let held: i64 = self.one(&from.conn, &format!(r#"SELECT COUNT(*) FROM "{table}""#))?;
            if held > clock {
                return Err(damaged(&format!("{table} has rows after the last commit")));
            }
        }
        to_u64(clock, "clock commit")
    }

    fn older_places(&self, engine: &NativeEngine) -> Result<Vec<(i64, i64)>, CellError> {
        let sql = format!(
            r#"SELECT "commit_seq", rowid FROM "{OLD_HISTORY}" ORDER BY "commit_seq", rowid"#
        );
        let mut statement = engine.conn.prepare(&sql)?;
        let places = self
            .rows(&mut statement)?
            .mapped(|row| Ok((row.get(0)?, row.get(1)?)));
        Ok(places.collect::<Result<_, _>>()?)
    }

    fn move_commits(&self, from: &NativeEngine, to: &NativeEngine) -> Result<u64, CellError> {
        let nameless: i64 = self.one(
            &from.conn,
            &format!(
                r#"SELECT COUNT(*) FROM "{OLD_HISTORY}" AS h WHERE NOT EXISTS (SELECT 1 FROM "{VERSIONS}" AS v WHERE v."world" = h."world" AND v."root_type" = h."root_type" AND v."id" = h."id")"#
            ),
        )?;
        if nameless != 0 {
            return Err(damaged("a version has no record"));
        }
        let mut places = self.older_places(from)?.into_iter().peekable();
        let (mut contexts, mut dictionary, mut moved) = (Contexts::new(), None, 0_u64);
        for commit_seq in 1..=self.commits(from)? {
            let old = older_commit(from, commit_seq, &mut contexts)?;
            if let Some(Ok(model)) = crate::restore::retained_model(&old.record) {
                dictionary = Some(model.journal_dictionary().clone());
            }
            let commit = to_i64(commit_seq, "commit_seq")?;
            let mut versions = Vec::new();
            while let Some((_, place)) = places.next_if(|(at, _)| *at == commit) {
                versions.push(older(from, place)?);
            }
            as_listed(&old.record.receipt.body, &versions)?;
            move_commit(to, &old, &versions, dictionary.as_ref())?;
            moved = moved.saturating_add(u64::try_from(versions.len()).unwrap_or(u64::MAX));
        }
        if places.next().is_some() {
            return Err(damaged("a version has no commit"));
        }
        self.no_version_is_missing(to)?;
        Ok(moved)
    }

    fn no_version_is_missing(&self, to: &NativeEngine) -> Result<(), CellError> {
        let gaps: i64 = self.one(
            &to.conn,
            &format!(
                r#"SELECT COUNT(*) FROM "{VERSIONS}" AS v WHERE (v."version", v."version") IS NOT (SELECT COUNT(*), MAX(r."version") FROM "{TABLE}" AS r WHERE r."subject" = v."subject")"#
            ),
        )?;
        if gaps != 0 {
            return Err(damaged("a record does not have all its versions"));
        }
        Ok(())
    }

    fn compare(&self, from: &NativeEngine, next: &Path) -> Result<(), CellError> {
        let to = NativeEngine::open_read_only(next)?;
        crate::engine_release::require_current(&to)?;
        if self.has_the_log() {
            let hash = if self.hashes_are_text() {
                r#"lower(hex("hash"))"#
            } else {
                r#""hash""#
            };
            self.same_rows(
                (
                    from,
                    &format!(r#"SELECT {ROWS},"hash" FROM "{TABLE}" ORDER BY "row""#),
                ),
                (
                    &to,
                    &format!(r#"SELECT {ROWS},{hash} FROM "{TABLE}" ORDER BY "row""#),
                ),
            )?;
            let sql = SUBJECTS.in_order();
            self.same_rows((from, &sql), (&to, &sql))?;
            self.prove_history(&to)?;
        } else {
            self.compare_history(from, &to)?;
        }
        for rebuilt in KEYED {
            let sql = rebuilt.in_order();
            self.same_rows((from, &sql), (&to, &sql))?;
        }
        self.compare_rest(from, &to)?;
        match crate::quantity::clock_floor(&to) {
            Ok(_) => {}
            Err(CellError::Quantity(_)) => {
                return Err(damaged("its clock does not match its newest commit"));
            }
            Err(error) => return Err(error),
        }
        let receipts = crate::transparency::from_receipts(&to)?;
        if crate::transparency::kept(&to, receipts.len())? != Some(receipts) {
            return Err(stopped("the new file keeps another receipt tree"));
        }
        Ok(())
    }

    fn compare_history(&self, from: &NativeEngine, to: &NativeEngine) -> Result<(), CellError> {
        let (mut contexts, mut moved) = (Contexts::new(), Contexts::new());
        let (mut events, mut sights) = (0_usize, 0_usize);
        let commits = self.commits(from)?;
        for commit_seq in 1..=commits {
            let old = older_commit(from, commit_seq, &mut contexts)?;
            let entry = crate::commit_log::entry_at(to, commit_seq)?
                .ok_or_else(|| stopped("the new file lost a commit"))?;
            let record = crate::export_journal::record_of_entry(to, &entry, &mut moved)?;
            crate::commit_log::check_indexes(to, &[(&entry, &record.entries)])?;
            let sight = crate::commit_log::sight_at(to, commit_seq)?;
            if record != old.record
                || entry.head.charge != old.charge
                || sight != Some(old.sight.clone())
            {
                return Err(stopped(&format!(
                    "commit {commit_seq} reads differently in the new file"
                )));
            }
            events = events.saturating_add(record.entries.len());
            sights = sights.saturating_add(usize::from(old.sight.into_texts()?.is_some()));
        }
        let places = self.older_places(from)?;
        let records: i64 =
            self.one(&from.conn, &format!(r#"SELECT COUNT(*) FROM "{VERSIONS}""#))?;
        for (engine, table, expected) in [
            (to, NAME, usize::try_from(records).unwrap_or(0)),
            (to, TABLE, places.len()),
            (to, LEDGER, events),
            (from, LEDGER, events),
            (from, OLD_SIGHT, sights),
            (
                to,
                crate::commit_log::LOG,
                usize::try_from(commits).unwrap_or(0),
            ),
        ] {
            if table == OLD_SIGHT && !has_table(engine, table)? {
                continue;
            }
            let held: i64 =
                self.one(&engine.conn, &format!(r#"SELECT COUNT(*) FROM "{table}""#))?;
            if usize::try_from(held).ok() != Some(expected) {
                return Err(damaged(&format!("{table} has another number of rows")));
            }
        }
        for (_, place) in places {
            if !reads_back(to, &older(from, place)?)? {
                return Err(stopped("a version reads differently in the new file"));
            }
        }
        let sql = format!(
            r#"SELECT "world","root_type","id","version" FROM "{VERSIONS}" ORDER BY rowid"#
        );
        self.same_rows((from, &sql), (to, &sql))
    }

    fn prove_history(&self, to: &NativeEngine) -> Result<(), CellError> {
        let sql = format!(
            r#"SELECT r."commit_seq",v."world",v."root_type",v."id",r."version" FROM "{TABLE}" AS r LEFT JOIN "{VERSIONS}" AS v ON v."subject" = r."subject" AND v."root_type" = (SELECT o."name" FROM "{ROOT}" AS o WHERE o."id" = r."root") ORDER BY r."commit_seq",r."row""#
        );
        let mut statement = to.conn.prepare(&sql)?;
        let places = self.rows(&mut statement)?.mapped(|row| {
            let commit: i64 = row.get(0)?;
            let key: [String; 3] = [row.get(1)?, row.get(2)?, row.get(3)?];
            Ok((commit, key, row.get::<_, i64>(4)?))
        });
        let mut places = places.peekable();
        let (mut contexts, mut indexed) = (Contexts::new(), crate::commit_log::Indexed::default());
        let commits = crate::commit_log::newest_commit(to)?;
        let mut events = 0_usize;
        for commit_seq in 1..=commits {
            let entry = crate::commit_log::entry_at(to, commit_seq)?
                .ok_or_else(|| lost(commit_seq, "is missing"))?;
            let record = crate::export_journal::record_of_entry(to, &entry, &mut contexts)?;
            crate::commit_log::check_indexes(to, &[(&entry, &record.entries)])?;
            let commit = to_i64(commit_seq, "commit_seq")?;
            let mut versions = Vec::new();
            while let Some(place) =
                places.next_if(|place| place.as_ref().is_ok_and(|(at, ..)| *at == commit))
            {
                let (_, [world, root, key], version) = place?;
                let (row, snapshot) = saved_again(to, [&world, &root, &key], version)?
                    .ok_or_else(|| lost(commit_seq, "has a version that cannot be read"))?;
                versions.push(Older {
                    world,
                    commit_seq: commit,
                    hash: row.hash,
                    charge: 0,
                    snapshot,
                });
            }
            as_listed(&record.receipt.body, &versions)?;
            indexed.count(&record.receipt.body);
            events = events.saturating_add(record.entries.len());
        }
        if places.next().is_some() {
            return Err(damaged("a version has no commit"));
        }
        indexed.check(to)?;
        let held: i64 = self.one(&to.conn, &format!(r#"SELECT COUNT(*) FROM "{LEDGER}""#))?;
        if usize::try_from(held).ok() != Some(events) {
            return Err(damaged("its search rows do not match its commits"));
        }
        let names: i64 = self.one(&to.conn, &format!(r#"SELECT COUNT(*) FROM "{NAME}""#))?;
        let sql = format!(
            r#"SELECT v."world",v."id",n."name" FROM "{VERSIONS}" AS v LEFT JOIN "{NAME}" AS n ON n."subject" = v."subject""#
        );
        let (mut statement, mut named) = (to.conn.prepare(&sql)?, 0_i64);
        let mut rows = self.rows(&mut statement)?;
        while let Some(row) = rows.next()? {
            let (world, key): (String, String) = (row.get(0)?, row.get(1)?);
            if row.get::<_, Option<Vec<u8>>>(2)? != Some(super::name_of(&world, &key)) {
                return Err(damaged("a record has another name"));
            }
            named = named.saturating_add(1);
        }
        if named != names {
            return Err(damaged("a name has no record"));
        }
        self.no_version_is_missing(to)
    }

    fn compare_rest(&self, from: &NativeEngine, to: &NativeEngine) -> Result<(), CellError> {
        let sql = format!(
            r#"SELECT "key","value" FROM "{META}" WHERE "key" NOT IN ('{STAMP_KEY}','{CONVERTING}','{CHECKPOINT_META_KEY}') ORDER BY "key""#
        );
        self.same_rows((from, &sql), (to, &sql))?;
        let (old, new) = (self.parts(from)?, self.parts(to)?);
        let added = |part: &&(String, String)| part.0 != "index" && !old.contains_key(*part);
        if self.has_the_log()
            && let Some((_, name)) = new.keys().find(added)
        {
            return Err(stopped(&format!("the new file adds {name}")));
        }
        for ((kind, name), sql) in &old {
            if new.get(&(kind.clone(), name.clone())) != Some(sql) {
                return Err(stopped(&format!("the new file changes {name}")));
            }
            if kind == "table" && name != META {
                let table = norn_projections::sqlite_ddl::quote_identifier(name);
                let kept = match name.as_str() {
                    PACK_DICT if !self.has_the_log() => self.older_ids(from, &table, "dict_id")?,
                    CONTEXT if !self.has_the_log() => self.older_ids(from, &table, "id")?,
                    _ => String::new(),
                };
                let sql = format!("SELECT * FROM {table} NOT INDEXED{kept}");
                self.same_rows((from, &sql), (to, &sql))?;
            }
        }
        Ok(())
    }

    fn older_ids(&self, from: &NativeEngine, table: &str, id: &str) -> Result<String, CellError> {
        let ids: String = self.one(
            &from.conn,
            &format!(r#"SELECT COALESCE(GROUP_CONCAT("{id}"), '') FROM {table}"#),
        )?;
        Ok(format!(r#" WHERE "{id}" IN ({ids}) ORDER BY "{id}""#))
    }

    fn parts(
        &self,
        engine: &NativeEngine,
    ) -> Result<BTreeMap<(String, String), String>, CellError> {
        let compared_before = if self.has_the_log() {
            format!(
                r#""type" = 'table' AND "name" IN ('{TABLE}','{VERSIONS}') OR "name" = '{OLD_COMMIT_INDEX}'"#
            )
        } else {
            format!(
                r#""tbl_name" IN ('{OLD_HISTORY}','{VERSIONS}','{OLD_RECEIPT}','{OLD_JOURNAL}','{OLD_SIGHT}','{LEDGER}')"#
            )
        };
        let mut statement = engine.conn.prepare(&format!(
            r#"SELECT "type","name","sql" FROM sqlite_master WHERE "sql" IS NOT NULL AND "name" NOT LIKE 'sqlite_stat%' AND NOT ({compared_before}) AND NOT ("type" = 'table' AND "name" IN ('{MARKING_SNAPSHOT}','{CLOCK}','{OLD_NODES}'))"#
        ))?;
        let parts = self
            .rows(&mut statement)?
            .mapped(|row| Ok(((row.get(0)?, row.get(1)?), row.get(2)?)));
        Ok(parts.collect::<Result<_, _>>()?)
    }

    fn same_rows(
        &self,
        (from, sql): (&NativeEngine, &str),
        (to, new_sql): (&NativeEngine, &str),
    ) -> Result<(), CellError> {
        let (mut old, mut new) = (from.conn.prepare(sql)?, to.conn.prepare(new_sql)?);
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
        let mut snapshot: FactSnapshot =
            serde_json::from_str(&decode_payload(engine, row.get_ref(6)?)?)
                .map_err(|_err| unproven_snapshot())?;
        let root = crate::history_selection::storage_root(&snapshot.object_type, &snapshot.lineage);
        if root != Some(snapshot.root_type.as_str()) {
            return Err(unproven_snapshot());
        }
        let named = [&snapshot.world, &snapshot.root_type, &snapshot.object_type];
        for (at, name) in named.into_iter().enumerate() {
            if row.get::<String>(at)? != *name {
                return Err(unproven_snapshot());
            }
        }
        let (key, hash): (String, String) = (row.get(3)?, row.get(7)?);
        if nfc(&key) != snapshot.key
            || to_u64(row.get(4)?, "fact version")? != snapshot.version
            || hash_json(&snapshot)? != hash
        {
            return Err(unproven_snapshot());
        }
        snapshot.key = key;
        Ok(Older {
            world: snapshot.world.clone(),
            commit_seq: row.get(5)?,
            hash,
            charge: row.get(8)?,
            snapshot,
        })
    })?;
    found.ok_or_else(unproven_snapshot)
}

fn lost(commit_seq: u64, what: &str) -> CellError {
    damaged(&format!("commit {commit_seq} {what}"))
}

fn of_commit(
    engine: &NativeEngine,
    (table, columns): (&str, &str),
    commit_seq: u64,
) -> Result<Option<SqlRow>, CellError> {
    let sql = format!(r#"SELECT "commit_seq",{columns} FROM "{table}" WHERE "commit_seq"=?1"#);
    let found = stored_rows(engine, &sql, params_ref![to_i64(commit_seq, "commit_seq")?])?;
    Ok(found.into_iter().next().map(|(_, row)| row))
}

fn older_receipt(engine: &NativeEngine, commit_seq: u64) -> Result<(Receipt, u32), CellError> {
    let columns = r#""world","idempotency_key","request_hash","receipt","receipt_hash",octet_length("receipt")+octet_length("receipt_hash")"#;
    let row = of_commit(engine, (OLD_RECEIPT, columns), commit_seq)?
        .ok_or_else(|| lost(commit_seq, "has no receipt"))?;
    let body: ReceiptBody = serde_json::from_str(&decode_payload(engine, row.get_ref(4)?)?)?;
    let hash: String = row.get(5)?;
    if body.commit_seq != commit_seq
        || body.world != row.get::<String>(1)?
        || body.idempotency_key != row.get::<Option<String>>(2)?
        || body.request_hash != row.get::<String>(3)?
        || hash_json(&body)? != hash
    {
        return Err(lost(commit_seq, "has a receipt that does not verify"));
    }
    let charge =
        u32::try_from(row.get::<i64>(6)?).map_err(|_err| CellError::OutOfRange("receipt bytes"))?;
    Ok((Receipt { body, hash }, charge))
}

fn older_entries(engine: &NativeEngine, receipt: &Receipt) -> Result<Vec<LedgerEntry>, CellError> {
    let body = &receipt.body;
    let rows = stored_rows(
        engine,
        &format!(
            r#"SELECT "seq","world","event","prev_hash","hash" FROM "{LEDGER}" WHERE "commit_seq"=?1 ORDER BY "seq""#
        ),
        params_ref![to_i64(body.commit_seq, "commit_seq")?],
    )?;
    rows.into_iter()
        .map(|(seq, row)| {
            let event = decode_payload(engine, row.get_ref(2)?)?;
            let entry = LedgerEntry {
                seq,
                commit_seq: body.commit_seq,
                world: row.get(1)?,
                event: norn_ir::RuntimeValue::from_json_text(&event)?,
                prev_hash: row.get(3)?,
                hash: row.get(4)?,
                fork_pin: body.fork_pin.clone(),
            };
            let hash = entry_hash_with_pin(
                entry.seq,
                entry.commit_seq,
                &entry.world,
                &entry.event,
                &entry.prev_hash,
                body.fork_pin.as_ref(),
            )?;
            if hash != entry.hash {
                return Err(lost(body.commit_seq, "has an event that does not verify"));
            }
            Ok(entry)
        })
        .collect()
}

fn older_sight(
    engine: &NativeEngine,
    record: &ExportRecord,
    commit_seq: u64,
) -> Result<Sight, CellError> {
    let found = if has_table(engine, OLD_SIGHT)? {
        of_commit(engine, (OLD_SIGHT, r#""call","body""#), commit_seq)?
    } else {
        None
    };
    found.map_or_else(
        || Ok(Sight::not_kept(&record.batch)),
        |row| Sight::kept(row.get(1)?, row.get(2)?),
    )
}

fn older_commit(
    engine: &NativeEngine,
    commit_seq: u64,
    contexts: &mut Contexts,
) -> Result<OlderCommit, CellError> {
    let (receipt, charge) = older_receipt(engine, commit_seq)?;
    let entries = older_entries(engine, &receipt)?;
    let row = of_commit(engine, (OLD_JOURNAL, r#""hash","record""#), commit_seq)?
        .ok_or_else(|| lost(commit_seq, "has no export record"))?;
    let hash: String = row.get(1)?;
    let text = decode_payload(engine, row.get_ref(2)?)?;
    let record = if text.contains("\"nornExportJournal\"") {
        let OlderPrevious { previous } = serde_json::from_str(&text)?;
        let around = Around {
            receipt,
            entries,
            previous: previous.unwrap_or_else(|| GENESIS_HASH.to_owned()),
        };
        crate::export_journal::record_of_journal(engine, &text, around, contexts)?
    } else {
        let record: ExportRecord = serde_json::from_str(&text)?;
        if record.receipt != receipt || record.entries != entries {
            return Err(lost(commit_seq, "disagrees with its export record"));
        }
        record
    };
    if record.hash()? != hash {
        return Err(lost(
            commit_seq,
            "has an export record that does not verify",
        ));
    }
    let sight = older_sight(engine, &record, commit_seq)?;
    Ok(OlderCommit {
        record,
        hash,
        charge,
        sight,
    })
}

fn as_listed(body: &ReceiptBody, versions: &[Older]) -> Result<(), CellError> {
    let keys = versions.iter().map(|version| nfc(&version.snapshot.key));
    let keys = keys.collect::<Vec<_>>();
    let mut listed: BTreeMap<_, _> = body
        .written
        .iter()
        .filter_map(|row| {
            let place = (row.object_type.as_str(), row.key.as_str(), row.version);
            Some((place, row.snapshot_sha256.as_deref()?))
        })
        .collect();
    for (version, key) in versions.iter().zip(&keys) {
        let saved = &version.snapshot;
        let place = (saved.object_type.as_str(), key.as_str(), saved.version);
        if saved.world != body.world || listed.remove(&place) != Some(version.hash.as_str()) {
            return Err(lost(
                body.commit_seq,
                "has a version its receipt does not list",
            ));
        }
    }
    if listed.is_empty() {
        Ok(())
    } else {
        Err(lost(body.commit_seq, "lost a version its receipt lists"))
    }
}

fn move_commit(
    to: &NativeEngine,
    old: &OlderCommit,
    versions: &[Older],
    dictionary: Option<&PackDictionary>,
) -> Result<(), CellError> {
    let body = &old.record.receipt.body;
    for entry in &old.record.entries {
        crate::commit_log::index_event(to, entry)?;
    }
    crate::commit_log::index_receipt(to, body)?;
    let writes = &old.record.batch.writes;
    let short = writes.len() <= crate::commit_log::MOST_WRITES;
    for version in versions {
        let found = short.then(|| written_in(version, writes)).flatten();
        let whole = Rest::Whole(Box::new(version.snapshot.clone()));
        let (place, rest) = found.map_or((None, Some(whole)), |(place, rest)| (Some(place), rest));
        insert(to, version, place, rest.as_ref(), dictionary)?;
    }
    let kept = (old.hash.as_str(), old.charge, &old.sight);
    crate::export_journal::keep_record(to, dictionary, &old.record, kept)?;
    let entry = crate::commit_log::entry_at(to, body.commit_seq)?.ok_or_else(unproven_snapshot)?;
    let long = entry.saves_hashes_here()?;
    for version in versions {
        if long || !reads_back(to, version)? {
            super::save_whole(to, &version.snapshot, dictionary)?;
        }
    }
    Ok(())
}

fn written_in(old: &Older, writes: &[FactWriteRow]) -> Option<(usize, Option<Rest>)> {
    let saved = old.snapshot.values.as_ref()?;
    let key = nfc(&old.snapshot.key);
    let mut found = None;
    for (place, write) in writes.iter().enumerate() {
        let FactWriteRow::Put { values, .. } = write else {
            continue;
        };
        if write.target() != (&old.snapshot.object_type, &key) {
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
    dictionary: Option<&PackDictionary>,
) -> Result<(), CellError> {
    let root =
        crate::history_selection::storage_root(&old.snapshot.object_type, &old.snapshot.lineage)
            .ok_or_else(unproven_snapshot)?;
    let version = to_i64(old.snapshot.version, "fact version")?;
    let place = place
        .map(i64::try_from)
        .transpose()
        .map_err(|_err| CellError::OutOfRange("write place"))?;
    let hash = crate::commit_log::hash_bytes(&old.hash).ok_or_else(unproven_snapshot)?;
    let rest = match rest {
        Some(rest) => encode_wrapped(to, &canonical_json(rest)?, dictionary)?,
        None => SqlValue::Null,
    };
    to.execute_ref(
        &super::insert(),
        params_ref![
            old.world,
            root,
            old.snapshot.key,
            version,
            super::kind_id(to, &old.snapshot)?,
            super::root_id(to, &old.snapshot)?,
            old.commit_seq,
            place,
            old.charge,
            SqlValueRef::Blob(&hash),
            rest
        ],
    )?;
    super::keep_name(to, (&old.world, root, &old.snapshot.key), version)
}

fn as_saved(kind: &Kind) -> Result<String, CellError> {
    let Kind {
        object_type,
        lineage,
        model,
        scope,
        fields,
    } = kind;
    canonical_json(&(object_type, lineage, model, scope, fields))
}

fn saved_again(
    to: &NativeEngine,
    [world, root, key]: [&str; 3],
    version: i64,
) -> Result<Option<(Row, FactSnapshot)>, CellError> {
    let row = to.query_optional_ref(
        &super::at_version(),
        params_ref![world, root, key, version],
        |row| Row::read(to, row),
    )?;
    let Some(row) = row else { return Ok(None) };
    let snapshot = super::rebuilt(to, &row, |commit| super::SavedWrites::at(to, commit))?;
    let named = crate::history_selection::storage_root(&snapshot.object_type, &snapshot.lineage);
    let listed = row.kind.as_ref().map(as_saved).transpose()?;
    if snapshot.hash() != row.hash
        || named != Some(root)
        || (snapshot.world.as_str(), snapshot.root_type.as_str()) != (world, root)
        || nfc(&snapshot.key) != nfc(key)
        || to_i64(snapshot.version, "fact version")? != version
        || listed != Some(as_saved(&Kind::of(&snapshot))?)
    {
        return Err(unproven_snapshot());
    }
    Ok(Some((row, snapshot.into_snapshot())))
}

fn reads_back(to: &NativeEngine, old: &Older) -> Result<bool, CellError> {
    let version = to_i64(old.snapshot.version, "fact version")?;
    let root =
        crate::history_selection::storage_root(&old.snapshot.object_type, &old.snapshot.lineage)
            .ok_or_else(unproven_snapshot)?;
    match saved_again(to, [&old.world, root, &old.snapshot.key], version) {
        Ok(None) | Err(CellError::HistoricalValueUnproven(_)) => Ok(false),
        Ok(Some((row, snapshot))) => Ok(row.commit_seq == old.commit_seq
            && row.hash == old.hash
            && canonical_json(&snapshot)? == canonical_json(&old.snapshot)?),
        Err(error) => Err(error),
    }
}
