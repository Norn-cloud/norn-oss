#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test assertions"
)]

//! Durable classification snapshots, mapping lineage, and declassification.

use super::builders::{delete_row, put_row, writes_batch};
use norn_cell::test_door::TestCommit as _;
use std::collections::BTreeMap;

use norn_cell::engine::{NativeEngine, SqlEngine, SqlRow, SqlValue};
use norn_cell::{
    CellError, CellStore, CommitBatch, CommitOutcome, FactWriteRow, MAIN_WORLD,
    MarkingDeclassification, Model, StoreOptions,
};
use norn_ir::{FactChange, ObjectTypeDef, ObjectTypeName, PropertyId, RuntimeValue as Value};
use serde_json::{Value as JsonValue, json};

const SCOPE: &str = "org_demo/dev";
const CONTACT: &str = "pii.contact";
const HEALTH: &str = "pii.health";

use norn_kernel::{CellHost as _, FactExpectation, FactKey, FactVersion};
use norn_testkit::expect_test::expect;
use norn_testkit::hegel::{Hegel, Settings, generators as gs};

const UNKNOWN: &str = "norn.unknown-lineage";
const CONTACT_TYPE: &str = "marking.Contact";
const SOURCE: &str = "marking.Source";
const OUTPUT: &str = "marking.Output";
const UNMARKED: [&str; 0] = [];

fn model(definitions: &[JsonValue]) -> Model {
    let object_types = definitions
        .iter()
        .cloned()
        .map(|definition| {
            serde_json::from_value::<ObjectTypeDef>(definition)
                .expect("object type definitions decode")
        })
        .collect::<Vec<_>>();
    Model::from_definitions(&object_types, &[]).expect("model projects")
}

fn batch(logical_time: u64, writes: Vec<FactWriteRow>) -> CommitBatch {
    writes_batch(SCOPE.to_owned(), logical_time, writes)
}

fn put(object_type: &str, key: &str, fields: &[(&str, &str)]) -> FactWriteRow {
    put_row(
        object_type.to_owned(),
        key.to_owned(),
        fields
            .iter()
            .map(|(property, value)| ((*property).to_owned(), Value::String((*value).to_owned())))
            .collect(),
    )
}

trait StoreExt {
    fn put_batch(&mut self, logical_time: u64, writes: Vec<FactWriteRow>) -> CommitOutcome;
    fn inst(&mut self, model: &Model, label: &str, at: u64, expected: Option<u64>);
    fn ledger_ok(&self) -> norn_cell::LedgerHead;
    fn obj(&self, world: &str, ty: &str, key: &str) -> Option<norn_cell::ObjectRecord>;
}

impl<E: norn_cell::engine::SqlEngine> StoreExt for CellStore<E> {
    fn put_batch(&mut self, logical_time: u64, writes: Vec<FactWriteRow>) -> CommitOutcome {
        self.commit(&batch(logical_time, writes)).expect("commit")
    }

    fn inst(&mut self, model: &Model, label: &str, at: u64, expected: Option<u64>) {
        self.install_definitions(
            model.clone(),
            install_input(label, at, model),
            expected,
            SCOPE,
        )
        .expect("install");
    }

    fn ledger_ok(&self) -> norn_cell::LedgerHead {
        self.read().verify_ledger().expect("ledger")
    }

    fn obj(&self, world: &str, ty: &str, key: &str) -> Option<norn_cell::ObjectRecord> {
        self.read().object(world, ty, key).expect("read")
    }
}

fn runtime(value: JsonValue) -> Value {
    Value::from_json(value).expect("event is an exact runtime value")
}

fn evidence_model() -> Model {
    model(&[
        json!({"name":"marking.Source","properties":[{"id":"email","type":{"kind":"text"},"markings":[CONTACT]}]}),
        json!({"name":"marking.Evidence","properties":[{"id":"message","type":{"kind":"text"}},{"id":"provenance","type":{"kind":"json-ext"}}]}),
    ])
}

fn mapping_event(object_type: &str, key: &str, property_provenance: &JsonValue) -> Value {
    runtime(json!({
        "type": "observation.recorded",
        "mapped": [{
            "objectType": object_type,
            "key": key,
            "propertyProvenance": property_provenance
        }]
    }))
}

fn effective_markings(
    store: &CellStore,
    object_type: &str,
    key: &str,
    version: Option<u64>,
) -> BTreeMap<String, Vec<String>> {
    store
        .read()
        .effective_markings(MAIN_WORLD, object_type, key, version)
        .expect("marking snapshot reads")
        .expect("marking snapshot is complete")
}

fn contact_model() -> Model {
    model(&[json!({
        "name": "marking.Contact",
        "properties": [{
            "id": "email",
            "type": {"kind": "text"},
            "markings": [CONTACT]
        }]
    })])
}

fn install_input(
    label: &str,
    installed_at: u64,
    model: &Model,
) -> norn_cell::InstalledDefinitionInput {
    let mut artifacts = model
        .object_types()
        .map(|object_type| {
            let type_name = object_type.name.as_str();
            let (namespace, name) = type_name.rsplit_once('.').unwrap_or(("marking", type_name));
            json!({
                "irVersion": "0.1",
                "artifactId": format!("{type_name}.entity"),
                "kind": "entity",
                "namespace": namespace,
                "name": name,
                "version": "0.1.0",
                "lifecycle": "draft",
                "scope": {"orgId": "org_demo", "environmentId": "dev"},
                "dependencies": [],
                "provenance": {"source": "authoring_sdk"},
                "payload": {"entityVersion": "2.0", "objectType": object_type}
            })
        })
        .collect::<Vec<_>>();
    artifacts.push(json!({
        "irVersion": "0.1",
        "artifactId": "core.markings.entity",
        "kind": "entity",
        "namespace": "core",
        "name": "Markings",
        "version": "0.1.0",
        "lifecycle": "active",
        "scope": {},
        "dependencies": [],
        "provenance": {
            "source": "system",
            "sourcePath": "registry/core/artifacts/core.markings.entity.json"
        },
        "payload": {
            "entityVersion": "2.0",
            "markings": [{
                "id": CONTACT,
                "label": "Contact information",
                "severity": "moderate",
                "category": "pii.contact",
                "mask": {"kind": "redacted"}
            }]
        }
    }));
    let canonical_set = String::from_utf8(
        Value::from_json(json!(artifacts))
            .expect("artifact set is exact JSON")
            .canonical_json()
            .expect("artifact set canonicalizes"),
    )
    .expect("canonical artifact set is UTF-8");
    norn_cell::InstalledDefinitionInput {
        canonical_set,
        registry: Vec::new(),
        receipt_sha256: format!("receipt-{label}"),
        admission_receipt: None,
        readmission: None,
        diff: json!({"changed": {"count": 1, "ids": [label]}}),
        installed_at,
        layout: None,
    }
}

fn text(id: &str, labels: &[&str]) -> JsonValue {
    json!({"id":id,"type":{"kind":"text"},"markings":labels})
}

fn object(name: &str, properties: &[JsonValue]) -> JsonValue {
    json!({"name":name,"properties":properties})
}

fn row(ty: &str, id: &str, values: JsonValue) -> FactWriteRow {
    put_row(ty, id, serde_json::from_value(values).expect("fixture row"))
}

fn create(write: FactWriteRow) -> FactChange {
    let FactWriteRow::Put {
        object_type,
        key,
        values,
    } = write
    else {
        panic!("expected put")
    };
    FactChange::Create {
        object_type: ObjectTypeName(object_type),
        key,
        values,
    }
}

fn set(ty: &str, key: &str, id: &str, value: Value) -> FactChange {
    FactChange::Set {
        object_type: ObjectTypeName(ty.into()),
        key: key.into(),
        property: PropertyId(id.into()),
        value,
    }
}

fn pin(ty: &str, id: &str, version: u64) -> FactExpectation {
    FactExpectation {
        key: FactKey::new(ty, id),
        expected: FactVersion(version),
    }
}

fn labels(
    store: &CellStore,
    ty: &str,
    id: &str,
    version: Option<u64>,
    property: &str,
) -> Vec<String> {
    effective_markings(store, ty, id, version)[property].clone()
}

fn occurrence(store: &CellStore, ty: &str, id: &str, version: u64) -> Vec<String> {
    store
        .read()
        .fact_occurrence_markings(MAIN_WORLD, ty, id, Some(version))
        .expect("occurrence read")
        .expect("complete occurrence")
        .into_iter()
        .collect()
}

fn declassification(
    ty: &str,
    id: &str,
    property: &str,
    version: u64,
    labels: &[&str],
) -> MarkingDeclassification {
    MarkingDeclassification {
        object_type: ty.into(),
        key: id.into(),
        property: property.into(),
        expected_version: version,
        markings: labels.iter().map(|label| (*label).into()).collect(),
        actor: "officer".into(),
        reason: "approved disclosure".into(),
    }
}

fn declassify(time: u64, changes: Vec<MarkingDeclassification>) -> CommitBatch {
    CommitBatch {
        events: changes
            .iter()
            .map(|c| c.ledger_event().expect("audit event"))
            .collect(),
        marking_declassifications: changes,
        ..batch(time, Vec::new())
    }
}

