#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::too_many_lines,
    missing_docs,
    reason = "integration-test assertions"
)]

//! Reopened cells prove each creation against the definition set its commit pins.

use super::builders::{install_input, put_row};
use norn_cell::test_door::{
    BatchBudgets, BatchFallbacks, BatchStatements, RECORD_READ_EVIDENCE_BYTES, TestCommit as _,
    with_batch_budgets, with_batch_budgets_charged,
};
use std::{collections::BTreeMap, path::Path};

use norn_cell::{
    CellError, CellStore, CommitBatch, InstalledDefinitionInput, MAIN_WORLD, Model, RestoreError,
    StoreOptions,
};
use norn_ir::{ObjectTypeDef, RuntimeValue as Value};
use norn_testkit::hegel::{Hegel, Settings, generators as gs};
use serde_json::json;

const ITEM: &str = "install.Item";
const SCOPE: &str = "org_demo/dev";

fn open(path: &Path, model: Model) -> CellStore {
    CellStore::open(path, model, StoreOptions::default()).expect("store")
}

fn install(store: &mut CellStore, model: &Model, set: &str, at: u64, previous: u64) {
    store
        .install_definitions(model.clone(), input(set, at), Some(previous), SCOPE)
        .expect("install definitions");
}

fn seeded(path: &Path, model: &Model, set: &str, at: u64) -> CellStore {
    let mut store = open(path, model.clone());
    store.bind("scope", SCOPE).expect("bind");
    install(&mut store, model, set, at, 0);
    store
}

fn item_row(read: &norn_cell::StoreReader<'_>, key: &str) -> norn_cell::ObjectRecord {
    read.object(MAIN_WORLD, ITEM, key)
        .expect("read")
        .expect("row")
}

fn assert_tampered(store: CellStore, path: &Path, model: Model, sql: &str) {
    assert_proven(&store, sql);
    drop(store);
    edit_rows(path, sql);
    let reopened = open(path, model);
    let result = reopened.read().observation_findings(MAIN_WORLD, ITEM, "a");
    assert!(
        matches!(result, Err(CellError::UnprovenCorrection)),
        "{sql}: {result:?}"
    );
}

fn assert_unproven<T: std::fmt::Debug>(result: Result<T, CellError>, label: &str, read: &str) {
    assert!(
        result.is_err_and(|err| matches!(err, CellError::UnprovenCorrection)),
        "{label}: {read}"
    );
}

fn assert_unproven_item(
    read: &norn_cell::StoreReader<'_>,
    row: &norn_cell::ObjectRecord,
    label: &str,
) {
    let key = &row.id;
    assert_unproven(
        read.observation_findings(MAIN_WORLD, ITEM, key),
        label,
        "findings",
    );
    assert_unproven(
        read.observation_is_quarantined(MAIN_WORLD, row),
        label,
        "quarantine",
    );
    assert_unproven(
        read.authoritative_object(MAIN_WORLD, ITEM, key),
        label,
        "authoritative object",
    );
}

fn assert_proven(store: &CellStore, context: &str) {
    assert_eq!(
        store
            .read()
            .observation_findings(MAIN_WORLD, ITEM, "a")
            .expect("proven"),
        [],
        "{context}"
    );
}

fn item(extra: &[serde_json::Value]) -> serde_json::Value {
    let mut properties = vec![
        json!({ "id": "code", "type": { "kind": "text" } }),
        json!({ "id": "note", "type": { "kind": "text" }, "constraints": { "nullable": true } }),
        json!({ "id": "tier", "type": { "kind": "text" }, "default": "standard" }),
    ];
    properties.extend(extra.iter().cloned());
    json!({ "name": "install.Item", "properties": properties })
}

fn entity(definition: &serde_json::Value) -> serde_json::Value {
    json!({
        "irVersion": "0.1", "artifactId": "install.Item.entity", "kind": "entity", "namespace": "install", "name": "Item", "version": "0.1.0", "lifecycle": "draft",
        "scope": { "orgId": "org_demo", "environmentId": "dev" }, "dependencies": [],
        "provenance": { "source": "authoring_sdk", "sourcePath": "test" },
        "payload": { "entityVersion": "2.0", "objectType": definition }
    })
}

fn definitions(definition: &serde_json::Value) -> (Model, String) {
    let typed: ObjectTypeDef = serde_json::from_value(definition.clone()).expect("typed");
    let model = Model::from_definitions(&[typed], &[]).expect("model");
    let artifacts = json!([entity(definition)]);
    let canonical = Value::from_json(artifacts)
        .expect("exact")
        .canonical_json()
        .expect("canonical");
    (model, String::from_utf8(canonical).expect("utf8"))
}

fn input(canonical_set: &str, at: u64) -> InstalledDefinitionInput {
    install_input(
        canonical_set.to_owned(),
        "a".repeat(64),
        json!({ "added": [], "removed": [], "changed": [], "narrowing": [] }),
        at,
    )
}

/// The writer fills omitted members, so the stored snapshot differs from the payload.
fn creation(key: &str, at: u64, note: Option<&str>) -> CommitBatch {
    let mut fields = serde_json::Map::from_iter([("code".into(), json!(key))]);
    if let Some(note) = note {
        fields.insert("note".into(), json!(note));
    }
    let values = fields
        .iter()
        .map(|(key, value)| (key.clone(), event(value)))
        .collect();
    CommitBatch {
        world: MAIN_WORLD.to_owned(),
        scope: SCOPE.to_owned(),
        logical_time: at,
        events: vec![event(&json!({
            "op": "created", "key": {"objectType": ITEM, "key": key}, "values": fields
        }))],
        writes: vec![put_row(ITEM, key, values)],
        ..CommitBatch::default()
    }
}

