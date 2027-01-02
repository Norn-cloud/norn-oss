use super::*;
use crate::HistoricalEvidence;
use crate::compression::encode_payload;
use crate::engine::params;
use norn_cell::KnowledgeCutoff;
use norn_cell::reactive::{DecodeBudget, ReactiveLimits};
use norn_ir::ResourceLimitProfile;
use norn_kernel::LogicalTime;

const TABLES: [&str; 6] = [
    "_norn_saved_row",
    "_norn_saved_kind",
    "_norn_saved_root",
    VERSIONS,
    "_norn_commit_log",
    "_norn_export_context",
];

struct Asked {
    world: String,
    object_type: String,
    id: String,
    version: u64,
    commit: u64,
    recorded_at: u64,
}

struct Damaged {
    table: &'static str,
    column: Option<String>,
}

fn papers_unknown() -> Outcome<Model> {
    let source = object_types(0).pop().ok_or("a type")?;
    let snapshot = ModelDefinitionSnapshot {
        object_types: vec![serde_json::from_value(source)?],
        property_types: Vec::new(),
        interfaces: Vec::new(),
        binding_indexes: Vec::new(),
        law_artifacts: Vec::new(),
        setting_artifacts: Vec::new(),
        membership: None,
        derived_aggregates: Vec::new(),
        reversals: Vec::new(),
    };
    let markings = envelope(
        "desk.marks.entity",
        &json!({"entityVersion": "2.0", "markings": MARKS.map(marking)}),
    );
    let documents = serde_json::from_value::<Vec<ArtifactEnvelope>>(json!([markings]))?;
    let stated = StatedMarkings::of_artifacts(&documents)?;
    Ok(Model::from_snapshot(&snapshot, &stated)?)
}

fn asked(engine: &NativeEngine) -> Outcome<Vec<Asked>> {
    let sql = format!(
        r#"SELECT v."world", k."object_type", v."id", r."version", r."commit_seq" FROM "{FACT_VALUES}" AS r
        JOIN "{VERSIONS}" AS v ON v."subject" = r."subject"
        JOIN "_norn_saved_kind" AS k ON k."id" = r."kind" ORDER BY r."row""#
    );
    let mut found = Vec::new();
    for row in engine.query(&sql, &[])? {
        let [
            SqlValue::Text(world),
            SqlValue::Text(object_type),
            SqlValue::Text(id),
            SqlValue::Integer(version),
            SqlValue::Integer(commit),
        ] = row.as_slice()
        else {
            return Err("a saved version".into());
        };
        let commit = u64::try_from(*commit)?;
        let written = crate::commit_log::entry_at(engine, commit)?.ok_or("a commit")?;
        found.push(Asked {
            world: world.clone(),
            object_type: object_type.clone(),
            id: id.clone(),
            version: u64::try_from(*version)?,
            commit,
            recorded_at: written.receipt.body.logical_time,
        });
    }
    Ok(found)
}

