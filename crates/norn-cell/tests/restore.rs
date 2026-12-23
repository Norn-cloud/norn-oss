#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test assertions"
)]

use super::builders::{
    add_link, limit_reserved, put_row, stock_action, stock_bundle, stock_entities, writes_batch,
};
use super::common::export_all;
use crate::hegel_support::{TestCase, cases, draw};
use norn_cell::test_door::TestCommit as _;
use std::collections::BTreeMap;

use norn_cell::export::{
    ExportError, ExportManifest, ExportRecord, Exporter, MANIFEST_PATH, object_path,
};
use norn_cell::{
    CellError, CommitBatch, Consumption, EffectRow, HostStore, Model, OutboxCommand, RestoreError,
    StoreOptions, TimerEntry,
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
        assert_eq!(reopened.read().dump().expect("restored state"), expected);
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
    super::common::restore_with_source_identity(&mut exporter, &dst, model(), "org_demo/dev")
        .await
        .expect("restore");
    let replay = HostStore::open(&dst, model(), StoreOptions::default()).expect("open");
    assert_eq!(
        replay.read().dump().expect("restored"),
        store.read().dump().expect("source")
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

#[hegel::test(cases(8))]
fn a_store_changed_by_an_earlier_engine_rebuilds_whatever_it_holds(tc: TestCase) {
    let (held, limit) = (draw(&tc, 0u64..12), draw(&tc, 0u64..12));
    let refined_only = draw(&tc, 0u64..2) == 1;
    let stranded = draw(&tc, 0u64..2) == 1;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap_or_else(|error| panic!("{error}"));
    rt.block_on(check_changed_rebuild(held, limit, refined_only, stranded))
        .unwrap_or_else(|error| panic!("{error}"));
}

async fn check_changed_rebuild(
    held: u64,
    limit: u64,
    refined_only: bool,
    stranded: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let scope = "org_demo/dev";
    let (mut bin, location) = stock_entities()?;
    let (wide, first) = stock_bundle(&bin, &location, Some(&stock_action([true, true])?), 1)?;
    let mut store = HostStore::open_in_memory(wide.clone())?;
    store.bind("scope", scope)?;
    store.install_definitions(wide, first, Some(0), scope)?;
    let row = serde_json::from_value(json!({"on_hand": 1, "reserved": held, "blocked": false}))?;
    store.commit(&writes_batch(
        scope,
        2,
        vec![put_row("stock.Bin", "b", row)],
    ))?;
    limit_reserved(&mut bin, limit, refined_only)?;
    let (narrow, change) = stock_bundle(&bin, &location, Some(&stock_action([!stranded; 2])?), 3)?;
    if held > limit || stranded {
        let refused = store.install_definitions(narrow.clone(), change.clone(), Some(1), scope);
        assert!(matches!(
            refused,
            Err(CellError::DefinitionStoredMisfit { .. }
                | CellError::DefinitionRecordsStranded { .. })
        ));
    }
    norn_cell::test_door::as_earlier_engine(|| {
        store.install_definitions(narrow.clone(), change, Some(1), scope)
    })?;
    let dir = tempfile::tempdir()?;
    let mut exporter = Exporter::local(&dir.path().join("export"))?;
    export_all(&store, &mut exporter).await;
    let rebuilt = dir.path().join("rebuilt.sqlite");
    super::common::restore_with_source_identity(&mut exporter, &rebuilt, narrow.clone(), scope)
        .await?;
    let reopened = HostStore::open(&rebuilt, narrow, StoreOptions::default())?;
    assert_eq!(
        reopened.read().object("main", "stock.Bin", "b")?,
        store.read().object("main", "stock.Bin", "b")?
    );
    assert_eq!(
        reopened.read().verify_ledger()?,
        store.read().verify_ledger()?
    );
    Ok(())
}