/// Edit every stored item row outside the cell: `set` is a SQL assignment.
fn edit_rows(path: &Path, set: &str) {
    use norn_cell::engine::{NativeEngine, SqlEngine as _};
    let engine = NativeEngine::open(path, StoreOptions::default()).expect("engine");
    let table: String = engine
        .query_row(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND sql LIKE '%\"p:code\"%'",
            &[],
            |row| row.get(0),
        )
        .expect("the item table");
    engine
        .execute_batch(&format!("UPDATE \"{table}\" SET {set}"))
        .expect("edited");
}

/// Lost, added, and newly introduced values all require proof.
#[test]
fn a_row_edited_outside_the_cell_is_an_unproven_correction() {
    let (first, first_set) = definitions(&item(&[]));
    let (second, second_set) = definitions(&item(&[nullable("remark", None)]));
    for (noted, set, grown) in [
        (true, "\"p:note\" = NULL", false),
        (false, "\"p:note\" = \"p:code\"", false),
        (false, "\"p:remark\" = \"p:code\"", true),
    ] {
        let directory = tempfile::tempdir().expect("directory");
        let path = directory.path().join("cell.sqlite");
        let mut store = seeded(&path, &first, &first_set, 10);
        store
            .commit(&creation("a", 15, noted.then_some("foo")))
            .expect("created");
        let served = if grown {
            install(&mut store, &second, &second_set, 20, 1);
            second.clone()
        } else {
            first.clone()
        };
        assert_tampered(store, &path, served, set);
    }
}

fn nullable(id: &str, default: Option<&str>) -> serde_json::Value {
    let mut field = json!({"id": id, "type": {"kind": "text"}, "constraints": {"nullable": true}});
    if let Some(value) = default {
        field["default"] = json!(value);
    }
    field
}

/// Defaults materialize on rows that predate the install.
fn defaulted(grade: &str) -> [serde_json::Value; 2] {
    [
        json!({ "id": "grade", "type": { "kind": "text" }, "default": grade }),
        json!({ "id": "weight", "type": { "kind": "integer" }, "default": "3" }),
    ]
}

#[test]
fn migrated_rows_remain_proven_under_their_writing_contract() {
    let profiles = [
        vec![json!({ "id":"started_on", "type":{"kind":"text"}, "default":"1970-01-01" })],
        vec![json!({ "id":"remark", "type":{"kind":"text"}, "constraints":{"nullable":true} })],
        defaulted("standard").to_vec(),
    ];
    let expected = [
        vec![("started_on", Value::from("1970-01-01"))],
        vec![("remark", Value::Null)],
        vec![
            ("grade", Value::from("standard")),
            ("weight", Value::from(3_i64)),
        ],
    ];
    for (profile, values) in profiles.into_iter().zip(expected) {
        let directory = tempfile::tempdir().expect("directory");
        let path = directory.path().join("cell.sqlite");
        let (first, first_set) = definitions(&item(&[]));
        let (second, second_set) = definitions(&item(&profile));
        assert_ne!(first.model_hash(), second.model_hash());
        let mut store = seeded(&path, &first, &first_set, 10);
        store
            .commit(&creation("a", 15, None))
            .expect("create under initial definitions");
        install(&mut store, &second, &second_set, 20, 1);
        store
            .commit(&creation("b", 25, None))
            .expect("create under expanded definitions");
        assert_proven_migrated_rows(&store, &values);
        let mut active = second;
        if values.iter().any(|(id, _)| *id == "grade") {
            let (next, set) = definitions(&item(&defaulted("premium")));
            install(&mut store, &next, &set, 30, 2);
            assert_proven_migrated_rows(&store, &values);
            active = next;
        }
        drop(store);
        let reopened = open(&path, active);
        assert_proven_migrated_rows(&reopened, &values);
    }
}

fn assert_proven_migrated_rows(store: &CellStore, values: &[(&str, Value)]) {
    let read = store.read();
    for key in ["a", "b"] {
        let row = item_row(&read, key);
        for (property, expected) in values {
            assert_eq!(
                row.values.get(*property),
                Some(expected),
                "{key}.{property}"
            );
        }
        assert_eq!(
            read.observation_findings(MAIN_WORLD, ITEM, key)
                .expect("proven row"),
            []
        );
        assert!(
            !read
                .observation_is_quarantined(MAIN_WORLD, &row)
                .expect("quarantine")
        );
        assert!(
            read.authoritative_object(MAIN_WORLD, ITEM, key)
                .expect("authoritative read")
                .is_some()
        );
    }
    let creates = read
        .ledger(0)
        .expect("ledger")
        .into_iter()
        .filter(|entry| entry.event.get("op").and_then(Value::as_str) == Some("created"))
        .collect::<Vec<_>>();
    assert_eq!(creates.len(), 2);
    for entry in creates {
        assert!(
            read.verified_history_event(&entry)
                .expect("proof")
                .is_some()
        );
    }
}

