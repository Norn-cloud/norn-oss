use crate::codec::canonical_json_and_hash;
use crate::hegel_support::{TestCase, assert_hegel, draw};
use crate::read::HostReader;
use crate::saved_versions::at_version;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use norn_cell::engine::{NativeEngine, SqlEngine, SqlValue};
use norn_cell::test_door::TestCommit as _;
use norn_cell::{
    CellError, CommitBatch, HostStore, InstalledDefinitionInput, Model, PayloadLimit, StoreOptions,
};
use norn_ir::{ObjectTypeDef, RuntimeValue};
use serde_json::{Value as Json, json};

use super::builders::{install_input, put_row, writes_batch};

type Outcome<T> = Result<T, Box<dyn std::error::Error>>;

const NOTE: &str = "desk.Note";
const SCOPE: &str = "example/a";
const ENOUGH: usize = 60_000;
const LONGEST_FIELD: usize = 1 << 16;
const PRODUCTION_BYTES: usize = 32 << 20;
const SAVED: [&str; 3] = [
    r#"SELECT canonical_set FROM "_norn_definition_version""#,
    r#"SELECT ddl_sql FROM "_norn_export_context""#,
    r#"SELECT rest FROM "_norn_saved_row" WHERE rest IS NOT NULL"#,
];

const EACH_VERSION: &str = r#"SELECT v."world", v."root_type", v."id", r."version"
    FROM "_norn_saved_row" AS r JOIN "_norn_version" AS v ON v."subject" = r."subject""#;

#[derive(Debug, Clone)]
struct Edition {
    fields: usize,
    label: usize,
    note: usize,
}

const FIRST: Edition = Edition {
    fields: 0,
    label: 1,
    note: 0,
};

#[derive(Debug, Clone)]
enum Change {
    Install(Edition),
    Write { records: usize, body: usize },
}

fn object_type(fields: usize) -> Json {
    let field =
        |id: String| json!({"id": id, "type": {"kind": "text"}, "constraints": {"nullable": true}});
    let properties = std::iter::once("body".to_owned())
        .chain((0..fields).map(|index| format!("added{index}")))
        .map(field)
        .collect::<Vec<_>>();
    json!({"name": NOTE, "properties": properties})
}

fn model(edition: &Edition) -> Outcome<Model> {
    let types = serde_json::from_value::<Vec<ObjectTypeDef>>(json!([object_type(edition.fields)]))?;
    Ok(Model::from_definitions(&types, &[])?)
}

fn canonical_set(edition: &Edition) -> Outcome<String> {
    let set = json!([{"irVersion": "0.1", "artifactId": "desk.note.entity", "kind": "entity",
        "namespace": "desk", "name": "n".repeat(edition.label), "version": "1.0.0",
        "lifecycle": "active", "scope": {}, "dependencies": [], "provenance": {"source": "system"},
        "payload": {"entityVersion": "2.0", "objectType": object_type(edition.fields)}}]);
    Ok(String::from_utf8(
        RuntimeValue::from_json(set)?.canonical_json()?,
    )?)
}

struct Desk {
    path: PathBuf,
    store: HostStore,
    edition: Edition,
    clock: u64,
}

impl Desk {
    fn open(path: &Path, edition: &Edition, clock: u64, limit: PayloadLimit) -> Outcome<Self> {
        let options = StoreOptions {
            payload_limit: limit,
            ..StoreOptions::default()
        };
        Ok(Self {
            path: path.to_owned(),
            store: HostStore::open(path, model(edition)?, options)?,
            edition: edition.clone(),
            clock,
        })
    }

    fn set_up(path: &Path) -> Outcome<Self> {
        let mut desk = Self::open(path, &FIRST, 1, PayloadLimit::default())?;
        desk.apply(&Change::Install(FIRST))??;
        desk.apply(&Change::Write {
            records: 1,
            body: 1,
        })??;
        Ok(desk)
    }

    fn reopen(self, limit: PayloadLimit) -> Outcome<Self> {
        let Self {
            path,
            store,
            edition,
            clock,
        } = self;
        drop(store);
        Self::open(&path, &edition, clock, limit)
    }

    fn input(&self, edition: &Edition) -> Outcome<InstalledDefinitionInput> {
        Ok(install_input(
            canonical_set(edition)?,
            format!("receipt-{}", self.clock),
            json!({"note": "d".repeat(edition.note)}),
            self.clock,
        ))
    }

