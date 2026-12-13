#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::too_many_lines,
    missing_docs,
    reason = "integration-test crate"
)]

use super::builders::{install_input, put_row, writes_batch};
use norn_cell::test_door::TestCommit as _;
use std::collections::BTreeMap;

use norn_cell::engine::NativeEngine;
use norn_cell::export::{ExportError, Exporter};
use norn_cell::{
    CommitBatch, DefinitionReadmission, HostStore, InstalledDefinitionInput, Model, RestoreError,
    StoreOptions,
};
use norn_ir::{ObjectTypeDef, RuntimeValue};
use serde_json::{Value, json};

const SCOPE: &str = "org_demo/dev";

fn definitions(note: bool) -> (Model, String) {
    definitions_with_fields(if note { &[("note", None)] } else { &[] })
}

fn definitions_with_fields(fields: &[(&str, Option<&str>)]) -> (Model, String) {
    let mut properties = vec![json!({ "id": "code", "type": { "kind": "text" } })];
    for (name, default) in fields {
        let mut property =
            json!({ "id": name, "type": { "kind": "text" }, "constraints": { "nullable": true } });
        if let Some(default) = default {
            property["default"] = json!(default);
        }
        properties.push(property);
    }
    let definition = json!({ "name": "install.Item", "properties": properties });
    let typed: ObjectTypeDef =
        serde_json::from_value(definition.clone()).expect("typed definition");
    let model = Model::from_definitions(&[typed], &[]).expect("model");
    let artifacts = json!([{
        "irVersion": "0.1", "artifactId": "install.Item.entity", "kind": "entity", "namespace": "install", "name": "Item", "version": "0.1.0", "lifecycle": "draft",
        "scope": { "orgId": "org_demo", "environmentId": "dev" }, "dependencies": [],
        "provenance": { "source": "authoring_sdk", "sourcePath": "test" },
        "payload": { "entityVersion": "2.0", "objectType": definition }
    }]);
    let canonical = String::from_utf8(
        RuntimeValue::from_json(artifacts)
            .expect("exact")
            .canonical_json()
            .expect("canonical"),
    )
    .expect("utf8");
    (model, canonical)
}

fn input(canonical_set: String, at: u64) -> InstalledDefinitionInput {
    install_input(
        canonical_set,
        "a".repeat(64),
        json!({ "added": [], "removed": [], "changed": [], "narrowing": [] }),
        at,
    )
}

