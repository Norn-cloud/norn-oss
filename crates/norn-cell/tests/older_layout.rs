#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;

use rusqlite::config::DbConfig;

use super::*;
use crate::action_sight::Sight;
use crate::commit_log::kept_entries;
use crate::compression::{decode_payload, encode_payload};
use crate::engine_release::{
    EngineStamp, FIRST_LAYOUT_VERSION, LAYOUT_VERSION, OLD_HISTORY, STAMP_KEY, STORAGE_VERSION,
    StoredVersion, THIS_ENGINE, stored_version,
};
use crate::store::{has_table, meta_get};
use crate::{ConversionStep, convert_store, convert_store_with};

const STEPS: [ConversionStep; 6] = [
    ConversionStep::Locked,
    ConversionStep::BackedUp,
    ConversionStep::Built,
    ConversionStep::Compared,
    ConversionStep::Marked,
    ConversionStep::Replaced,
];
const OTHER_WORLD: &str = "trial";
const OLDER_TABLES: &str = r#"CREATE TABLE "_norn_fact_values" ("world" TEXT NOT NULL, "root_type" TEXT NOT NULL, "object_type" TEXT NOT NULL, "id" TEXT NOT NULL, "version" INTEGER NOT NULL, "commit_seq" INTEGER NOT NULL, "snapshot" TEXT NOT NULL, "hash" TEXT NOT NULL, PRIMARY KEY ("world", "root_type", "id", "version"));
CREATE INDEX "_norn_fact_values/commit" ON "_norn_fact_values" ("world", "commit_seq", "root_type", "id", "version");
CREATE INDEX "_norn_fact_values/key_frontier" ON "_norn_fact_values" ("world", "id", "commit_seq", "root_type", "version");
CREATE INDEX "_norn_fact_values/root_frontier" ON "_norn_fact_values" ("world", "root_type", "commit_seq", "id", "version");"#;
const OLDER_VERSIONS: &str = r#"CREATE TEMP TABLE "kept" AS SELECT "world", "root_type", "id", "version" FROM "_norn_version" ORDER BY rowid;
DROP TABLE "_norn_version";
CREATE TABLE "_norn_version" ("world" TEXT NOT NULL, "root_type" TEXT NOT NULL, "id" TEXT NOT NULL, "version" INTEGER NOT NULL, PRIMARY KEY ("world", "root_type", "id"));
INSERT INTO "_norn_version" SELECT * FROM "kept";
DROP TABLE "_norn_saved_row"; DROP TABLE "_norn_saved_kind"; DROP TABLE "_norn_saved_root"; DROP TABLE "_norn_saved_name";"#;
const OLDER_COMMITS: &str = r#"CREATE TEMP TABLE "events" AS SELECT * FROM "_norn_ledger" ORDER BY "seq";
DROP TABLE "_norn_ledger";
CREATE TABLE "_norn_ledger" ("seq" INTEGER NOT NULL PRIMARY KEY, "commit_seq" INTEGER NOT NULL, "world" TEXT NOT NULL, "event" TEXT NOT NULL, "prev_hash" TEXT NOT NULL, "hash" TEXT NOT NULL, "event_kind" INTEGER, "qty_ledger" TEXT, "qty_original_id" TEXT, "fact_type" TEXT, "fact_key" TEXT);
CREATE INDEX "_norn_ledger/commit" ON "_norn_ledger" ("commit_seq");
CREATE INDEX "_norn_ledger/quantity_latest" ON "_norn_ledger" ("world", "qty_ledger", "seq" DESC) WHERE "event_kind" IN (1, 2);
CREATE INDEX "_norn_ledger/quantity_reversal" ON "_norn_ledger" ("world", "qty_ledger", "qty_original_id") WHERE "event_kind" = 2;
CREATE INDEX "_norn_ledger/fact_lifecycle" ON "_norn_ledger" ("world", "fact_type", "fact_key", "commit_seq") WHERE "event_kind" IN (3, 4);
CREATE TABLE "_norn_receipt" ("commit_seq" INTEGER NOT NULL PRIMARY KEY, "world" TEXT NOT NULL, "idempotency_key" TEXT, "request_hash" TEXT NOT NULL, "receipt" TEXT NOT NULL, "receipt_hash" TEXT NOT NULL, "first_event_seq" INTEGER, "has_quantity" INTEGER NOT NULL DEFAULT 0);
CREATE INDEX "_norn_receipt/quantity_boundary" ON "_norn_receipt" ("first_event_seq") WHERE "has_quantity" = 1;
CREATE UNIQUE INDEX "_norn_receipt/idempotency" ON "_norn_receipt" ("world", "idempotency_key");
CREATE TABLE "_norn_export_journal" ("commit_seq" INTEGER NOT NULL PRIMARY KEY, "hash" TEXT NOT NULL, "record" TEXT NOT NULL);
CREATE TABLE "_norn_action_sight" ("commit_seq" INTEGER NOT NULL PRIMARY KEY, "call" TEXT NOT NULL, "body" TEXT NOT NULL);"#;
const OLDER_NUMBERED: &str = r#"CREATE TEMP TABLE "moment" AS SELECT "id", "logical_time", "commit_seq", "receipt_hash" FROM "_norn_clock";
DROP TABLE "_norn_clock";
CREATE TABLE "_norn_clock" ("id" INTEGER NOT NULL PRIMARY KEY CHECK ("id"=1), "logical_time" INTEGER NOT NULL, "commit_seq" INTEGER NOT NULL, "receipt_hash" TEXT NOT NULL);
INSERT INTO "_norn_clock" SELECT * FROM "moment";
CREATE TABLE "_norn_merkle_node" ("level" INTEGER NOT NULL, "idx" INTEGER NOT NULL, "hash" BLOB NOT NULL, PRIMARY KEY ("level", "idx")) WITHOUT ROWID;
INSERT INTO "_norn_merkle_node" SELECT 0, "commit_seq" - 1, zeroblob(32) FROM "_norn_commit_log";
CREATE TEMP TABLE "subjects" AS SELECT "world", "root_type", "id", "version", "subject" FROM "_norn_version" ORDER BY "subject";
DROP TABLE "_norn_version";
CREATE TABLE "_norn_version" ("world" TEXT NOT NULL, "root_type" TEXT NOT NULL, "id" TEXT NOT NULL, "version" INTEGER NOT NULL, "subject" INTEGER NOT NULL UNIQUE, PRIMARY KEY ("world", "root_type", "id"));
INSERT INTO "_norn_version" SELECT * FROM "subjects";
CREATE INDEX "_norn_saved_row/commit" ON "_norn_saved_row" ("subject", "commit_seq");"#;
const OLDER_KEYED: &str = r#"CREATE TEMP TABLE "states" AS SELECT * FROM "_norn_marking_snapshot";
DROP TABLE "_norn_marking_snapshot";
CREATE TABLE "_norn_marking_snapshot" ("world" TEXT NOT NULL, "object_type" TEXT NOT NULL, "id" TEXT NOT NULL, "version" INTEGER NOT NULL, "is_current" INTEGER NOT NULL, "nonempty_slots" INTEGER NOT NULL DEFAULT 0, PRIMARY KEY ("world", "object_type", "id", "version", "is_current"));
INSERT INTO "_norn_marking_snapshot" SELECT * FROM "states" ORDER BY "version" DESC, "id";"#;
const OLDER_HASHES: &str = r#"CREATE TEMP TABLE "rows" AS SELECT "row", "subject", "version", "kind", "root", "commit_seq", "place", "charge", lower(hex("hash")), "rest" FROM "_norn_saved_row";
DROP TABLE "_norn_saved_row";
CREATE TABLE "_norn_saved_row" ("row" INTEGER NOT NULL PRIMARY KEY, "subject" INTEGER NOT NULL, "version" INTEGER NOT NULL, "kind" INTEGER NOT NULL, "root" INTEGER NOT NULL, "commit_seq" INTEGER NOT NULL, "place" INTEGER, "charge" INTEGER NOT NULL, "hash" TEXT NOT NULL, "rest" TEXT);
CREATE UNIQUE INDEX "_norn_saved_row/version" ON "_norn_saved_row" ("subject", "version");
CREATE INDEX "_norn_saved_row/commit" ON "_norn_saved_row" ("subject", "commit_seq");
CREATE INDEX "_norn_saved_row/root" ON "_norn_saved_row" ("root", "commit_seq", "subject");
INSERT INTO "_norn_saved_row" SELECT * FROM "rows";"#;
const LAYOUTS_WITH_THE_LOG: std::ops::Range<u32> = FIRST_LAYOUT_VERSION..LAYOUT_VERSION;
const WITHOUT_THE_LOG: &str = r#"DROP TABLE "_norn_commit_log"; DROP TABLE "_norn_receipt_key"; DROP TABLE "_norn_receipt_quantity";"#;
const A_SAVE: &str = r#"INSERT INTO "_norn_meta" ("key", "value") VALUES ('late', '1');
DELETE FROM "_norn_meta" WHERE "key" = 'late';"#;
const EACH_VERSION: &str = r#"SELECT v."world", v."root_type", v."id", r."version", k."object_type"
    FROM "_norn_saved_row" AS r JOIN "_norn_version" AS v ON v."subject" = r."subject"
    JOIN "_norn_saved_kind" AS k ON k."id" = r."kind" ORDER BY r."row""#;