/// Changing a default cannot prove edits to old rows.
#[test]
fn an_installed_default_does_not_prove_an_edited_row() {
    let (first, first_set) = definitions(&item(&[]));
    let (second, second_set) = definitions(&item(&defaulted("standard")));
    let (third, third_set) = definitions(&item(&defaulted("premium")));
    for (set, changed_default) in [
        ("\"p:grade\" = 'forged'", false),
        ("\"p:weight\" = 4", false),
        ("\"p:grade\" = 'forged'", true),
        ("\"p:code\" = 'forged'", false),
        ("\"p:tier\" = 'forged'", true),
        ("\"p:note\" = NULL", false),
        ("\"p:note\" = 'forged'", true),
    ] {
        let directory = tempfile::tempdir().expect("directory");
        let path = directory.path().join("cell.sqlite");
        let mut store = seeded(&path, &first, &first_set, 10);
        store
            .commit(&creation("a", 15, Some("foo")))
            .expect("created");
        install(&mut store, &second, &second_set, 20, 1);
        let served = if changed_default {
            install(&mut store, &third, &third_set, 30, 2);
            third.clone()
        } else {
            second.clone()
        };
        assert_tampered(store, &path, served, set);
    }
}
/// A later default cannot replace the value materialized by an earlier install.
#[test]
fn a_v1_row_tampered_to_another_installed_value_is_unproven() {
    let cases = [
        (
            "v2 default tampered to v3 default",
            vec![
                defaulted("standard").to_vec(),
                defaulted("premium").to_vec(),
            ],
            "grade",
            None,
            "\"p:grade\" = 'premium'",
            None,
        ),
        (
            "nullable with default tampered to null",
            vec![vec![nullable("grade", Some("standard"))]],
            "grade",
            Some(Value::from("standard")),
            "\"p:grade\" = NULL",
            Some(Value::Null),
        ),
        (
            "nullable without default tampered to v3 default",
            vec![
                vec![nullable("remark", None)],
                vec![nullable("remark", Some("premium"))],
            ],
            "remark",
            Some(Value::Null),
            "\"p:remark\" = 'premium'",
            Some(Value::from("premium")),
        ),
    ];
    for (label, installs, field, materialized, tamper, tampered) in cases {
        let directory = tempfile::tempdir().expect("directory");
        let path = directory.path().join("cell.sqlite");
        let (first, first_set) = definitions(&item(&[]));
        let later: Vec<(Model, String)> = installs
            .iter()
            .map(|extra| definitions(&item(extra)))
            .collect();

        let mut store = seeded(&path, &first, &first_set, 10);
        store.commit(&creation("a", 15, None)).expect("created");
        let mut last = None;
        for ((model, set), (at, version)) in later.into_iter().zip([(20, 1), (30, 2)]) {
            store
                .install_definitions(model.clone(), input(&set, at), Some(version), SCOPE)
                .unwrap_or_else(|error| panic!("{label}: install {version}: {error:?}"));
            last = Some(model);
        }
        let last = last.expect("at least one later install");
        if let Some(materialized) = &materialized {
            let row = item_row(&store.read(), "a");
            assert_eq!(row.values.get(field), Some(materialized), "{label}");
        }
        assert_proven(&store, label);
        drop(store);

        edit_rows(&path, tamper);
        let reopened = open(&path, last);
        let read = reopened.read();
        let row = item_row(&read, "a");
        if let Some(tampered) = &tampered {
            assert_eq!(row.values.get(field), Some(tampered), "{label}");
        }
        assert_unproven_item(&read, &row, label);
    }
}

/// Build a model + canonical artifact set carrying `definition` and one
/// always-enforced integrity law over `install.Item`.
fn definitions_with_law(
    definition: &serde_json::Value,
    law_id: &str,
    expression: &str,
) -> (Model, String) {
    let typed: ObjectTypeDef = serde_json::from_value(definition.clone()).expect("typed");
    let artifact_id = format!("install.{law_id}.law");
    let law_payload = json!({
        "lawVersion": "0.1",
        "id": law_id,
        "owner": "install.controls",
        "severity": "error",
        "rationale": "Observation integrity law",
        "provenance": { "source": "authoring_sdk" },
        "subject": "install.Item",
        "scope": {
            "root": { "kind": "entity", "id": "install.Item" },
            "objectTypes": ["install.Item"]
        },
        "modality": { "kind": "always" },
        "response": { "kind": "predicate", "expression": expression }
    });
    let artifacts: Vec<norn_ir::ArtifactEnvelope> = serde_json::from_value(json!([
        entity(definition),
        {
            "irVersion": "0.1",
            "artifactId": artifact_id,
            "kind": "law",
            "namespace": "install",
            "name": law_id,
            "version": "0.1.0",
            "lifecycle": "draft",
            "scope": { "orgId": "org_demo", "environmentId": "dev" },
            "dependencies": [
                { "artifactId": "install.Item.entity", "kind": "entity", "version": "0.1.0", "required": true }
            ],
            "provenance": { "source": "authoring_sdk" },
            "payload": law_payload
        }
    ]))
    .expect("artifacts");
    let model = Model::from_definitions(&[typed], &[])
        .expect("model")
        .with_governing_laws(&artifacts)
        .expect("governing laws");
    let canonical = String::from_utf8(
        norn_ir::canonical::canonical_json_of(&artifacts).expect("canonical set"),
    )
    .expect("utf8");
    (model, canonical)
}

/// Capture one real observed `install.Item` through `SqliteCell` +
/// `commit_observed_snapshot`, emitting an authentic quarantining finding when
/// the observation breaks the active governing law.
fn capture_observed_item(cell: &mut ItemCell, delivery: &str, key: &str, code: &str) {
    use norn_kernel::snapshot_observe::{ObservedSnapshot, commit_observed_snapshot};
    use norn_kernel::{
        CellHost as _, DecisionTurn, FactKey, ObservationId, Observed, Provenance, TypeCatalog,
        World, load_slice,
    };
    let values = BTreeMap::from([("code".to_owned(), Value::from(code))]);
    let provenance: norn_ir::InstanceProvenance = serde_json::from_value(json!({
        "source": { "system": "synthetic-source", "record": format!("Item/{key}") },
        "mappingVersion": "synthetic.items@1",
        "recordedAt": "2026-11-01T10:01:00Z",
        "sourceFields": ["code"]
    }))
    .expect("source provenance");
    let observed = Observed {
        id: ObservationId(delivery.to_owned()),
        provenance: Provenance {
            source: "synthetic-source".into(),
            source_id: format!("Item/{key}"),
            observed_at: cell.now(),
            mapping_version: "synthetic.items@1".into(),
        },
        input: BTreeMap::from([
            ("values".into(), Value::Object(values.clone())),
            (
                "provenance".into(),
                norn_ir::runtime::encode(&provenance).expect("provenance"),
            ),
        ]),
    };
    assert!(cell.inject(&observed).expect("capture"));
    let pending = cell.observe().expect("observe").expect("pending");
    let model = cell.store().model().clone();
    let catalog = TypeCatalog::new(model.object_types()).with_governing_laws(model.law_artifacts());
    let fact_key = FactKey::new("install.Item", key);
    let slice = load_slice(cell, [fact_key.clone()]).expect("slice");
    let turn = DecisionTurn {
        id: delivery.into(),
        now: cell.now(),
        world: World::Main,
        consumes: Some(pending.consumed()),
    };
    let snapshot = ObservedSnapshot {
        key: &fact_key,
        values: &values,
        lifecycles: &[],
        provenance: &provenance,
    };
    commit_observed_snapshot(cell, &catalog, &slice, &turn, snapshot)
        .expect("observed snapshot captured with finding");
}