fn told(engine: &NativeEngine, models: &[Model; 2], asked: &Asked) -> Vec<Result<String, String>> {
    let (world, object_type, id) = (&asked.world, &asked.object_type, &asked.id);
    let mut answers = Vec::new();
    for model in models {
        let reader = HostReader::new(engine, model);
        let saved = reader.object_and_receipt_at_version(world, object_type, id, asked.version);
        let receipt = reader.receipt_for_fact_version(world, object_type, id, asked.version);
        let memo = reader.receipt_for_fact_version(world, MEMO, id, asked.version);
        answers.push(
            memo.map(|saved| format!("{saved:?}"))
                .map_err(|_error| String::new()),
        );
        let next = asked.version.saturating_add(1);
        let next = reader.object_and_receipt_at_version(world, object_type, id, next);
        answers.push(
            next.map(|saved| format!("{saved:?}"))
                .map_err(|_error| String::new()),
        );
        answers.push(
            saved
                .map(|saved| format!("{saved:?}"))
                .map_err(|error| error.to_string()),
        );
        answers.push(
            receipt
                .map(|saved| format!("{saved:?}"))
                .map_err(|error| error.to_string()),
        );
    }
    let cutoffs = [
        (1 << 40, 1 << 20),
        (1 << 40, asked.commit),
        (1 << 40, asked.commit.saturating_sub(1)),
        (asked.recorded_at, 1 << 20),
        (asked.recorded_at, asked.commit.saturating_add(1)),
    ];
    for (model, (recorded_at, frontier)) in models
        .iter()
        .flat_map(|model| cutoffs.map(|cutoff| (model, cutoff)))
    {
        let mut budget = DecodeBudget::new(&ReactiveLimits::from_profile(
            &ResourceLimitProfile::norn_limits_v1(),
        ));
        let known = HostReader::new(engine, model).fact_evidence_known_at_with_budget(
            world,
            object_type,
            id,
            KnowledgeCutoff {
                recorded_at: LogicalTime::from_millis(recorded_at),
                frontier,
            },
            &mut budget,
        );
        answers.push(
            known
                .map(|known| format!("{known:?}"))
                .map_err(|error| error.to_string()),
        );
    }
    answers
}

