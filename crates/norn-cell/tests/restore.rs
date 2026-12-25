#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test assertions"
)]

use super::builders::{add_link, delete_row, install_input, put_row, writes_batch};
use super::common::{export_all, with_gap};
use crate::hegel_support::{TestCase, cases, draw};
use norn_cell::test_door::{
    TestCommit as _, with_earlier_deletion_types, with_earlier_install_checks,
};
use std::collections::BTreeMap;

use norn_cell::export::{
    ExportError, ExportManifest, ExportRecord, Exporter, MANIFEST_PATH, object_path,
};
use norn_cell::{
    CellError, CommitBatch, Consumption, EffectRow, HostStore, InstalledDefinitionInput, Model,
    OutboxCommand, RestoreError, StoreOptions, TimerEntry,
};
use norn_ir::RuntimeValue as Value;
use serde_json::json;

fn rv(v: serde_json::Value) -> Value {
    Value::from_json(v).expect("rv")
}
fn model() -> Model {
    let def = serde_json::from_value(json!({
        "name":"restore.Item", "properties":[{"id":"name","type":{"kind":"text"}}],
        "links":[{"id":"next","target":"restore.Item","cardinality":{"to":"many","from":"many"}}]
    }))
    .expect("def");
    Model::from_definitions(&[def], &[]).expect("model")
}
fn semantic_model(default: &str) -> Model {
    let def = serde_json::from_value(json!({
        "name":"restore.Item",
        "properties":[{"id":"name","type":{"kind":"text"},"default":default}]
    }))
    .expect("def");
    Model::from_definitions(&[def], &[]).expect("model")
}
fn batch(n: u64) -> CommitBatch {
    CommitBatch {
        world: "main".into(),
        scope: "org_demo/dev".into(),
        logical_time: 1_000_u64.saturating_add(n),
        idempotency_key: Some(format!("k-{n}")),
        events: vec![rv(json!({"type":"item.written","n":n}))],
        writes: vec![put_row(
            "restore.Item",
            format!("i-{n}"),
            BTreeMap::from([("name".into(), Value::from(format!("n-{n}")))]),
        )],
        effects: vec![
            EffectRow::Enqueue {
                command: OutboxCommand {
                    enqueue_position: None,
                    command_id: format!("cmd-{n}"),
                    generation: 0,
                    idempotency_key: format!("cmd-{n}"),
                    deadline: Some(5_000_u64.saturating_add(n)),
                    command: rv(json!({"n": n})),
                },
            },
            EffectRow::Schedule {
                timer: TimerEntry {
                    timer_id: format!("tm-{n}"),
                    due: 9_000_u64.saturating_add(n),
                    timer: rv(json!({"n": n})),
                },
            },
        ],
        ..CommitBatch::default()
    }
}

fn expected_fenced_state(store: &HostStore, count: u64) -> BTreeMap<String, Vec<String>> {
    let mut image = store.read().dump().expect("source state");
    let requests = &image["_norn_outbox_record"];
    assert_eq!(u64::try_from(requests.len()), Ok(count));
    let mut fences = Vec::new();
    let mut metadata = Vec::new();
    for raw in requests {
        let (id, epoch, seq, generation, body): (String, u64, u64, u64, String) =
            serde_json::from_str(raw).expect("outbox row");
        assert_eq!((epoch, seq, generation), (0, 1, 0));
        let request: serde_json::Value = serde_json::from_str(&body).expect("command request");
        assert_eq!(request["kind"]["kind"], "requested");
        let record = json!({
            "generation": 0,
            "kind": {"commit_seq": count.saturating_add(1), "kind": "restoreFenced"},
            "operation": request["operation"].as_str().expect("operation"),
        });
        fences.push(json!([id, 0, 2, 0, record.to_string()]).to_string());
        metadata.push(json!([format!("restore:perform_fence:{id}"), "0"]).to_string());
    }
    for (table, rows) in [("_norn_meta", metadata), ("_norn_outbox_record", fences)] {
        let expected = image.get_mut(table).expect("source table");
        expected.extend(rows);
        expected.sort();
    }
    image
}

#[hegel::test(cases(4))]
fn restore_reproduces_full_state_and_refuses_tampering_or_drift(tc: TestCase) {
    check_restore(draw(&tc, 2u64..6));
}