/// Edits to migrated columns cannot clear quarantine.
#[test]
fn a_quarantined_observation_cannot_escape_quarantine_via_migrated_column_edits() {
    let cases: [(&str, serde_json::Value, Option<serde_json::Value>, &str); 3] = [
        (
            "v2 default tampered to v3 default",
            item(&defaulted("standard")),
            Some(item(&defaulted("premium"))),
            "\"p:grade\" = 'premium'",
        ),
        (
            "nullable-with-default tampered to NULL",
            item(&[nullable("grade", Some("standard"))]),
            None,
            "\"p:grade\" = NULL",
        ),
        (
            "nullable-without-default tampered from NULL to v3-added default",
            item(&[nullable("remark", None)]),
            Some(item(&[nullable("remark", Some("premium"))])),
            "\"p:remark\" = 'premium'",
        ),
    ];

    for (label, v2_def, v3_def, tamper_sql) in cases {
        let directory = tempfile::tempdir().expect("directory");
        let path = directory.path().join("cell.sqlite");
        let (first, first_set) = definitions_with_law(&item(&[]), "code_ok", "self.code == \"ok\"");
        let (second, second_set) = definitions_with_law(&v2_def, "code_ok", "self.code == \"ok\"");

        let store = seeded(&path, &first, &first_set, 10);
        let mut cell = norn_cell::SqliteCell::new(store, SCOPE, |_| BTreeMap::new()).expect("cell");
        capture_observed_item(&mut cell, "obs-1", "a", "bad");

        assert!(
            cell.store()
                .read()
                .authoritative_object(MAIN_WORLD, ITEM, "a")
                .expect("authoritative")
                .is_none(),
            "{label}: v1 observation should be quarantined"
        );

        cell.install_definitions(second.clone(), input(&second_set, 20), Some(1))
            .expect("v2 installs over quarantined v1 observation");

        let served = if let Some(v3_def) = v3_def {
            let (third, third_set) =
                definitions_with_law(&v3_def, "code_ok", "self.code == \"ok\"");
            cell.install_definitions(third.clone(), input(&third_set, 30), Some(2))
                .expect("v3 installs over quarantined v1 observation");
            third
        } else {
            second
        };

        {
            let read = cell.store().read();
            let row = item_row(&read, "a");
            assert_eq!(
                read.observations_quarantined_batch(MAIN_WORLD, &[&row])
                    .expect("batch quarantine before tamper"),
                vec![true],
                "{label}: the batch must evaluate the retained ancestor finding"
            );
            let findings = read
                .observation_findings(MAIN_WORLD, ITEM, "a")
                .expect("findings before tamper");
            assert_eq!(findings.len(), 1, "{label}: {findings:?}");
            assert_eq!(findings[0].status, norn_ir::DataQualityFindingStatus::Open);
            assert!(
                read.observation_is_quarantined(MAIN_WORLD, &row)
                    .expect("quarantined before tamper"),
                "{label}: row should be quarantined before tamper"
            );
            assert!(
                read.authoritative_object(MAIN_WORLD, ITEM, "a")
                    .expect("authoritative")
                    .is_none(),
                "{label}: quarantined row must be excluded from authoritative reads"
            );
        }
        drop(cell);

        edit_rows(&path, tamper_sql);
        let reopened = open(&path, served);
        let read = reopened.read();
        let row = item_row(&read, "a");
        assert_unproven(
            read.observations_quarantined_batch(MAIN_WORLD, &[&row]),
            label,
            "batch",
        );
        assert_unproven_item(&read, &row, label);
    }
}

#[derive(Debug, Clone)]
enum Step {
    /// Create `key`, its payload naming only `code` or every member.
    Create { key: u8, partial: bool },
    /// Change `code` of `key`; its payload is the record as read.
    Modify { key: u8 },
    /// Install the next model: one more member with a default.
    Install,
    /// Drop the store and open the file again.
    Reopen,
}

/// The model after `installs` migrations: `extra1`..`extraN`, each defaulted.
fn migrated(installs: usize) -> (Model, String) {
    let extra = (1..=installs)
        .map(|n| json!({ "id": format!("extra{n}"), "type": { "kind": "text" }, "default": format!("d{n}") }))
        .collect::<Vec<_>>();
    definitions(&item(&extra))
}

fn event(value: &serde_json::Value) -> Value {
    Value::from_json(value.clone()).expect("event")
}

