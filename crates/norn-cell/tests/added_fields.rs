use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use norn_cell::export::{
    ExportError, ExportManifest, ExportRecord, ExportStorage, Exporter, MANIFEST_PATH,
    StorageExporter,
};
use norn_cell::test_door::{
    TestCommit as _, with_earlier_column_defaults, with_unreadable_install,
};
use norn_cell::{
    AddedField, AddedFields, HostStore, InstalledDefinitionInput, Model, RestoreError,
    RestoreReport, RestoreSights, StoreOptions, WithoutSights,
};
use norn_ir::RuntimeValue;
use serde_json::{Value, from_value, json};

use super::builders::{delete_row, install_input, put_row, writes_batch};
use super::common::{crash_image, export_all};
use crate::codec::{canonical_json, hash_json};
use crate::hegel_support::{TestCase, cases, draw};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const SCOPE: &str = "org_demo/dev";
const ITEM: &str = "restore.Item";
const OTHER: &str = "restore.Other";
const AMOUNT: &str = "restore.amount";
const ITEM_TABLE: &str = "o:restore.Item";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Earlier {
    Alike,
    Restorable,
    Lost,
    LostUnreadable,
}

#[derive(Clone, Copy, Debug)]
struct Kind {
    name: &'static str,
    of: &'static str,
    default: &'static str,
    earlier: Earlier,
}

const fn kind(
    name: &'static str,
    of: &'static str,
    default: &'static str,
    earlier: Earlier,
) -> Kind {
    Kind {
        name,
        of,
        default,
        earlier,
    }
}