fn damaged(engine: &NativeEngine, tc: &TestCase) -> Outcome<Damaged> {
    let table = *TABLES.get(draw(tc, 0..TABLES.len())).ok_or("a table")?;
    let rows = engine.query(
        &format!(r#"SELECT rowid FROM "{table}" ORDER BY rowid"#),
        &[],
    )?;
    let row = || -> Outcome<SqlValue> {
        let row = rows
            .get(draw(tc, 0..rows.len()))
            .and_then(|row| row.first());
        Ok(row.cloned().ok_or("a row")?)
    };
    let (at, other) = (row()?, row()?);
    if draw(tc, 0..4_u8) == 0 {
        engine.execute(&format!(r#"DELETE FROM "{table}" WHERE rowid = ?1"#), &[at])?;
        return Ok(Damaged {
            table,
            column: None,
        });
    }
    let columns = engine.query("SELECT name FROM pragma_table_info(?1)", params![table])?;
    let column = columns
        .get(draw(tc, 0..columns.len()))
        .and_then(|row| row.first());
    let Some(SqlValue::Text(column)) = column else {
        return Err("a column".into());
    };
    let value = match draw(tc, 0..5_u8) {
        0 => format!(r#"(SELECT "{column}" FROM "{table}" WHERE rowid = ?2)"#),
        1 => format!(r#"CASE WHEN ?2 THEN "{column}" + 1 END"#),
        2 => "CASE WHEN ?2 THEN 'other' END".to_owned(),
        3 => "CASE WHEN ?2 THEN x'ff' END".to_owned(),
        _ => "CASE WHEN ?2 THEN NULL END".to_owned(),
    };
    let changed = engine.execute(
        &format!(r#"UPDATE OR IGNORE "{table}" SET "{column}" = {value} WHERE rowid = ?1"#),
        &[at, other],
    );
    if let Err(error) = changed {
        assert!(error.to_string().contains("datatype mismatch"), "{error}");
    }
    Ok(Damaged {
        table,
        column: Some(column.clone()),
    })
}

fn a_damaged_row_never_changes_an_answer(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let mut desk = Desk::unbound(&folder.path().join("cell.sqlite"), false)?;
    desk.install()?;
    let fields = ["first", "second"].map(|name| (name.to_owned(), RuntimeValue::from("x")));
    let source = put_row(SOURCE, "source".to_owned(), BTreeMap::from(fields));
    let many = if draw(tc, 0..4_u8) == 3 { 65 } else { 4 };
    let seeds = (0..many)
        .map(|record| desk.record(record, "seed"))
        .collect();
    for rows in [vec![source], seeds] {
        let batch = desk.batch(rows);
        let _written = desk.store()?.commit(&batch)?;
    }
    for _ in 0..draw(tc, 2..6_usize) {
        if draw(tc, 0..4_u8) == 0 {
            let change = CHANGES.get(draw(tc, 0..CHANGES.len())).ok_or("change")?;
            desk.change_definitions(*change)?;
        }
        let rows = (0..4)
            .filter(|_| draw(tc, 0..2_u8) == 0)
            .map(|record| desk.record(record, &draw(tc, "[a-z]{1,4}")))
            .collect::<Vec<_>>();
        if !rows.is_empty() {
            let batch = desk.batch(rows);
            let _written = desk.store()?.commit(&batch)?;
        }
    }
    drop(desk.store.take());
    let models = [model(desk.edition)?, papers_unknown()?];
    let engine = NativeEngine::open(&desk.path, Desk::options())?;
    let versions = asked(&engine)?;
    let before = versions
        .iter()
        .map(|asked| told(&engine, &models, asked))
        .collect::<Vec<_>>();
    for answers in &before {
        let unread = answers.iter().filter(|answer| answer.is_err()).count();
        assert!(unread <= models.len().saturating_mul(2), "{answers:?}");
    }
    for _ in 0..12 {
        engine
            .conn
            .execute_batch("PRAGMA foreign_keys = OFF; BEGIN")?;
        let damaged = damaged(&engine, tc)?;
        for (asked, before) in versions.iter().zip(&before) {
            let now = told(&engine, &models, asked);
            for (now, before) in now.iter().zip(before) {
                assert!(
                    now.is_err() || now == before,
                    "{} {:?}: {now:?} instead of {before:?}",
                    damaged.table,
                    damaged.column
                );
            }
        }
        engine.conn.execute_batch("ROLLBACK")?;
    }
    Ok(())
}

#[test]
fn a_damaged_row_gives_the_same_answer_or_an_error() {
    assert_hegel(32, |tc| {
        a_damaged_row_never_changes_an_answer(&tc).unwrap_or_else(|error| panic!("{error}"));
    });
}

fn a_moved_or_missing_version_is_refused(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let mut desk = Desk::unbound(&folder.path().join("cell.sqlite"), false)?;
    desk.install()?;
    for (many, body) in [(4, "seed"), (2, "sent"), (3, "last")] {
        let rows = (0..many).map(|record| desk.record(record, body)).collect();
        let batch = desk.batch(rows);
        let _written = desk.store()?.commit(&batch)?;
    }
    drop(desk.store.take());
    let models = [model(desk.edition)?, papers_unknown()?];
    let engine = NativeEngine::open(&desk.path, Desk::options())?;
    let by = draw(tc, 1..1_000_u16);
    let row = r#"WHERE "version" = ?1
        AND "subject" = (SELECT "subject" FROM "_norn_version" WHERE "id" = ?2)"#;
    for asked in asked(&engine)? {
        let before = told(&engine, &models, &asked);
        let place = [
            i64::try_from(asked.version)?.into(),
            asked.id.as_str().into(),
        ];
        for damage in [
            format!(r#"UPDATE "_norn_saved_row" SET "commit_seq" = "commit_seq" + {by} {row}"#),
            format!(r#"DELETE FROM "_norn_saved_row" {row}"#),
            format!(r#"UPDATE "_norn_saved_row" SET "hash" = CAST("hash" AS TEXT) {row}"#),
            format!(r#"UPDATE "_norn_saved_row" SET "hash" = substr("hash", 2) {row}"#),
            r#"UPDATE "_norn_saved_root" SET "name" = "name" || ?1 || ?2"#.to_owned(),
            r#"UPDATE "_norn_version" SET "world" = "world" || ?1 WHERE "id" = ?2"#.to_owned(),
            r#"UPDATE "_norn_version" SET "root_type" = "root_type" || ?1 WHERE "id" = ?2"#
                .to_owned(),
            r#"UPDATE "_norn_version" SET "id" = "id" || ?1 WHERE "id" = ?2"#.to_owned(),
            format!(
                r#"UPDATE "_norn_version" SET "subject" = "subject" + ?1 + 1000 + {by} WHERE "id" = ?2"#
            ),
            r#"DELETE FROM "_norn_version" WHERE ?1 AND "id" = ?2"#.to_owned(),
        ] {
            engine.conn.execute_batch("BEGIN")?;
            engine.execute(&damage, &place)?;
            let now = told(&engine, &models, &asked);
            for (now, before) in now.iter().zip(&before) {
                assert!(
                    now.is_err() || now == before,
                    "{damage}: {now:?} instead of {before:?}"
                );
            }
            assert_ne!(now, before, "{damage}");
            engine.conn.execute_batch("ROLLBACK")?;
        }
        for damage in [
            r#"UPDATE "_norn_saved_kind" SET "lineage" = json_array("object_type", 'desk.Memo', "object_type") WHERE ?1 AND ?2 IS NOT NULL"#,
            r#"UPDATE "_norn_saved_name" SET "subject" = "subject" + 1000 WHERE ?1 AND ?2 IS NOT NULL"#,
            r#"DELETE FROM "_norn_saved_name" WHERE ?1 AND ?2 IS NOT NULL"#,
        ] {
            engine.conn.execute_batch("BEGIN")?;
            engine.execute(damage, &place)?;
            for (now, before) in told(&engine, &models, &asked).iter().zip(&before) {
                assert!(
                    now.is_err() || now == before,
                    "{damage}: {now:?} instead of {before:?}"
                );
            }
            engine.conn.execute_batch("ROLLBACK")?;
        }
    }
    Ok(())
}

fn a_lost_record_is_not_created_again(tc: &TestCase) -> Outcome<()> {
    for damage in [
        "",
        r#"DELETE FROM "_norn_version" WHERE "id" = ?1"#,
        r#"UPDATE "_norn_version" SET "id" = "id" || 'x' WHERE "id" = ?1"#,
    ] {
        let folder = tempfile::tempdir()?;
        let mut desk = Desk::unbound(&folder.path().join("cell.sqlite"), false)?;
        desk.install()?;
        let record = draw(tc, 0..SEEDED);
        let (key, first) = (desk.id(record), desk.record(record, "seed"));
        let other = if Desk::kind(record) == PAPER {
            MEMO
        } else {
            PAPER
        };
        let FactWriteRow::Put { values, .. } = first.clone() else {
            return Err("a put".into());
        };
        let removed = delete_row(Desk::kind(record), key.clone());
        for row in [first, removed] {
            let batch = desk.batch(vec![row]);
            let _written = desk.store()?.commit(&batch)?;
        }
        if !damage.is_empty() {
            let changed = desk.store()?.conn.conn.execute(damage, [&key])?;
            assert_eq!(changed, 1, "{damage}");
        }
        let again = desk.batch(vec![put_row(other, key.clone(), values)]);
        let told = desk.store()?.commit(&again);
        if damage.is_empty() {
            let _written = told?;
            assert_eq!(desk.store()?.read().version(MAIN_WORLD, PAPER, &key)?, 3);
        } else {
            assert!(
                matches!(told, Err(CellError::HistoricalValueUnproven(_))),
                "created again after {damage}: {told:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn a_record_whose_name_was_lost_cannot_be_created_again() {
    assert_hegel(4, |tc| {
        a_lost_record_is_not_created_again(&tc).unwrap_or_else(|error| panic!("{error}"));
    });
}

fn a_later_version_is_read_within_its_own_limit(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let mut desk = Desk::unbound(&folder.path().join("cell.sqlite"), false)?;
    desk.install()?;
    for body in ["seed", "sent"] {
        let batch = desk.batch(vec![desk.record(0, body)]);
        let _written = desk.store()?.commit(&batch)?;
    }
    drop(desk.store.take());
    let model = model(desk.edition)?;
    let engine = NativeEngine::open(&desk.path, Desk::options())?;
    let versions = asked(&engine)?;
    let [.., first, second] = versions.as_slice() else {
        return Err("two versions".into());
    };
    let limits = ReactiveLimits::from_profile(&ResourceLimitProfile::norn_limits_v1());
    let read = |frontier| {
        HostReader::new(&engine, &model).fact_evidence_known_at_with_budget(
            &first.world,
            &first.object_type,
            &first.id,
            KnowledgeCutoff {
                recorded_at: LogicalTime::from_millis(1 << 40),
                frontier,
            },
            &mut DecodeBudget::new(&limits),
        )
    };
    assert!(matches!(read(first.commit)?, HistoricalEvidence::Found(_)));
    let over = i64::try_from(limits.max_candidate_bytes_per_commit)?
        .saturating_add(draw(tc, 0..1_000_i64));
    engine.execute(
        r#"UPDATE "_norn_saved_row" SET "charge" = ?1 WHERE "commit_seq" = ?2"#,
        params![over, i64::try_from(second.commit)?],
    )?;
    for frontier in [first.commit.saturating_sub(1), first.commit, second.commit] {
        let found = read(frontier)?;
        let stops = frontier >= first.commit;
        assert_eq!(
            matches!(found, HistoricalEvidence::Exhausted),
            stops,
            "{found:?}"
        );
    }
    Ok(())
}

#[test]
fn a_large_later_version_stops_the_read() {
    assert_hegel(4, |tc| {
        a_later_version_is_read_within_its_own_limit(&tc).unwrap_or_else(|error| panic!("{error}"));
    });
}

#[test]
fn a_moved_or_missing_version_gives_an_error() {
    assert_hegel(4, |tc| {
        a_moved_or_missing_version_is_refused(&tc).unwrap_or_else(|error| panic!("{error}"));
    });
}

fn a_changed_saved_text_is_refused(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let mut desk = Desk::unbound(&folder.path().join("cell.sqlite"), false)?;
    desk.install()?;
    let seeds = (0..65).map(|record| desk.record(record, "seed")).collect();
    let batch = desk.batch(seeds);
    let _written = desk.store()?.commit(&batch)?;
    drop(desk.store.take());
    let models = [model(desk.edition)?, papers_unknown()?];
    let engine = NativeEngine::open(&desk.path, Desk::options())?;
    let versions = asked(&engine)?;
    let answers = || -> Vec<_> {
        let each = versions.iter();
        each.flat_map(|asked| told(&engine, &models, asked))
            .collect()
    };
    let before = answers();
    let mut texts = Vec::new();
    for row in engine.query(
        r#"SELECT "row", "rest" FROM "_norn_saved_row" WHERE "rest" IS NOT NULL"#,
        &[],
    )? {
        let [row, rest] = row.as_slice() else {
            return Err("a saved row".into());
        };
        let text = crate::compression::decode_payload(&engine, rest)?;
        if text.contains("\"seed\"") {
            texts.push((row.clone(), text));
        }
    }
    let (row, text) = texts.get(draw(tc, 0..texts.len())).ok_or("a whole text")?;
    let changed = text.replacen("\"seed\"", "\"sent\"", 1);
    let changed = encode_payload(&changed, None, engine.payload_limit())?;
    engine.execute(
        r#"UPDATE "_norn_saved_row" SET "rest" = ?2 WHERE "row" = ?1"#,
        &[row.clone(), changed],
    )?;
    let now = answers();
    assert!(
        now.iter()
            .zip(&before)
            .all(|(now, before)| now.is_err() || now == before),
        "a changed text gave another answer"
    );
    let refused = now.iter().zip(&before);
    assert!(refused.filter(|(now, before)| now != before).count() > 0);
    Ok(())
}

#[test]
fn a_changed_saved_text_gives_an_error() {
    assert_hegel(4, |tc| {
        a_changed_saved_text_is_refused(&tc).unwrap_or_else(|error| panic!("{error}"));
    });
}