fn rebuild_history(store: &HostStore) -> HostStore {
    let records = (1..=store.export_commit_count().expect("head"))
        .map(|seq| store.export_record(seq).expect("export").expect("record"))
        .collect::<Vec<_>>();
    let hash = records.last().expect("last record").hash().expect("hash");
    HostStore::rebuild_export_history(
        NativeEngine::open_in_memory().expect("replay engine"),
        &records,
        &hash,
    )
    .expect("rebuild authenticated history")
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(5))]
    #[test]
    fn modified_before_after_migration_uses_pinned_model_without_changing_commitments(code in "code-[a-z]{1,14}") {
        let (base, canonical) = definitions(false);
        let mut store = HostStore::open_in_memory(base.clone()).expect("store");
        store
            .install_definitions(base, input(canonical, 1), Some(0), SCOPE)
            .expect("base definitions");
        let write = |values| put_row("install.Item", "item", values);
        let batch = |logical_time, values, events| CommitBatch {
            world: "main".to_owned(),
            scope: SCOPE.to_owned(),
            logical_time,
            writes: vec![write(values)],
            events,
            ..CommitBatch::default()
        };
        store
            .commit(&batch(
                1,
                BTreeMap::from([("code".to_owned(), RuntimeValue::from(code.as_str()))]),
                vec![],
            ))
            .expect("original fact");
        let fields = [("note", None), ("defaulted", Some("declared"))];
        let (extended, canonical) = definitions_with_fields(&fields);
        store
            .install_definitions(extended, input(canonical, 2), Some(1), SCOPE)
            .expect("add nullable and defaulted fields");
        let (changed_default, canonical) =
            definitions_with_fields(&[("note", None), ("defaulted", Some("new default"))]);
        store
            .install_definitions(changed_default, input(canonical, 3), Some(2), SCOPE)
            .expect("changing a default preserves its materialized old values");
        let before = json!({"code":code.as_str(),"note":null,"defaulted":"declared"});
        let after = json!({"code":"b","note":"edited","defaulted":"declared"});
        let event = |before: serde_json::Value, after: serde_json::Value| {
            let changed = before
                .as_object()
                .expect("before")
                .keys()
                .chain(after.as_object().expect("after").keys())
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .filter(|property| {
                    before.as_object().expect("before").get(*property)
                        != after.as_object().expect("after").get(*property)
                })
                .collect::<Vec<_>>();
            RuntimeValue::from_json(json!({
                "op":"modified","key":{"objectType":"install.Item","key":"item"},
                "beforeVersion":1,"afterVersion":2,"before":before,"after":after,
                "changedProperties":changed,
            }))
            .expect("modified event")
        };
        let values = RuntimeValue::from_json(after.clone())
            .expect("after")
            .as_object()
            .expect("values")
            .clone();
        for (property, forged) in [
            ("code", json!("uncommitted")),
            ("note", json!("uncommitted")),
            ("defaulted", json!(null)),
            ("defaulted", json!("new default")),
            ("invented", json!(null)),
        ] {
            let mut forged_before = before.clone();
            forged_before[property] = forged;
            assert!(
                store
                    .commit(&batch(
                        3,
                        values.clone(),
                        vec![event(forged_before, after.clone())],
                    ))
                    .is_err(),
                "forged before property {property}"
            );
            assert_eq!(store.export_commit_count().expect("head"), 4);
        }
        let authentic = event(before.clone(), after);
        store
            .commit(&batch(3, values, vec![authentic.clone()]))
            .expect("schema-materialized before snapshot");
        let original = store
            .read()
            .object_at_version("main", "install.Item", "item", 1)
            .expect("immutable original")
            .expect("fact");
        assert_eq!(original.values.len(), 1);
        let current_before = RuntimeValue::from_json(before).expect("before");
        assert!(
            store
                .read()
                .verify_fact_snapshot(
                    "main",
                    "install.Item",
                    "item",
                    1,
                    current_before.as_object().expect("before values"),
                )
                .is_err(),
            "the exact snapshot contract must remain unchanged"
        );
        let (later, canonical) = definitions_with_fields(&[
            ("note", None),
            ("defaulted", Some("new default")),
            ("later", None),
        ]);
        store
            .install_definitions(later, input(canonical, 4), Some(3), SCOPE)
            .expect("later model");
        store
            .read()
            .verify_event_snapshots("main", &authentic)
            .expect("historical event uses its emitting model");
        rebuild_history(&store);
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(5))]
    #[test]
    fn modified_before_replays_schema_cycles_with_equal_endpoint_hashes(code in "code-[a-z]{1,14}") {
        let (model_a, canonical_a) = definitions_with_fields(&[("note", Some("declared"))]);
        let (model_b, canonical_b) = definitions(false);
        let original_hash = model_a.model_hash().to_owned();
        let mut store = HostStore::open_in_memory(model_a.clone()).expect("store");
        store
            .install_definitions(
                model_a.clone(),
                input(canonical_a.clone(), 1),
                Some(0),
                SCOPE,
            )
            .expect("install A");
        store
            .commit(&batch(1, json!({"code":code.as_str(),"note":null})))
            .expect("explicit null overrides the declared default");
        store
            .install_definitions(model_b, input(canonical_b, 2), Some(1), SCOPE)
            .expect("B may remove an all-null property");
        store
            .install_definitions(model_a, input(canonical_a, 3), Some(2), SCOPE)
            .expect("reinstall A and materialize its default");
        assert_eq!(store.read().model().model_hash(), original_hash);
        let current = store
            .read()
            .object("main", "install.Item", "one")
            .expect("current projection")
            .expect("fact");
        assert_eq!(
            current.version, 1,
            "schema changes do not advance fact versions"
        );
        assert_eq!(current.values["note"], RuntimeValue::from("declared"));
        let original = store
            .read()
            .object_at_version("main", "install.Item", "one", 1)
            .expect("immutable original")
            .expect("fact");
        assert_eq!(original.values["note"], RuntimeValue::Null);

        let after = json!({"code":"b","note":"declared"});
        let event = json!({
            "op":"modified","key":{"objectType":"install.Item","key":"one"},
            "beforeVersion":1,"afterVersion":2,
            "before":{"code":code.as_str(),"note":"declared"},"after":after,
            "changedProperties":["code"],
        });
        let mut forged = event.clone();
        forged["before"]["note"] = json!("uncommitted");
        forged["changedProperties"] = json!(["code", "note"]);
        let mut forged_batch = batch(3, after.clone());
        forged_batch.events = vec![RuntimeValue::from_json(forged).expect("forged event")];
        assert!(matches!(
            store.commit(&forged_batch),
            Err(norn_cell::CellError::HistoricalValueUnproven(_))
        ));
        assert_eq!(store.export_commit_count().expect("head"), 4);

        let authentic = RuntimeValue::from_json(event).expect("authentic event");
        let mut accepted = batch(3, after);
        accepted.events = vec![authentic.clone()];
        store.commit(&accepted).expect("A to B to A modification");
        store
            .read()
            .verify_event_snapshots("main", &authentic)
            .expect("equal endpoint model hashes still replay intermediate schemas");
        let rebuilt = rebuild_history(&store);
        rebuilt
            .read()
            .verify_event_snapshots("main", &authentic)
            .expect("replayed before proof");
        assert_eq!(
            rebuilt
                .read()
                .object("main", "install.Item", "one")
                .expect("rebuilt current")
                .expect("fact")
                .values["code"],
            RuntimeValue::from("b")
        );
    }
}