fn open(path: &std::path::Path, model: &Model) -> CellStore {
    CellStore::open(path, model.clone(), StoreOptions::default()).expect("store")
}

async fn restore(store: &CellStore, dir: &std::path::Path, model: &Model) -> CellStore {
    let mut exporter = norn_cell::export::Exporter::local(&dir.join("export")).expect("exporter");
    for seq in 1..=store.export_commit_count().expect("count") {
        exporter
            .append(&store.export_record(seq).expect("journal").expect("record"))
            .await
            .expect("export");
    }
    let path = dir.join("restored.sqlite");
    super::common::restore_with_source_identity(&mut exporter, &path, model.clone(), SCOPE)
        .await
        .expect("restore");
    let restored = open(&path, model);
    assert_eq!(
        restored.read().dump().expect("restored"),
        store.read().dump().expect("source")
    );
    restored
}

fn assert_refusal(
    store: &mut CellStore,
    request: &CommitBatch,
    check: impl FnOnce(CellError) -> bool,
) {
    let before = store.read().dump().expect("before");
    let error = store.commit(request).expect_err("commit should refuse");
    let diagnostic = format!("{error:?}");
    assert!(check(error), "{diagnostic}");
    assert_eq!(store.read().dump().expect("after"), before);
}

fn raw_marking_database_state(engine: &NativeEngine) -> BTreeMap<String, Vec<Vec<SqlValue>>> {
    let catalog = engine
        .query(
            "SELECT type, name, tbl_name, rootpage, sql FROM sqlite_master ORDER BY type, name",
            &[],
        )
        .expect("original physical schema");
    let mut result = BTreeMap::from([("sqlite_master".to_owned(), catalog)]);
    let tables = engine
        .query(
            "SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name",
            &[],
        )
        .expect("original tables");
    for values in tables {
        let name: String = SqlRow(values).get(0).expect("table name");
        let rows = engine
            .query(
                &format!(
                    "SELECT rowid, * FROM {} ORDER BY rowid",
                    norn_projections::sqlite_ddl::quote_identifier(&name)
                ),
                &[],
            )
            .expect("original rows including NULLs and metadata");
        result.insert(name, rows);
    }
    result
}

fn malformed_marking_fixture(
    path: &std::path::Path,
    model: &Model,
    legacy: bool,
    bad_table: &str,
    defect: &str,
) -> NativeEngine {
    drop(
        CellStore::open(path, model.clone(), StoreOptions::default()).expect("seed cell metadata"),
    );
    let engine = NativeEngine::open(path, StoreOptions::default()).expect("fixture engine");
    engine.execute_batch("DROP INDEX _norn_marking_current_nonempty;
        INSERT INTO _norn_marking_subject (subject, world, object_type, id) VALUES (1, 'main', 'marking.Contact', 'row');").expect("retain original subject metadata");
    let (identity, kind) = if legacy {
        ("id", "TEXT")
    } else {
        ("subject", "INTEGER")
    };
    for table in ["_norn_marking_current", "_norn_marking_version"] {
        let required_world = if table == bad_table && defect == "nullable_world" {
            ""
        } else {
            " NOT NULL"
        };
        let key = if table == bad_table && defect == "wrong_primary_key" {
            format!("world, object_type, {identity}")
        } else if table == "_norn_marking_version" {
            format!("world, object_type, {identity}, property, version")
        } else {
            format!("world, object_type, {identity}, property")
        };
        engine.execute_batch(&format!(
            "DROP TABLE {table}; CREATE TABLE {table} (\"world\" TEXT{required_world}, \"object_type\" TEXT NOT NULL, \"{identity}\" {kind} NOT NULL, \"property\" TEXT NOT NULL, \"version\" INTEGER NOT NULL, \"markings\" TEXT NOT NULL, PRIMARY KEY ({key}));"
        )).expect("install the physical schema under review");
        let malformed = table == bad_table;
        let world = if malformed && defect == "nullable_world" {
            SqlValue::Null
        } else {
            SqlValue::from(MAIN_WORLD)
        };
        let identity_value = if legacy {
            SqlValue::from("row")
        } else {
            SqlValue::Integer(1)
        };
        let version = if malformed && defect == "version_text" {
            SqlValue::from("not-a-version")
        } else {
            SqlValue::Integer(1)
        };
        let labels = if malformed && defect == "invalid_markings" {
            "["
        } else {
            "[\"pii.contact\"]"
        };
        engine.execute(
            &format!("INSERT INTO {table} (world, object_type, {identity}, property, version, markings) VALUES (?1, ?2, ?3, ?4, ?5, ?6)"),
            &[world, SqlValue::from("marking.Contact"), identity_value, SqlValue::from("value"), version, SqlValue::from(labels)],
        ).expect("persist the exact malformed row without omitting its NULL identity");
    }
    engine
}

#[test]
fn malformed_marking_storage_rolls_back_original_schema_rows_and_metadata() {
    let model = model(&[object(CONTACT_TYPE, &[text("value", &[CONTACT])])]);
    for legacy in [true, false] {
        for table in ["_norn_marking_current", "_norn_marking_version"] {
            for defect in [
                "nullable_world",
                "wrong_primary_key",
                "version_text",
                "invalid_markings",
            ] {
                let dir = tempfile::tempdir().expect("directory");
                let path = dir.path().join("cell.sqlite");
                let engine = malformed_marking_fixture(&path, &model, legacy, table, defect);
                let before = raw_marking_database_state(&engine);
                if defect == "nullable_world" {
                    assert_eq!(before[table][0][1], SqlValue::Null);
                }
                assert!(
                    CellStore::open(&path, model.clone(), StoreOptions::default()).is_err(),
                    "{legacy} {table} {defect}"
                );
                assert_eq!(
                    raw_marking_database_state(&engine),
                    before,
                    "{legacy} {table} {defect}"
                );
            }
        }
    }
}

#[test]
fn subject_keys_are_isolated_across_worlds_types_and_utf8_prefixes() {
    Hegel::new(|tc| {
        let model = model(&[
            object("marking.One", &[text("value", &[CONTACT])]),
            object("marking.Two", &[text("value", &[HEALTH])]),
        ]);
        let mut store = CellStore::open_in_memory(model).expect("store");
        let length = tc.draw(gs::integers::<usize>().min_value(1).max_value(2_000));
        let key = "é".repeat(length);
        let neighbor = format!("{key}x");
        let subjects = [
            (MAIN_WORLD, "marking.One", key.as_str(), "first", CONTACT),
            ("other", "marking.One", key.as_str(), "second", CONTACT),
            (MAIN_WORLD, "marking.Two", key.as_str(), "third", HEALTH),
            (
                MAIN_WORLD,
                "marking.One",
                neighbor.as_str(),
                "fourth",
                CONTACT,
            ),
        ];
        for (world, ty, key, value, _) in subjects {
            store
                .commit(&CommitBatch {
                    world: world.into(),
                    ..batch(1, vec![put(ty, key, &[("value", value)])])
                })
                .expect("subject");
        }
        store
            .commit(&declassify(
                2,
                vec![declassification(
                    "marking.One",
                    &key,
                    "value",
                    1,
                    &[CONTACT],
                )],
            ))
            .expect("declassify one subject");
        for (index, (world, ty, key, value, label)) in subjects.into_iter().enumerate() {
            assert_eq!(
                store.obj(world, ty, key).expect("subject").values["value"].as_str(),
                Some(value)
            );
            for version in [None, Some(1)] {
                let expected = if index == 0 && version.is_none() {
                    vec![]
                } else {
                    vec![label]
                };
                let actual = store
                    .read()
                    .effective_markings(world, ty, key, version)
                    .expect("read")
                    .expect("complete");
                assert_eq!(actual["value"], expected);
                assert_eq!(
                    store
                        .read()
                        .fact_occurrence_markings(world, ty, key, version)
                        .expect("occurrence"),
                    Some(std::collections::BTreeSet::new())
                );
            }
        }
    })
    .settings(
        Settings::new()
            .test_cases(16)
            .derandomize(true)
            .database(None),
    )
    .run();
}

fn write_legacy_marking_tables(path: &std::path::Path) {
    let mut raw = rusqlite::Connection::open(path).expect("fixture connection");
    let tx = raw.transaction().expect("fixture transaction");
    for (table, key) in [
        ("_norn_marking_current", "world, object_type, id, property"),
        (
            "_norn_marking_version",
            "world, object_type, id, property, version",
        ),
    ] {
        tx.execute_batch(&format!(
            "DROP INDEX IF EXISTS _norn_marking_current_nonempty;
             ALTER TABLE {table} RENAME TO fixture_slots;
             CREATE TABLE {table} (world TEXT NOT NULL, object_type TEXT NOT NULL, id TEXT NOT NULL, property TEXT NOT NULL, version INTEGER NOT NULL, markings TEXT NOT NULL, PRIMARY KEY ({key}));
             INSERT INTO {table} SELECT m.world, m.object_type, s.id, m.property, m.version, m.markings FROM fixture_slots AS m JOIN _norn_marking_subject AS s ON s.subject = m.subject;
             DROP TABLE fixture_slots;"
        )).expect("legacy physical schema");
    }
    tx.execute_batch(
        "DROP TABLE _norn_marking_subject;
        DELETE FROM _norn_marking_current WHERE id = 'partial' AND property = 'email';
        DELETE FROM _norn_marking_version WHERE id = 'partial' AND property = 'email';",
    )
    .expect("incomplete legacy subject");
    tx.commit().expect("commit fixture");
}

#[test]
fn legacy_subject_migration_keeps_declassification_and_missing_slots() {
    let model = model(&[object(
        CONTACT_TYPE,
        &[text("email", &[CONTACT]), text("public", &[])],
    )]);
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join("cell.sqlite");
    let mut store = open(&path, &model);
    let writes = ["alice", "partial"]
        .into_iter()
        .map(|id| {
            put(
                CONTACT_TYPE,
                id,
                &[("email", "private"), ("public", "public")],
            )
        })
        .collect();
    store.put_batch(1, writes);
    store
        .commit(&declassify(
            2,
            vec![declassification(
                CONTACT_TYPE,
                "alice",
                "email",
                1,
                &[CONTACT],
            )],
        ))
        .expect("declassify");
    let dump = |store: &CellStore| {
        store
            .read()
            .dump_filtered(|table| !table.starts_with("_norn_marking_"))
            .expect("data")
    };
    let before = dump(&store);
    let head = store.ledger_ok();
    drop(store);
    write_legacy_marking_tables(&path);
    let engine = NativeEngine::open(&path, StoreOptions::default()).expect("legacy engine");
    let legacy = raw_marking_database_state(&engine);
    let wrong = Model::from_definitions(&[], &[]).expect("wrong model");
    assert!(CellStore::open(&path, wrong, StoreOptions::default()).is_err());
    assert_eq!(raw_marking_database_state(&engine), legacy);
    drop(engine);
    let store = open(&path, &model);
    assert_eq!(dump(&store), before);
    assert_eq!(store.ledger_ok(), head);
    assert_eq!(
        labels(&store, CONTACT_TYPE, "alice", None, "email"),
        Vec::<String>::new()
    );
    assert_eq!(
        labels(&store, CONTACT_TYPE, "alice", Some(1), "email"),
        [CONTACT]
    );
    assert_eq!(
        store
            .read()
            .effective_markings(MAIN_WORLD, CONTACT_TYPE, "partial", None)
            .expect("partial"),
        None
    );
    assert_eq!(
        store
            .read()
            .fact_occurrence_markings(MAIN_WORLD, CONTACT_TYPE, "partial", Some(1))
            .expect("partial occurrence"),
        None
    );
    drop(store);
    let mut store = open(&path, &model);
    store.put_batch(
        3,
        vec![put(
            CONTACT_TYPE,
            "alice",
            &[("email", "next"), ("public", "public")],
        )],
    );
    assert_eq!(
        labels(&store, CONTACT_TYPE, "alice", None, "email"),
        [CONTACT]
    );
}

fn identity(name: &str, properties: &[JsonValue], primary: &str, markings: &[&str]) -> JsonValue {
    let mut definition = object(name, properties);
    definition["identity"] = json!([{"name":"primary","properties":[primary]}]);
    definition["markings"] = json!(markings);
    definition
}

#[derive(Clone, Copy)]
enum ReadKind<'a> {
    Property(&'a [&'a str]),
    Reference,
}