fn stopped() -> CellError {
    CellError::Engine("stopped here".to_owned())
}

fn text(value: Option<&SqlValue>) -> Outcome<&str> {
    match value {
        Some(SqlValue::Text(text)) => Ok(text),
        other => Err(format!("{other:?} is not text").into()),
    }
}

fn answers(desk: &mut Desk) -> Outcome<Vec<String>> {
    let store = desk.store()?;
    let reader = store.read();
    let mut dump = reader.dump()?;
    for table in ["_norn_saved_row", "_norn_commit_log"] {
        assert!(dump.remove(table).is_some());
    }
    dump.retain(|table, _| !table.starts_with("sqlite_stat"));
    let mut told = vec![
        format!("{dump:?}"),
        format!("{:?}", store.verified_head()?),
        format!("{:?}", reader.receipts()?),
        format!("{:?}", kept_entries::texts(&store.conn)?),
        format!("{:?}", crate::sight_restore::recorded_sights(&store.conn)?),
    ];
    for commit in 1..=reader.receipts()?.len() {
        told.push(format!(
            "{:?}",
            store.export_record(u64::try_from(commit)?)?
        ));
    }
    for row in store.conn.query(EACH_VERSION, &[])? {
        let [world, _, id, _, object_type] = [0, 1, 2, 3, 4].map(|at| row.get(at));
        let (world, id, object_type) = (text(world)?, text(id)?, text(object_type)?);
        let Some(SqlValue::Integer(version)) = row.get(3) else {
            return Err("a version".into());
        };
        let version = u64::try_from(*version)?;
        let saved = reader.object_and_receipt_at_version(world, object_type, id, version)?;
        let receipt = reader.receipt_for_fact_version(world, object_type, id, version)?;
        told.push(format!("{row:?} {saved:?} {receipt:?}"));
    }
    let rows = r#"SELECT "rest", "row", "subject", "version", "kind", "root", "commit_seq", "place", "hash"
        FROM "_norn_saved_row" ORDER BY "row""#;
    for row in store.conn.query(rows, &[])? {
        let rest = match row.first().ok_or("a row")? {
            SqlValue::Null => None,
            rest => Some(decode_payload(&store.conn, rest)?),
        };
        told.push(format!("{:?} {rest:?}", row.get(1..)));
    }
    Ok(told)
}

fn tables(desk: &mut Desk) -> Outcome<Vec<Vec<SqlValue>>> {
    let sql = r#"SELECT m."type", m."name", m."sql", t."wr" FROM sqlite_master AS m LEFT JOIN pragma_table_list AS t ON t."name" = m."name" WHERE m."name" NOT LIKE 'sqlite_stat%' ORDER BY 1, 2"#;
    let found = desk.store()?.conn.query(sql, &[])?;
    let table = "_norn_marking_snapshot";
    let keyed = found
        .iter()
        .any(|row| row.get(1) == Some(&table.into()) && row.get(3) == Some(&SqlValue::Integer(1)));
    assert!(keyed, "{table} keeps its key twice");
    Ok(found)
}