/// Every admitted history remains provable under the model that wrote each event.
#[test]
fn interleaved_writes_and_installs_remain_provable_across_reopen() {
    let choices = (0..4)
        .flat_map(|key| {
            [
                Step::Create {
                    key,
                    partial: false,
                },
                Step::Create { key, partial: true },
                Step::Modify { key },
            ]
        })
        .chain([Step::Install, Step::Reopen])
        .collect::<Vec<_>>();
    Hegel::new(|tc| {
        let steps = tc.draw(
            gs::vecs(gs::sampled_from(choices.as_slice()))
                .min_size(1)
                .max_size(23),
        );
        assert_interleaved_history(steps);
    })
    .settings(
        Settings::new()
            .test_cases(48)
            .derandomize(true)
            .database(None),
    )
    .run();
}

fn assert_interleaved_history(steps: Vec<Step>) {
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("cell.sqlite");
    let mut installs = 1_usize;
    let (model, set) = migrated(0);
    let mut store = seeded(&path, &model, &set, 1);
    let mut clock = 10_u64;
    for step in steps {
        clock += 10;
        match step {
            Step::Create { key, partial } => {
                let key = format!("k{key}");
                if store
                    .read()
                    .object(MAIN_WORLD, ITEM, &key)
                    .expect("read")
                    .is_some()
                {
                    continue;
                }
                let mut values = serde_json::Map::from_iter([("code".to_owned(), json!(key))]);
                if !partial {
                    values.insert("note".to_owned(), serde_json::Value::Null);
                    values.insert("tier".to_owned(), json!("standard"));
                    for n in 1..installs {
                        values.insert(format!("extra{n}"), json!(format!("d{n}")));
                    }
                }
                let mut batch = creation(&key, clock, None);
                batch.events = vec![event(&json!({ "op": "created",
                    "key": { "objectType": "install.Item", "key": key }, "values": values }))];
                store.commit(&batch).expect("an admitted creation");
            }
            Step::Modify { key } => {
                let key = format!("k{key}");
                let Some(record) = store.read().object(MAIN_WORLD, ITEM, &key).expect("read")
                else {
                    continue;
                };
                let code = format!("{key}-{clock}");
                let before = record.values.clone();
                let mut after = before.clone();
                after.insert("code".to_owned(), Value::from(code.as_str()));
                let mut batch = creation(&key, clock, None);
                batch.writes = vec![put_row(
                    "install.Item",
                    key.clone(),
                    BTreeMap::from([("code".to_owned(), Value::from(code.as_str()))]),
                )];
                let mut modified = event(&json!({ "op": "modified",
                    "key": { "objectType": "install.Item", "key": key },
                    "beforeVersion": record.version, "afterVersion": record.version + 1,
                    "changedProperties": ["code"] }));
                let fields = modified.as_object_mut().expect("event object");
                fields.insert("before".to_owned(), Value::Object(before));
                fields.insert("after".to_owned(), Value::Object(after));
                batch.events = vec![modified];
                store.commit(&batch).expect("an admitted modification");
            }
            Step::Install => {
                let (model, set) = migrated(installs);
                store
                    .install_definitions(
                        model,
                        input(&set, clock),
                        Some(u64::try_from(installs).expect("small")),
                        SCOPE,
                    )
                    .expect("an admitted install");
                installs += 1;
            }
            Step::Reopen => {
                drop(store);
                store = open(&path, migrated(installs - 1).0);
            }
        }
    }
    drop(store);
    let store = open(&path, migrated(installs - 1).0);
    let read = store.read();
    for entry in read.ledger(0).expect("ledger") {
        if matches!(
            entry.event.get("op").and_then(Value::as_str),
            Some("created" | "modified")
        ) {
            assert!(
                read.verified_history_event(&entry)
                    .expect("proof")
                    .is_some(),
                "{:?}",
                entry.event
            );
        }
    }
}

/// Diagnosis and restore preserve the proven prefix across corruption and truncated logs.
#[tokio::test]
async fn a_refused_cell_is_diagnosed_and_restored_to_its_proven_prefix() {
    for damage in [
        "snapshot",
        "journal",
        "receipt",
        "altered-receipt",
        "ledger-tail",
        "altered-event",
        "all-logs",
    ] {
        refused_cell_restores(damage).await;
    }
}