fn admission_receipt(checker_version: &str, expr_profile: &str) -> (String, String) {
    let value = RuntimeValue::from_json(json!({
        "format": "norn-checker/receipt@1",
        "checker": { "name": "norn-checker", "version": checker_version },
        "artifactSet": { "artifacts": [], "base": [], "sha256": "0".repeat(64) },
        "limitProfile": { "id": "norn.limits", "version": 1, "sha256": "0".repeat(64) },
        "exprProfile": expr_profile,
        "diagnostics": { "count": 0, "errors": 0, "sha256": "0".repeat(64) },
        "admitted": true
    }))
    .expect("receipt is exact JSON");
    let receipt = String::from_utf8(value.canonical_json().expect("receipt canonicalizes"))
        .expect("canonical receipt is UTF-8");
    let digest = norn_checker::admission_receipt_sha256(&receipt).expect("receipt hashes");
    (receipt, digest)
}

fn batch(time: u64, values: Value) -> CommitBatch {
    writes_batch(
        SCOPE.to_owned(),
        time,
        vec![put_row(
            "install.Item",
            "one",
            serde_json::from_value(values).expect("values"),
        )],
    )
}

#[test]
fn definition_journals_bind_the_installed_version_and_receipt() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    norn_testkit::check_property(
        &norn_testkit::Settings::new(file!()).cases(5),
        &(11u64..1000),
        |at| {
            runtime
                .block_on(readmission_export_restores_the_receipt_and_original_prefix_exactly(at));
            runtime.block_on(typed_install_tampering_version_jumps_and_untyped_schema_changes_fail_independent_verification(at));
            Ok(())
        },
    );
}