fn same(told: &[String], expected: &[String], stop: ConversionStep) -> Outcome<()> {
    for (place, (told, expected)) in told.iter().zip(expected).enumerate() {
        let differs = |(told, expected): (char, char)| told != expected;
        let Some(at) = told.chars().zip(expected.chars()).position(differs) else {
            continue;
        };
        let around = |text: &str| {
            let text = text.chars().skip(at.saturating_sub(300));
            text.take(600).collect::<String>()
        };
        let (told, expected) = (around(told), around(expected));
        return Err(format!("{stop:?}, answer {place}:\n{told}\n\n{expected}").into());
    }
    let lengths = |answers: &[String]| answers.iter().map(String::len).collect::<Vec<_>>();
    assert_eq!(lengths(told), lengths(expected), "{stop:?}");
    Ok(())
}

fn the_newest_commit_is_saved_as_agreed(desk: &mut Desk) -> Outcome<()> {
    let model = model(desk.edition)?;
    let store = desk.store()?;
    let reader = store.read();
    let newest = crate::commit_log::newest(&store.conn)?.ok_or("a commit")?;
    let (commit, written) = (i64::try_from(newest.commit_seq)?, newest.journal());
    let rows = store.conn.query(
        r#"SELECT v."world", v."root_type", v."id", r."version", r."charge", r."place"
        FROM "_norn_saved_row" AS r JOIN "_norn_version" AS v ON v."subject" = r."subject"
        WHERE r."commit_seq" = ?1"#,
        &[SqlValue::Integer(commit)],
    )?;
    for row in &rows {
        let saved = store
            .conn
            .query_optional(&at_version(), row.get(..4).ok_or("a version")?, |row| {
                reader.saved_version(row)
            })?
            .ok_or("a saved version")?;
        let (snapshot, hash) = canonical_json_and_hash(&*saved.snapshot)?;
        let limit = store.conn.payload_limit();
        let stored = match encode_payload(&snapshot, Some(model.pack_dictionary()), limit)? {
            SqlValue::Text(text) => text.len(),
            SqlValue::Blob(bytes) => bytes.len(),
            other => return Err(format!("{other:?} is not a snapshot").into()),
        };
        let charge = i64::try_from(stored.saturating_add(hash.len()))?;
        assert_eq!(row.get(4), Some(&SqlValue::Integer(charge)));
        let points_at_the_journal = row.get(5) != Some(&SqlValue::Null);
        assert!(
            !points_at_the_journal || (written.len() <= 65_536 && rows.len() <= 64),
            "{} versions point at a text of {} bytes",
            rows.len(),
            written.len()
        );
    }
    Ok(())
}

fn proven(path: &Path) -> Outcome<String> {
    let found = HostStore::diagnose_history(path)?;
    Ok(format!(
        "{} {} {:?}",
        found.head_commit,
        found.proven_through,
        found.first_unproven.is_some()
    ))
}

fn keeps_its_log(path: &Path) -> Outcome<rusqlite::Connection> {
    let conn = rusqlite::Connection::open(path)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    Ok(conn)
}

fn older_commit(engine: &NativeEngine, commit: u64, whole: bool) -> Outcome<i64> {
    let entry = crate::commit_log::entry_at(engine, commit)?.ok_or("a commit")?;
    let record = crate::export_journal::read_record(engine, commit)?.ok_or("a record")?;
    let (seq, body) = (i64::try_from(commit)?, &entry.receipt.body);
    let encoded = |text: &str| encode_payload(text, None, engine.payload_limit());
    let receipt = encoded(&canonical_json_and_hash(body)?.0)?;
    let first = i64::try_from(body.first_event_seq)?;
    engine.execute(
        r#"INSERT INTO "_norn_receipt" VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)"#,
        &[
            seq.into(),
            body.world.as_str().into(),
            body.idempotency_key
                .as_deref()
                .map_or(SqlValue::Null, SqlValue::from),
            body.request_hash.as_str().into(),
            receipt,
            entry.receipt.hash.as_str().into(),
            first.into(),
            i64::from(body.quantity.is_some()).into(),
        ],
    )?;
    for event in &record.entries {
        engine.execute(
            r#"INSERT INTO "_norn_ledger" SELECT "seq", "commit_seq", "world", ?2, ?3, ?4, "event_kind", "qty_ledger", "qty_original_id", "fact_type", "fact_key" FROM "events" WHERE "seq" = ?1"#,
            &[
                i64::try_from(event.seq)?.into(),
                encoded(&canonical_json_and_hash(&event.event)?.0)?,
                event.prev_hash.as_str().into(),
                event.hash.as_str().into(),
            ],
        )?;
    }
    let text = if whole {
        String::from_utf8(record.bytes()?)?
    } else {
        let mut journal: Json = serde_json::from_str(entry.journal())?;
        if commit > 1 {
            journal["previous"] = json!(record.previous);
        }
        journal.to_string()
    };
    engine.execute(
        r#"INSERT INTO "_norn_export_journal" VALUES (?1, ?2, ?3)"#,
        &[
            seq.into(),
            entry.head.export.as_str().into(),
            encoded(&text)?,
        ],
    )?;
    for (_, call, body) in crate::sight_restore::recorded_sights(engine)?
        .into_iter()
        .filter(|(at, ..)| *at == commit)
    {
        engine.execute(
            r#"INSERT INTO "_norn_action_sight" VALUES (?1, ?2, ?3)"#,
            &[seq.into(), call.into(), body.into()],
        )?;
    }
    let size = r#"SELECT octet_length("receipt") + octet_length("receipt_hash") FROM "_norn_receipt" WHERE "commit_seq" = ?1"#;
    Ok(engine.query_row(size, &[seq.into()], |row| row.get(0))?)
}

struct Charges {
    versions: Vec<Vec<SqlValue>>,
    receipts: Vec<i64>,
}

fn stamped(engine: &NativeEngine, storage: u32) -> Outcome<()> {
    Ok(engine.execute(
        "UPDATE _norn_meta SET value = ?2 WHERE key = ?1",
        &[
            STAMP_KEY.into(),
            serde_json::to_string(&EngineStamp::of(storage))?.into(),
        ],
    )?)
}