#[test]
fn restored_pending_commands_are_fenced_once_in_both_formats() {
    check_restore(2);
}

async fn check_legacy_restore(
    dir: &std::path::Path,
    store: &HostStore,
    mut expected: BTreeMap<String, Vec<String>>,
    fenced_commands: usize,
) {
    let legacy_export_path = dir.join("legacy-export");
    let mut legacy_exporter = Exporter::local(&legacy_export_path).expect("legacy exporter");
    let mut legacy_head = ExportManifest::default();
    let mut records = Vec::new();
    for seq in 1..=store.export_commit_count().expect("count") {
        let mut record = store.export_record(seq).expect("record").expect("present");
        record.store_format = "norn.cell.store/8".to_owned();
        record.previous.clone_from(&legacy_head.head_hash);
        legacy_head = legacy_exporter
            .append(&record)
            .await
            .expect("legacy append");
        records.push(record);
    }
    assert_eq!(legacy_head.store_format, "norn.cell.store/8");
    let legacy_dst = dir.join("legacy-restored.sqlite");
    let legacy_report = super::common::restore_with_source_identity(
        &mut legacy_exporter,
        &legacy_dst,
        model(),
        "org_demo/dev",
    )
    .await
    .expect("restore legacy format");
    assert_eq!(
        legacy_report.ledger_head,
        store.read().verify_ledger().expect("legacy ledger")
    );
    let legacy_restored =
        HostStore::open(&legacy_dst, model(), StoreOptions::default()).expect("legacy open");
    assert_eq!(legacy_report.fenced_commands, fenced_commands);
    expected = with_gap(expected, &legacy_report);
    assert_eq!(legacy_report.manifest, legacy_head);
    let mut actual = legacy_restored.read().dump().expect("legacy state");
    for image in [&mut expected, &mut actual] {
        let journal = image.remove("_norn_export_journal").expect("journal");
        assert_eq!(journal.len(), records.len());
    }
    for record in records {
        let seq = record.receipt.body.commit_seq;
        assert_eq!(
            legacy_restored.export_record(seq).expect("legacy record"),
            Some(record)
        );
    }
    let contexts = expected.get_mut("_norn_export_context").expect("contexts");
    assert_eq!(contexts.len(), 1);
    let mut context: serde_json::Value =
        serde_json::from_str(&contexts[0]).expect("source context");
    assert_eq!(context[1], "norn.cell.store/9");
    context[1] = json!("norn.cell.store/8");
    contexts[0] = context.to_string();
    assert_eq!(actual, expected);
}