async fn refused_cell_restores(damage: &str) {
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("cell.sqlite");
    let (model, set) = migrated(0);
    let mut store = seeded(&path, &model, &set, 10);
    for (n, key) in ["a", "b", "c"].into_iter().enumerate() {
        store
            .commit(&creation(key, 20 + u64::try_from(n).expect("small"), None))
            .expect("created");
    }
    drop(store);
    let raw = rusqlite::Connection::open(&path).expect("operator seam");
    let residue: String = raw
        .query_row(
            "SELECT record FROM _norn_export_journal WHERE commit_seq = 4",
            [],
            |row| row.get(0),
        )
        .expect("journal row");
    assert!(residue.starts_with("norn.cell.export-residue/1:"));
    if damage == "snapshot" {
        raw.execute(
            "UPDATE _norn_fact_values SET hash = ?1 WHERE commit_seq = 4",
            [&"0".repeat(64)],
        )
        .expect("tamper");
    } else if damage == "journal" {
        raw.execute("DELETE FROM _norn_export_journal WHERE commit_seq = 4", [])
            .expect("tamper");
    } else if damage == "receipt" {
        raw.execute("DELETE FROM _norn_receipt WHERE commit_seq = 4", [])
            .expect("tamper");
    } else if damage == "altered-receipt" {
        raw.execute(
            "UPDATE _norn_receipt SET receipt = replace(receipt, '\"logicalTime\":22', '\"logicalTime\":23') WHERE commit_seq = 4",
            [],
        )
        .expect("tamper");
    } else if damage == "ledger-tail" {
        raw.execute("DELETE FROM _norn_ledger WHERE commit_seq = 4", [])
            .expect("tamper");
    } else if damage == "altered-event" {
        raw.execute(
            "UPDATE _norn_ledger SET event = replace(event, '\"c\"', '\"z\"') WHERE commit_seq = 4",
            [],
        )
        .expect("tamper");
    } else {
        for table in ["_norn_receipt", "_norn_ledger", "_norn_export_journal"] {
            raw.execute(&format!("DELETE FROM {table} WHERE commit_seq = 4"), [])
                .expect("tamper");
        }
    }
    drop(raw);
    if damage == "snapshot" {
        assert!(CellStore::open(&path, model.clone(), StoreOptions::default()).is_err());
    }
    let before = std::fs::read(&path).expect("source bytes");

    let diagnosis = CellStore::diagnose_history(&path).expect("diagnosis");
    assert_eq!(diagnosis.head_commit, 4, "{damage}");
    assert_eq!(diagnosis.proven_through, 3, "{damage}");
    if matches!(damage, "receipt" | "altered-receipt" | "altered-event") {
        assert_eq!(diagnosis.journal_commits, 3);
        let unproven = diagnosis
            .first_unproven
            .as_ref()
            .expect("the refused entry");
        assert_eq!(
            (unproven.commit_seq, unproven.op.as_deref()),
            (4, Some("created"))
        );
    } else if matches!(damage, "journal" | "ledger-tail" | "all-logs") {
        assert_eq!(diagnosis.journal_commits, 3);
        assert_eq!(diagnosis.first_unproven, None);
    } else {
        assert_eq!(diagnosis.journal_commits, 4);
        let unproven = diagnosis
            .first_unproven
            .as_ref()
            .expect("the refused entry");
        assert_eq!(
            (unproven.commit_seq, unproven.op.as_deref()),
            (4, Some("created"))
        );
    }

    let target = directory.path().join("restored.sqlite");
    let staging = directory.path().join("staging");
    for through in [None, Some(4), Some(2)] {
        let refused = CellStore::restore_proven_prefix(
            &path,
            &target,
            &staging,
            through,
            StoreOptions::default(),
        )
        .await;
        assert!(
            matches!(
                refused,
                Err(RestoreError::PrefixNotAcknowledged {
                    proven_through: 3,
                    head_commit: 4
                })
            ),
            "{through:?}: {refused:?}"
        );
    }
    assert!(!target.exists() && !staging.exists(), "{damage}");
    let restored = CellStore::restore_proven_prefix(
        &path,
        &target,
        &staging,
        Some(3),
        StoreOptions::default(),
    )
    .await
    .expect("restore");
    assert_eq!(restored.diagnosis, diagnosis);
    assert_eq!(restored.report.ledger_head.commits, 3);
    assert_eq!(
        std::fs::read(&path).expect("source bytes"),
        before,
        "the source is only read"
    );

    let reopened = open(&target, model);
    let read = reopened.read();
    for (key, present) in [("a", true), ("b", true), ("c", false)] {
        assert_eq!(
            read.object(MAIN_WORLD, ITEM, key).expect("read").is_some(),
            present,
            "{key}"
        );
    }
}

type ItemCell = norn_cell::SqliteCell<
    norn_kernel::ObservationEvent,
    BTreeMap<String, Value>,
    BTreeMap<String, Value>,
>;

/// Six observed items under `self.code == "ok"`: clean small ones, a small
/// quarantined one and quarantined ones whose snapshots are several KiB, each
/// written by its own commit and receipt.
fn quarantine_mix(path: &Path) -> ItemCell {
    let (model, set) = definitions_with_law(&item(&[]), "code_ok", "self.code == \"ok\"");
    let store = seeded(path, &model, &set, 10);
    let mut cell = norn_cell::SqliteCell::new(store, SCOPE, |_| BTreeMap::new()).expect("cell");
    let large = "x".repeat(4096);
    let larger = "y".repeat(8192);
    for (n, code) in ["ok", "bad", &large, "ok", &larger, "ok"]
        .into_iter()
        .enumerate()
    {
        capture_observed_item(&mut cell, &format!("obs-{n}"), &format!("k{n}"), code);
    }
    cell
}

/// The bytes a batched quarantine statement charges for a receipt row: every
/// returned column plus a row.
fn receipt_row_bytes() -> String {
    format!(
        "({} + octet_length(r.commit_seq) + octet_length(r.receipt)
        + octet_length(r.receipt_hash) + COALESCE(octet_length(r.world), 0)
        + COALESCE(octet_length(r.idempotency_key), 0)
        + COALESCE(octet_length(r.request_hash), 0))",
        norn_cell::test_door::EVIDENCE_ROW_BYTES
    )
}

/// The bytes a batched quarantine statement charges for a fact row at a
/// one-digit position: every returned column (position, snapshot, hash, commit
/// seq and the one-byte findings flag) plus a row.
fn fact_row_bytes() -> String {
    format!(
        "({} + 1 + 1 + octet_length(f.snapshot) + octet_length(f.hash)
        + octet_length(f.commit_seq))",
        norn_cell::test_door::EVIDENCE_ROW_BYTES
    )
}

/// The distinct charged sizes of (fact row + its receipt row) per fact
/// version, and of receipt rows: every threshold at which a batch read changes
/// its plan.
fn evidence_sizes(path: &Path) -> (Vec<usize>, Vec<usize>) {
    let raw = rusqlite::Connection::open(path).expect("size probe");
    let sizes = |sql: &str| -> Vec<usize> {
        let mut statement = raw.prepare(sql).expect("size query");
        statement
            .query_map([MAIN_WORLD], |row| row.get::<_, i64>(0))
            .expect("sizes")
            .map(|size| usize::try_from(size.expect("size")).expect("non-negative"))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect()
    };
    (
        sizes(&format!(
            "SELECT {} + {} FROM _norn_fact_values AS f JOIN _norn_receipt AS r USING (commit_seq)
             WHERE f.world = ?1",
            fact_row_bytes(),
            receipt_row_bytes()
        )),
        sizes(&format!(
            "SELECT {} FROM _norn_receipt AS r WHERE r.world = ?1",
            receipt_row_bytes()
        )),
    )
}