fn with_the_log(desk: &mut Desk, storage: u32) -> Outcome<Charges> {
    desk.close();
    let engine = NativeEngine::open(&desk.path, Desk::options())?;
    let versions = engine.query(
        r#"SELECT "charge" FROM "_norn_saved_row" ORDER BY "row""#,
        &[],
    )?;
    let heads = crate::commit_log::heads_after(&engine, 0, u32::MAX)?;
    let receipts = heads.iter().map(|(_, head)| i64::from(head.charge));
    let receipts = receipts.collect();
    engine.conn.execute_batch(OLDER_NUMBERED)?;
    if storage == FIRST_LAYOUT_VERSION {
        engine.conn.execute_batch(OLDER_KEYED)?;
        engine.conn.execute_batch(OLDER_HASHES)?;
    }
    engine
        .conn
        .execute_batch(r#"DROP INDEX "_norn_ledger/sign_ins_ended""#)?;
    stamped(&engine, storage)?;
    Ok(Charges { versions, receipts })
}

fn as_before(desk: &mut Desk, storage: u32, whole: u64) -> Outcome<Charges> {
    if LAYOUTS_WITH_THE_LOG.contains(&storage) {
        return with_the_log(desk, storage);
    }
    desk.close();
    let model = model(desk.edition)?;
    let engine = NativeEngine::open(&desk.path, Desk::options())?;
    let reader = HostReader::new(&engine, &model);
    engine.conn.execute_batch(OLDER_COMMITS)?;
    let receipts = (1..=crate::commit_log::newest_commit(&engine)?)
        .map(|commit| older_commit(&engine, commit, commit.is_multiple_of(whole)))
        .collect::<Outcome<Vec<_>>>()?;
    engine.conn.execute_batch(OLDER_TABLES)?;
    if whole == 1 {
        engine
            .conn
            .execute_batch(r#"DROP TABLE "_norn_export_context""#)?;
    }
    for row in engine.query(EACH_VERSION, &[])? {
        let place = row.get(..4).ok_or("a version")?;
        let saved = engine
            .query_optional(&at_version(), place, |row| reader.saved_version(row))?
            .ok_or("a saved version")?;
        let (snapshot, _) = canonical_json_and_hash(&*saved.snapshot)?;
        let snapshot = encode_payload(&snapshot, None, engine.payload_limit())?;
        let mut older = place.to_vec();
        older.extend([
            row.get(4).cloned().ok_or("a type")?,
            saved.commit_seq.into(),
            snapshot,
            saved.hash.into(),
        ]);
        engine.execute(
            r#"INSERT INTO "_norn_fact_values" ("world", "root_type", "id", "version", "object_type", "commit_seq", "snapshot", "hash") VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)"#,
            &older,
        )?;
    }
    engine.conn.execute_batch(OLDER_NUMBERED)?;
    engine.conn.execute_batch(OLDER_VERSIONS)?;
    engine.conn.execute_batch(WITHOUT_THE_LOG)?;
    engine.conn.execute_batch(OLDER_KEYED)?;
    stamped(&engine, storage)?;
    let versions = engine.query(
        r#"SELECT octet_length("snapshot") + octet_length("hash") FROM "_norn_fact_values" ORDER BY "commit_seq", rowid"#,
        &[],
    )?;
    Ok(Charges { versions, receipts })
}

fn is_older(path: &Path, storage: u32) -> Outcome<bool> {
    let engine = NativeEngine::configured(keeps_its_log(path)?)?;
    let stamp = serde_json::to_string(&EngineStamp::of(storage))?;
    let has_text_hashes = engine.query_optional(
        r#"SELECT 1 FROM sqlite_master WHERE "name" = '_norn_saved_row' AND instr("sql", '"hash" TEXT') > 0"#,
        &[],
        |row| row.get::<i64>(0),
    )?;
    Ok(
        has_table(&engine, OLD_HISTORY)? == (storage < FIRST_LAYOUT_VERSION)
            && has_text_hashes.is_some() == (storage == FIRST_LAYOUT_VERSION)
            && has_table(&engine, "_norn_merkle_node")?
            && meta_get(&engine, "converting")?.is_none()
            && stored_version(&engine)? == StoredVersion::Stamped(stamp),
    )
}

fn is_alone(path: &Path) -> Outcome<bool> {
    let name = path.file_name().and_then(|name| name.to_str());
    let name = name.ok_or("a name")?;
    let mut beside = 0_usize;
    for file in std::fs::read_dir(path.parent().ok_or("a folder")?)? {
        let file = file?.file_name();
        beside = beside.saturating_add(usize::from(file.to_string_lossy().starts_with(name)));
    }
    Ok(beside == 1)
}

fn refusal(desk: &Desk) -> Outcome<String> {
    match HostStore::open(&desk.path, model(desk.edition)?, Desk::options()) {
        Err(error @ CellError::EngineUpgradeUnsupported { .. }) => Ok(error.to_string()),
        Err(error) => Err(error.into()),
        Ok(_) => Err("a store in the older layout opened".into()),
    }
}

#[cfg(unix)]
fn only_the_store_may_be_shared(path: &Path, step: ConversionStep, rights: u32) -> Outcome<()> {
    let whole = path.file_name().and_then(|name| name.to_str());
    let whole = whole.ok_or("a name")?;
    let ready = matches!(step, ConversionStep::Compared | ConversionStep::Marked);
    for file in std::fs::read_dir(path.parent().ok_or("a folder")?)? {
        let file = file?;
        let name = file.file_name();
        let name = name.to_str().ok_or("a name")?;
        let Some(ending) = name.strip_prefix(whole) else {
            continue;
        };
        if ["-wal", "-shm", "-journal"].contains(&ending) {
            continue;
        }
        let shared = ending.is_empty() || (ready && ending == ".converting-23");
        let held = file.metadata()?.permissions().mode() & 0o777;
        let expected = if shared { rights } else { 0o600 };
        if held != expected {
            return Err(format!("{step:?} {name}: {held:o} instead of {expected:o}").into());
        }
    }
    Ok(())
}

fn a_scope(tc: &TestCase) -> Outcome<&'static str> {
    let scope = READER_SCOPES.get(draw(tc, 0..READER_SCOPES.len()));
    Ok(scope.ok_or("a scope")?)
}

fn in_one_spelling(answer: &str) -> String {
    ["\u{301}", r"\u{301}", r"\\u{301}"]
        .iter()
        .fold(answer.to_owned(), |answer, accent| {
            answer.replace(&format!("example/e{accent}"), SCOPE)
        })
}

fn a_moved_store_answers_as_before(tc: &TestCase, only: Option<ConversionStep>) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let mut desk = Desk::unbound(&folder.path().join("cell.sqlite"), draw(tc, 0..2_u8) == 0)?;
    desk.scope = a_scope(tc)?;
    desk.install()?;
    let fields = ["first", "second"].map(|name| (name.to_owned(), RuntimeValue::from("x")));
    let source = put_row(SOURCE, "source".to_owned(), BTreeMap::from(fields));
    let many = *[1, 64, 65].get(draw(tc, 0..3_usize)).ok_or("a size")?;
    let body = "seed".repeat(*[1, 300].get(draw(tc, 0..2_usize)).ok_or("a length")?);
    let seeds = (0..many)
        .map(|record| desk.record(record, &body))
        .collect::<Vec<_>>();
    for rows in [vec![source], seeds.clone()] {
        let batch = desk.batch(rows);
        let _written = desk.store()?.commit(&batch)?;
        the_newest_commit_is_saved_as_agreed(&mut desk)?;
    }
    let mut elsewhere = desk.batch(seeds);
    elsewhere.world = OTHER_WORLD.to_owned();
    let _written = desk.store()?.commit(&elsewhere)?;
    for _ in 0..draw(tc, 1..6_usize) {
        if draw(tc, 0..4_u8) == 0 {
            let change = CHANGES.get(draw(tc, 0..CHANGES.len())).ok_or("change")?;
            desk.change_definitions(*change)?;
        }
        desk.write(tc)?;
        the_newest_commit_is_saved_as_agreed(&mut desk)?;
    }
    let store = desk.store()?;
    let commits = crate::commit_log::newest_commit(&store.conn)?;
    for body in [r#"{"seen":1}"#, r#"{ "seen": 1 }"#] {
        let sight = Sight::kept(format!("call {}", body.len()), body.to_owned())?;
        kept_entries::replace(&store.conn, draw(tc, 1..=commits), |kept| {
            kept.sight = sight;
        })?;
    }
    let sights = crate::sight_restore::recorded_sights(&store.conn)?;
    assert_ne!(sights, Vec::new());
    let mut expected = answers(&mut desk)?;
    let expected_tables = tables(&mut desk)?;
    desk.close();
    let history = proven(&desk.path)?;
    let storage = if draw(tc, 0..3_u8) > 0 {
        draw(tc, LAYOUTS_WITH_THE_LOG)
    } else {
        draw(tc, STORAGE_VERSION..FIRST_LAYOUT_VERSION)
    };
    let full_log = draw(tc, 0..2_u8) == 0 && only.is_none();
    let charges = as_before(&mut desk, storage, draw(tc, 1..4_u64))?;
    if draw(tc, 0..2_u8) == 0 {
        keeps_its_log(&desk.path)?.execute_batch("ANALYZE")?;
    }
    assert!(is_older(&desk.path, storage)?);
    assert!(refusal(&desk)?.contains("norn cell convert"));
    assert!(matches!(
        crate::adopt_hosted_fork(
            &NativeEngine::configured(keeps_its_log(&desk.path)?)?,
            "hosted"
        ),
        Err(CellError::EngineUpgradeUnsupported { .. })
    ));

    let idle = keeps_its_log(&desk.path)?;
    if full_log {
        idle.execute_batch("PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0")?;
        idle.execute_batch(A_SAVE)?;
    } else {
        idle.execute_batch("PRAGMA journal_mode = DELETE")?;
    }
    let _known: i64 = idle.query_row("SELECT COUNT(*) FROM _norn_meta", [], |row| row.get(0))?;
    #[cfg(windows)]
    let idle = if full_log {
        Some(idle)
    } else {
        let open_refusal = convert_store(&desk.path)
            .err()
            .ok_or("an open handle was ignored")?
            .to_string();
        assert!(
            open_refusal.contains("another process has it open"),
            "{open_refusal}"
        );
        assert!(is_older(&desk.path, storage)?, "an open reader was ignored");
        drop(idle);
        None
    };
    let drawn = *STEPS.get(draw(tc, 0..STEPS.len())).ok_or("a step")?;
    let stop = only.unwrap_or(drawn);
    #[cfg(unix)]
    let rights = *[0o600, 0o640, 0o644]
        .get(draw(tc, 0..3_usize))
        .ok_or("rights")?;
    #[cfg(unix)]
    std::fs::set_permissions(&desk.path, std::fs::Permissions::from_mode(rights))?;
    let told = convert_store_with(&desk.path, &mut |step| {
        #[cfg(unix)]
        only_the_store_may_be_shared(&desk.path, step, rights)
            .map_err(|error| CellError::Engine(error.to_string()))?;
        if step == stop { Err(stopped()) } else { Ok(()) }
    });
    let told = told.err().ok_or("the move did not stop")?.to_string();
    assert_eq!(told.contains("stopped here"), !full_log, "{stop:?} {told}");
    let moved = !full_log && stop == ConversionStep::Replaced;
    if full_log {
        assert!(is_older(&desk.path, storage)?, "an open reader was ignored");
    } else if moved {
        #[cfg(not(windows))]
        assert!(
            idle.execute_batch(A_SAVE).is_err(),
            "a save went to the replaced file"
        );
        #[cfg(windows)]
        assert!(!is_older(&desk.path, storage)?);
    } else if stop == ConversionStep::Marked {
        if draw(tc, 0..2_u8) == 0 && storage < FIRST_LAYOUT_VERSION {
            stamped(
                &NativeEngine::configured(keeps_its_log(&desk.path)?)?,
                FIRST_LAYOUT_VERSION,
            )?;
        }
        let told = refusal(&desk)?;
        assert!(told.contains("stopped") && told.contains(&storage.to_string()));
    } else {
        assert!(is_older(&desk.path, storage)?, "{stop:?}");
    }
    drop(idle);
    let left = LAYOUTS_WITH_THE_LOG
        .flat_map(|layout| {
            [
                format!("{}.converting-{layout}", desk.path.display()),
                format!("{}.before-{layout}.partial", desk.path.display()),
            ]
        })
        .collect::<Vec<_>>();
    for copy in &left {
        std::fs::write(copy, "left by the release before")?;
    }
    let log = std::fs::metadata(format!("{}-wal", desk.path.display()));
    assert_eq!(log.is_ok_and(|log| log.len() > 0), full_log);
    if !moved {
        let done = convert_store(&desk.path)?;
        #[cfg(unix)]
        only_the_store_may_be_shared(&desk.path, ConversionStep::Replaced, rights)?;
        assert_eq!(usize::try_from(done.versions)?, charges.versions.len());
        assert!(is_older(&done.backup, storage)?, "{stop:?}");
        for copy in &left {
            assert!(!std::fs::exists(copy)?, "{copy} was left");
        }
        assert_eq!(convert_store(&done.backup)?.versions, done.versions);
        assert_eq!(proven(&done.backup)?, history);
    }
    assert!(convert_store(&desk.path).is_err());
    assert_eq!(proven(&desk.path)?, history);
    desk.reopen()?;
    assert_eq!(tables(&mut desk)?, expected_tables);
    let mut told = answers(&mut desk)?;
    if storage < FIRST_LAYOUT_VERSION {
        for answer in told.iter_mut().chain(&mut expected) {
            *answer = in_one_spelling(answer);
        }
    }
    same(&told, &expected, stop)?;
    assert_eq!(
        crate::sight_restore::recorded_sights(&desk.store()?.conn)?,
        sights
    );
    let kept = r#"SELECT "charge" FROM "_norn_saved_row" ORDER BY "row""#;
    assert_eq!(desk.store()?.conn.query(kept, &[])?, charges.versions);
    let heads = crate::commit_log::heads_after(&desk.store()?.conn, 0, u32::MAX)?;
    let held = heads.iter().map(|(_, head)| i64::from(head.charge));
    assert_eq!(held.collect::<Vec<_>>(), charges.receipts);
    desk.write(tc)?;
    Ok(())
}