#[hegel::test(cases(48))]
fn a_restore_repeats_every_deletion_an_earlier_release_recorded(tc: TestCase) {
    let run = || -> Result<(), Box<dyn std::error::Error>> {
        let types: Vec<norn_ir::ObjectTypeDef> = serde_json::from_value(json!([
            {"name": "restore.Whole", "properties": [{"id": "name", "type": {"kind": "text"}}]},
            {"name": "restore.Left", "extends": "restore.Whole", "properties": []},
            {"name": "restore.Right", "extends": "restore.Whole", "properties": []},
        ]))?;
        let named = || BTreeMap::from([("name".to_owned(), Value::from("n"))]);
        let names = ["restore.Whole", "restore.Left", "restore.Right"];
        let model = Model::from_definitions(&types, &[])?;
        let mut store = HostStore::open_in_memory(model.clone())?;
        store.bind("scope", "org_demo/dev")?;
        store.commit(&writes_batch(
            "org_demo/dev",
            1,
            vec![put_row(names[0], "first", named())],
        ))?;
        for time in 2..=draw(&tc, 3_u64..8) {
            let name = names[draw(&tc, 0_usize..3)];
            let row = if draw(&tc, 0_u8..3) == 0 {
                put_row(name, "one", named())
            } else {
                delete_row(name, "one")
            };
            let earlier = draw(&tc, 0_u8..2) == 0;
            with_earlier_deletion_types(earlier, || {
                store.commit(&writes_batch("org_demo/dev", time, vec![row]))
            })
            .ok();
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(async {
            let dir = tempfile::tempdir()?;
            let mut exporter = Exporter::local(&dir.path().join("export"))?;
            export_all(&store, &mut exporter).await;
            let report = super::common::restore_with_source_identity(
                &mut exporter,
                &dir.path().join("restored.sqlite"),
                model,
                "org_demo/dev",
            )
            .await?;
            assert_eq!(report.ledger_head, store.read().verify_ledger()?);
            Ok(())
        })
    };
    if let Err(error) = run() {
        panic!("{error}");
    }
}

fn shelf_definitions(
    laws: &serde_json::Value,
    at: u64,
) -> Result<(Model, InstalledDefinitionInput), Box<dyn std::error::Error>> {
    let on_hand = json!([{"id": "on_hand", "type": {"kind": "integer"}}]);
    let interface = json!({
        "name": "restore.Stocked", "properties": on_hand, "invariants": laws
    });
    let object = json!({
        "name": "restore.Shelf", "implements": ["restore.Stocked"], "properties": on_hand
    });
    let mut types = norn_cell::kernel_record_types_recording_claim_deltas();
    types.push(serde_json::from_value(object.clone())?);
    let model = Model::from_definitions_with_interfaces(
        &types,
        &[],
        &[serde_json::from_value(interface.clone())?],
    )?;
    let entity = |name: &str, payload: serde_json::Value| {
        json!({
            "artifactId": format!("restore.{name}.entity"), "kind": "entity",
            "irVersion": "0.1", "namespace": "restore", "name": name, "version": "1.0.0",
            "lifecycle": "draft", "scope": {}, "dependencies": [],
            "provenance": {"source": "authoring_sdk"}, "payload": payload
        })
    };
    let set = json!([
        entity(
            "Stocked",
            json!({"entityVersion": "2.0", "interface": interface})
        ),
        entity(
            "Shelf",
            json!({
                "entityVersion": "2.0", "extensions": {"norn.v2/1.0.0": {}}, "objectType": object
            })
        ),
    ]);
    let set = String::from_utf8(Value::from_json(set)?.canonical_json()?)?;
    let input = install_input(set, format!("{at:064x}"), json!({}), at);
    Ok((model, input))
}

#[test]
fn restore_replays_a_retained_install_over_rows_a_live_install_refuses()
-> Result<(), Box<dyn std::error::Error>> {
    let scope = "org_demo/dev";
    let law = json!([{
        "id": "keeps_a_reserve", "classification": "integrity",
        "message": "a shelf keeps five units", "rule": {
            "ruleId": "keeps_a_reserve", "ruleVersion": "3", "params": {},
            "output": {"kind": "bool"},
            "slice": [{"name": "self", "objectType": "restore.Stocked", "key": "triggerObject"}],
            "program": {"params": [], "body": {"result": 2, "lets": [
                {"id": 0, "ty": {"kind": "int", "lo": 0, "hi": 1000},
                 "op": {"kind": "read", "path": {"alias": "self", "property": "on_hand"}}},
                {"id": 1, "ty": {"kind": "int", "lo": 5, "hi": 5},
                 "op": {"kind": "const", "value": {"kind": "int", "value": 5}}},
                {"id": 2, "ty": {"kind": "bool"},
                 "op": {"kind": "bin", "fun": "ge", "lhs": 0, "rhs": 1}}
            ]}}
        }
    }]);
    let (first, first_input) = shelf_definitions(&json!([]), 1)?;
    let (second, second_input) = shelf_definitions(&law, 3)?;
    let mut store = HostStore::open_in_memory(first.clone())?;
    store.bind("scope", scope)?;
    store.install_definitions(first, first_input, Some(0), scope)?;
    let on_hand = BTreeMap::from([("on_hand".to_owned(), Value::from(4_i64))]);
    let row = put_row("restore.Shelf", "low", on_hand);
    store.commit(&writes_batch(scope, 2, vec![row]))?;
    let live = store.install_definitions(second.clone(), second_input.clone(), Some(1), scope);
    let Err(CellError::DefinitionLawRefused {
        findings,
        checked: 1,
    }) = live
    else {
        return Err(format!("a live install checks stored rows: {live:?}").into());
    };
    let named: Vec<_> = findings
        .iter()
        .map(|finding| (finding.id.as_str(), finding.law.as_deref()))
        .collect();
    assert_eq!(named, [("low", Some("restore.stocked.keeps_a_reserve"))]);
    with_earlier_install_checks(|| {
        store.install_definitions(second.clone(), second_input, Some(1), scope)
    })?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let dir = tempfile::tempdir()?;
        let mut exporter = Exporter::local(&dir.path().join("export"))?;
        export_all(&store, &mut exporter).await;
        let target = dir.path().join("restored.sqlite");
        let report = super::common::restore_with_source_identity(
            &mut exporter,
            &target,
            second.clone(),
            scope,
        )
        .await?;
        assert_eq!(report.ledger_head, store.read().verify_ledger()?);
        let restored = HostStore::open(&target, second, StoreOptions::default())?;
        let active = restored.read().installed_definitions(None)?;
        assert_eq!(active.as_ref().map(|set| set.version), Some(2));
        assert_eq!(active, store.read().installed_definitions(None)?);
        let kept = restored
            .read()
            .object_at_version("main", "restore.Shelf", "low", 1)?
            .ok_or("the stored row is restored")?;
        assert_eq!(kept.values.get("on_hand"), Some(&Value::from(4_i64)));
        Ok(())
    })
}