    fn batch(&self, records: usize, body: usize) -> CommitBatch {
        let rows = (0..records)
            .map(|record| {
                let values = [(
                    "body".to_owned(),
                    RuntimeValue::from("b".repeat(body).as_str()),
                )];
                put_row(
                    NOTE,
                    format!("r{}-{record}", self.clock),
                    BTreeMap::from(values),
                )
            })
            .collect();
        let mut batch = writes_batch(SCOPE, self.clock, rows);
        batch.idempotency_key = Some(format!("write-{}", self.clock));
        batch
    }

    fn check(&self, edition: &Edition) -> Outcome<Result<(), CellError>> {
        let live = self.store.read().active_definitions_version()?;
        Ok(self
            .store
            .check_definitions_inner(&model(edition)?, &self.input(edition)?, live, Some(SCOPE))
            .map(|_| ()))
    }

    fn apply(&mut self, change: &Change) -> Outcome<Result<(), CellError>> {
        self.clock = self.clock.saturating_add(1);
        Ok(match change {
            Change::Install(edition) => {
                let live = self.store.read().active_definitions_version()?;
                let (candidate, input) = (model(edition)?, self.input(edition)?);
                let installed = self.store.install_definitions(
                    candidate,
                    input,
                    Some(live.unwrap_or_default()),
                    SCOPE,
                );
                if installed.is_ok() {
                    self.edition = edition.clone();
                }
                installed.map(|_| ())
            }
            Change::Write { records, body } => {
                let batch = self.batch(*records, *body);
                self.store.commit(&batch).map(|_| ())
            }
        })
    }

    fn texts(&self) -> Outcome<Vec<Vec<String>>> {
        let engine = NativeEngine::open_read_only(&self.path)?;
        let mut found = Vec::from(crate::commit_log::kept_entries::texts(&engine)?);
        for query in SAVED {
            let mut texts = Vec::new();
            for row in engine.query(query, &[])? {
                let value = row.first().ok_or("a saved text")?;
                texts.push(crate::compression::decode_payload(&engine, value)?);
            }
            texts.sort_unstable();
            found.push(texts);
        }
        let model = model(&self.edition)?;
        let reader = HostReader::new(&engine, &model);
        let mut snapshots = Vec::new();
        for version in engine.query(EACH_VERSION, &[])? {
            let saved = engine
                .query_optional(&at_version(), &version, |row| reader.saved_version(row))?
                .ok_or("a saved version")?;
            snapshots.push(canonical_json_and_hash(&*saved.snapshot)?.0);
        }
        found.push(snapshots);
        Ok(found)
    }