fn another_text(
    engine: &NativeEngine,
    row: &[SqlValue],
    (field, other): (&str, Json),
) -> Outcome<[SqlValue; 2]> {
    let read = r#"SELECT "snapshot" FROM "_norn_fact_values" WHERE "id" = ?1 AND "version" = ?2"#;
    let saved = engine.query(read, row)?;
    let saved = saved.first().and_then(|row| row.first()).ok_or("a text")?;
    let mut snapshot: Json = serde_json::from_str(&decode_payload(engine, saved)?)?;
    snapshot[field] = other;
    let snapshot: crate::history::FactSnapshot = serde_json::from_value(snapshot)?;
    let (text, hash) = canonical_json_and_hash(&snapshot)?;
    let text = encode_payload(&text, None, engine.payload_limit())?;
    Ok([text, hash.into()])
}

fn a_damaged_older_store_is_refused(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let mut desk = Desk::unbound(&folder.path().join("cell.sqlite"), draw(tc, 0..2_u8) == 0)?;
    desk.install()?;
    for (many, body) in [(65, "seed"), (3, "sent"), (2, "last")] {
        let rows = (0..many).map(|record| desk.record(record, body)).collect();
        let batch = desk.batch(rows);
        let _written = desk.store()?.commit(&batch)?;
    }
    let _charges = as_before(&mut desk, STORAGE_VERSION, draw(tc, 1..4_u64))?;
    let place = r#"WHERE "id" = ?1 AND "version" = ?2"#;
    let all = "AND ?2 IS NOT NULL AND ?3 IS NOT NULL AND ?4 IS NOT NULL AND ?5 IS NOT NULL AND ?6 IS NOT NULL";
    let damages = [
        None,
        Some(format!(r#"DELETE FROM "_norn_fact_values" {place}"#)),
        Some(format!(
            r#"UPDATE "_norn_fact_values" SET "commit_seq" = "commit_seq" + 1 {place}"#
        )),
        Some(format!(
            r#"UPDATE "_norn_fact_values" SET "commit_seq" = "commit_seq" - 1 {place}"#
        )),
        Some(format!(
            r#"UPDATE "_norn_fact_values" SET "version" = 9 {place}"#
        )),
        Some(format!(
            r#"UPDATE "_norn_fact_values" SET "hash" = ?4 {place}"#
        )),
        Some(format!(
            r#"UPDATE "_norn_fact_values" SET "snapshot" = ?3 {place}"#
        )),
        Some(format!(
            r#"UPDATE "_norn_fact_values" SET "snapshot" = ?3, "hash" = ?4 {place}"#
        )),
        Some(r#"UPDATE "_norn_version" SET "version" = "version" + ?2 WHERE "id" = ?1"#.to_owned()),
        Some(r#"DELETE FROM "_norn_version" WHERE "id" = ?1"#.to_owned()),
        Some(format!(
            r#"DELETE FROM "_norn_version" WHERE "id" = ?1; DELETE FROM "_norn_fact_values" {place}"#
        )),
        Some(format!(
            r#"UPDATE "_norn_version" SET "version" = "version" + 1 WHERE "id" = ?1; INSERT INTO "_norn_fact_values" ("world", "root_type", "object_type", "id", "version", "commit_seq", "snapshot", "hash") SELECT "world", "root_type", "object_type", "id", "version" + 1, "commit_seq", ?5, ?6 FROM "_norn_fact_values" {place}"#
        )),
        Some(format!(
            r#"UPDATE "_norn_version" SET "version" = "version" - 1 WHERE "id" = ?1; DELETE FROM "_norn_fact_values" {place}"#
        )),
    ];
    for (kind, damage) in damages.iter().enumerate() {
        for version in [1_i64, 2] {
            let copy = folder.path().join(format!("{kind}-{version}.sqlite"));
            std::fs::copy(&desk.path, &copy)?;
            let engine = NativeEngine::configured(rusqlite::Connection::open(&copy)?)?;
            let found = engine.query(
                r#"SELECT "id", "version" FROM "_norn_fact_values" WHERE "version" = ?1 ORDER BY rowid DESC LIMIT 1"#,
                &[version.into()],
            )?;
            let row = found.first().ok_or("a version")?;
            if let Some(damage) = damage {
                let changed = another_text(&engine, row, ("scope", json!("another scope")))?;
                let later =
                    another_text(&engine, row, ("version", json!(version.saturating_add(1))))?;
                let given = [row.as_slice(), &changed, &later].concat();
                for step in damage.split(';') {
                    engine.execute(&format!("{step} {all}"), &given)?;
                    assert_eq!(engine.conn.changes(), 1, "{step}");
                }
            }
            drop(engine);
            let told = convert_store(&copy);
            let done = damage.as_deref().unwrap_or("nothing");
            match (&told, damage) {
                (Ok(_), None) | (Err(CellError::HistoricalValueUnproven(_)), Some(_)) => {}
                _ => panic!("after {done} {version}: {told:?}"),
            }
            assert_eq!(is_alone(&copy)?, damage.is_some(), "{done}");
            assert_eq!(is_older(&copy, STORAGE_VERSION)?, damage.is_some());
        }
    }
    Ok(())
}

fn a_damaged_log_is_refused(tc: &TestCase, many: usize, storage: u32) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let mut desk = Desk::unbound(&folder.path().join("cell.sqlite"), draw(tc, 0..2_u8) == 0)?;
    desk.scope = a_scope(tc)?;
    desk.install()?;
    let rows = (0..many)
        .map(|record| desk.record(record, "seed"))
        .collect();
    let batch = desk.batch(rows);
    let _written = desk.store()?.commit(&batch)?;
    let _charges = as_before(&mut desk, storage, 1)?;
    let one = r#"WHERE "row" = (SELECT "row" FROM "_norn_saved_row" WHERE typeof("hash") = 'blob' OR "hash" GLOB '*[a-f]*' ORDER BY "row" LIMIT 1 OFFSET ?1)"#;
    let hash = |changed: &&str| {
        Some(format!(
            r#"UPDATE "_norn_saved_row" SET "hash" = {changed} {one}"#
        ))
    };
    let wrong_hashes: &[&str] = if storage == FIRST_LAYOUT_VERSION {
        &[
            r#"upper("hash")"#,
            r#"substr("hash", 2)"#,
            r#""hash" || '0'"#,
            r#"substr("hash", 2) || 'g'"#,
            r#"substr("hash", 3) || char(233)"#,
            r#"CAST("hash" AS BLOB)"#,
            r#"unhex("hash")"#,
            r#"substr("hash", 2) || iif("hash" LIKE '0%', '1', '0')"#,
        ]
    } else {
        &[
            r#"lower(hex("hash"))"#,
            r#"substr("hash", 2)"#,
            r#"CAST("hash" || x'00' AS BLOB)"#,
            "zeroblob(32)",
            "x''",
        ]
    };
    let with = |change: &str| format!("{change} WHERE ?1 IS NOT NULL");
    for (kind, damage) in wrong_hashes.iter().map(hash).chain([
        None,
        Some(format!(r#"DELETE FROM "_norn_saved_row" {one}"#)),
        Some(
            r#"DELETE FROM "_norn_version" WHERE ?1 IS NOT NULL AND "subject" = (SELECT MAX("subject") FROM "_norn_version");
            DELETE FROM "_norn_saved_row" WHERE ?1 IS NOT NULL AND "subject" NOT IN (SELECT "subject" FROM "_norn_version");
            DELETE FROM "_norn_saved_name" WHERE ?1 IS NOT NULL AND "subject" NOT IN (SELECT "subject" FROM "_norn_version")"#
                .to_owned(),
        ),
        Some(format!(
            r#"UPDATE "_norn_saved_row" SET "version" = "version" + 1 {one}"#
        )),
        Some(format!(
            r#"UPDATE "_norn_saved_row" SET "commit_seq" = "commit_seq" + 1 {one}"#
        )),
        Some(with(
            r#"UPDATE "_norn_version" SET "version" = "version" + 1"#,
        )),
        Some(with(r#"DELETE FROM "_norn_version""#)),
        Some(with(r#"DELETE FROM "_norn_saved_name""#)),
        Some(with(r#"DELETE FROM "_norn_saved_kind""#)),
        Some(with(
            r#"UPDATE "_norn_saved_kind" SET "object_type" = "object_type" || 'x'"#,
        )),
        Some(with(
            r#"UPDATE "_norn_saved_name" SET "name" = randomblob(16)"#,
        )),
        Some(with(
            r#"INSERT INTO "_norn_saved_name" SELECT randomblob(16), 1000000"#,
        )),
        Some(with(
            r#"UPDATE "_norn_saved_root" SET "name" = "name" || 'x'"#,
        )),
        Some(with(r#"UPDATE "_norn_clock" SET "commit_seq" = "commit_seq" - 1"#)),
        Some(with(r#"UPDATE "_norn_clock" SET "receipt_hash" = 'other'"#)),
        Some(with(r#"DELETE FROM "_norn_ledger""#)),
        Some(with(r#"DELETE FROM "_norn_receipt_key""#)),
        Some(with(r#"DELETE FROM "_norn_commit_log""#)),
        Some(
            r#"DELETE FROM "_norn_commit_log" WHERE "commit_seq" = (SELECT MAX("commit_seq") FROM "_norn_commit_log") AND ?1 IS NOT NULL"#
                .to_owned(),
        ),
    ])
    .enumerate()
    {
        let copy = folder.path().join(format!("hash-{kind}.sqlite"));
        std::fs::copy(&desk.path, &copy)?;
        if let Some(damage) = &damage {
            let conn = rusqlite::Connection::open(&copy)?;
            conn.execute_batch("PRAGMA foreign_keys = OFF")?;
            let record = draw(tc, 0..i64::try_from(many)?);
            for step in damage.split(';') {
                assert_ne!(conn.execute(step, [record])?, 0, "{step}");
            }
        }
        let told = convert_store(&copy);
        match (&told, &damage) {
            (Ok(_), None)
            | (
                Err(CellError::HistoricalValueUnproven(_) | CellError::LedgerCorrupt { .. }),
                Some(_),
            ) => {}
            _ => panic!("after {damage:?}: {told:?}"),
        }
        assert_eq!(is_alone(&copy)?, damage.is_some(), "{damage:?}");
        assert_eq!(is_older(&copy, storage)?, damage.is_some());
    }
    let copy = folder.path().join("exchanged.sqlite");
    std::fs::copy(&desk.path, &copy)?;
    let engine = NativeEngine::configured(rusqlite::Connection::open(&copy)?)?;
    let two = engine.query(
        r#"SELECT "row", "subject" FROM "_norn_saved_row" WHERE "root" = (SELECT "root" FROM "_norn_saved_row" GROUP BY "root" HAVING COUNT(*) > 1 LIMIT 1) ORDER BY "row" LIMIT 2"#,
        &[],
    )?;
    let [first, second] = two.as_slice() else {
        return Err("two versions".into());
    };
    let [[one, its], [other, others]] = [first, second].map(|row| [0, 1].map(|at| row.get(at)));
    for (row, subject) in [
        (one, Some(&SqlValue::Integer(-1))),
        (other, its),
        (one, others),
    ] {
        let given = [row, subject].map(|value| value.cloned().unwrap_or(SqlValue::Null));
        let sql = r#"UPDATE "_norn_saved_row" SET "subject" = ?2 WHERE "row" = ?1"#;
        engine.execute(sql, &given)?;
        assert_eq!(engine.conn.changes(), 1);
    }
    drop(engine);
    let told = convert_store(&copy);
    assert!(
        matches!(told, Err(CellError::HistoricalValueUnproven(_))),
        "exchanged versions: {told:?}"
    );
    let marked = r#"INSERT INTO "_norn_meta" SELECT 'converting', "value" FROM "_norn_meta" WHERE "key" = ?1"#;
    let newer = THIS_ENGINE.reads_through.saturating_add(1);
    let newer = serde_json::to_string(&EngineStamp::of(newer))?;
    for (change, value, reason) in [
        (
            r#"DELETE FROM "_norn_meta" WHERE "key" = ?1 AND ?2 <> ''"#,
            STAMP_KEY,
            "no engine stamp",
        ),
        (
            r#"UPDATE "_norn_meta" SET "value" = ?2 WHERE "key" = ?1"#,
            newer.as_str(),
            "newer",
        ),
    ] {
        let copy = folder.path().join(format!("{reason}.sqlite"));
        std::fs::copy(&desk.path, &copy)?;
        let conn = rusqlite::Connection::open(&copy)?;
        assert_eq!(conn.execute(marked, [STAMP_KEY])?, 1);
        assert_eq!(conn.execute(change, [STAMP_KEY, value])?, 1);
        drop(conn);
        let told = convert_store(&copy);
        assert!(told.is_err(), "a marked store with {reason}: {told:?}");
    }
    Ok(())
}

#[test]
fn a_store_with_a_damaged_older_history_is_not_converted() {
    assert_hegel(4, |tc| {
        a_damaged_older_store_is_refused(&tc).unwrap_or_else(|error| panic!("{error}"));
        let mut sizes = [3, 70];
        if draw(&tc, 0..2_u8) == 0 {
            sizes.reverse();
        }
        for (many, storage) in sizes.into_iter().zip(LAYOUTS_WITH_THE_LOG) {
            a_damaged_log_is_refused(&tc, many, storage).unwrap_or_else(|error| panic!("{error}"));
        }
    });
}

fn an_older_id_is_kept_as_it_was_given(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let mut desk = Desk::unbound(&folder.path().join("cell.sqlite"), true)?;
    desk.install()?;
    let many = *[4, 65].get(draw(tc, 0..2_usize)).ok_or("a size")?;
    for body in ["seed", "sent"] {
        let rows = (0..many).map(|record| desk.record(record, body)).collect();
        let batch = desk.batch(rows);
        let _written = desk.store()?.commit(&batch)?;
    }
    let _charges = as_before(&mut desk, STORAGE_VERSION, draw(tc, 1..4_u64))?;
    let ids = r#"SELECT "id", "version" FROM "_norn_version" ORDER BY rowid"#;
    let engine = NativeEngine::configured(rusqlite::Connection::open(&desk.path)?)?;
    for table in ["_norn_version", "_norn_fact_values"] {
        let sql = format!(r#"UPDATE "{table}" SET "id" = replace("id", ?1, ?2)"#);
        engine.execute(&sql, &["\u{e9}".into(), "e\u{301}".into()])?;
    }
    let given = engine.query(ids, &[])?;
    drop(engine);
    let converted = convert_store(&desk.path)?;
    assert_eq!(converted.versions, u64::try_from(many)?.saturating_mul(2));
    let engine = NativeEngine::open_read_only(&desk.path)?;
    assert_eq!(engine.query(ids, &[])?, given);
    Ok(())
}

#[test]
fn a_converted_store_keeps_ids_in_either_text_form() {
    assert_hegel(4, |tc| {
        an_older_id_is_kept_as_it_was_given(&tc).unwrap_or_else(|error| panic!("{error}"));
    });
}

fn a_long_commit_keeps_its_versions_whole(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let mut desk = Desk::unbound(&folder.path().join("cell.sqlite"), true)?;
    desk.install()?;
    let text = "seed".repeat(draw(tc, 300..400));
    for (many, body) in [(1, "seed"), (64, text.as_str()), (65, "seed")] {
        let rows = (0..many).map(|record| desk.record(record, body)).collect();
        let batch = desk.batch(rows);
        let _written = desk.store()?.commit(&batch)?;
        the_newest_commit_is_saved_as_agreed(&mut desk)?;
    }
    Ok(())
}

#[test]
fn a_long_commit_never_stands_for_its_versions() {
    assert_hegel(4, |tc| {
        a_long_commit_keeps_its_versions_whole(&tc).unwrap_or_else(|error| panic!("{error}"));
    });
}

#[test]
fn a_store_moved_to_the_new_layout_answers_as_before_wherever_the_move_stopped() {
    assert_hegel(24, |tc| {
        a_moved_store_answers_as_before(&tc, None).unwrap_or_else(|error| panic!("{error}"));
    });
}

#[test]
fn a_store_whose_move_was_stopped_opens_only_when_it_is_finished() {
    assert_hegel(3, |tc| {
        a_moved_store_answers_as_before(&tc, Some(ConversionStep::Marked))
            .unwrap_or_else(|error| panic!("{error}"));
    });
}