fn derive_from(
    store: &mut CellStore,
    key: &str,
    time: u64,
    source: FactExpectation,
    kind: ReadKind<'_>,
    full: bool,
) -> Vec<String> {
    let noop_key = format!("{key}-noop");
    let noop = || put(OUTPUT, &noop_key, &[("value", "steady")]);
    store.put_batch(time, vec![noop()]);
    let mut request = batch(time, vec![put(OUTPUT, key, &[("value", "result")])]);
    match kind {
        ReadKind::Property(fields) => request.marking_property_reads.push((
            source.clone(),
            fields.iter().map(|field| (*field).into()).collect(),
        )),
        ReadKind::Reference => request.marking_reference_reads.push(source.clone()),
    }
    if full {
        request.marking_reads.push(source);
    }
    store.commit(&request).expect("derived output");
    let labels = labels(store, OUTPUT, key, Some(1), "value");
    request.logical_time = time.saturating_add(1);
    request.writes = vec![noop()];
    request.events = vec![runtime(json!({
        "op":"set","key":{"objectType":OUTPUT,"key":noop_key},"property":"value","value":"steady"
    }))];
    store.commit(&request).expect("same-value occurrence");
    assert_eq!(occurrence(store, OUTPUT, &noop_key, 2), labels);
    assert_eq!(
        self::labels(store, OUTPUT, &noop_key, Some(2), "value"),
        UNMARKED
    );
    let event = store
        .read()
        .ledger(0)
        .expect("ledger")
        .pop()
        .expect("no-op event");
    let inherited = store
        .read()
        .fact_event_markings(&event)
        .expect("read trigger")
        .expect("complete");
    assert_eq!(inherited.into_iter().collect::<Vec<_>>(), labels);
    let derived = format!("{key}-trigger");
    store
        .commit(&CommitBatch {
            marking_events: vec![event.seq],
            ..batch(
                request.logical_time,
                vec![put(OUTPUT, &derived, &[("value", "triggered")])],
            )
        })
        .expect("trigger-informed output");
    assert_eq!(
        self::labels(store, OUTPUT, &derived, Some(1), "value"),
        labels
    );
    labels
}