fn check_restore(count: u64) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    rt.block_on(async {
        let dir = tempfile::tempdir().expect("dir");
        let mut store = HostStore::open_in_memory(model()).expect("store");
        store.bind("scope", "org_demo/dev").expect("bind");
        for n in 1..=count {
            store.commit(&batch(n)).expect("commit");
        }
        store
            .commit(&CommitBatch {
                links: vec![add_link("restore.Item", "next", "i-1", "i-2")],
                world: "main".into(),
                scope: "org_demo/dev".into(),
                logical_time: 2_000,
                ..CommitBatch::default()
            })
            .expect("link");
        let exp_dir = dir.path().join("export");
        let mut exporter = Exporter::local(&exp_dir).expect("exp");
        export_all(&store, &mut exporter).await;
        let dst = dir.path().join("restored.sqlite");
        let report = super::common::restore_with_source_identity(
            &mut exporter,
            &dst,
            model(),
            "org_demo/dev",
        )
        .await
        .expect("restore");
        assert_eq!(
            report.manifest.head_commit_seq,
            store.export_commit_count().expect("n")
        );
        let reopened = HostStore::open(&dst, model(), StoreOptions::default()).expect("open");
        let expected = expected_fenced_state(&store, count);
        assert_eq!(u64::try_from(report.fenced_commands), Ok(count));
        assert_eq!(
            reopened.read().dump().expect("restored state"),
            with_gap(expected.clone(), &report)
        );
        assert_eq!(
            reopened.read().verify_ledger().expect("h"),
            store.read().verify_ledger().expect("sh")
        );

        check_legacy_restore(dir.path(), &store, expected, report.fenced_commands).await;

        let err = super::common::restore_with_source_identity(
            &mut exporter,
            &dst,
            model(),
            "org_demo/dev",
        )
        .await
        .expect_err("existing");
        assert!(matches!(err, RestoreError::TargetExists(_)));

        let wrong_scope = dir.path().join("wrong-scope.sqlite");
        assert!(
            super::common::restore_with_source_identity(
                &mut exporter,
                &wrong_scope,
                model(),
                "other/dev"
            )
            .await
            .is_err()
        );
        assert!(!wrong_scope.exists());

        let manifest = exporter.verify().await.expect("verify");
        let rec_path = exp_dir.join(object_path(&manifest.head_hash).expect("p").as_ref());
        let mut rec: ExportRecord =
            serde_json::from_slice(&std::fs::read(&rec_path).expect("rd")).expect("dec");
        rec.batch.logical_time = rec.batch.logical_time.saturating_add(1);
        std::fs::write(&rec_path, serde_json::to_vec(&rec).expect("enc")).expect("wr");
        let tampered = dir.path().join("tampered.sqlite");
        let err = HostStore::restore_from(
            &mut exporter,
            &tampered,
            model(),
            "org_demo/dev",
            &manifest.bindings,
            StoreOptions::default(),
            norn_cell::RestoreSights::Without(norn_cell::WithoutSights { restored_at: None }),
        )
        .await
        .expect_err("tamper");
        assert!(matches!(
            err,
            RestoreError::Export(ExportError::ContentAddressMismatch)
        ));
        assert!(!tampered.exists());

        std::fs::write(exp_dir.join(MANIFEST_PATH), b"not-json").expect("corrupt");
        assert!(exporter.verify().await.is_err());
    });
}