const JSON: &str = r#"{"kind":"json-ext"}"#;
const KINDS: &[Kind] = &[
    kind(
        "count",
        r#"{"kind":"integer"}"#,
        r#""70007""#,
        Earlier::Alike,
    ),
    kind("flag", r#"{"kind":"boolean"}"#, "true", Earlier::Alike),
    kind(
        "note",
        r#"{"kind":"text"}"#,
        r#""it's kept""#,
        Earlier::Alike,
    ),
    kind(
        "state",
        r#"{"kind":"enum","values":[{"value":"open"},{"value":"held"}]}"#,
        r#""held""#,
        Earlier::Alike,
    ),
    kind(
        "day",
        r#"{"kind":"date"}"#,
        r#""2026-02-03""#,
        Earlier::Alike,
    ),
    kind(
        "moment",
        r#"{"kind":"timestamp","timezone":"offset"}"#,
        r#""2026-02-03T06:05:06+02:00""#,
        Earlier::Restorable,
    ),
    kind(
        "amount",
        r#"{"kind":"decimal","scale":2}"#,
        r#""81.25""#,
        Earlier::Restorable,
    ),
    kind(
        "size",
        r#"{"kind":"ref","name":"restore.amount"}"#,
        r#""82.25""#,
        Earlier::Restorable,
    ),
    kind(
        "pair",
        r#"{"kind":"record","members":[{"id":"part","type":{"kind":"decimal","scale":2}},{"id":"word","type":{"kind":"text"}}]}"#,
        r#"{"part":"83.25","word":"inside"}"#,
        Earlier::Restorable,
    ),
    kind("json_number", JSON, "84", Earlier::Restorable),
    kind("json_flag", JSON, "true", Earlier::Restorable),
    kind("json_list", JSON, r#"["listed"]"#, Earlier::Restorable),
    kind("json_object", JSON, r#"{"a":"held"}"#, Earlier::Restorable),
    kind("json_text", JSON, r#""85005""#, Earlier::Lost),
    kind("json_quoted", JSON, r#""\"quoted\"""#, Earlier::Lost),
    kind("json_word", JSON, r#""worded""#, Earlier::LostUnreadable),
];

fn definitions(item: Option<&[Kind]>, at: u64) -> TestResult<(Model, InstalledDefinitionInput)> {
    let title = json!({"id": "title", "type": {"kind": "text"}, "constraints": {"nullable": true}});
    let mut objects = vec![json!({"name": OTHER, "properties": [title]})];
    if let Some(kinds) = item {
        let mut properties = vec![title];
        for kind in kinds {
            properties.push(json!({
                "id": kind.name,
                "type": serde_json::from_str::<Value>(kind.of)?,
                "default": serde_json::from_str::<Value>(kind.default)?,
                "constraints": {"nullable": true}
            }));
        }
        objects.push(json!({"name": ITEM, "properties": properties}));
    }
    let amount = json!({"name": AMOUNT, "type": {"kind": "decimal", "scale": 2}});
    let mut types = norn_cell::kernel_record_types_recording_claim_deltas();
    for object in &objects {
        types.push(from_value(object.clone())?);
    }
    let model = Model::from_definitions(&types, &[from_value(amount.clone())?])?;
    let entity = |name: &str, payload: Value| {
        json!({
            "artifactId": format!("restore.{name}.entity"), "kind": "entity",
            "irVersion": "0.1", "namespace": "restore", "name": name, "version": "1.0.0",
            "lifecycle": "draft", "scope": {}, "dependencies": [],
            "provenance": {"source": "authoring_sdk"}, "payload": payload
        })
    };
    let mut set = vec![entity(
        "Amount",
        json!({"entityVersion": "2.0", "propertyTypes": [amount]}),
    )];
    for (name, object) in ["Other", "Item"].into_iter().zip(&objects) {
        set.push(entity(
            name,
            json!({"entityVersion": "2.0", "objectType": object}),
        ));
    }
    let set = String::from_utf8(RuntimeValue::from_json(Value::Array(set))?.canonical_json()?)?;
    Ok((
        model,
        install_input(set, format!("{at:064x}"), json!({}), at),
    ))
}

type Column = (String, Option<String>);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Table {
    columns: BTreeMap<String, Column>,
    rows: BTreeSet<String>,
}

type Image = BTreeMap<String, Table>;

fn image(path: &Path) -> TestResult<Image> {
    let raw = rusqlite::Connection::open(path)?;
    let mut tables = Image::new();
    let mut named =
        raw.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name GLOB '?:*'")?;
    let names = named
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    for name in names {
        let mut table = Table::default();
        let mut columns =
            raw.prepare("SELECT name, type, dflt_value FROM pragma_table_info(?1)")?;
        for column in columns.query_map([&name], |row| {
            Ok((row.get::<_, String>(0)?, (row.get(1)?, row.get(2)?)))
        })? {
            let (column, stated) = column?;
            table.columns.insert(column, stated);
        }
        let named: Vec<_> = table.columns.keys().map(|c| format!("\"{c}\"")).collect();
        let mut rows = raw.prepare(&format!("SELECT {} FROM \"{name}\"", named.join(", ")))?;
        let width = rows.column_count();
        for row in rows.query_map([], |row| {
            (0..width)
                .map(|index| row.get::<_, rusqlite::types::Value>(index))
                .collect::<Result<Vec<_>, _>>()
        })? {
            table.rows.insert(format!("{:?}", row?));
        }
        tables.insert(name, table);
    }
    Ok(tables)
}

fn without_defaults(mut image: Image, fields: &BTreeSet<&str>) -> Image {
    if let Some(table) = image.get_mut(ITEM_TABLE) {
        table.columns.retain(|column, _| {
            !fields
                .iter()
                .any(|field| column.ends_with(&format!(":{field}")))
        });
    }
    image
}

#[derive(Clone, Debug)]
enum Step {
    Save,
    SaveAnother,
    Add(Vec<Kind>, bool),
    Remove,
    Return(Vec<Kind>),
}

#[derive(Clone, Copy, Debug)]
struct Added {
    kind: Kind,
    commit: u64,
    earlier: bool,
    rows: bool,
}

struct Original {
    dir: tempfile::TempDir,
    images: Vec<Image>,
    added: Vec<Added>,
    drops: Vec<u64>,
    installs: Vec<u64>,
}

struct Builder {
    store: HostStore,
    version: u64,
    kinds: Option<Vec<Kind>>,
    rows: BTreeSet<String>,
    written: u64,
    original: Original,
}

impl Original {
    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn head(&self) -> u64 {
        u64::try_from(self.images.len()).unwrap_or(u64::MAX)
    }

    fn image_at(&self, commit: u64) -> TestResult<Image> {
        let index = usize::try_from(commit.saturating_sub(1))?;
        Ok(self.images.get(index).ok_or("no such commit")?.clone())
    }

    fn expected(&self, cut: u64, stated: bool) -> (BTreeSet<&'static str>, BTreeSet<&'static str>) {
        let (mut refused, mut skipped) = (BTreeSet::new(), BTreeSet::new());
        for added in &self.added {
            let dropped_by = self
                .drops
                .iter()
                .copied()
                .find(|drop| *drop > added.commit)
                .unwrap_or(u64::MAX);
            if added.commit > cut || dropped_by <= cut {
                continue;
            }
            let known = stated && dropped_by == u64::MAX;
            if added.commit == 1 {
                if known {
                    skipped.insert(added.kind.name);
                }
                continue;
            }
            if added.kind.earlier == Earlier::Alike {
                continue;
            }
            let held = !added.earlier || added.kind.earlier == Earlier::Restorable;
            if known && held {
                continue;
            }
            if added.rows {
                refused.insert(added.kind.name);
            } else {
                skipped.insert(added.kind.name);
            }
        }
        (refused, skipped)
    }

    fn first_fields(&self, cut: u64) -> BTreeSet<&'static str> {
        self.added
            .iter()
            .filter(|added| added.commit == 1 && self.drops.iter().all(|drop| *drop > cut))
            .map(|added| added.kind.name)
            .collect()
    }
}

impl Builder {
    fn new(first: &[Kind]) -> TestResult<Self> {
        let dir = tempfile::tempdir()?;
        let (model, input) = definitions(Some(first), 1)?;
        let mut store = HostStore::open(
            &dir.path().join("original"),
            definitions(Some(&[]), 1)?.0,
            StoreOptions::default(),
        )?;
        store.bind("scope", SCOPE)?;
        store.install_definitions(model, input, Some(0), SCOPE)?;
        let images = vec![image(&dir.path().join("original"))?];
        Ok(Self {
            store,
            version: 1,
            kinds: Some(first.to_vec()),
            rows: BTreeSet::new(),
            written: 0,
            original: Original {
                dir,
                images,
                added: first
                    .iter()
                    .map(|kind| Added {
                        kind: *kind,
                        commit: 1,
                        earlier: false,
                        rows: false,
                    })
                    .collect(),
                drops: Vec::new(),
                installs: vec![1],
            },
        })
    }

    fn next(&self) -> u64 {
        self.original.head().saturating_add(1)
    }

    fn committed(&mut self) -> TestResult {
        let path = self.original.at("original");
        self.original.images.push(image(&path)?);
        Ok(())
    }

    fn install(&mut self, kinds: Option<Vec<Kind>>, earlier: bool) -> TestResult {
        let (model, input) = definitions(kinds.as_deref(), self.next())?;
        with_earlier_column_defaults(earlier, || {
            self.store
                .install_definitions(model, input, Some(self.version), SCOPE)
        })?;
        self.version = self.version.saturating_add(1);
        self.original.installs.push(self.next());
        self.kinds = kinds;
        self.committed()
    }

    fn save(&mut self, id: String) -> TestResult {
        let kept = self.store.read().object("main", ITEM, &id)?;
        let mut values = kept.map_or_else(BTreeMap::new, |record| record.values);
        values.retain(|_, value| !value.is_null());
        self.written = self.written.saturating_add(1);
        let title = RuntimeValue::String(format!("title {}", self.written));
        values.insert("title".to_owned(), title);
        let batch = writes_batch(SCOPE, self.next(), vec![put_row(ITEM, &*id, values)]);
        self.store.commit(&batch)?;
        self.rows.insert(id);
        self.committed()
    }

    fn take(&mut self, step: Step) -> TestResult {
        match step {
            Step::Save => {
                let id = self.rows.first().cloned();
                self.save(id.unwrap_or_else(|| "item-a".to_owned()))
            }
            Step::SaveAnother => self.save(format!("item-{}", self.next())),
            Step::Add(kinds, earlier) => {
                let commit = self.next();
                let mut all = self.kinds.clone().ok_or("the type is removed")?;
                for kind in kinds {
                    all.push(kind);
                    self.original.added.push(Added {
                        kind,
                        commit,
                        earlier,
                        rows: !self.rows.is_empty(),
                    });
                }
                self.install(Some(all), earlier)
            }
            Step::Remove => {
                if !self.rows.is_empty() {
                    let rows = std::mem::take(&mut self.rows);
                    let rows = rows.iter().map(|id| delete_row(ITEM, id.as_str()));
                    let batch = writes_batch(SCOPE, self.next(), rows.collect());
                    self.store.commit(&batch)?;
                    self.committed()?;
                }
                self.original.drops.push(self.next());
                self.install(None, false)
            }
            Step::Return(kinds) => self.install(Some(kinds), false),
        }
    }
}

fn build(steps: &[Step]) -> TestResult<Original> {
    build_from(&[], steps)
}

fn build_from(first: &[Kind], steps: &[Step]) -> TestResult<Original> {
    let mut builder = Builder::new(first)?;
    for step in steps {
        builder.take(step.clone())?;
    }
    let Builder {
        store, original, ..
    } = builder;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let mut exporter = Exporter::local(&original.at("older-export"))?;
            export_all(&store, &mut exporter).await;
            Ok::<_, ExportError>(())
        })?;
    drop(store);
    back_up(&original.at("original"), &original.at("export"))?;
    Ok(original)
}

fn back_up(source: &Path, out_dir: &Path) -> Result<ExportManifest, RestoreError> {
    HostStore::backup_proven_prefix_sync(source, out_dir, None, |_| Ok(()), None)
        .map(|backup| backup.manifest)
}

const WITHOUT: WithoutSights = WithoutSights { restored_at: None };

fn restore_export(
    source: &Path,
    target: &Path,
    cut: Option<u64>,
) -> Result<RestoreReport, RestoreError> {
    HostStore::restore_export_sync(
        source,
        target,
        cut,
        StoreOptions::default(),
        Some(RestoreSights::Without(WITHOUT)),
    )
}

fn restore_cell(
    source: &Path,
    target: &Path,
    cut: Option<u64>,
) -> Result<RestoreReport, RestoreError> {
    let staging = target.with_extension("staging");
    HostStore::restore_proven_prefix_sync(
        source,
        target,
        &staging,
        cut,
        StoreOptions::default(),
        None,
    )
    .map(|restored| restored.report)
}

fn names(fields: &[AddedField]) -> BTreeSet<&str> {
    fields.iter().map(|added| added.field.as_str()).collect()
}

fn assert_text_names_no_default(text: &str) -> TestResult {
    for kind in KINDS {
        let default = serde_json::from_str::<Value>(kind.default)?;
        let told = default.as_str().unwrap_or(kind.default);
        assert!(told == "true" || !text.contains(told), "{text}");
    }
    Ok(())
}

fn check_restored(
    original: &Original,
    (route, target): (&str, &Path),
    (cut, stated): (u64, bool),
    restored: Result<RestoreReport, RestoreError>,
) -> TestResult {
    let (refused, skipped) = original.expected(cut, stated);
    let report = match restored {
        Ok(report) => report,
        Err(RestoreError::AddedFields(fields)) => {
            let error = RestoreError::AddedFields(fields.clone());
            assert_eq!(names(&fields), refused, "{route} {cut} {error}");
            assert!(!refused.is_empty() && !target.exists(), "{route} {cut}");
            assert_text_names_no_default(&error.to_string())?;
            return assert_text_names_no_default(&error.without_record_details());
        }
        Err(error) => return Err(format!("{route} {cut}: {error}").into()),
    };
    assert_eq!(refused, BTreeSet::new(), "{route} {cut} restored");
    assert_eq!(names(&report.not_compared), skipped, "{route} {cut}");
    let unlike = &skipped | &original.first_fields(cut);
    assert_eq!(
        without_defaults(image(target)?, &unlike),
        without_defaults(original.image_at(cut)?, &unlike),
        "{route} {cut}"
    );
    Ok(())
}

fn check_all_routes(original: &Original, cut: u64) -> TestResult {
    let source = original.at("original");
    let target = |route: &str| original.at(&format!("{route}-{cut}"));
    let (cell, export, older) = (target("cell"), target("new"), target("older"));
    check_restored(
        original,
        ("cell file", &cell),
        (cut, true),
        restore_cell(&source, &cell, Some(cut)),
    )?;
    check_restored(
        original,
        ("export", &export),
        (cut, true),
        restore_export(&original.at("export"), &export, Some(cut)),
    )?;
    check_restored(
        original,
        ("older export", &older),
        (cut, false),
        restore_export(&original.at("older-export"), &older, Some(cut)),
    )
}

fn check_diagnosis(original: &Original) -> TestResult {
    let (_, trial) = HostStore::diagnose_and_try_sync(
        &original.at("original"),
        None,
        original.dir.path(),
        Some(WITHOUT),
    )?;
    let trial = trial?;
    let AddedFields {
        refused,
        not_compared,
    } = &trial.added_fields;
    let expected = original.expected(original.head(), true);
    assert_eq!((names(refused), names(not_compared)), expected);
    assert_eq!(trial.works(), expected.0.is_empty(), "{trial:?}");
    if let Some(stop) = &trial.stopped {
        assert_eq!(stop.commit, refused.iter().filter_map(|f| f.commit).min());
        assert_text_names_no_default(&stop.reason)?;
    }
    Ok(())
}

fn check_second_round(original: &Original) -> TestResult {
    let first = original.at(&format!("cell-{}", original.head()));
    if !first.exists() {
        return Ok(());
    }
    let again = original.at("second-export");
    back_up(&first, &again)?;
    let from_export = original.at("second-from-export");
    let from_cell = original.at("second-from-cell");
    let reports = [
        restore_export(&again, &from_export, None)?,
        restore_cell(&first, &from_cell, None)?,
    ];
    for (report, target) in reports.iter().zip([&from_export, &from_cell]) {
        assert!(report.not_compared.is_empty(), "{report:?}");
        assert_eq!(image(target)?, image(&first)?);
    }
    Ok(())
}

fn named(names: &[&str]) -> Vec<Kind> {
    KINDS
        .iter()
        .copied()
        .filter(|kind| names.contains(&kind.name))
        .collect()
}

fn histories() -> Vec<Vec<Step>> {
    let of = |earlier: &[Earlier]| -> Vec<Kind> {
        KINDS
            .iter()
            .copied()
            .filter(|kind| earlier.contains(&kind.earlier))
            .collect()
    };
    let held = of(&[Earlier::Alike, Earlier::Restorable]);
    let lost = of(&[Earlier::Lost, Earlier::LostUnreadable]);
    let two = named(&["count", "amount"]);
    vec![
        vec![
            Step::Save,
            Step::SaveAnother,
            Step::Add(held, true),
            Step::Save,
        ],
        vec![
            Step::Save,
            Step::SaveAnother,
            Step::Add(KINDS.to_vec(), false),
            Step::Save,
        ],
        vec![Step::Save, Step::Add(lost, true), Step::SaveAnother],
        vec![Step::Add(KINDS.to_vec(), true), Step::SaveAnother],
        vec![
            Step::SaveAnother,
            Step::Add(two.clone(), true),
            Step::Save,
            Step::Remove,
            Step::Return(two.clone()),
            Step::Save,
        ],
        vec![
            Step::Add(two.clone(), true),
            Step::Save,
            Step::Remove,
            Step::Return(Vec::new()),
            Step::Save,
            Step::Add(two, true),
            Step::Save,
        ],
        vec![
            Step::Save,
            Step::Add(named(&["amount"]), true),
            Step::Add(named(&["size", "json_text"]), false),
            Step::Save,
        ],
    ]
}

#[test]
fn a_restore_gives_added_fields_what_the_original_holds() -> TestResult {
    for steps in histories() {
        let original = build(&steps)?;
        for cut in 1..=original.head() {
            check_all_routes(&original, cut)?;
        }
        check_diagnosis(&original)?;
        check_second_round(&original)?;
    }
    Ok(())
}

#[test]
fn a_field_from_the_first_install_restores_without_a_comparison() -> TestResult {
    let two = named(&["count", "amount"]);
    let histories = [
        (
            KINDS.to_vec(),
            vec![Step::Save, Step::SaveAnother, Step::Save],
        ),
        (
            two.clone(),
            vec![
                Step::Save,
                Step::Add(named(&["note", "size"]), true),
                Step::Save,
            ],
        ),
        (
            two.clone(),
            vec![Step::Save, Step::Remove, Step::Return(two), Step::Save],
        ),
    ];
    for (first, steps) in histories {
        let original = build_from(&first, &steps)?;
        for cut in 1..=original.head() {
            check_all_routes(&original, cut)?;
        }
        check_diagnosis(&original)?;
        check_second_round(&original)?;
    }
    Ok(())
}

#[test]
fn an_install_this_engine_cannot_read_leaves_what_is_before_it() -> TestResult {
    let two = named(&["count", "amount"]);
    let histories = [
        vec![
            Step::Save,
            Step::Add(two.clone(), true),
            Step::Save,
            Step::Add(named(&["size"]), true),
            Step::Save,
            Step::Add(named(&["note"]), true),
            Step::Save,
        ],
        vec![
            Step::Save,
            Step::Add(two.clone(), true),
            Step::Save,
            Step::Remove,
            Step::Return(two.clone()),
            Step::Save,
        ],
        vec![
            Step::Add(two, true),
            Step::SaveAnother,
            Step::Add(named(&["size"]), true),
            Step::Save,
            Step::Add(named(&["note"]), true),
        ],
    ];
    for steps in histories {
        let original = build(&steps)?;
        let later = original.installs.iter().skip(1);
        for ((version, install), _) in (2_u64..).zip(later.clone()).zip(later.skip(1)) {
            for cut in 1..=original.head() {
                check_unreadable(&original, (version, *install), cut)?;
            }
        }
    }
    Ok(())
}

fn check_unreadable(original: &Original, (version, install): (u64, u64), cut: u64) -> TestResult {
    let at = |route: &str| original.at(&format!("{route}-without-{version}-{cut}"));
    let (cell, export) = (at("cell"), at("export"));
    let (from_cell, from_export) = with_unreadable_install(version, || {
        (
            restore_cell(&original.at("original"), &cell, Some(cut)),
            restore_export(&original.at("export"), &export, Some(cut)),
        )
    });
    assert!(
        matches!(from_export, Err(RestoreError::Export(_))) && !export.exists(),
        "{version} {cut} {from_export:?}"
    );
    if cut < install {
        return check_restored(original, ("cell file", &cell), (cut, false), from_cell);
    }
    assert!(
        matches!(
            from_cell,
            Err(RestoreError::Export(_) | RestoreError::Cell(_))
        ) && !cell.exists(),
        "{version} {cut} {from_cell:?}"
    );
    Ok(())
}

#[test]
fn a_backup_states_no_default_that_a_missing_install_could_have_changed() -> TestResult {
    let two = named(&["count", "amount"]);
    let histories = [
        vec![
            Step::Save,
            Step::Add(two.clone(), true),
            Step::Save,
            Step::Add(named(&["size"]), true),
            Step::Save,
            Step::Save,
        ],
        vec![
            Step::Save,
            Step::Add(two.clone(), true),
            Step::Save,
            Step::Remove,
            Step::Return(two),
        ],
    ];
    for steps in histories {
        let original = build(&steps)?;
        for cut in 1..original.head() {
            check_shortened(&original, cut)?;
        }
    }
    Ok(())
}

fn check_shortened(original: &Original, cut: u64) -> TestResult {
    let at = |name: &str| original.at(&format!("{name}-through-{cut}"));
    let source = at("source");
    crash_image(&original.at("original"), &source);
    let raw = rusqlite::Connection::open(&source)?;
    raw.execute(
        "DELETE FROM _norn_export_journal WHERE commit_seq > ?1",
        [i64::try_from(cut)?],
    )?;
    raw.close().map_err(|(_, error)| error)?;
    let stated = original.installs.iter().all(|install| *install <= cut);
    back_up(&source, &at("export"))?;
    check_restored(
        original,
        ("shortened export", &at("from-export")),
        (cut, stated),
        restore_export(&at("export"), &at("from-export"), None),
    )?;
    check_restored(
        original,
        ("shortened cell file", &at("from-cell")),
        (cut, stated),
        restore_cell(&source, &at("from-cell"), Some(cut)),
    )
}

fn drawn_steps(tc: &TestCase) -> Vec<Step> {
    let mut steps = Vec::new();
    let (mut present, mut rows, mut unreadable) = (true, false, false);
    let mut fields: Vec<&str> = Vec::new();
    for _ in 0..draw(tc, 2_usize..8) {
        let free: Vec<Kind> = KINDS
            .iter()
            .copied()
            .filter(|kind| !fields.contains(&kind.name))
            .collect();
        let picked: Vec<Kind> = (0..draw(tc, 0_usize..3))
            .filter_map(|_| free.get(draw(tc, 0_usize..free.len())).copied())
            .fold(Vec::new(), |mut picked: Vec<Kind>, kind| {
                if picked.iter().all(|other| other.name != kind.name) {
                    picked.push(kind);
                }
                picked
            });
        if !present {
            fields = picked.iter().map(|kind| kind.name).collect();
            steps.push(Step::Return(picked));
            (present, rows, unreadable) = (true, false, false);
            continue;
        }
        match draw(tc, 0_usize..5) {
            0 if !unreadable => {
                steps.push(Step::Remove);
                present = false;
            }
            1 if !unreadable => {
                steps.push(Step::Save);
                rows = true;
            }
            2 => {
                steps.push(Step::SaveAnother);
                rows = true;
            }
            _ if !picked.is_empty() => {
                let earlier = tc.draw(hegel::generators::booleans());
                unreadable |= rows
                    && earlier
                    && picked
                        .iter()
                        .any(|kind| kind.earlier == Earlier::LostUnreadable);
                fields.extend(picked.iter().map(|kind| kind.name));
                steps.push(Step::Add(picked, earlier));
            }
            _ => {}
        }
    }
    steps
}

#[hegel::test(cases(24))]
fn a_restore_up_to_any_commit_holds_the_original_or_names_the_fields(tc: TestCase) {
    let steps = drawn_steps(&tc);
    let place = draw(&tc, 0_u64..16);
    let checked = build(&steps).and_then(|original| {
        let cut = place
            .checked_rem(original.head())
            .unwrap_or_default()
            .saturating_add(1);
        check_all_routes(&original, cut)?;
        if cut != original.head() {
            check_all_routes(&original, original.head())?;
        }
        check_diagnosis(&original)?;
        check_second_round(&original)
    });
    let checked = checked.map_err(|error| error.to_string());
    assert_eq!(checked, Ok(()), "{steps:?} {place}");
}

fn read_json(path: &Path) -> TestResult<Value> {
    Ok(serde_json::from_slice(&std::fs::read(path)?)?)
}

fn list_path(export: &Path) -> TestResult<PathBuf> {
    let manifest = read_json(&export.join(MANIFEST_PATH))?;
    let hash = manifest
        .get("columnDefaults")
        .and_then(Value::as_str)
        .ok_or("the manifest names no list")?;
    Ok(export.join("columns").join(format!("{hash}.json")))
}

fn name_list(export: &Path, list: &Value) -> TestResult {
    let hash = hash_json(list)?;
    let path = export.join("columns").join(format!("{hash}.json"));
    std::fs::write(path, canonical_json(list)?)?;
    let mut manifest = read_json(&export.join(MANIFEST_PATH))?;
    if let Some(manifest) = manifest.as_object_mut() {
        manifest.insert("columnDefaults".to_owned(), json!(hash));
    }
    std::fs::write(export.join(MANIFEST_PATH), canonical_json(&manifest)?)?;
    Ok(())
}

fn item_columns(list: &mut Value) -> TestResult<&mut serde_json::Map<String, Value>> {
    list.pointer_mut(&format!("/tables/{ITEM_TABLE}"))
        .and_then(Value::as_object_mut)
        .ok_or_else(|| "the list has no such table".into())
}

fn column_of<'a>(
    columns: &'a mut serde_json::Map<String, Value>,
    field: &str,
) -> TestResult<&'a mut Value> {
    columns
        .iter_mut()
        .find(|(name, _)| name.ends_with(&format!(":{field}")))
        .map(|(_, column)| column)
        .ok_or_else(|| "the list has no such column".into())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Change {
    Nothing,
    AnotherListBeside,
    Removed,
    CutShort,
    ChangedInPlace,
    Foreign,
    UnknownKey,
    DefaultLeftOut,
    ClaimsEmpty,
    AnotherType,
    LeavesOutColumn,
    LeavesOutTable,
    Unnamed,
}

const CHANGES: &[(Change, Option<&str>)] = &[
    (Change::Nothing, None),
    (Change::AnotherListBeside, None),
    (Change::Removed, Some("is missing")),
    (Change::CutShort, Some("isn't the one its manifest names")),
    (
        Change::ChangedInPlace,
        Some("isn't the one its manifest names"),
    ),
    (Change::Foreign, Some("belongs to another export")),
    (Change::UnknownKey, Some("can't be read")),
    (Change::DefaultLeftOut, Some("can't be read")),
    (Change::ClaimsEmpty, None),
    (Change::AnotherType, None),
    (Change::LeavesOutColumn, None),
    (Change::LeavesOutTable, None),
    (Change::Unnamed, None),
];

fn change_list(export: &Path, foreign: &Path, change: Change) -> TestResult {
    let path = list_path(export)?;
    let mut list = read_json(&path)?;
    match change {
        Change::Nothing => {}
        Change::AnotherListBeside => {
            std::fs::copy(list_path(foreign)?, export.join("columns/later.json"))?;
        }
        Change::Removed => std::fs::remove_file(path)?,
        Change::CutShort => {
            let text = std::fs::read_to_string(&path)?;
            let short: String = text
                .chars()
                .take(text.chars().count().saturating_sub(2))
                .collect();
            std::fs::write(path, short)?;
        }
        Change::ChangedInPlace => {
            let column = column_of(item_columns(&mut list)?, "count")?;
            *column = json!({"type": "INTEGER", "default": "8"});
            std::fs::write(path, canonical_json(&list)?)?;
        }
        Change::Foreign => {
            name_list(export, &read_json(&list_path(foreign)?)?)?;
        }
        Change::UnknownKey => {
            item_columns(&mut list)?.insert("more".to_owned(), json!({"kind": "TEXT"}));
            name_list(export, &list)?;
        }
        Change::DefaultLeftOut => {
            let column = column_of(item_columns(&mut list)?, "amount")?;
            *column = json!({"type": "TEXT"});
            name_list(export, &list)?;
        }
        Change::ClaimsEmpty => {
            let column = column_of(item_columns(&mut list)?, "count")?;
            *column = json!({"type": "INTEGER", "default": null});
            name_list(export, &list)?;
        }
        Change::AnotherType => {
            for (field, sql_type) in [("amount", "INTEGER"), ("count", "TEXT")] {
                let column = column_of(item_columns(&mut list)?, field)?;
                let stated = column.as_object_mut().ok_or("the column isn't an object")?;
                stated.insert("type".to_owned(), json!(sql_type));
            }
            name_list(export, &list)?;
        }
        Change::LeavesOutColumn => {
            item_columns(&mut list)?.retain(|name, _| !name.ends_with(":amount"));
            name_list(export, &list)?;
        }
        Change::LeavesOutTable => {
            list.pointer_mut("/tables")
                .and_then(Value::as_object_mut)
                .ok_or("the list has no tables")?
                .remove(ITEM_TABLE);
            name_list(export, &list)?;
        }
        Change::Unnamed => {
            let mut manifest = read_json(&export.join(MANIFEST_PATH))?;
            if let Some(manifest) = manifest.as_object_mut() {
                manifest.remove("columnDefaults");
            }
            std::fs::write(export.join(MANIFEST_PATH), canonical_json(&manifest)?)?;
        }
    }
    Ok(())
}

#[test]
fn a_restore_takes_only_the_list_its_manifest_names() -> TestResult {
    let two = named(&["count", "amount"]);
    let steps = [Step::Save, Step::Add(two, true), Step::Save];
    let foreign = build(&[Step::Save, Step::SaveAnother])?;
    for (change, refusal) in CHANGES {
        let original = build(&steps)?;
        let export = original.at("export");
        change_list(&export, &foreign.at("export"), *change)?;
        let target = original.at("target");
        let restored = restore_export(&export, &target, None);
        assert_eq!(target.exists(), restored.is_ok(), "{change:?}");
        let fields: &[&str] = match change {
            Change::ClaimsEmpty => &["count"],
            Change::AnotherType => &["amount", "count"],
            Change::LeavesOutColumn | Change::Unnamed => &["amount"],
            Change::LeavesOutTable => &["amount", "count", "title"],
            Change::Nothing
            | Change::AnotherListBeside
            | Change::Removed
            | Change::CutShort
            | Change::ChangedInPlace
            | Change::Foreign
            | Change::UnknownKey
            | Change::DefaultLeftOut => &[],
        };
        match restored {
            Ok(_) => {
                assert!(refusal.is_none() && fields.is_empty(), "{change:?}");
                assert_eq!(image(&target)?, original.image_at(original.head())?);
            }
            Err(RestoreError::Export(ExportError::ColumnDefaults(why))) => {
                assert_eq!(Some(why), *refusal, "{change:?}");
            }
            Err(RestoreError::AddedFields(refused)) => {
                let refused = names(&refused);
                assert!(
                    !fields.is_empty() && fields.iter().all(|field| refused.contains(field)),
                    "{change:?} {refused:?}"
                );
            }
            Err(error) => return Err(format!("{change:?}: {error}").into()),
        }
    }
    Ok(())
}

#[derive(Default)]
struct Interrupted {
    objects: Mutex<BTreeMap<String, Vec<u8>>>,
    writes_left: Mutex<Option<usize>>,
}

impl Interrupted {
    fn objects(&self) -> Result<BTreeMap<String, Vec<u8>>, String> {
        Ok(self.objects.lock().map_err(|e| e.to_string())?.clone())
    }

    fn write(&self, key: &str, bytes: Vec<u8>, create_only: bool) -> Result<bool, String> {
        if let Some(left) = self.writes_left.lock().map_err(|e| e.to_string())?.as_mut() {
            *left = left.checked_sub(1).ok_or("interrupted")?;
        }
        let mut objects = self.objects.lock().map_err(|e| e.to_string())?;
        if create_only && objects.contains_key(key) {
            return Ok(false);
        }
        objects.insert(key.to_owned(), bytes);
        Ok(true)
    }
}

impl ExportStorage for &Interrupted {
    fn get(&self, key: &str) -> impl Future<Output = Result<Option<Vec<u8>>, String>> + Send {
        std::future::ready(self.objects().map(|objects| objects.get(key).cloned()))
    }

    fn put(
        &self,
        key: &str,
        bytes: Vec<u8>,
        create_only: bool,
    ) -> impl Future<Output = Result<bool, String>> + Send {
        std::future::ready(self.write(key, bytes, create_only))
    }
}

fn records_of(original: &Original) -> TestResult<Vec<ExportRecord>> {
    let export = original.at("export");
    let (_, records, _) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async { Exporter::local(&export)?.verify_records().await })?;
    Ok(records)
}

#[test]
fn an_interrupted_backup_leaves_the_export_before_it() -> TestResult {
    let original = build(&[
        Step::Save,
        Step::Add(named(&["amount"]), true),
        Step::SaveAnother,
    ])?;
    let records = records_of(&original)?;
    let first = records.get(..1).ok_or("no first record")?;
    let tables = |note: &str| {
        let column = crate::export::ColumnDefault {
            sql_type: "TEXT".to_owned(),
            default: Some(note.to_owned()),
        };
        let columns = BTreeMap::from([("held".to_owned(), column)]);
        BTreeMap::from([("table".to_owned(), Some(columns))])
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    for before in [None, Some(first)] {
        for writes in 0_usize.. {
            let storage = Interrupted::default();
            if let Some(before) = before {
                let mut exporter = StorageExporter::from_storage(&storage);
                runtime.block_on(exporter.append_all(before, tables("before")))?;
            }
            *storage.writes_left.lock().map_err(|e| e.to_string())? = Some(writes);
            let mut exporter = StorageExporter::from_storage(&storage);
            let written = runtime.block_on(exporter.append_all(&records, tables("after")));
            let mut reader = StorageExporter::from_storage(&storage);
            let (_, read, list) = runtime.block_on(reader.verify_records())?;
            let stated = list.map(|list| list.tables);
            let expected = match (&written, before) {
                (Ok(_), _) => (records.len(), Some(tables("after"))),
                (Err(_), Some(_)) => (1, Some(tables("before"))),
                (Err(_), None) => (0, None),
            };
            assert_eq!((read.len(), stated), expected, "{writes} {written:?}");
            if written.is_ok() {
                break;
            }
        }
    }
    Ok(())
}