async fn readmission_export_restores_the_receipt_and_original_prefix_exactly(at: u64) {
    let directory = tempfile::tempdir().expect("directory");
    let (model, canonical) = definitions(false);
    let mut store = HostStore::open_in_memory(model.clone()).expect("store");
    store.bind("scope", SCOPE).expect("bind");

    let old_hash = "a".repeat(64);
    let mut first_input = input(canonical.clone(), 10);
    first_input.receipt_sha256 = old_hash.clone();
    let first = store
        .install_definitions(model.clone(), first_input, Some(0), SCOPE)
        .expect("legacy version");
    let (receipt, receipt_sha256) = admission_receipt("0.1.0", "norn-zen/6");
    let mut readmit_input = input(canonical, at);
    readmit_input.receipt_sha256 = receipt_sha256;
    readmit_input.admission_receipt = Some(receipt);
    readmit_input.readmission = Some(DefinitionReadmission {
        previous_receipt_sha256: old_hash,
        previous_checker_version: "0.1.0".to_owned(),
        previous_expr_profile: "norn-zen/4".to_owned(),
        checker_version: "0.1.0".to_owned(),
        expr_profile: "norn-zen/6".to_owned(),
        layout_migration: false,
    });
    let second = store
        .install_definitions(model.clone(), readmit_input, Some(first.version), SCOPE)
        .expect("readmission");
    let original: Vec<_> = (1..=2)
        .map(|seq| store.export_record(seq).expect("journal").expect("record"))
        .collect();
    let mut exporter = Exporter::local(&directory.path().join("export")).expect("exporter");
    for record in &original {
        exporter
            .append(record)
            .await
            .expect("publish verified record");
    }

    let target = directory.path().join("restored.sqlite");
    super::common::restore_with_source_identity(&mut exporter, &target, model.clone(), SCOPE)
        .await
        .expect("restore readmission");
    let restored = HostStore::open(&target, model, StoreOptions::default()).expect("reopen");
    assert_eq!(
        restored
            .read()
            .installed_definitions(None)
            .expect("active definitions"),
        Some(second)
    );
    for record in &original {
        assert_eq!(
            restored
                .export_record(record.receipt.body.commit_seq)
                .expect("restored journal"),
            Some(record.clone())
        );
    }
}

async fn typed_install_tampering_version_jumps_and_untyped_schema_changes_fail_independent_verification(
    at: u64,
) {
    let directory = tempfile::tempdir().expect("directory");
    let (v1, json1) = definitions(false);
    let (v2, json2) = definitions(true);
    let mut store = HostStore::open_in_memory(v1.clone()).expect("store");
    store.bind("scope", SCOPE).expect("bind");
    store
        .install_definitions(v1, input(json1, 10), Some(0), SCOPE)
        .expect("v1");
    store
        .install_definitions(v2.clone(), input(json2, at), Some(1), SCOPE)
        .expect("v2");
    let first = store.export_record(1).expect("record").expect("first");
    let second = store.export_record(2).expect("record").expect("second");
    let mut exporter = Exporter::local(&directory.path().join("export")).expect("exporter");
    exporter.append(&first).await.expect("first");
    type Tamper = fn(&mut norn_cell::export::ExportRecord, &Model);
    let cases: [(&str, bool, Tamper); 5] = [
        (
            "receipt cannot advance definitions without typed state",
            false,
            |rec, _| rec.definition_install = None,
        ),
        ("version jump", true, |rec, _| {
            rec.definition_install
                .as_mut()
                .expect("typed")
                .installed
                .version = 3;
        }),
        (
            "canonical set text is independently validated",
            false,
            |rec, _| {
                rec.definition_install
                    .as_mut()
                    .expect("typed")
                    .installed
                    .canonical_set = "[{}] ".to_owned();
            },
        ),
        (
            "same DDL cannot conceal changed default semantics",
            false,
            |rec, _| {
                let install = rec.definition_install.as_mut().expect("typed");
                let mut snapshot = serde_json::to_value(&install.model).expect("snapshot");
                snapshot["objectTypes"][0]["properties"][0]["default"] =
                    json!("different semantics");
                install.model = serde_json::from_value(snapshot).expect("typed snapshot");
            },
        ),
        ("initial model is genesis-only", false, |rec, model| {
            rec.initial_model =
                norn_cell::export::ExportInitialModel::Snapshot(model.definitions_snapshot());
        }),
    ];
    for (label, expect_invalid, tamper) in cases {
        let mut changed = second.clone();
        tamper(&mut changed, &v2);
        let result = exporter.append(&changed).await;
        if expect_invalid {
            assert!(matches!(result, Err(ExportError::Invalid(_))), "{label}");
        } else {
            assert!(result.is_err(), "{label}");
        }
    }
    exporter
        .append(&second)
        .await
        .expect("unchanged typed install");
    let target = directory.path().join("wrong-model.sqlite");
    assert!(matches!(
        super::common::restore_with_source_identity(
            &mut exporter,
            &target,
            definitions(false).0,
            SCOPE
        )
        .await,
        Err(RestoreError::ModelMismatch)
    ));
    assert!(!target.exists());
}