fn quarantine_batch(
    read: &norn_cell::StoreReader<'_>,
    rows: &[&norn_cell::ObjectRecord],
    budgets: BatchBudgets,
) -> (
    Result<Vec<bool>, CellError>,
    BatchFallbacks,
    BatchStatements,
) {
    with_batch_budgets_charged(budgets, || {
        read.observations_quarantined_batch(MAIN_WORLD, rows)
    })
}

fn evidence_budget(evidence_bytes: Option<usize>) -> BatchBudgets {
    BatchBudgets {
        evidence_bytes,
        ..BatchBudgets::default()
    }
}

/// Batch results match point reads across every evidence and receipt budget threshold.
#[test]
fn batched_quarantine_matches_point_reads_across_splits_and_receipt_fallbacks() {
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("cell.sqlite");
    let cell = quarantine_mix(&path);
    let read = cell.store().read();
    let listed = read.list(MAIN_WORLD, ITEM, 16).expect("rows");
    assert_eq!(listed.len(), 6);
    let rows: Vec<_> = listed.iter().chain(listed.iter().rev()).collect();
    let point: Vec<bool> = rows
        .iter()
        .map(|row| {
            read.observation_is_quarantined(MAIN_WORLD, row)
                .expect("point read")
        })
        .collect();
    assert_eq!(point.iter().filter(|held| **held).count(), 6, "{point:?}");
    let (evidence, receipts) = evidence_sizes(&path);
    let mut taken = BatchFallbacks::default();
    for evidence_bytes in [Some(0)]
        .into_iter()
        .chain(evidence.into_iter().map(Some))
        .chain([None])
    {
        for receipt_prefetch_bytes in [Some(0)]
            .into_iter()
            .chain(receipts.iter().copied().map(Some))
            .chain([None])
        {
            let budgets = BatchBudgets {
                evidence_bytes,
                receipt_prefetch_bytes,
            };
            let (batch, fallbacks, statements) = quarantine_batch(&read, &rows, budgets);
            assert_eq!(batch.expect("batch read"), point, "{budgets:?}");
            let budget = evidence_bytes.unwrap_or(RECORD_READ_EVIDENCE_BYTES);
            assert!(
                statements.max_bytes <= budget,
                "{budgets:?}: {statements:?}"
            );
            if evidence_bytes.is_none() && receipt_prefetch_bytes.is_none() {
                assert_eq!(fallbacks, BatchFallbacks::default(), "production budgets");
            }
            taken.deferred_records += fallbacks.deferred_records;
            taken.budget_point_reads += fallbacks.budget_point_reads;
            taken.receipt_point_reads += fallbacks.receipt_point_reads;
        }
    }
    assert!(
        taken.deferred_records > 0,
        "some budget must defer records: {taken:?}"
    );
    assert!(
        taken.budget_point_reads > 0,
        "some budget must point-read: {taken:?}"
    );
    assert!(
        taken.receipt_point_reads > 0,
        "some budget must skip a receipt: {taken:?}"
    );
}

/// Exact-fit and one-byte-short budgets select different batch paths.
#[test]
fn batched_quarantine_charges_snapshot_hash_and_receipt_bytes_exactly() {
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("cell.sqlite");
    let cell = quarantine_mix(&path);
    let read = cell.store().read();
    let listed = read.list(MAIN_WORLD, ITEM, 16).expect("rows");
    let clean: Vec<_> = listed
        .iter()
        .filter(|row| row.id == "k0" || row.id == "k3")
        .collect();
    assert_eq!(clean.len(), 2);
    let raw = rusqlite::Connection::open(&path).expect("size probe");
    let sizes = clean
        .iter()
        .map(|row| {
            let (fact, receipt): (i64, i64) = raw
                .query_row(
                    &format!(
                        "SELECT {}, {} FROM _norn_fact_values AS f
                         JOIN _norn_receipt AS r USING (commit_seq)
                         WHERE f.world = ?1 AND f.id = ?2 AND f.version = ?3",
                        fact_row_bytes(),
                        receipt_row_bytes()
                    ),
                    rusqlite::params![
                        MAIN_WORLD,
                        row.id,
                        i64::try_from(row.version).expect("version")
                    ],
                    |found| Ok((found.get(0)?, found.get(1)?)),
                )
                .expect("charged bytes");
            usize::try_from(fact + receipt).expect("non-negative")
        })
        .collect::<Vec<_>>();
    let point: Vec<bool> = clean
        .iter()
        .map(|row| {
            read.observation_is_quarantined(MAIN_WORLD, row)
                .expect("point read")
        })
        .collect();
    let deferred = BatchFallbacks {
        deferred_records: 1,
        ..BatchFallbacks::default()
    };
    let lone = BatchFallbacks {
        budget_point_reads: 1,
        ..BatchFallbacks::default()
    };
    for (rows, bytes, expected) in [
        (&clean[..1], sizes[0], BatchFallbacks::default()),
        (&clean[..1], sizes[0] - 1, lone),
        (&clean[..], sizes[0] + sizes[1], BatchFallbacks::default()),
        (&clean[..], sizes[0] + sizes[1] - 1, deferred),
    ] {
        let budgets = evidence_budget(Some(bytes));
        let (batch, fallbacks, statements) = quarantine_batch(&read, rows, budgets);
        assert_eq!(batch.expect("batch read"), &point[..rows.len()], "{bytes}");
        assert_eq!(fallbacks, expected, "{bytes} of {sizes:?}");
        if expected == BatchFallbacks::default() {
            assert_eq!(statements.max_bytes, bytes, "{statements:?}");
        }
        assert!(statements.max_bytes <= bytes, "{bytes}: {statements:?}");
    }
}