    fn rows(&self) -> Outcome<Vec<(String, Vec<Vec<SqlValue>>)>> {
        let engine = NativeEngine::open_read_only(&self.path)?;
        let names = engine.query(
            "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
            &[],
        )?;
        names
            .iter()
            .map(|row| {
                let Some(SqlValue::Text(name)) = row.first() else {
                    return Err("a table name".into());
                };
                Ok((
                    name.clone(),
                    engine.query(&format!(r#"SELECT * FROM "{name}""#), &[])?,
                ))
            })
            .collect()
    }
}

fn longest(texts: &[Vec<String>]) -> usize {
    texts.iter().flatten().map(String::len).max().unwrap_or(0)
}

fn drawn_change(tc: &TestCase) -> Change {
    let large = draw(tc, ENOUGH..ENOUGH.saturating_mul(2));
    let install = |fields, label, note| {
        Change::Install(Edition {
            fields,
            label,
            note,
        })
    };
    match draw(tc, 0..5_u8) {
        0 => install(0, large, 0),
        1 => install(0, 2, large),
        2 => install(draw(tc, 400..600_usize), 2, 0),
        3 => Change::Write {
            records: 1,
            body: large.min(LONGEST_FIELD),
        },
        _ => Change::Write {
            records: draw(tc, 8..16_usize),
            body: large.checked_div(8).unwrap_or(large),
        },
    }
}

fn change_is_saved_exactly_when_it_reads_back(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let change = drawn_change(tc);
    let mut twin = Desk::set_up(&folder.path().join("twin.sqlite"))?;
    twin.apply(&change)??;
    let mut needed = longest(&twin.texts()?);
    if let Change::Install(edition) = &change {
        needed = needed.max(model(edition)?.ddl_sql().len());
    }

    let fits = draw(tc, 0..2_u8) == 0;
    let bytes = needed.saturating_sub(usize::from(!fits));
    let limit = PayloadLimit::at_most(bytes);
    let mut desk = Desk::set_up(&folder.path().join("cell.sqlite"))?.reopen(limit)?;
    let before = desk.rows()?;
    let outcome = desk.apply(&change)?;
    if fits {
        outcome?;
        desk = desk.reopen(limit)?;
        assert_eq!(longest(&desk.texts()?), longest(&twin.texts()?));
    } else {
        let refused = outcome.err().ok_or("a text over the limit was saved")?;
        assert_eq!(refused.payload_limit(), Some(bytes));
        assert!(refused.refuses_for_good());
        assert_eq!(desk.rows()?, before);
        if let Change::Install(edition) = &change {
            let set_or_tables = canonical_set(edition)?
                .len()
                .max(model(edition)?.ddl_sql().len());
            let early = desk.check(edition)?;
            if set_or_tables > bytes {
                let refused = early.err().ok_or("a plan over the limit was accepted")?;
                assert_eq!(refused.payload_limit(), Some(bytes));
            } else {
                early?;
            }
        }
        desk = desk.reopen(limit)?;
    }
    let small = Edition {
        fields: desk.edition.fields,
        label: if desk.edition.label == 1 { 3 } else { 1 },
        note: 0,
    };
    desk.apply(&Change::Install(small))??;
    desk.apply(&Change::Write {
        records: 1,
        body: 2,
    })??;
    let _reopened = desk.reopen(limit)?;
    Ok(())
}

#[test]
fn a_change_is_saved_exactly_when_the_store_can_read_it_back() {
    assert_hegel(24, |tc| {
        assert_eq!(
            change_is_saved_exactly_when_it_reads_back(&tc).map_err(|error| error.to_string()),
            Ok(())
        );
    });
}

fn a_lower_limit_only_stops_new_text(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let mut desk = Desk::set_up(&folder.path().join("cell.sqlite"))?;
    desk.apply(&drawn_change(tc))??;
    let saved = desk.texts()?;
    let limit = PayloadLimit::at_most(draw(tc, 1..ENOUGH.saturating_div(2)));
    let mut desk = desk.reopen(limit)?;
    assert_eq!(desk.texts()?, saved);
    let history = desk.store.read().next_commit_seq()?;
    for seq in 1..history {
        assert!(desk.store.read().receipt_at(seq)?.is_some());
    }
    let refused = desk.apply(&Change::Write {
        records: 1,
        body: ENOUGH,
    })?;
    assert!(refused.is_err_and(|error| error.payload_limit().is_some()));
    assert_eq!(desk.texts()?, saved);
    Ok(())
}

#[test]
fn a_lower_limit_leaves_everything_already_saved_readable() {
    assert_hegel(24, |tc| {
        assert_eq!(
            a_lower_limit_only_stops_new_text(&tc).map_err(|error| error.to_string()),
            Ok(())
        );
    });
}

fn the_store_keeps_its_own_limit(over: usize) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let mut desk = Desk::set_up(&folder.path().join("cell.sqlite"))?;
    let empty = canonical_set(&Edition { label: 0, ..FIRST })?.len();
    let label = PRODUCTION_BYTES
        .checked_sub(empty)
        .and_then(|bytes| bytes.checked_add(over))
        .ok_or("a set of the chosen size")?;
    let installed = desk.apply(&Change::Install(Edition { label, ..FIRST }))?;
    if over > 0 {
        let refused = installed
            .err()
            .ok_or("a set over the limit was installed")?;
        assert_eq!(refused.payload_limit(), Some(PRODUCTION_BYTES));
    } else {
        installed?;
    }
    let _reopened = desk.reopen(PayloadLimit::default())?;
    Ok(())
}

#[test]
fn a_store_opened_normally_saves_up_to_the_production_limit() {
    norn_testkit::finite::check_property([0, 1], |over| {
        assert_eq!(
            the_store_keeps_its_own_limit(over).map_err(|error| error.to_string()),
            Ok(())
        );
    });
}

fn uncompressed_text_reads_back(bytes: usize) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let engine =
        NativeEngine::open_unsynced(&folder.path().join("cell.sqlite"), StoreOptions::default())?;
    engine.execute_batch("CREATE TABLE saved (text TEXT NOT NULL)")?;
    let text = "t".repeat(bytes);
    engine.execute(
        "INSERT INTO saved (text) VALUES (?1)",
        &[SqlValue::Text(text.clone())],
    )?;
    let rows = engine.query("SELECT text FROM saved", &[])?;
    let saved = rows.first().and_then(|row| row.first()).ok_or("a text")?;
    assert!(matches!(saved, SqlValue::Text(_)));
    let unchanged = crate::compression::decode_payload(&engine, saved)? == text;
    assert!(unchanged);
    Ok(())
}

#[test]
fn an_uncompressed_text_reads_back_at_any_size() {
    norn_testkit::finite::check_property([1, PRODUCTION_BYTES, PRODUCTION_BYTES + 1], |bytes| {
        assert_eq!(
            uncompressed_text_reads_back(bytes).map_err(|error| error.to_string()),
            Ok(())
        );
    });
}