fn assert_operands(store: &mut CellStore) {
    use ReadKind::{Property, Reference};
    let src = |version| pin(SOURCE, "source", version);
    let mut actual = Vec::new();
    for (time, (case, source, kind, full)) in (3..).step_by(2).zip([
        ("historical", src(1), Property(&["amount"]), false),
        ("current", src(2), Property(&["amount"]), false),
        ("empty", src(1), Property(&[]), false),
        ("unknown-field", src(1), Property(&["missing"]), false),
        ("unknown-version", src(0), Property(&["amount"]), false),
        ("full-precedence", src(1), Property(&["id"]), true),
        ("public-reference", src(1), Reference, false),
        (
            "marked-identity",
            pin("marking.PrivateIdentity", "secret", 1),
            Reference,
            false,
        ),
        (
            "marked-type",
            pin("marking.PrivateReference", "private", 1),
            Reference,
            false,
        ),
        (
            "keyless",
            pin("marking.Keyless", "keyless", 1),
            Reference,
            false,
        ),
        (
            "missing-reference",
            pin(SOURCE, "missing", 1),
            Reference,
            false,
        ),
        ("full-reference", src(1), Reference, true),
    ]) {
        let labels = derive_from(store, case, time, source, kind, full);
        actual.push(format!("{case}: {labels:?}"));
    }
    expect![[r#"
        historical: ["pii.health"]
        current: ["pii.contact", "pii.health"]
        empty: []
        unknown-field: ["norn.unknown-lineage"]
        unknown-version: ["norn.unknown-lineage"]
        full-precedence: ["pii.contact", "pii.health"]
        public-reference: []
        marked-identity: ["pii.contact"]
        marked-type: ["pii.health"]
        keyless: ["pii.contact"]
        missing-reference: ["norn.unknown-lineage"]
        full-reference: ["pii.contact", "pii.health"]"#]]
    .assert_eq(&actual.join("\n"));
}

#[tokio::test]
async fn exact_property_and_reference_operands_keep_their_lineage_on_restore() {
    let model = model(&[
        identity(
            SOURCE,
            &[
                text("id", &[]),
                text("contact", &[CONTACT]),
                text("amount", &[HEALTH]),
            ],
            "id",
            &[],
        ),
        identity(
            "marking.PrivateReference",
            &[text("id", &[]), text("contact", &[CONTACT])],
            "id",
            &[HEALTH],
        ),
        identity(
            "marking.PrivateIdentity",
            &[text("contact", &[CONTACT])],
            "contact",
            &[],
        ),
        object("marking.Keyless", &[text("contact", &[CONTACT])]),
        object(OUTPUT, &[text("value", &[])]),
    ]);
    let dir = tempfile::tempdir().expect("directory");
    let mut store = open(&dir.path().join("cell.sqlite"), &model);
    store.bind("scope", SCOPE).expect("binding");
    let private = "private contact ".repeat(24_000);
    store.put_batch(
        1,
        vec![
            put(
                SOURCE,
                "source",
                &[("id", "source"), ("contact", &private), ("amount", "10")],
            ),
            put(
                "marking.PrivateReference",
                "private",
                &[("id", "private"), ("contact", "secret")],
            ),
            put(
                "marking.PrivateIdentity",
                "secret",
                &[("contact", "secret")],
            ),
            put("marking.Keyless", "keyless", &[("contact", "secret")]),
        ],
    );
    store
        .commit(&CommitBatch {
            marking_property_reads: vec![(pin(SOURCE, "source", 1), vec!["contact".into()])],
            ..batch(
                2,
                vec![put(
                    SOURCE,
                    "source",
                    &[("id", "source"), ("contact", &private), ("amount", "20")],
                )],
            )
        })
        .expect("classified later source update");
    assert_operands(&mut store);
    let restored = restore(&store, dir.path(), &model).await;
    let cell = norn_cell::SqliteCell::<Value, Value, Value>::new(restored, SCOPE, |_| Value::Null)
        .expect("cell");
    let key = FactKey::new(SOURCE, "source");
    assert!(cell.load_bounded(&key, 1024).expect("bounded").is_none());
    let identity = cell
        .load_reference(&key, 1024)
        .expect("identity")
        .expect("fits");
    assert_eq!(identity.state.version, FactVersion(2));
    assert!(identity.state.values.expect("live").is_empty());
}

#[test]
fn destination_pins_stay_local_while_explicit_reads_cover_each_output_version() {
    for explicit in [false, true] {
        let model = model(&[
            object(SOURCE, &[text("secret", &[CONTACT])]),
            object(OUTPUT, &[text("value", &[]), text("preserved", &[])]),
            object("norn.RuleRun", &[text("value", &[])]),
        ]);
        let mut store = CellStore::open_in_memory(model).expect("store");
        let out = |id, value| put(OUTPUT, id, &[("value", value), ("preserved", "steady")]);
        store.put_batch(
            1,
            vec![
                put(SOURCE, "input", &[("secret", "classified")]),
                out("derived", "before"),
                put("norn.RuleRun", "protocol", &[("value", "opaque")]),
            ],
        );
        store
            .commit(&CommitBatch {
                marking_reads: vec![pin(SOURCE, "input", 1)],
                facts: vec![
                    create(out("canonical", "first")),
                    set(OUTPUT, "canonical", "value", Value::from("second")),
                ],
                ..batch(2, vec![out("derived", "first"), out("derived", "second")])
            })
            .expect("classified writes");
        for (key, versions) in [("derived", 2..=3), ("canonical", 1..=2)] {
            for ver in versions {
                assert_eq!(labels(&store, OUTPUT, key, Some(ver), "value"), [CONTACT]);
            }
        }
        for ver in [1, 2, 3] {
            assert_eq!(
                labels(&store, OUTPUT, "derived", Some(ver), "preserved"),
                UNMARKED
            );
        }
        assert_eq!(
            labels(&store, OUTPUT, "derived", Some(1), "value"),
            UNMARKED
        );
        store
            .commit(&CommitBatch {
                marking_value_reads: vec![
                    pin("norn.RuleRun", "protocol", 1),
                    pin(OUTPUT, "canonical", 2),
                ],
                marking_reads: if explicit {
                    vec![pin(OUTPUT, "canonical", 2)]
                } else {
                    vec![]
                },
                ..batch(
                    3,
                    vec![
                        out("canonical", "replacement"),
                        out("sibling", "public"),
                        put("norn.RuleRun", "protocol", &[("value", "advanced")]),
                    ],
                )
            })
            .expect("destination pins");
        store
            .commit(&CommitBatch {
                facts: vec![set(OUTPUT, "canonical", "value", Value::from("partial"))],
                ..batch(4, Vec::new())
            })
            .expect("partial replacement");
        for ver in [3, 4] {
            assert!(
                effective_markings(&store, OUTPUT, "canonical", Some(ver))
                    .values()
                    .all(|l| l == &[CONTACT])
            );
        }
        let expected = if explicit { vec![CONTACT] } else { vec![] };
        assert!(
            effective_markings(&store, OUTPUT, "sibling", Some(1))
                .values()
                .all(|l| l == &expected)
        );
        let protocol_labels = [UNKNOWN].into_iter().chain(expected).collect::<Vec<_>>();
        assert_eq!(
            labels(&store, "norn.RuleRun", "protocol", Some(2), "value"),
            protocol_labels
        );
    }
}

fn mapped(
    time: u64,
    ty: &str,
    key: &str,
    fields: &[(&str, &str)],
    provenance: &JsonValue,
) -> CommitBatch {
    CommitBatch {
        events: vec![mapping_event(ty, key, provenance)],
        ..batch(time, vec![put(ty, key, fields)])
    }
}

fn upstream(ty: &str, key: &str, version: u64) -> JsonValue {
    json!({"upstream":[{"objectType":ty,"key":key,"version":version}]})
}

#[test]
fn mapping_reads_exact_versions_and_closes_computed_dependencies() {
    let model = model(&[
        object(SOURCE, &[text("email", &[])]),
        object(
            OUTPUT,
            &[
                text("direct", &[]),
                text("historical", &[]),
                text("missing", &[]),
                json!({"id":"first","type":{"kind":"text"},"computed":"self.direct"}),
                json!({"id":"second","type":{"kind":"text"},"computed":"self.first"}),
            ],
        ),
    ]);
    let mut store = CellStore::open_in_memory(model).expect("store");
    store
        .commit(&mapped(
            1,
            SOURCE,
            "source",
            &[("email", "private")],
            &json!({"email":{"markings":[CONTACT]}}),
        ))
        .expect("runtime input label");
    store
        .commit(&declassify(
            2,
            vec![declassification(SOURCE, "source", "email", 1, &[CONTACT])],
        ))
        .expect("declassify");
    assert_eq!(labels(&store, SOURCE, "source", None, "email"), UNMARKED);
    assert_eq!(
        labels(&store, SOURCE, "source", Some(1), "email"),
        [CONTACT]
    );
    let provenance = json!({
        "direct":{"markings":[HEALTH]},
        "historical":upstream(SOURCE,"source",1),
        "missing":upstream(SOURCE,"missing",41)
    });
    let requests = ["first", "second"]
        .into_iter()
        .map(|value| {
            put(
                OUTPUT,
                "target",
                &[
                    ("direct", value),
                    ("historical", "raw"),
                    ("missing", "unproven"),
                ],
            )
        })
        .collect();
    store
        .commit(&CommitBatch {
            events: vec![mapping_event(OUTPUT, "target", &provenance)],
            ..batch(3, requests)
        })
        .expect("repeat mapped output");
    for ver in [None, Some(1), Some(2)] {
        let map = effective_markings(&store, OUTPUT, "target", ver);
        let snapshot = serde_json::to_string(&map).expect("snapshot");
        expect![[r#"{"direct":["pii.health"],"first":["pii.health"],"historical":["pii.contact"],"missing":["norn.unknown-lineage"],"second":["pii.health"]}"#]].assert_eq(&snapshot);
    }
    assert_eq!(
        store
            .obj(MAIN_WORLD, OUTPUT, "target")
            .expect("target")
            .values["historical"]
            .as_str(),
        Some("raw")
    );
    store.put_batch(4, vec![put(SOURCE, "source", &[("email", "rewritten")])]);
    assert_eq!(labels(&store, SOURCE, "source", None, "email"), [CONTACT]);
}

fn evidence(id: &str, provenance: &JsonValue) -> FactWriteRow {
    row(
        "marking.Evidence",
        id,
        json!({"message":"derived evidence","provenance":provenance}),
    )
}

fn provenance(markings: &[&str], key: &str, version: u64) -> JsonValue {
    let facts = if key.is_empty() {
        vec![]
    } else {
        vec![json!({"objectType":SOURCE,"key":key,"version":version})]
    };
    json!({
        "source":{"system":"internal","record":"evidence"},
        "mappingVersion":"evidence@1","recordedAt":"2026-10-08T00:00:00Z",
        "sourceFields":[],"markings":markings,"upstream":facts
    })
}

#[tokio::test]
async fn canonical_and_raw_provenance_preserve_versions_across_restart_and_restore() {
    const EVIDENCE: &str = "marking.Evidence";
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join("cell.sqlite");
    let model = evidence_model();
    let mut store = open(&path, &model);
    store.bind("scope", SCOPE).expect("scope");
    store.put_batch(1, vec![put(SOURCE, "input", &[("email", "classified")])]);
    store
        .commit(&declassify(
            2,
            vec![declassification(SOURCE, "input", "email", 1, &[CONTACT])],
        ))
        .expect("remove current source marking");
    for (time, (case, input, expected)) in (3..).zip([
        ("historical", provenance(&[], "input", 1), vec![CONTACT]),
        ("missing", provenance(&[], "absent", 1), vec![UNKNOWN]),
        ("zero", provenance(&[], "input", 0), vec![UNKNOWN]),
        (
            "malformed",
            json!({"source":{"connector":"internal","recordId":"evidence"},"markings":[42]}),
            vec![UNKNOWN],
        ),
        ("direct", provenance(&[HEALTH], "", 0), vec![HEALTH]),
    ]) {
        let created = format!("created-{case}");
        let updated = format!("updated-{case}");
        store
            .commit(&CommitBatch {
                facts: vec![
                    create(evidence(&created, &input)),
                    set(EVIDENCE, &created, "provenance", runtime(json!({}))),
                    create(evidence(&updated, &json!({}))),
                    set(EVIDENCE, &updated, "provenance", runtime(input.clone())),
                ],
                ..batch(
                    time,
                    vec![evidence(case, &input), evidence(case, &json!({}))],
                )
            })
            .expect("raw and canonical evidence");
        for (key, ver) in [
            (case, 1),
            (case, 2),
            (&created, 1),
            (&created, 2),
            (&updated, 2),
        ] {
            assert_eq!(
                labels(&store, EVIDENCE, key, Some(ver), "message"),
                expected,
                "{key}/{ver}"
            );
        }
    }
    let before = store.read().dump().expect("before");
    drop(store);
    let store = open(&path, &model);
    assert_eq!(store.read().dump().expect("reopened"), before);
    restore(&store, dir.path(), &model).await;
}

#[test]
fn pending_provenance_distinguishes_roots_versions_and_forward_references() {
    const EVIDENCE: &str = "marking.Evidence";
    let mut defs = evidence_model().object_types().cloned().collect::<Vec<_>>();
    defs.push(
        serde_json::from_value(object("marking.OtherSource", &[text("value", &[])]))
            .expect("other root"),
    );
    let model = Model::from_definitions(&defs, &[]).expect("model");
    let mut store = CellStore::open_in_memory(model).expect("store");
    let source = |value| put(SOURCE, "shared", &[("email", value)]);
    store.put_batch(1, vec![source("first")]);
    store.put_batch(
        2,
        vec![
            put("marking.OtherSource", "shared", &[("value", "public")]),
            evidence("other-root", &provenance(&[], "shared", 1)),
        ],
    );
    store.put_batch(
        3,
        vec![
            evidence("forward", &provenance(&[], "shared", 2)),
            source("next"),
            evidence("historical", &provenance(&[], "shared", 1)),
        ],
    );
    for (key, expected) in [
        ("other-root", vec![CONTACT]),
        ("historical", vec![CONTACT]),
        ("forward", vec![UNKNOWN, CONTACT]),
    ] {
        assert_eq!(labels(&store, EVIDENCE, key, None, "message"), expected);
    }
    store
        .commit(&CommitBatch {
            facts: vec![create(evidence("pending", &provenance(&[], "new", 1)))],
            ..mapped(
                4,
                SOURCE,
                "new",
                &[("email", "private")],
                &json!({"email":{"markings":[HEALTH]}}),
            )
        })
        .expect("mapped pending provenance");
    assert_eq!(
        labels(&store, EVIDENCE, "pending", Some(1), "message"),
        [UNKNOWN, CONTACT, HEALTH]
    );
}

fn system_model() -> Model {
    let mut defs = vec![
        object("marking.Public", &[text("value", &[])]),
        object(
            "marking.Private",
            &[text("contact", &[CONTACT]), text("health", &[HEALTH])],
        ),
        object(
            "norn.ActionCall",
            &[
                text("actionId", &[]),
                json!({"id":"object","type":{"kind":"json-ext"}}),
            ],
        ),
        object(
            "norn.CommandTask",
            &[
                text("actionCall", &[]),
                text("actionId", &[]),
                text("objectType", &[]),
                text("objectKey", &[]),
                json!({"id":"attributed","type":{"kind":"boolean"}}),
            ],
        ),
    ];
    for (name, parent) in [
        ("marking.PublicChild", "marking.Public"),
        ("marking.PrivateChild", "marking.Private"),
    ] {
        defs.push(json!({"name":name,"extends":parent,"properties":[]}));
    }
    model(&defs)
}

fn action(id: &str, ty: &str, target: &str) -> FactWriteRow {
    row(
        "norn.ActionCall",
        id,
        json!({"actionId":"test.action","object":{"objectType":ty,"key":target}}),
    )
}

fn task(id: &str, call: &str, ty: &str, target: &str) -> FactWriteRow {
    row(
        "norn.CommandTask",
        id,
        json!({"actionCall":call,"actionId":"test.action","objectType":ty,"objectKey":target,"attributed":!call.is_empty()}),
    )
}

fn assert_union(store: &CellStore, ty: &str, id: &str, expected: &[&str], versions: &[u64]) {
    for version in std::iter::once(None).chain(versions.iter().copied().map(Some)) {
        let map = effective_markings(store, ty, id, version);
        assert!(
            map.values().all(|l| l == expected),
            "{ty}/{id}/{version:?}: {map:?}"
        );
    }
}

fn ordered_system_writes(public: &str, private: &str) -> CommitBatch {
    let mut request = batch(2, Vec::new());
    for (key, ty) in [
        ("public", public),
        ("private", private),
        ("partial", private),
        ("missing", "missing.Target"),
    ] {
        request
            .writes
            .push(task(&format!("task-{key}"), key, ty, key));
        request.writes.push(action(key, ty, key));
    }
    request.writes.extend([
        task("canonical-task", "canonical", private, "private"),
        action("repeated", private, "private"),
        action("repeated", public, "public"),
        task("repeated-task", "repeated", public, "public"),
    ]);
    request
        .facts
        .push(create(action("canonical", private, "private")));
    request
}

#[test]
fn attributed_system_writes_use_complete_pinned_unions() {
    let model = system_model();
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join("cell.sqlite");
    let mut store = open(&path, &model);
    let public = "marking.Public";
    let private = "marking.Private";
    store.put_batch(
        1,
        vec![
            put("marking.PublicChild", "public", &[("value", "public")]),
            put(
                "marking.PrivateChild",
                "private",
                &[("contact", "email"), ("health", "record")],
            ),
            put(
                private,
                "partial",
                &[("contact", "email"), ("health", "record")],
            ),
        ],
    );
    drop(store);
    let raw = rusqlite::Connection::open(&path).expect("fixture connection");
    let removed = raw.execute(
        "DELETE FROM _norn_marking_current WHERE property = 'health' AND subject IN (SELECT subject FROM _norn_marking_subject WHERE id = 'partial')",[],
    ).expect("remove one slot from a marked target");
    assert_eq!(removed, 1);
    drop(raw);
    let mut store = open(&path, &model);
    assert!(
        store
            .read()
            .effective_markings(MAIN_WORLD, private, "partial", None)
            .expect("partial")
            .is_none()
    );
    store
        .commit(&ordered_system_writes(public, private))
        .expect("systems commit with tasks before calls");
    for (key, expected) in [
        ("public", vec![]),
        ("private", vec![CONTACT, HEALTH]),
        ("partial", vec![UNKNOWN]),
        ("missing", vec![UNKNOWN]),
    ] {
        assert_union(&store, "norn.ActionCall", key, &expected, &[1]);
        assert_union(
            &store,
            "norn.CommandTask",
            &format!("task-{key}"),
            &expected,
            &[1],
        );
    }
    for (typ, key, versions) in [
        ("norn.ActionCall", "repeated", &[1, 2][..]),
        ("norn.ActionCall", "canonical", &[1][..]),
        ("norn.CommandTask", "canonical-task", &[1][..]),
        ("norn.CommandTask", "repeated-task", &[1][..]),
    ] {
        assert_union(&store, typ, key, &[CONTACT, HEALTH], versions);
    }
    store
        .commit(&declassify(
            3,
            vec![
                declassification("marking.PrivateChild", "private", "contact", 1, &[CONTACT]),
                declassification("marking.PrivateChild", "private", "health", 1, &[HEALTH]),
            ],
        ))
        .expect("declassify later");
    assert_union(&store, "marking.PrivateChild", "private", &[], &[]);
    store.put_batch(
        4,
        vec![
            task("late", "private", private, "private"),
            task("late-public", "public", public, "public"),
            task("missing-call", "ghost", private, "private"),
            task("unattributed", "", "", ""),
        ],
    );
    for (key, expected) in [
        ("late", vec![CONTACT, HEALTH]),
        ("late-public", vec![]),
        ("missing-call", vec![UNKNOWN]),
        ("unattributed", vec![UNKNOWN]),
    ] {
        assert_union(&store, "norn.CommandTask", key, &expected, &[1]);
    }
}

#[test]
fn declassification_events_match_typed_subjects_one_to_one() {
    let mut store = CellStore::open_in_memory(contact_model()).expect("store");
    store.put_batch(
        1,
        vec![put(CONTACT_TYPE, "private", &[("email", "classified")])],
    );
    let change = declassification(CONTACT_TYPE, "private", "email", 1, &[CONTACT]);
    let exact = change.ledger_event().expect("authorized event");
    let other = MarkingDeclassification {
        reason: "different reason".into(),
        ..change.clone()
    };
    let lookalike = |key| {
        let mut event = serde_json::to_value(&exact).expect("fixture");
        event["key"] = json!(key);
        event["secretPayload"] = json!("classified");
        runtime(event)
    };
    for (events, changes) in [
        (vec![lookalike("public")], vec![]),
        (
            vec![exact.clone(), lookalike("public")],
            vec![change.clone()],
        ),
        (
            vec![exact.clone(), other.ledger_event().expect("other")],
            vec![change.clone(), other],
        ),
        (vec![exact.clone(), exact.clone()], vec![change.clone()]),
        (vec![exact.clone()], vec![change.clone(), change.clone()]),
        (vec![exact.clone(), lookalike("private")], vec![change]),
    ] {
        assert_refusal(
            &mut store,
            &CommitBatch {
                events,
                marking_declassifications: changes,
                ..batch(
                    2,
                    vec![put(CONTACT_TYPE, "new", &[("email", "must roll back")])],
                )
            },
            |e| matches!(e,CellError::MarkingDeclassificationInvalid(reason) if reason.contains("does not match an authorized typed change")),
        );
    }
}

fn assert_install_refusal(
    store: &mut CellStore,
    model: &Model,
    candidate: norn_cell::InstalledDefinitionInput,
    expected: u64,
    message: &str,
) {
    let before = store.read().dump().expect("before");
    for result in [
        store
            .check_definitions_in_scope(model, &candidate, Some(expected), SCOPE)
            .map(|_| ()),
        store
            .install_definitions(model.clone(), candidate, Some(expected), SCOPE)
            .map(|_| ()),
    ] {
        assert!(
            matches!(result,Err(CellError::DefinitionMigrationRefused(ref reason)) if reason.contains(message)),
            "{result:?}"
        );
    }
    assert_eq!(store.read().dump().expect("after"), before);
}

#[test]
fn definition_backfills_close_over_schema_and_runtime_labels_in_every_world() {
    let previous = model(&[
        object(CONTACT_TYPE, &[text("email", &[])]),
        object("marking.Empty", &[]),
    ]);
    for runtime in [false, true] {
        let candidate = model(&[
            object(
                CONTACT_TYPE,
                &[
                    text("email", if runtime { &[] } else { &[CONTACT] }),
                    json!({"id":"note","type":{"kind":"text"},"constraints":{"nullable":true}}),
                    json!({"id":"copy","type":{"kind":"text"},"computed":"self.email"}),
                ],
            ),
            json!({"name":"marking.Empty","markings":[CONTACT]}),
        ]);
        let mut store = CellStore::open_in_memory(previous.clone()).expect("store");
        store.inst(&previous, "previous", 1, Some(0));
        store.put_batch(2, vec![row("marking.Empty", "empty", json!({}))]);
        for (time, world) in [(3, MAIN_WORLD), (4, "alternate")] {
            let mut request = mapped(
                time,
                CONTACT_TYPE,
                "alice",
                &[("email", "private")],
                &json!({"email":{"markings":if runtime { vec![CONTACT] } else { vec![] }}}),
            );
            request.world = world.into();
            store.commit(&request).expect("fact per world");
        }
        let before = store.read().dump().expect("before check");
        store
            .check_definitions_in_scope(
                &candidate,
                &install_input("next", 5, &candidate),
                Some(1),
                SCOPE,
            )
            .expect("backfill check");
        assert_eq!(store.read().dump().expect("after check"), before);
        store.inst(&candidate, "next", 5, Some(1));
        for world in [MAIN_WORLD, "alternate"] {
            for version in [None, Some(1)] {
                let map = store
                    .read()
                    .effective_markings(world, CONTACT_TYPE, "alice", version)
                    .expect("read")
                    .expect("complete");
                assert_eq!(map["email"], [CONTACT]);
                assert_eq!(map["copy"], [CONTACT]);
                assert_eq!(map["note"], UNMARKED);
                assert_eq!(
                    store
                        .read()
                        .fact_occurrence_markings(MAIN_WORLD, "marking.Empty", "empty", version)
                        .expect("occurrence")
                        .expect("complete")
                        .into_iter()
                        .collect::<Vec<_>>(),
                    [CONTACT]
                );
            }
        }
        assert_eq!(
            store
                .read()
                .property_marking_summary(MAIN_WORLD, CONTACT_TYPE, "note")
                .expect("summary"),
            Some(std::collections::BTreeSet::new())
        );
        assert_install_refusal(
            &mut store,
            &previous,
            install_input("remove", 6, &previous),
            2,
            "",
        );
    }
}
fn source_classified_install(
    model: &Model,
    marked: bool,
    rename_field: bool,
) -> norn_cell::InstalledDefinitionInput {
    let mut input = install_input(
        if marked {
            "source-marked"
        } else {
            "source-unmarked"
        },
        if marked { 1 } else { 3 },
        model,
    );
    let mut artifacts: Vec<JsonValue> =
        serde_json::from_str(&input.canonical_set).expect("canonical artifacts");
    let mut source: JsonValue = serde_json::from_str(include_str!(
        "../../../fixtures/ir/synthetic-contact.source_schema.json"
    ))
    .expect("source schema");
    let field = source["payload"]["fields"]
        .as_array_mut()
        .expect("fields")
        .iter_mut()
        .find(|field| field["name"] == "customer")
        .expect("customer field");
    field["markings"] = if marked { json!([CONTACT]) } else { json!([]) };
    if rename_field {
        field["name"] = json!("renamed_customer");
    }
    artifacts.push(source);
    input.canonical_set = String::from_utf8(
        runtime(json!(artifacts))
            .canonical_json()
            .expect("canonical set"),
    )
    .expect("UTF-8");
    input
}

fn install_with_mask(
    model: &Model,
    mask: JsonValue,
    at: u64,
) -> norn_cell::InstalledDefinitionInput {
    let mut input = install_input("mask", at, model);
    let mut artifacts: JsonValue = serde_json::from_str(&input.canonical_set).expect("artifacts");
    artifacts
        .as_array_mut()
        .expect("array")
        .last_mut()
        .expect("catalog")["payload"]["markings"][0]["mask"] = mask;
    input.canonical_set = String::from_utf8(
        Value::from_json(artifacts)
            .expect("runtime")
            .canonical_json()
            .expect("canonical"),
    )
    .expect("UTF-8");
    input
}

fn install_with_reveal(
    model: &Model,
    roles: &[&str],
    at: u64,
) -> norn_cell::InstalledDefinitionInput {
    let mut input = install_input("reveal", at, model);
    let mut artifacts: JsonValue = serde_json::from_str(&input.canonical_set).expect("artifacts");
    artifacts.as_array_mut().expect("array").push(json!({
        "irVersion": "0.1",
        "artifactId": "marking.reveal.policy",
        "kind": "policy",
        "namespace": "marking",
        "name": "Reveal",
        "version": "0.1.0",
        "lifecycle": "draft",
        "scope": {"orgId": "org_demo", "environmentId": "dev"},
        "dependencies": [],
        "provenance": {"source": "authoring_sdk"},
        "payload": {
            "accessVersion": "0.1",
            "policyId": "marking.reveal",
            "rules": roles.iter().map(|role| json!({
                "ruleId": format!("reveal_{role}"),
                "actions": ["norn.reveal"],
                "resourceType": "norn.Marking",
                "scope": {"dimensions": ["org", "environment"]},
                "allOf": [{"role": {"anyOf": [role]}}, {"marking": {"anyOf": [CONTACT]}}]
            })).collect::<Vec<_>>()
        }
    }));
    input.canonical_set = String::from_utf8(
        Value::from_json(artifacts)
            .expect("runtime")
            .canonical_json()
            .expect("canonical"),
    )
    .expect("UTF-8");
    input
}

#[test]
fn source_marking_edits_cannot_reclassify_retained_lineage() {
    let model = model(&[object(CONTACT_TYPE, &[text("email", &[])])]);
    for (marked, deleted) in [(true, false), (false, false), (false, true)] {
        let mut store = CellStore::open_in_memory(model.clone()).expect("store");
        store
            .install_definitions(
                model.clone(),
                source_classified_install(&model, marked, false),
                Some(0),
                SCOPE,
            )
            .expect("initial source");
        let labels = if marked { vec![CONTACT] } else { vec![] };
        for (time, value) in [(4, "first"), (5, "next")] {
            store
                .commit(&mapped(
                    time,
                    CONTACT_TYPE,
                    "existing",
                    &[("email", value)],
                    &json!({"email":{"markings":labels}}),
                ))
                .expect("source observation");
        }
        if deleted {
            store.put_batch(6, vec![delete_row(CONTACT_TYPE, "existing")]);
        }
        let refusal = if marked {
            "removes source-derived marking"
        } else {
            "adds source-derived marking"
        };
        let mut candidates = vec![source_classified_install(&model, !marked, false)];
        if marked {
            candidates.extend([
                source_classified_install(&model, false, true),
                install_input("source-removed", 7, &model),
            ]);
        }
        for mut candidate in candidates {
            candidate.installed_at = 7;
            assert_install_refusal(&mut store, &model, candidate, 1, refusal);
        }
        for version in [1, 2] {
            assert_eq!(
                self::labels(&store, CONTACT_TYPE, "existing", Some(version), "email"),
                labels
            );
        }
        assert_eq!(
            store.obj(MAIN_WORLD, CONTACT_TYPE, "existing").is_none(),
            deleted
        );
    }
}

#[test]
fn marking_mask_and_reveal_changes_only_narrow_effective_disclosure() {
    let redacted = json!({"kind":"redacted"});
    let pseudonym = json!({"kind":"pseudonym","subject":"Customer"});
    let refuse = json!({"kind":"refuse"});
    let last = json!({"kind":"last-n","count":4});
    let model = contact_model();
    for (initial, candidate, admitted) in [
        (&redacted, &last, false),
        (&json!({"kind":"null"}), &last, false),
        (&json!({"kind":"last-n","count":2}), &last, false),
        (&pseudonym, &last, false),
        (&refuse, &pseudonym, false),
        (&redacted, &pseudonym, false),
        (&pseudonym, &redacted, true),
        (&pseudonym, &refuse, true),
        (&last, &pseudonym, true),
    ] {
        let mut store = CellStore::open_in_memory(model.clone()).expect("store");
        store
            .install_definitions(
                model.clone(),
                install_with_mask(&model, initial.clone(), 1),
                Some(0),
                SCOPE,
            )
            .expect("initial mask");
        store.put_batch(2, vec![put(CONTACT_TYPE, "alice", &[("email", "private")])]);
        let input = install_with_mask(&model, candidate.clone(), 3);
        if admitted {
            store
                .install_definitions(model.clone(), input, Some(1), SCOPE)
                .expect("narrower mask");
        } else {
            assert_install_refusal(&mut store, &model, input, 1, "");
        }
        assert_eq!(
            labels(&store, CONTACT_TYPE, "alice", Some(1), "email"),
            [CONTACT]
        );
    }
    let mut store = CellStore::open_in_memory(model.clone()).expect("store");
    store
        .install_definitions(
            model.clone(),
            install_with_reveal(&model, &["auditor"], 1),
            Some(0),
            SCOPE,
        )
        .expect("initial policy");
    assert_install_refusal(
        &mut store,
        &model,
        install_with_reveal(&model, &["auditor", "member"], 2),
        1,
        "reveal",
    );
    store
        .install_definitions(
            model.clone(),
            install_with_reveal(&model, &[], 2),
            Some(1),
            SCOPE,
        )
        .expect("narrower audience");
    let event = norn_cell::MarkingReveal {
        object_type: CONTACT_TYPE.into(),
        key: "alice".into(),
        property: "email".into(),
        version: 1,
        markings: vec![CONTACT.into()],
        actor: "auditor".into(),
        purpose: "approved review".into(),
    }
    .ledger_event()
    .expect("audit event");
    expect![[r#"{"actor":"auditor","key":"alice","markings":["pii.contact"],"objectType":"marking.Contact","property":"email","purpose":"approved review","type":"marking.revealed","version":1}"#]].assert_eq(&serde_json::to_string(&event).expect("reveal audit snapshot"));
}

#[tokio::test]
async fn hierarchy_tombstones_keep_concrete_and_sibling_lineage_through_restore() {
    const BASE: &str = "marking.Base";
    const FIRST: &str = "marking.First";
    const PRIVATE: &str = "marking.PrivateFirst";
    const SECOND: &str = "marking.Second";
    let model = model(&[
        object(BASE, &[text("value", &[])]),
        json!({"name":FIRST,"extends":BASE}),
        json!({"name":PRIVATE,"extends":BASE,"properties":[{"id":"private","type":{"kind":"text"},"constraints":{"nullable":true},"markings":[CONTACT]}]}),
        json!({"name":SECOND,"extends":BASE,"properties":[{"id":"extra","type":{"kind":"text"},"constraints":{"nullable":true}}]}),
    ]);
    let dir = tempfile::tempdir().expect("directory");
    let mut store = open(&dir.path().join("cell.sqlite"), &model);
    store.bind("scope", SCOPE).expect("binding");
    for (time, (key, first, late, expected)) in (1..).zip([
        ("public", FIRST, false, vec![]),
        ("private", PRIVATE, false, vec![CONTACT]),
        ("dynamic", FIRST, true, vec![CONTACT]),
    ]) {
        let mut request = batch(
            time,
            vec![
                put(first, key, &[("value", "before")]),
                delete_row(BASE, key),
                delete_row(BASE, key),
                put(SECOND, key, &[("value", "recreated")]),
            ],
        );
        if late {
            request.events.push(mapping_event(
                first,
                key,
                &json!({"value":{"markings":[CONTACT]}}),
            ));
        }
        store.commit(&request).expect("sibling recreation");
        for version in 1..=3 {
            let union = effective_markings(&store, first, key, Some(version))
                .into_values()
                .flatten()
                .collect::<std::collections::BTreeSet<_>>();
            assert_eq!(union.into_iter().collect::<Vec<_>>(), expected);
        }
        assert_union(&store, SECOND, key, &expected, &[4]);
        for canonical in [false, true] {
            let mut request = batch(4, vec![put(SECOND, "earlier", &[("value", "rollback")])]);
            if canonical {
                request.facts.push(FactChange::Delete {
                    object_type: ObjectTypeName(first.into()),
                    key: key.into(),
                });
            } else {
                request.writes.push(delete_row(first, key));
            }
            assert_refusal(
                &mut store,
                &request,
                |err| matches!(err,CellError::ObjectMissing { object_type,.. } if object_type == first),
            );
        }
    }
    restore(&store, dir.path(), &model).await;
}

#[derive(Clone, Copy, Debug)]
enum Step {
    Write,
    Declassify,
    Retry,
    Reopen,
}

#[test]
fn declassification_history_refines_current_and_immutable_snapshots() {
    use Step::{Declassify, Reopen, Retry, Write};
    Hegel::new(|tc| {
        let domain = [Write, Declassify, Retry, Reopen];
        let tail = tc.draw(gs::vecs(gs::sampled_from(domain.as_slice())).max_size(10));
        let prefix = [Write, Declassify, Retry, Declassify, Reopen, Write];
        for runtime in [false, true] {
            assert_marking_history(runtime, prefix.into_iter().chain(tail.iter().copied()));
        }
    })
    .settings(
        Settings::new()
            .test_cases(16)
            .derandomize(true)
            .database(None),
    )
    .run();
}

fn assert_marking_history(runtime: bool, steps: impl Iterator<Item = Step>) {
    let declared: &[&str] = if runtime { &[] } else { &[CONTACT] };
    let model = model(&[object(
        CONTACT_TYPE,
        &[text("email", declared), text("name", &[])],
    )]);
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join("cell.sqlite");
    let mut store = open(&path, &model);
    let mut versions = Vec::new();
    let mut audits = Vec::new();
    let mut marked = false;
    for (time, step) in (1..).zip(steps) {
        let version = u64::try_from(versions.len()).expect("version count");
        match step {
            Step::Write => {
                let email = format!("email-{time}");
                let values = &[("email", email.as_str()), ("name", "Alice")];
                let result = if runtime && versions.is_empty() {
                    store
                        .commit(&mapped(
                            time,
                            CONTACT_TYPE,
                            "alice",
                            values,
                            &json!({"email":{"markings":[CONTACT]}}),
                        ))
                        .expect("runtime label")
                } else {
                    store.put_batch(time, vec![put(CONTACT_TYPE, "alice", values)])
                };
                versions.push((email, result.receipt().body.commit_seq));
                marked = true;
            }
            Step::Declassify => {
                let mut request = declassify(
                    time,
                    vec![declassification(
                        CONTACT_TYPE,
                        "alice",
                        "email",
                        version,
                        &[CONTACT],
                    )],
                );
                request.idempotency_key = Some(format!("declassify-{time}"));
                if marked {
                    let CommitOutcome::Committed(receipt) =
                        store.commit(&request).expect("declassify")
                    else {
                        panic!("fresh request")
                    };
                    audits.push((request, receipt));
                    marked = false;
                } else {
                    assert_refusal(&mut store, &request, |err| {
                        matches!(err, CellError::MarkingDeclassificationInvalid(_))
                    });
                }
            }
            Step::Retry => {
                let (request, expected) = audits.last().expect("prior audit");
                let head = store.ledger_ok();
                let result = store.commit(request).expect("exact retry");
                assert!(matches!(result,CommitOutcome::Replayed(receipt) if receipt == *expected));
                assert_eq!(store.ledger_ok(), head);
            }
            Step::Reopen => {
                let head = store.ledger_ok();
                drop(store);
                store = open(&path, &model);
                assert_eq!(store.ledger_ok(), head);
            }
        }
        check_marking_history(&store, &path, &versions, &audits, marked, runtime);
    }
}

fn check_marking_history(
    store: &CellStore,
    path: &std::path::Path,
    versions: &[(String, u64)],
    audits: &[(CommitBatch, norn_cell::Receipt)],
    marked: bool,
    runtime: bool,
) {
    let read = store.read();
    let expected = if marked {
        vec![CONTACT.to_owned()]
    } else {
        vec![]
    };
    assert_eq!(
        labels(store, CONTACT_TYPE, "alice", None, "email"),
        expected
    );
    assert_eq!(labels(store, CONTACT_TYPE, "alice", None, "name"), UNMARKED);
    assert_eq!(
        read.property_marking_summary(MAIN_WORLD, CONTACT_TYPE, "email")
            .expect("summary"),
        Some(expected.into_iter().collect())
    );
    assert!(
        read.property_history_marked(MAIN_WORLD, CONTACT_TYPE, "email")
            .expect("history")
    );
    assert!(read.stores_markings().expect("marking storage"));
    let row = store
        .obj(MAIN_WORLD, CONTACT_TYPE, "alice")
        .expect("subject");
    assert_eq!(
        usize::try_from(row.version).expect("version"),
        versions.len()
    );
    assert_eq!(
        row.values["email"].as_str(),
        versions.last().map(|(email, _)| email.as_str())
    );
    for (version, (_, seq)) in (1..).zip(versions) {
        assert_eq!(
            read.version_as_of(MAIN_WORLD, CONTACT_TYPE, "alice", *seq)
                .expect("as of"),
            version
        );
        assert_eq!(
            labels(store, CONTACT_TYPE, "alice", Some(version), "email"),
            [CONTACT]
        );
    }
    let events = read.ledger(0).expect("audit trail");
    let events = &events[usize::from(runtime)..];
    assert_eq!(events.len(), audits.len());
    for (entry, (batch, receipt)) in events.iter().zip(audits) {
        assert_eq!(entry.commit_seq, receipt.body.commit_seq);
        assert_eq!(batch.events.as_slice(), std::slice::from_ref(&entry.event));
    }
    let raw = rusqlite::Connection::open(path).expect("projection");
    for (table, expected) in [
        ("_norn_marking_current", usize::from(marked)),
        ("_norn_marking_version", versions.len()),
    ] {
        let count: i64 = raw
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .expect("sparse rows");
        assert_eq!(count, i64::try_from(expected).expect("row count"));
    }
}

fn sparse_model() -> Model {
    model(&[
        object(
            CONTACT_TYPE,
            &[text("email", &[CONTACT]), text("name", &[])],
        ),
        object("marking.Public", &[text("email", &[]), text("name", &[])]),
    ])
}

fn sparse_fixture(store: &mut CellStore) {
    store.put_batch(
        1,
        ["m1", "m2", "u1"]
            .into_iter()
            .map(|key| {
                let ty = if key == "u1" {
                    "marking.Public"
                } else {
                    CONTACT_TYPE
                };
                put(ty, key, &[("email", "private"), ("name", "public")])
            })
            .collect(),
    );
}

fn sparse_rows(store: &CellStore) -> Vec<norn_cell::ObjectRecord> {
    let read = store.read();
    let mut list = read.list(MAIN_WORLD, CONTACT_TYPE, 2).expect("marked");
    list.extend(read.list(MAIN_WORLD, "marking.Public", 1).expect("public"));
    list
}

#[test]
fn batched_marking_evidence_respects_exact_byte_bounds_and_point_parity() {
    use norn_cell::test_door::{
        BatchBudgets, BatchFallbacks, RECORD_READ_EVIDENCE_BYTES, with_batch_budgets_charged,
    };
    let mut store = CellStore::open_in_memory(sparse_model()).expect("store");
    sparse_fixture(&mut store);
    let read = store.read();
    let listed = sparse_rows(&store);
    let rows = listed.iter().cycle().take(258).collect::<Vec<_>>();
    let point = |rows: &[&norn_cell::ObjectRecord]| {
        rows.iter()
            .map(|row| {
                read.effective_markings(MAIN_WORLD, &row.object_type, &row.id, None)
                    .expect("point")
            })
            .collect::<Vec<_>>()
    };
    let batch = |rows: &[&norn_cell::ObjectRecord], budget| {
        let config = BatchBudgets {
            evidence_bytes: budget,
            receipt_prefetch_bytes: None,
        };
        let (actual, fallbacks, statements) =
            with_batch_budgets_charged(config, || read.effective_markings_batch(MAIN_WORLD, rows));
        assert_eq!(actual.expect("batch"), point(rows));
        assert!(statements.max_bytes <= budget.unwrap_or(RECORD_READ_EVIDENCE_BYTES));
        (statements.max_bytes, fallbacks)
    };
    assert_eq!(batch(&rows, None).1, BatchFallbacks::default());
    let prefix = &rows[..2];
    let (a, b) = (batch(&prefix[..1], None).0, batch(&prefix[1..], None).0);
    let sum = a.saturating_add(b);
    for (records, budget, points, deferred) in [
        (&prefix[..1], a, 0, 0),
        (&prefix[..1], a.saturating_sub(1), 1, 0),
        (prefix, sum, 0, 0),
        (prefix, sum.saturating_sub(1), 0, 1),
        (&rows[..], 0, rows.len(), 0),
    ] {
        let (charged, fallback) = batch(records, Some(budget));
        assert_eq!(
            fallback,
            BatchFallbacks {
                budget_point_reads: points,
                deferred_records: deferred,
                ..BatchFallbacks::default()
            }
        );
        if points == 0 && deferred == 0 {
            assert_eq!(charged, budget);
        }
    }
}

#[test]
fn incomplete_or_malformed_marking_storage_fails_closed_in_point_and_batch_reads() {
    use norn_cell::test_door::{BatchBudgets, with_batch_budgets_charged};
    const SUBJECT: &str = "(SELECT subject FROM _norn_marking_subject WHERE id = 'm1')";
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join("cell.sqlite");
    let model = sparse_model();
    let mut store = open(&path, &model);
    sparse_fixture(&mut store);
    let read = store.read();
    let rows = read.list(MAIN_WORLD, CONTACT_TYPE, 1).expect("row");
    let refs = rows.iter().collect::<Vec<_>>();
    let measured = |evidence_bytes| {
        with_batch_budgets_charged(
            BatchBudgets {
                evidence_bytes,
                receipt_prefetch_bytes: None,
            },
            || read.effective_markings_batch(MAIN_WORLD, &refs),
        )
    };
    let (_, _, intact) = measured(None);
    let raw = rusqlite::Connection::open(&path).expect("fixture connection");
    let text = "x".repeat(intact.max_bytes.saturating_mul(4).saturating_add(4096));
    for (damage, reset) in [
        ("UPDATE _norn_marking_snapshot SET nonempty_slots = ?1 WHERE id = 'm1' AND is_current = 1",
         "UPDATE _norn_marking_snapshot SET nonempty_slots = 1 WHERE id = 'm1' AND is_current = 1".to_owned()),
        ("UPDATE _norn_marking_current SET version = ?1 WHERE subject = (SELECT subject FROM _norn_marking_subject WHERE id = 'm1')",
         format!("UPDATE _norn_marking_current SET version = 1 WHERE subject = {SUBJECT}")),
    ] {
        assert_eq!(raw.execute(damage,[&text]).expect("damage"),1);
        let point = read.effective_markings(MAIN_WORLD,CONTACT_TYPE,"m1",None).expect_err("integer field refuses text");
        assert!(matches!(&point,CellError::Engine(reason) if reason.contains("integer")));
        for budget in [None,Some(intact.max_bytes),Some(0)] {
            let (batch,fallback,statements) = measured(budget);
            assert_eq!(format!("{:?}",batch.expect_err("malformed slot")),format!("{point:?}"));
            assert_eq!(fallback.budget_point_reads,usize::from(budget.is_some()));
            if let Some(budget) = budget {
                assert!(statements.max_bytes <= budget);
                assert_eq!(statements.rows,0);
            }
        }
        raw.execute(&reset,[]).expect("undo damage");
    }
    raw.execute_batch(
        "DELETE FROM _norn_marking_snapshot WHERE id = 'u1' AND is_current = 1;
         DELETE FROM _norn_marking_current WHERE subject = (SELECT subject FROM _norn_marking_subject WHERE id = 'm1');
         UPDATE _norn_marking_current SET version = 99 WHERE subject = (SELECT subject FROM _norn_marking_subject WHERE id = 'm2');"
    ).expect("three incomplete states");
    let rows = sparse_rows(&store);
    assert_eq!(
        read.effective_markings_batch(MAIN_WORLD, &rows.iter().collect::<Vec<_>>())
            .expect("batch"),
        vec![None; 3]
    );
    for row in rows {
        assert_eq!(
            read.effective_markings(MAIN_WORLD, &row.object_type, &row.id, None)
                .expect("point"),
            None
        );
        assert_eq!(
            read.fact_occurrence_markings(MAIN_WORLD, &row.object_type, &row.id, None)
                .expect("occurrence"),
            None
        );
    }
    assert_eq!(
        read.property_marking_summary(MAIN_WORLD, CONTACT_TYPE, "email")
            .expect("summary"),
        None
    );
}

#[test]
fn generated_identity_labels_follow_runtime_scope_labels() {
    let model = model(&[json!({
        "name":"marking.Invoice","properties":[text("number",&[]),text("tenant",&[])],
        "identity":[{"name":"business","properties":["number"],"namingSeries":{
            "pattern":"INV-{tenant}-{#####}","timezone":"Etc/UTC","scopeFields":["tenant"],
            "resetPolicy":"never","gapPolicy":"gapless_within_commit"
        }}]
    })]);
    let mut store = CellStore::open_in_memory(model).expect("store");
    for (time, key, marks) in [(1, "acme", &[HEALTH][..]), (2, "public", &[][..])] {
        let number = format!("INV-{key}-00001");
        let request = mapped(
            time,
            "marking.Invoice",
            key,
            &[("number", &number), ("tenant", key)],
            &json!({"tenant":{"markings":marks}}),
        );
        store.commit(&request).expect("mapped identity");
        assert_union(&store, "marking.Invoice", key, marks, &[1]);
    }
}