#[tokio::test]
async fn restore_replays_consumed_inputs_and_refuses_a_substituted_timer() {
    let dir = tempfile::tempdir().expect("dir");
    let mut store = HostStore::open_in_memory(model()).expect("store");
    store.bind("scope", "org_demo/dev").expect("bind");
    store.commit(&batch(1)).expect("enqueue");
    let exact = Value::from_json_text(r#"{"units":0.1234567890123456789}"#).expect("exact");
    assert!(
        store
            .record_performed("cmd-1", 0, &exact)
            .expect("performed")
    );
    assert!(store.inject("obs", &exact).expect("injected"));
    for (time, input) in [
        (
            10000,
            Consumption::Timer {
                timer_id: "tm-1".into(),
                incarnation: 1,
            },
        ),
        (
            10001,
            Consumption::Result {
                command_id: "cmd-1".into(),
                generation: 0,
            },
        ),
        (
            10002,
            Consumption::Observation {
                observation_id: "obs".into(),
            },
        ),
    ] {
        store
            .commit(&CommitBatch {
                scope: "org_demo/dev".into(),
                world: "main".into(),
                logical_time: time,
                idempotency_key: Some(format!("step-{time}")),
                events: vec![rv(json!({"type":"input.received","time":time}))],
                consumes: Some(input),
                ..CommitBatch::default()
            })
            .expect("consume");
    }
    let mut exporter = Exporter::local(&dir.path().join("export")).expect("exp");
    export_all(&store, &mut exporter).await;
    let dst = dir.path().join("restored.sqlite");
    let report =
        super::common::restore_with_source_identity(&mut exporter, &dst, model(), "org_demo/dev")
            .await
            .expect("restore");
    let replay = HostStore::open(&dst, model(), StoreOptions::default()).expect("open");
    assert_eq!(
        replay.read().dump().expect("restored"),
        with_gap(store.read().dump().expect("source"), &report)
    );
    for seq in 1..=4 {
        assert_eq!(
            store.export_record(seq).expect("source"),
            replay.export_record(seq).expect("restored")
        );
    }
    let mut fresh = HostStore::open_in_memory(model()).expect("fresh");
    fresh.bind("scope", "org_demo/dev").expect("bind");
    fresh.commit(&batch(1)).expect("enqueue");
    let mut record = store.export_record(2).expect("read").expect("timer");
    crate::history::restore_input(&mut fresh, &record).expect("same incarnation");
    let Some(Value::Object(timer)) = &mut record.consumed_input else {
        panic!("timer")
    };
    assert_eq!(
        timer.insert("commit_seq".into(), rv(json!(2))),
        Some(rv(json!(1)))
    );
    assert!(matches!(
        crate::history::restore_input(&mut fresh, &record),
        Err(crate::CellError::HistoricalValueUnproven(_))
    ));
    record.consumed_input = None;
    assert!(matches!(
        crate::history::restore_input(&mut fresh, &record),
        Err(crate::CellError::HistoricalValueUnproven(_))
    ));
}

#[test]
fn restore_refuses_semantic_model_hash_mismatch() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    rt.block_on(async {
        let dir = tempfile::tempdir().expect("dir");
        let (m1, m2) = (semantic_model("alpha"), semantic_model("beta"));
        assert_eq!(m1.ddl_hash(), m2.ddl_hash());
        assert_ne!(m1.model_hash(), m2.model_hash());
        let mut store = HostStore::open_in_memory(m1.clone()).expect("s");
        store.bind("scope", "org_demo/dev").expect("bind");
        store
            .commit(&CommitBatch {
                world: "main".into(),
                scope: "org_demo/dev".into(),
                writes: vec![put_row("restore.Item", "a", BTreeMap::new())],
                ..CommitBatch::default()
            })
            .expect("c");
        let mut exp = Exporter::local(&dir.path().join("exp")).expect("exp");
        export_all(&store, &mut exp).await;
        let dst = dir.path().join("drift.sqlite");
        assert!(
            super::common::restore_with_source_identity(&mut exp, &dst, m2, "org_demo/dev")
                .await
                .is_err()
        );
        assert!(!dst.exists());
    });
}