/// A missing or altered emitting receipt fails closed on every batch path.
#[test]
fn batched_quarantine_refuses_a_missing_or_altered_emitting_receipt() {
    let skipped = BatchFallbacks {
        receipt_point_reads: 1,
        ..BatchFallbacks::default()
    };
    let lone = BatchFallbacks {
        budget_point_reads: 1,
        ..BatchFallbacks::default()
    };
    let unproven: fn(&CellError) -> bool =
        |error| matches!(error, CellError::HistoricalValueUnproven(_));
    let corrupt: fn(&CellError) -> bool = |error| matches!(error, CellError::LedgerCorrupt { reason, .. } if reason.contains("receipt hash"));
    let damages = [
        (
            "DELETE FROM _norn_receipt WHERE commit_seq = ?1",
            skipped,
            unproven,
        ),
        (
            "UPDATE _norn_receipt SET receipt = replace(receipt, '\"logicalTime\":', '\"logicalTime\":1')
             WHERE commit_seq = ?1 AND instr(receipt, '\"logicalTime\":') > 0",
            BatchFallbacks::default(),
            corrupt,
        ),
    ];
    for (damage, production, refusal) in damages {
        let directory = tempfile::tempdir().expect("directory");
        let path = directory.path().join("cell.sqlite");
        let cell = quarantine_mix(&path);
        let raw = rusqlite::Connection::open(&path).expect("operator seam");
        let commit: i64 = raw
            .query_row(
                "SELECT commit_seq FROM _norn_fact_values WHERE world = ?1 AND id = 'k0'",
                [MAIN_WORLD],
                |row| row.get(0),
            )
            .expect("k0 commit");
        assert_eq!(
            raw.execute(damage, [commit]).expect("tamper"),
            1,
            "{damage}"
        );
        drop(raw);
        let read = cell.store().read();
        let listed = read.list(MAIN_WORLD, ITEM, 16).expect("rows");
        let rows: Vec<_> = listed.iter().collect();
        assert_eq!(rows[0].id, "k0");
        let refused = read
            .observation_is_quarantined(MAIN_WORLD, rows[0])
            .expect_err("the point read refuses");
        assert!(refusal(&refused), "{damage}: {refused:?}");
        for (budgets, path) in [
            (BatchBudgets::default(), production),
            (
                BatchBudgets {
                    evidence_bytes: None,
                    receipt_prefetch_bytes: Some(0),
                },
                skipped,
            ),
            (evidence_budget(Some(0)), lone),
        ] {
            let (batch, fallbacks) = with_batch_budgets(budgets, || {
                read.observations_quarantined_batch(MAIN_WORLD, &rows)
            });
            assert_eq!(fallbacks, path, "{damage} {budgets:?}");
            assert!(
                batch.as_ref().is_err_and(refusal),
                "{damage} {budgets:?}: {batch:?}"
            );
        }
    }
}

/// A large text value in an integer slot is charged and refused by every read path.
#[test]
fn batched_quarantine_charges_and_refuses_text_in_an_integer_column() {
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("cell.sqlite");
    let cell = quarantine_mix(&path);
    let read = cell.store().read();
    let listed = read.list(MAIN_WORLD, ITEM, 16).expect("rows");
    let rows: Vec<_> = listed.iter().filter(|row| row.id == "k0").collect();
    assert_eq!(rows.len(), 1);
    let (intact, fallbacks, statements) = quarantine_batch(&read, &rows, BatchBudgets::default());
    assert_eq!(intact.expect("intact batch read"), [false]);
    assert_eq!(fallbacks, BatchFallbacks::default());
    let intact_bytes = statements.max_bytes;
    let damage = "x".repeat(4 * intact_bytes + 4096);
    let raw = rusqlite::Connection::open(&path).expect("operator seam");
    assert_eq!(
        raw.execute(
            "UPDATE _norn_fact_values SET commit_seq = ?2 WHERE world = ?1 AND id = 'k0'",
            rusqlite::params![MAIN_WORLD, damage],
        )
        .expect("tamper"),
        1
    );
    let stored: String = raw
        .query_row(
            "SELECT typeof(commit_seq) FROM _norn_fact_values WHERE world = ?1 AND id = 'k0'",
            [MAIN_WORLD],
            |row| row.get(0),
        )
        .expect("stored type");
    assert_eq!(stored, "text");
    drop(raw);
    let read = cell.store().read();
    let refused = read
        .observation_is_quarantined(MAIN_WORLD, rows[0])
        .expect_err("the point read refuses");
    assert!(
        matches!(&refused, CellError::Engine(reason) if reason.contains("integer")),
        "{refused:?}"
    );
    let refused = format!("{refused:?}");
    let lone = BatchFallbacks {
        budget_point_reads: 1,
        ..BatchFallbacks::default()
    };
    for (evidence_bytes, taken) in [
        (None, BatchFallbacks::default()),
        (Some(intact_bytes), lone),
        (Some(0), lone),
    ] {
        let budgets = evidence_budget(evidence_bytes);
        let (batch, fallbacks, statements) = quarantine_batch(&read, &rows, budgets);
        assert_eq!(fallbacks, taken, "{budgets:?}");
        let budget = evidence_bytes.unwrap_or(RECORD_READ_EVIDENCE_BYTES);
        assert!(
            statements.max_bytes <= budget,
            "{budgets:?}: {statements:?}"
        );
        if evidence_bytes.is_some() {
            assert_eq!(statements.rows, 0, "{budgets:?}: {statements:?}");
        }
        let error = batch.expect_err("the batch read refuses");
        assert_eq!(format!("{error:?}"), refused, "{budgets:?}");
    }
}
