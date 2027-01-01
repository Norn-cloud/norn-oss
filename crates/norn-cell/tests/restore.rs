#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test assertions"
)]

use super::builders::{add_link, delete_row, install_input, links_batch, put_row, writes_batch};
use super::common::{export_all, with_gap};
use crate::hegel_support::{TestCase, assert_hegel, cases, draw};
use norn_cell::engine_release;
use norn_cell::test_door::{
    TestCommit as _, with_earlier_deletion_types, with_earlier_install_checks,
    with_earlier_link_markings, with_earlier_link_order,
};
use std::collections::{BTreeMap, BTreeSet};

use norn_cell::export::{
    ExportError, ExportManifest, ExportRecord, Exporter, MANIFEST_PATH, object_path,
};
use norn_cell::{
    CellError, CommitBatch, CommitDecides, Consumption, EffectRow, HostStore,
    InstalledDefinitionInput, LinkChange, ListedRecords, MOST_RECORDS_NAMED, Model, OpenedReport,
    OpenedReports, OutboxCommand, RestoreError, SavedRecordsUnderLaw, SavedRecordsUnderLaws,
    SqliteCell, StoreOptions, TimerEntry,
};
use norn_ir::RuntimeValue as Value;
use norn_kernel::CellHost as _;
use norn_kernel::cell_host::JsonObject;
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

fn entity(name: &str, payload: &serde_json::Value) -> serde_json::Value {
    json!({
        "artifactId": format!("restore.{name}.entity"), "kind": "entity",
        "irVersion": "0.1", "namespace": "restore", "name": name, "version": "1.0.0",
        "lifecycle": "draft", "scope": {}, "dependencies": [],
        "provenance": {"source": "authoring_sdk"}, "payload": payload
    })
}

fn shelf_definitions(
    (laws, own, stated): (&serde_json::Value, &serde_json::Value, &serde_json::Value),
    at: u64,
) -> Result<(Model, InstalledDefinitionInput), Box<dyn std::error::Error>> {
    let on_hand = json!({"id": "on_hand", "type": {"kind": "integer"},
        "constraints": {"nullable": true}});
    let shown = json!({"id": "shown", "type": {"kind": "integer"}, "computed": {
        "params": [], "body": {"result": 0, "lets": [
            {"id": 0, "ty": {"kind": "int", "lo": 0, "hi": 1000},
             "op": {"kind": "read", "path": {"alias": "self", "property": "on_hand"}}}
        ]}
    }});
    let interface = json!({
        "name": "restore.Stocked", "properties": [on_hand], "invariants": laws
    });
    let object = json!({
        "name": "restore.Shelf", "implements": ["restore.Stocked"],
        "properties": [on_hand, shown], "invariants": own
    });
    let rack = json!({"name": "restore.Rack", "extends": "restore.Shelf", "properties": []});
    let mut types = norn_cell::kernel_record_types_recording_claim_deltas();
    types.push(serde_json::from_value(object.clone())?);
    types.push(serde_json::from_value(rack.clone())?);
    let model = Model::from_definitions_with_interfaces(
        &types,
        &[],
        &[serde_json::from_value(interface.clone())?],
    )?;
    let set = json!([
        entity(
            "Stocked",
            &json!({"entityVersion": "2.0", "interface": interface})
        ),
        entity(
            "Shelf",
            &json!({
                "entityVersion": "2.0", "objectType": object,
                "extensions": {"norn.v2/1.0.0": {"laws": stated}}
            })
        ),
        entity(
            "Rack",
            &json!({
                "entityVersion": "2.0", "extensions": {"norn.v2/1.0.0": {}}, "objectType": rack
            })
        ),
    ]);
    let set = String::from_utf8(Value::from_json(set)?.canonical_json()?)?;
    let input = install_input(set, format!("{at:064x}"), json!({}), at);
    Ok((model, input))
}

fn five() -> serde_json::Value {
    json!({"kind": "const", "value": {"kind": "int", "value": 5}})
}

fn reserve_law((owner, id): (&str, &str), floor: &serde_json::Value) -> serde_json::Value {
    json!({
        "id": id, "classification": "integrity",
        "message": "a shelf keeps five units", "rule": {
            "ruleId": id, "ruleVersion": "3", "params": {},
            "output": {"kind": "bool"},
            "slice": [{"name": "self", "objectType": owner, "key": "triggerObject"}],
            "program": {"params": [], "body": {"result": 2, "lets": [
                {"id": 0, "ty": {"kind": "int", "lo": 0, "hi": 1000},
                 "op": {"kind": "read", "path": {"alias": "self", "property": "on_hand"}}},
                {"id": 1, "ty": {"kind": "int", "lo": 5, "hi": 5}, "op": floor},
                {"id": 2, "ty": {"kind": "bool"},
                 "op": {"kind": "bin", "fun": "ge", "lhs": 0, "rhs": 1}}
            ]}}
        }
    })
}

#[test]
fn restore_replays_a_retained_install_over_rows_a_live_install_refuses()
-> Result<(), Box<dyn std::error::Error>> {
    let reserve = |owner: &str| json!([reserve_law((owner, "keeps_a_reserve"), &five())]);
    let none = json!([]);
    let (shared, own) = (reserve("restore.Stocked"), reserve("restore.Shelf"));
    for (laws, law) in [
        ((&shared, &none, &none), "restore.stocked.keeps_a_reserve"),
        ((&none, &own, &none), "restore.shelf.keeps_a_reserve"),
    ] {
        for kind in KINDS {
            check_retained_install(laws, law, kind)?;
        }
    }
    Ok(())
}

fn check_retained_install(
    laws: (&serde_json::Value, &serde_json::Value, &serde_json::Value),
    law: &str,
    kind: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let scope = "org_demo/dev";
    let (first, first_input) = shelf_definitions((&json!([]), &json!([]), &json!([])), 1)?;
    let (second, second_input) = shelf_definitions(laws, 3)?;
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("source.sqlite");
    let mut store = HostStore::open(&source, first.clone(), StoreOptions::default())?;
    store.bind("scope", scope)?;
    store.install_definitions(first, first_input, Some(0), scope)?;
    let row = |id: &str, on_hand: i64| {
        let values = BTreeMap::from([("on_hand".to_owned(), Value::from(on_hand))]);
        put_row(kind, id, values)
    };
    store.commit(&writes_batch(scope, 2, vec![row("low", 4)]))?;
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
        .map(|finding| {
            let found = (finding.object_type.as_str(), finding.id.as_str());
            (found, finding.law.as_deref())
        })
        .collect();
    assert_eq!(named, [((kind, "low"), Some(law))]);
    with_earlier_install_checks(|| {
        store.install_definitions(second.clone(), second_input, Some(1), scope)
    })?;
    drop(store);
    let mut store = HostStore::open(&source, second.clone(), StoreOptions::default())?;
    store.commit(&writes_batch(scope, 4, vec![row("full", 5)]))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let targets = ["from-export", "from-cell"].map(|name| dir.path().join(name));
    let [from_export, from_cell] = &targets;
    let exported = runtime.block_on(async {
        let mut exporter = Exporter::local(&dir.path().join("export"))?;
        export_all(&store, &mut exporter).await;
        super::common::restore_with_source_identity(
            &mut exporter,
            from_export,
            second.clone(),
            scope,
        )
        .await
    })?;
    let head = store.read().verify_ledger()?;
    let installed = store.read().installed_definitions(None)?;
    drop(store);
    let copied = HostStore::restore_proven_prefix_sync(
        &source,
        from_cell,
        &dir.path().join("staging"),
        None,
        StoreOptions::default(),
        None,
    )?;
    assert_eq!(exported.ledger_head, head);
    assert_eq!(copied.report.ledger_head, head);
    for target in &targets {
        let restored = HostStore::open(target, second.clone(), StoreOptions::default())?;
        let active = restored.read().installed_definitions(None)?;
        assert_eq!(active.as_ref().map(|set| set.version), Some(2));
        assert_eq!(active, installed);
        for (id, on_hand) in [("low", 4_i64), ("full", 5)] {
            let kept = restored
                .read()
                .object_at_version("main", kind, id, 1)?
                .ok_or("the stored row is restored")?;
            assert_eq!(kept.values.get("on_hand"), Some(&Value::from(on_hand)));
        }
    }
    Ok(())
}

const PAGES: [&str; 2] = ["restore.Leaf", "restore.Page"];

#[derive(Clone, Copy, Debug)]
struct Required {
    note: bool,
    code: bool,
    title: bool,
}

fn page_definitions(
    required: Required,
    at: u64,
) -> Result<(Model, InstalledDefinitionInput), Box<dyn std::error::Error>> {
    let text = |id: &str, required: bool| json!({"id": id, "type": {"kind": "text"}, "constraints": {"nullable": !required}});
    let mut properties = vec![
        text("title", required.title),
        text("note", required.note),
        text("body", false),
    ];
    if required.code {
        properties.push(text("code", true));
    }
    let page = json!({"name": "restore.Page", "properties": properties});
    let leaf = json!({"name": "restore.Leaf", "extends": "restore.Page", "properties": []});
    let mut types = norn_cell::kernel_record_types_recording_claim_deltas();
    types.push(serde_json::from_value(page.clone())?);
    types.push(serde_json::from_value(leaf.clone())?);
    let model = Model::from_definitions(&types, &[])?;
    let object = |of: &serde_json::Value| json!({"entityVersion": "2.0", "objectType": of});
    let set = json!([
        entity("Page", &object(&page)),
        entity("Leaf", &object(&leaf))
    ]);
    let set = String::from_utf8(Value::from_json(set)?.canonical_json()?)?;
    Ok((
        model,
        install_input(set, format!("{at:064x}"), json!({}), at),
    ))
}

fn refuses_required(installed: Result<norn_cell::InstalledDefinitionSet, CellError>) -> bool {
    matches!(
        installed,
        Err(CellError::DefinitionMigrationRefused(why)) if why.starts_with("cannot require property")
    )
}

fn assert_changed_install_refused(
    dir: &std::path::Path,
    exporter: &mut Exporter,
    runtime: &tokio::runtime::Runtime,
    (mut record, model): (ExportRecord, Model),
) -> Result<(), Box<dyn std::error::Error>> {
    let manifest = runtime.block_on(exporter.verify())?;
    let path = dir
        .join("export")
        .join(object_path(&record.hash()?)?.as_ref());
    assert!(path.exists());
    let install = record.definition_install.as_mut().ok_or("no install")?;
    install.diff = json!({"changed": true});
    std::fs::write(&path, record.bytes()?)?;
    let target = dir.join("changed-export");
    let restored = runtime.block_on(HostStore::restore_from(
        exporter,
        &target,
        model,
        "org_demo/dev",
        &manifest.bindings,
        StoreOptions::default(),
        norn_cell::RestoreSights::Without(norn_cell::WithoutSights { restored_at: None }),
    ));
    assert!(
        matches!(
            restored,
            Err(RestoreError::Export(ExportError::ContentAddressMismatch))
        ),
        "{restored:?}"
    );
    assert!(!target.exists());
    let source = dir.join("source.sqlite");
    let raw = rusqlite::Connection::open(&source)?;
    let changed = raw.execute(
        "UPDATE _norn_export_journal SET record = ?1, hash = ?2 WHERE commit_seq = 3",
        rusqlite::params![String::from_utf8(record.bytes()?)?, record.hash()?],
    )?;
    drop(raw);
    assert_eq!(changed, 1);
    let target = dir.join("changed-cell");
    let restored = HostStore::restore_proven_prefix_sync(
        &source,
        &target,
        &dir.join("changed-staging"),
        None,
        StoreOptions::default(),
        None,
    );
    assert!(
        matches!(
            &restored,
            Err(RestoreError::Export(ExportError::Invalid(why)))
                if why == "typed installation is not the exclusive install commit"
        ),
        "{restored:?}"
    );
    assert!(!target.exists());
    Ok(())
}

fn without_meta(store: &HostStore) -> Result<BTreeMap<String, Vec<String>>, CellError> {
    let mut image = store.read().dump()?;
    image.remove("_norn_meta");
    Ok(image)
}

fn assert_restored_pages(
    target: &std::path::Path,
    (model, required): (&Model, Required),
    rows: &[(&str, bool)],
    (image, head): (&BTreeMap<String, Vec<String>>, &norn_cell::LedgerHead),
) -> Result<(), Box<dyn std::error::Error>> {
    let mut restored = HostStore::open(target, model.clone(), StoreOptions::default())?;
    assert_eq!(&restored.read().verify_ledger()?, head);
    assert_eq!(&without_meta(&restored)?, image);
    for (index, (kind, noted)) in rows.iter().enumerate() {
        let kept = restored
            .read()
            .object("main", kind, &format!("page-{index}"))?
            .ok_or("the saved page is restored")?;
        let note = kept.values.get("note").filter(|note| !note.is_null());
        assert_eq!(note, noted.then(|| Value::from("note")).as_ref());
        assert_eq!(kept.values.get("body"), Some(&Value::from("body")));
    }
    let titled = Required {
        title: true,
        ..required
    };
    let (third, input) = page_definitions(titled, 5)?;
    let installed = restored.install_definitions(third, input, Some(2), "org_demo/dev");
    assert!(refuses_required(installed));
    assert_eq!(&without_meta(&restored)?, image);
    Ok(())
}

fn check_repeated_install(
    required: Required,
    rows: &[(&str, bool)],
) -> Result<(), Box<dyn std::error::Error>> {
    let scope = "org_demo/dev";
    let nothing = Required {
        note: false,
        code: false,
        title: false,
    };
    let (first, first_input) = page_definitions(nothing, 1)?;
    let (second, second_input) = page_definitions(required, 3)?;
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("source.sqlite");
    let mut store = HostStore::open(&source, first.clone(), StoreOptions::default())?;
    store.bind("scope", scope)?;
    store.install_definitions(first, first_input, Some(0), scope)?;
    let page = |fields: &[&str]| -> BTreeMap<String, Value> {
        fields
            .iter()
            .map(|field| ((*field).to_owned(), Value::from(*field)))
            .collect()
    };
    let id = |index: usize| format!("page-{index}");
    let saved = rows.iter().enumerate().map(|(index, (kind, noted))| {
        let fields: &[&str] = if *noted { &["body", "note"] } else { &["body"] };
        put_row(*kind, id(index), page(fields))
    });
    store.commit(&writes_batch(scope, 2, saved.collect()))?;
    let empty = rows.iter().any(|(_, noted)| !noted);
    if required.code || (required.note && empty) {
        let live = store.install_definitions(second.clone(), second_input.clone(), Some(1), scope);
        assert!(refuses_required(live));
    }
    with_earlier_install_checks(|| {
        store.install_definitions(second.clone(), second_input, Some(1), scope)
    })?;
    drop(store);
    let mut store = HostStore::open(&source, second.clone(), StoreOptions::default())?;
    let all = ["title", "note", "body", "code"];
    let fields = if required.code { &all[..] } else { &all[..3] };
    store.commit(&writes_batch(
        scope,
        4,
        vec![put_row("restore.Page", "whole", page(fields))],
    ))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let mut exporter = Exporter::local(&dir.path().join("export"))?;
    runtime.block_on(export_all(&store, &mut exporter));
    let [from_export, from_cell] = ["from-export", "from-cell"].map(|name| dir.path().join(name));
    runtime.block_on(super::common::restore_with_source_identity(
        &mut exporter,
        &from_export,
        second.clone(),
        scope,
    ))?;
    let (image, head) = (without_meta(&store)?, store.read().verify_ledger()?);
    let installed = store.export_record(3)?.ok_or("no record of the install")?;
    drop(store);
    HostStore::restore_proven_prefix_sync(
        &source,
        &from_cell,
        &dir.path().join("staging"),
        None,
        StoreOptions::default(),
        None,
    )?;
    for target in [&from_export, &from_cell] {
        assert_restored_pages(target, (&second, required), rows, (&image, &head))?;
    }
    assert_changed_install_refused(dir.path(), &mut exporter, &runtime, (installed, second))
}

#[hegel::test(cases(16))]
fn a_restore_repeats_the_installs_an_earlier_release_accepted(tc: TestCase) {
    let (note, code) = [(true, false), (false, true), (true, true)][draw(&tc, 0_usize..3)];
    let rows: Vec<_> = (0..draw(&tc, 1_usize..5))
        .map(|_| {
            (
                PAGES[draw(&tc, 0_usize..2)],
                tc.draw(hegel::generators::booleans()),
            )
        })
        .collect();
    let required = Required {
        note,
        code,
        title: false,
    };
    let checked = check_repeated_install(required, &rows).map_err(|error| error.to_string());
    assert_eq!(checked, Ok(()), "{required:?} {rows:?}");
}

const STOCKS: &[Option<i64>] = &[None, Some(4), Some(5)];
const LOW: &[Option<i64>] = &[Some(4)];
const MISSING: &[Option<i64>] = &[None];
const KINDS: [&str; 2] = ["restore.Rack", "restore.Shelf"];

type Stock = (&'static str, Option<i64>);

fn laws_found(
    stocks: &[Stock],
    saved_after: usize,
    names_the_record: bool,
) -> Result<SavedRecordsUnderLaws, Box<dyn std::error::Error>> {
    let scope = "org_demo/dev";
    let counted = |owner: &str| {
        let mut law = reserve_law((owner, "is_counted"), &five());
        law["rule"]["program"]["body"] = json!({"result": 0, "lets": [
            {"id": 0, "ty": {"kind": "bool"},
             "op": {"kind": "exists", "path": {"alias": "self", "property": "on_hand"}}}
        ]});
        law
    };
    let shown = |owner: &str, id: &str| {
        let mut law = reserve_law((owner, id), &five());
        law["rule"]["program"]["body"]["lets"][0]["op"]["path"]["property"] = json!("shown");
        law
    };
    let mut laws = json!([
        counted("restore.Stocked"),
        shown("restore.Stocked", "shows_a_reserve"),
        reserve_law(("restore.Stocked", "keeps_a_reserve"), &five()),
        reserve_law(
            ("restore.Stocked", "keeps_the_floor"),
            &json!({"kind": "read-setting", "key": "restore.floor"})
        ),
    ]);
    if !names_the_record {
        for law in laws.as_array_mut().into_iter().flatten() {
            law["rule"]["slice"] = json!([]);
        }
    }
    let own = json!([
        counted("restore.Shelf"),
        reserve_law(("restore.Shelf", "is_filled"), &five())
    ]);
    let stated = json!([
        reserve_law(("restore.Shelf", "stays_filled"), &five())["rule"],
        shown("restore.Shelf", "stays_shown")["rule"]
    ]);
    let rows = |count: usize| {
        stocks
            .iter()
            .enumerate()
            .take(count)
            .map(|(index, (kind, stock))| {
                let on_hand = stock.map(|units| ("on_hand".to_owned(), Value::from(units)));
                put_row(*kind, shelf_id(index), on_hand.into_iter().collect())
            })
            .collect::<Vec<_>>()
    };
    let (first, first_input) = shelf_definitions((&json!([]), &json!([]), &json!([])), 1)?;
    let (second, second_input) = shelf_definitions((&laws, &own, &stated), 3)?;
    let mut store = HostStore::open_in_memory(first.clone())?;
    store.bind("scope", scope)?;
    store.install_definitions(first, first_input, Some(0), scope)?;
    if !stocks.is_empty() {
        store.commit(&writes_batch(scope, 2, rows(stocks.len())))?;
    }
    with_earlier_install_checks(|| {
        store.install_definitions(second.clone(), second_input, Some(1), scope)
    })?;
    if saved_after > 0 {
        store.commit(&writes_batch(scope, 4, rows(saved_after)))?;
    }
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
        assert_eq!(
            restored.read().receipts_after(0, 8)?,
            store.read().receipts_after(0, 8)?
        );
        drop(restored);
        let found = HostStore::diagnose_store(&target, Some(5))?;
        Ok(found.laws.ok_or("the history isn't proven")??)
    })
}

fn shelf_id(index: usize) -> String {
    format!("shelf-{index:02}")
}

const NOTHING_BREAKS: [&[Stock]; 2] = [
    &[],
    &[("restore.Rack", Some(5)), ("restore.Shelf", Some(5))],
];

#[test]
fn a_restored_store_lists_exactly_the_records_its_laws_do_not_accept() {
    for stocks in NOTHING_BREAKS {
        check_laws_found(stocks, stocks.len(), true);
    }
    assert_hegel(24, |tc| {
        let stocks: Vec<Stock> = (0..draw(&tc, 1_usize..24))
            .map(|_| {
                (
                    KINDS[draw(&tc, 0_usize..KINDS.len())],
                    STOCKS[draw(&tc, 0_usize..STOCKS.len())],
                )
            })
            .collect();
        let saved_after = draw(&tc, 1_usize..stocks.len().saturating_add(1));
        let names_the_record = tc.draw(hegel::generators::booleans());
        check_laws_found(&stocks, saved_after, names_the_record);
    });
}

fn check_laws_found(stocks: &[Stock], saved_after: usize, names_the_record: bool) {
    let listed = |kind: &str, states: &[Option<i64>]| {
        let mut records = ListedRecords::default();
        for (index, (of, stock)) in stocks.iter().enumerate() {
            if *of == kind && states.contains(stock) {
                records.count = records.count.saturating_add(1);
                records.ids.push(shelf_id(index));
            }
        }
        records.ids.truncate(MOST_RECORDS_NAMED);
        records
    };
    let mut expected = SavedRecordsUnderLaws::new();
    for kind in KINDS {
        let laws = [
            (
                "restore.stocked.keeps_a_reserve",
                Some("restore.Stocked"),
                (CommitDecides::WhenItsFieldsChange, false),
                LOW,
                MISSING,
            ),
            (
                "restore.stocked.is_counted",
                Some("restore.Stocked"),
                (CommitDecides::WhenItsFieldsChange, true),
                MISSING,
                [].as_slice(),
            ),
            (
                "restore.stocked.keeps_the_floor",
                Some("restore.Stocked"),
                (CommitDecides::Never, true),
                [].as_slice(),
                STOCKS,
            ),
            (
                "restore.stocked.shows_a_reserve",
                Some("restore.Stocked"),
                (CommitDecides::WhenItsFieldsChange, false),
                [].as_slice(),
                STOCKS,
            ),
            (
                "stays_shown",
                None,
                (CommitDecides::Never, false),
                [].as_slice(),
                STOCKS,
            ),
            (
                "restore.shelf.is_counted",
                None,
                (CommitDecides::WhenItsFieldsChange, true),
                MISSING,
                [].as_slice(),
            ),
            (
                "stays_filled",
                None,
                (CommitDecides::Never, false),
                LOW,
                MISSING,
            ),
            (
                "restore.shelf.is_filled",
                None,
                (CommitDecides::WhenItsFieldsChange, false),
                LOW,
                MISSING,
            ),
        ];
        for (law, interface, (commit, at_every_action), breaking, undecided) in laws {
            let records = SavedRecordsUnderLaw {
                interface: interface.map(str::to_owned),
                commit,
                at_every_action,
                reads_computed: ["restore.stocked.shows_a_reserve", "stays_shown"].contains(&law),
                breaking: listed(kind, breaking),
                undecided: listed(kind, undecided),
            };
            if commit == CommitDecides::Never
                || !records.breaking.ids.is_empty()
                || !records.undecided.ids.is_empty()
            {
                expected.insert((kind.to_owned(), law.to_owned()), records);
            }
        }
    }
    let found =
        laws_found(stocks, saved_after, names_the_record).map_err(|error| error.to_string());
    assert_eq!(
        found,
        Ok(expected),
        "{stocks:?} {saved_after} {names_the_record}"
    );
}

const PARTS: [&str; 2] = ["x", "y"];
const WHOLES: [(&str, &str); 3] = [
    ("a", "restore.Left"),
    ("b", "restore.Right"),
    ("c", "restore.Whole"),
];

#[derive(Clone, Copy, Debug)]
struct Change {
    of: &'static str,
    link: &'static str,
    source: &'static str,
    target: &'static str,
    note: Option<&'static str>,
}

type Row = [&'static str; 4];
type Rows = BTreeMap<Row, &'static str>;

impl Change {
    const fn edge(self) -> [&'static str; 3] {
        [self.link, self.source, self.target]
    }

    fn row(self) -> Row {
        let holder = if self.link == "peer" {
            self.of
        } else {
            "restore.Whole"
        };
        [holder, self.link, self.source, self.target]
    }

    fn written(self) -> LinkChange {
        let (object_type, link, source, target) = (
            self.of.to_owned(),
            self.link.to_owned(),
            self.source.to_owned(),
            self.target.to_owned(),
        );
        match self.note {
            Some(note) => LinkChange::Add {
                object_type,
                link,
                source,
                target,
                values: BTreeMap::from([("note".to_owned(), Value::from(note))]),
                target_type: None,
            },
            None => LinkChange::Remove {
                object_type,
                link,
                source,
                target,
                target_type: None,
            },
        }
    }
}

fn drawn_change(tc: &TestCase) -> Change {
    let (source, concrete) = WHOLES[draw(tc, 0_usize..3)];
    let note = [None, Some("n"), Some("m")][draw(tc, 0_usize..3)];
    let own = concrete != "restore.Whole";
    let link =
        ["parts", "mark", "peer"][draw(tc, 0_usize..if own || note.is_none() { 3 } else { 2 })];
    let of = if link == "peer" && note.is_none() {
        ["restore.Left", "restore.Right"][draw(tc, 0_usize..2)]
    } else if link == "peer" {
        concrete
    } else {
        ["restore.Whole", concrete][draw(tc, 0_usize..2)]
    };
    Change {
        of,
        link,
        source,
        target: PARTS[draw(tc, 0_usize..2)],
        note,
    }
}

fn free(live: &Rows) -> bool {
    live.keys().all(|row| {
        live.keys().all(|other| {
            row == other
                || row[1] == "peer"
                || row[1] != other[1]
                || (row[3] != other[3] && (row[1] != "mark" || row[2] != other[2]))
        })
    })
}

fn changed(live: &Rows, changes: &[Change]) -> Option<(Rows, bool)> {
    let edges: BTreeSet<_> = changes.iter().map(|change| change.edge()).collect();
    let mut next = live.clone();
    let mut in_order = true;
    for change in changes {
        if let Some(note) = change.note {
            next.insert(change.row(), note);
        } else {
            next.remove(&change.row());
        }
        in_order &= free(&next);
    }
    let fits = free(&next) && (in_order || edges.len() == changes.len());
    fits.then_some((next, !in_order))
}

fn assert_links(store: &HostStore, live: &Rows) -> Result<(), CellError> {
    let mut stored = Vec::new();
    for (holder, link) in [
        ("restore.Left", "peer"),
        ("restore.Right", "peer"),
        ("restore.Whole", "mark"),
        ("restore.Whole", "parts"),
    ] {
        for (source, _) in WHOLES {
            for record in store.read().links("main", holder, link, source)? {
                stored.push((
                    [holder, link, source].map(str::to_owned),
                    record.target,
                    record.values,
                ));
            }
        }
    }
    let expected: Vec<_> = live
        .iter()
        .map(|([holder, link, source, target], note)| {
            (
                [*holder, *link, *source].map(str::to_owned),
                (*target).to_owned(),
                BTreeMap::from([("note".to_owned(), Value::from(*note))]),
            )
        })
        .collect();
    assert_eq!(stored, expected);
    Ok(())
}

fn link_store() -> Result<(Model, HostStore), Box<dyn std::error::Error>> {
    let note = json!([{"id": "note", "type": {"kind": "text"}}]);
    let peer = json!([{
        "id": "peer", "target": "restore.Part", "properties": note,
        "cardinality": {"to": "many", "from": "many"}
    }]);
    let types: Vec<norn_ir::ObjectTypeDef> = serde_json::from_value(json!([
        {"name": "restore.Part", "properties": [{"id": "name", "type": {"kind": "text"}}]},
        {"name": "restore.Whole", "properties": [{"id": "name", "type": {"kind": "text"}}], "links": [
            {"id": "parts", "target": "restore.Part", "properties": note, "cardinality": {"to": "many", "from": "one"}},
            {"id": "mark", "target": "restore.Part", "properties": note, "cardinality": {"to": "one", "from": "one"}},
        ]},
        {"name": "restore.Left", "extends": "restore.Whole", "properties": [], "links": peer},
        {"name": "restore.Right", "extends": "restore.Whole", "properties": [], "links": peer},
    ]))?;
    let model = Model::from_definitions(&types, &[])?;
    let mut store = HostStore::open_in_memory(model.clone())?;
    store.bind("scope", "org_demo/dev")?;
    let named = || BTreeMap::from([("name".to_owned(), Value::from("n"))]);
    store.commit(&writes_batch(
        "org_demo/dev",
        1,
        WHOLES
            .into_iter()
            .map(|(id, concrete)| put_row(concrete, id, named()))
            .chain(
                PARTS
                    .into_iter()
                    .map(|id| put_row("restore.Part", id, named())),
            )
            .collect(),
    ))?;
    Ok((model, store))
}

const WITHOUT_OPENED_REPORTS: engine_release::EngineVersion = engine_release::EngineVersion {
    reads_through: engine_release::OPENED_REPORTS_VERSION.saturating_sub(1),
    ..engine_release::THIS_ENGINE
};

fn refuses_newer(path: &std::path::Path) -> Result<bool, Box<dyn std::error::Error>> {
    let engine = norn_cell::engine::NativeEngine::open_read_only(path)?;
    let stamp = engine_release::stored_version(&engine)?;
    engine_release::admit(&stamp, engine_release::THIS_ENGINE)?;
    match engine_release::admit(&stamp, WITHOUT_OPENED_REPORTS) {
        Ok(_) => Ok(false),
        Err(CellError::EngineDowngrade { cell, engine, .. }) => {
            assert_eq!(cell, engine_release::OPENED_REPORTS_VERSION);
            assert_eq!(engine, WITHOUT_OPENED_REPORTS.reads_through);
            Ok(true)
        }
        Err(other) => Err(other.into()),
    }
}

fn check_opened_reports(openings: &[bool]) -> Result<(), Box<dyn std::error::Error>> {
    let scope = "org_demo/dev";
    let dir = tempfile::tempdir()?;
    let (source, target) = (
        dir.path().join("source.sqlite"),
        dir.path().join("restored.sqlite"),
    );
    let mut store = HostStore::open(&source, model(), StoreOptions::default())?;
    store.bind("scope", scope)?;
    let mut expected = Vec::new();
    for (time, opens) in (1_u64..).zip(openings) {
        let entry = OpenedReports {
            reports: vec![OpenedReport {
                view_id: "restore.items".to_owned(),
                limit: 5,
                key_fields: Vec::new(),
                found: None,
                markings: vec!["restore.private".to_owned()],
            }],
            snapshot_version: time,
            actor: "reader".to_owned(),
            purpose: "review".to_owned(),
            revealed_at: time,
        };
        let mut next = batch(time);
        if *opens {
            next = CommitBatch {
                world: next.world,
                scope: next.scope,
                logical_time: next.logical_time,
                idempotency_key: next.idempotency_key,
                events: vec![entry.ledger_event()?],
                ..CommitBatch::default()
            };
            expected.push(entry);
        }
        store.commit(&next)?;
        let record = store
            .export_record(store.export_commit_count()?)?
            .ok_or("the commit has no export record")?;
        let storage = record.storage_version.as_option();
        engine_release::admit_export(storage, engine_release::THIS_ENGINE)?;
        assert_eq!(
            engine_release::admit_export(storage, WITHOUT_OPENED_REPORTS).is_err(),
            *opens
        );
    }
    let entries = |store: &HostStore| -> Result<Vec<_>, CellError> {
        let ledger = store.read().ledger(1)?;
        let opened = ledger
            .iter()
            .filter_map(|entry| OpenedReports::from_ledger_event(&entry.event));
        Ok(opened.collect())
    };
    assert_eq!(entries(&store)?, expected);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let mut exporter = Exporter::local(&dir.path().join("export"))?;
        export_all(&store, &mut exporter).await;
        super::common::restore_with_source_identity(&mut exporter, &target, model(), scope).await?;
        Ok::<_, Box<dyn std::error::Error>>(())
    })?;
    drop(store);
    for path in [&source, &target] {
        assert_eq!(refuses_newer(path)?, !expected.is_empty());
        let kept = HostStore::open(path, model(), StoreOptions::default())?;
        assert_eq!(entries(&kept)?, expected);
        drop(kept);
        assert_eq!(refuses_newer(path)?, !expected.is_empty());
    }
    Ok(())
}

#[hegel::test(cases(24))]
fn only_a_store_with_an_opened_report_needs_the_engine_that_knows_it(tc: TestCase) {
    let openings: Vec<bool> = (0..draw(&tc, 1_usize..5))
        .map(|_| draw(&tc, 0_u8..3) == 0)
        .collect();
    let checked = check_opened_reports(&openings).map_err(|error| error.to_string());
    assert_eq!(checked, Ok(()), "{openings:?}");
}

#[derive(Clone, Copy, Debug)]
struct Linking {
    adds: bool,
    marked_end: bool,
    marked_read: bool,
}

impl Linking {
    const fn uses_marked_data(self) -> bool {
        self.marked_end || self.marked_read
    }

    fn written(self) -> LinkChange {
        let (link, target) = if self.marked_end {
            ("closed", "shut")
        } else {
            ("open", "other")
        };
        if self.adds {
            return add_link("restore.Open", link, "one", target);
        }
        LinkChange::Remove {
            object_type: "restore.Open".to_owned(),
            link: link.to_owned(),
            source: "one".to_owned(),
            target: target.to_owned(),
            target_type: None,
        }
    }
}

fn store_with_a_marked_type(
    path: &std::path::Path,
) -> Result<(Model, HostStore), Box<dyn std::error::Error>> {
    let scope = "org_demo/dev";
    let name = json!([{"id": "name", "type": {"kind": "text"}}]);
    let link = |id: &str, target: &str| json!({"id": id, "target": target, "cardinality": {"to": "many", "from": "many"}});
    let types: Vec<norn_ir::ObjectTypeDef> = serde_json::from_value(json!([
        {"name": "restore.Shut", "properties": name, "markings": ["restore.private"]},
        {"name": "restore.Open", "properties": name,
            "links": [link("open", "restore.Open"), link("closed", "restore.Shut")]},
    ]))?;
    let model = Model::from_definitions(&types, &[])?;
    let mut store = HostStore::open(path, model.clone(), StoreOptions::default())?;
    store.bind("scope", scope)?;
    let named = || BTreeMap::from([("name".to_owned(), Value::from("n"))]);
    store.commit(&writes_batch(
        scope,
        1,
        [
            ("restore.Open", "one"),
            ("restore.Open", "other"),
            ("restore.Shut", "shut"),
        ]
        .map(|(of, id)| put_row(of, id, named()))
        .into(),
    ))?;
    Ok((model, store))
}

fn marked_read(store: &HostStore) -> Result<norn_kernel::FactExpectation, CellError> {
    let version = store.read().version("main", "restore.Shut", "shut")?;
    Ok(norn_kernel::FactExpectation {
        key: norn_kernel::FactKey::new("restore.Shut", "shut"),
        expected: norn_kernel::FactVersion(version),
    })
}

fn assert_tried(
    source: &std::path::Path,
    stops_at: Option<u64>,
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let scratch = dir.path().join("scratch");
    std::fs::create_dir(&scratch)?;
    let backup = HostStore::backup_proven_prefix_sync(
        source,
        &dir.path().join("backup"),
        None,
        |_| Ok(()),
        Some(&scratch),
    )?;
    let tried = HostStore::diagnose_and_try_sync(source, None, &scratch, None)?.1?;
    assert_eq!(backup.trial.ok_or("no restore was tried")??, tried);
    assert_eq!(std::fs::read_dir(&scratch)?.count(), 0);
    let commits = backup.manifest.head_commit_seq;
    let restorable = stops_at.map_or(commits, |commit| commit.saturating_sub(1));
    assert_eq!(tried.works(), stops_at.is_none());
    assert_eq!((tried.through, tried.head_commit), (commits, commits));
    assert_eq!(tried.stopped.map(|stop| stop.commit), stops_at.map(Some));
    assert_eq!(tried.restorable_through, Some(restorable));
    let kept = HostStore::restore_proven_prefix_sync(
        source,
        &dir.path().join("kept.sqlite"),
        &dir.path().join("staging"),
        Some(restorable),
        StoreOptions::default(),
        None,
    )?;
    assert_eq!(kept.report.ledger_head.commits, restorable);
    assert_eq!(kept.report.left_out, commits.saturating_sub(restorable));
    Ok(())
}

fn check_marked_history(history: &[Linking]) -> Result<(), Box<dyn std::error::Error>> {
    let scope = "org_demo/dev";
    let home = tempfile::tempdir()?;
    let source = home.path().join("source.sqlite");
    let (model, mut store) = store_with_a_marked_type(&source)?;
    let mut first = None;
    for (time, step) in (2_u64..).zip(history) {
        let mut batch = links_batch(scope, time, vec![step.written()]);
        if step.marked_read {
            batch.marking_reads = vec![marked_read(&store)?];
        }
        if step.uses_marked_data() {
            let refused = store.commit(&batch);
            assert!(matches!(refused, Err(CellError::ClassifiedLinkMutation)));
        }
        let saved = with_earlier_link_markings(|| store.commit(&batch))?;
        if step.uses_marked_data() && first.is_none() {
            first = Some(saved.receipt().body.commit_seq);
        }
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("restored.sqlite");
        let mut exporter = Exporter::local(&dir.path().join("export"))?;
        export_all(&store, &mut exporter).await;
        let restored =
            super::common::restore_with_source_identity(&mut exporter, &path, model, scope).await;
        let stopped_at = match restored {
            Ok(_) => None,
            Err(RestoreError::MarkedLink(commit)) => Some(commit),
            Err(other) => return Err(other.into()),
        };
        assert_eq!(stopped_at, first);
        assert_eq!(path.exists(), first.is_none());
        Ok::<_, Box<dyn std::error::Error>>(())
    })?;
    drop(store);
    assert_tried(&source, first)
}

fn check_followed_link(marked: bool, followed: bool) -> Result<(), Box<dyn std::error::Error>> {
    type Host =
        SqliteCell<norn_kernel::FactEvent, JsonObject, JsonObject, norn_cell::engine::NativeEngine>;
    let scope = "org_demo/dev";
    let home = tempfile::tempdir()?;
    let source = home.path().join("source.sqlite");
    let (_, mut store) = store_with_a_marked_type(&source)?;
    let link = add_link("restore.Open", "open", "one", "other");
    let mut batch = links_batch(scope, 2, vec![link]);
    if marked {
        batch.marking_reads = vec![marked_read(&store)?];
    }
    with_earlier_link_markings(|| store.commit(&batch))?;
    let carried = store
        .read()
        .link_markings("main", "restore.Open", "open", "one", "other")?;
    assert_eq!(carried.is_empty(), !marked);

    let mut host: Host = SqliteCell::new(
        store,
        scope,
        |command: &norn_kernel::Command<JsonObject>| command.payload.clone(),
    )?;
    let (one, other) = (
        norn_kernel::FactKey::new("restore.Open", "one"),
        norn_kernel::FactKey::new("restore.Open", "other"),
    );
    let targets = host
        .read_link_targets(&one, "open", 8, 1024)?
        .ok_or("the links can't be read")?;
    assert_eq!(targets.len(), 1);
    let mut change = norn_kernel::CellCommit::empty();
    change.links = vec![norn_kernel::LinkWrite {
        key: norn_kernel::LinkKey::new(other, "open", one.clone()),
        expected: norn_kernel::FactVersion::ABSENT,
        mutation: norn_kernel::LinkMutation::Add {
            values: serde_json::from_value(json!({}))?,
        },
    }];
    if followed {
        change.link_reads = vec![norn_kernel::LinkReadExpectation {
            source: one,
            link: "open".into(),
            held_by: None,
            targets,
        }];
    }
    let before = host.owner().read().dump()?;
    let saved = host.commit(change.clone());
    if marked && followed {
        assert!(
            matches!(saved, Err(norn_kernel::CommitError::ClassifiedLinkMutation)),
            "{saved:?}"
        );
        assert_eq!(host.owner().read().dump()?, before);
        with_earlier_link_markings(|| host.commit(change)).map_err(|error| format!("{error:?}"))?;
    } else {
        saved.map_err(|error| format!("{error:?}"))?;
    }
    drop(host);
    assert_tried(&source, marked.then_some(2))
}

#[test]
fn a_save_that_followed_a_marked_link_changes_no_link() {
    for marked in [false, true] {
        for followed in [false, true] {
            let checked = check_followed_link(marked, followed).map_err(|error| error.to_string());
            assert_eq!(checked, Ok(()), "{marked} {followed}");
        }
    }
}

fn check_partly_proven(commits: u64, lost: u64) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let at = |name: &str| dir.path().join(name);
    let mut store = HostStore::open(&at("source"), model(), StoreOptions::default())?;
    store.bind("scope", "org_demo/dev")?;
    for n in 1..=commits {
        store.commit(&batch(n))?;
    }
    drop(store);
    let proven = commits.saturating_sub(lost);
    let raw = rusqlite::Connection::open(at("source"))?;
    raw.execute(
        "DELETE FROM _norn_export_journal WHERE commit_seq > ?1",
        [i64::try_from(proven)?],
    )?;
    drop(raw);
    std::fs::create_dir(at("scratch"))?;
    let tried = HostStore::diagnose_and_try_sync(&at("source"), None, &at("scratch"), None)?.1?;
    let backup = HostStore::backup_proven_prefix_sync(
        &at("source"),
        &at("backup"),
        None,
        |_| Ok(()),
        Some(&at("scratch")),
    )?;
    assert_eq!(backup.trial.ok_or("no restore was tried")??, tried);
    assert_eq!((tried.through, tried.head_commit), (proven, commits));
    assert_eq!(
        (&tried.stopped, tried.restorable_through),
        (&None, Some(proven))
    );
    let restored = HostStore::restore_proven_prefix_sync(
        &at("source"),
        &at("target"),
        &at("staging"),
        None,
        StoreOptions::default(),
        None,
    );
    assert_eq!(tried.works(), lost == 0);
    assert_eq!(restored.is_ok(), lost == 0, "{restored:?}");
    Ok(())
}

#[hegel::test(cases(12))]
fn a_tried_restore_works_only_if_the_whole_history_restores(tc: TestCase) {
    let commits = draw(&tc, 1_u64..6);
    let lost = draw(&tc, 0_u64..commits);
    let checked = check_partly_proven(commits, lost).map_err(|error| error.to_string());
    assert_eq!(checked, Ok(()), "{commits} {lost}");
}

fn assert_cut(
    restored: Result<norn_cell::RestoreReport, RestoreError>,
    target: &std::path::Path,
    records: &[ExportRecord],
    cut: u64,
) -> Result<(), Box<dyn std::error::Error>> {
    let commits = u64::try_from(records.len())?;
    if cut == 0 || cut > commits {
        let refused = if cut == 0 {
            matches!(restored, Err(RestoreError::EmptyExport))
        } else {
            matches!(
                restored,
                Err(RestoreError::CutPastProven { cut: at, proven_through, head_commit })
                    if (at, proven_through, head_commit) == (cut, commits, commits)
            )
        };
        assert!(refused, "{restored:?}");
        assert!(!target.exists());
        return Ok(());
    }
    assert_eq!(restored?.left_out, commits.saturating_sub(cut));
    let kept = HostStore::open(target, model(), StoreOptions::default())?;
    assert_eq!(kept.export_commit_count()?, cut);
    for (seq, record) in (1..=cut).zip(records) {
        assert_eq!(kept.export_record(seq)?.as_ref(), Some(record));
    }
    Ok(())
}

fn check_cut(commits: u64, cut: u64) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let at = |name: &str| dir.path().join(name);
    let mut store = HostStore::open(&at("source"), model(), StoreOptions::default())?;
    store.bind("scope", "org_demo/dev")?;
    for n in 1..=commits {
        store.commit(&batch(n))?;
    }
    let records = (1..=commits)
        .filter_map(|seq| store.export_record(seq).transpose())
        .collect::<Result<Vec<_>, _>>()?;
    drop(store);
    let without = norn_cell::WithoutSights { restored_at: None };
    HostStore::backup_proven_prefix_sync(&at("source"), &at("backup"), None, |_| Ok(()), None)?;
    let from_store = HostStore::restore_proven_prefix_sync(
        &at("source"),
        &at("from-store"),
        &at("staging"),
        Some(cut),
        StoreOptions::default(),
        None,
    );
    let from_backup = HostStore::restore_export_sync(
        &at("backup"),
        &at("from-backup"),
        Some(cut),
        StoreOptions::default(),
        Some(norn_cell::RestoreSights::Without(without)),
    );
    let from_store = from_store.map(|restored| restored.report);
    assert_cut(from_store, &at("from-store"), &records, cut)?;
    assert_cut(from_backup, &at("from-backup"), &records, cut)
}

#[hegel::test(cases(16))]
fn a_restore_keeps_exactly_the_commits_up_to_a_stated_cut(tc: TestCase) {
    let commits = draw(&tc, 1_u64..6);
    let cut = draw(&tc, 0_u64..8);
    let checked = check_cut(commits, cut).map_err(|error| error.to_string());
    assert_eq!(checked, Ok(()), "{commits} {cut}");
}

fn grouped(
    records: Vec<ExportRecord>,
    end: u64,
) -> Result<Vec<ExportRecord>, Box<dyn std::error::Error>> {
    let mut previous = None;
    let mut together = Vec::new();
    for mut record in records {
        let body = &mut record.receipt.body;
        if (3..=end).contains(&body.commit_seq) {
            body.atomic_through = norn_cell::AtomicBackfillSpan::from_option(Some(end));
        }
        record.receipt.hash = crate::codec::hash_json(&record.receipt.body)?;
        if let Some(hash) = previous {
            record.previous = hash;
        }
        previous = Some(record.hash()?);
        together.push(record);
    }
    Ok(together)
}

fn check_cut_in_a_group(
    after: u64,
    grouped_after: u64,
    cut: u64,
) -> Result<(), Box<dyn std::error::Error>> {
    let scope = "org_demo/dev";
    let none = json!([]);
    let (first, first_input) = shelf_definitions((&none, &none, &none), 1)?;
    let law = json!([reserve_law(("restore.Stocked", "keeps_a_reserve"), &five())]);
    let (second, second_input) = shelf_definitions((&law, &none, &none), 3)?;
    let filled = |time: u64| {
        let on_hand = BTreeMap::from([("on_hand".to_owned(), Value::from(9_i64))]);
        let row = put_row("restore.Shelf", format!("s-{time}"), on_hand);
        writes_batch(scope, time, vec![row])
    };
    let mut store = HostStore::open_in_memory(first.clone())?;
    store.bind("scope", scope)?;
    store.install_definitions(first, first_input, Some(0), scope)?;
    store.commit(&filled(2))?;
    store.install_definitions(second, second_input, Some(1), scope)?;
    let commits = after.saturating_add(3);
    for time in 4..=commits {
        store.commit(&filled(time))?;
    }
    let records = (1..=commits)
        .filter_map(|seq| store.export_record(seq).transpose())
        .collect::<Result<Vec<_>, _>>()?;
    let end = grouped_after.saturating_add(3);
    let records = grouped(records, end)?;

    let dir = tempfile::tempdir()?;
    let at = |name: &str| dir.path().join(name);
    let backup = at("backup");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let mut exporter = Exporter::local(&backup)?;
        for record in &records {
            exporter.append(record).await?;
        }
        Ok::<_, ExportError>(())
    })?;
    let from_backup = |target: &str, through| {
        HostStore::restore_export_sync(
            &backup,
            &at(target),
            through,
            StoreOptions::default(),
            Some(norn_cell::RestoreSights::Without(
                norn_cell::WithoutSights { restored_at: None },
            )),
        )
    };
    from_backup("cell", None)?;
    let from_cell = HostStore::restore_proven_prefix_sync(
        &at("cell"),
        &at("from-cell"),
        &at("staging"),
        Some(cut),
        StoreOptions::default(),
        None,
    )
    .map(|restored| restored.report);
    for (restored, target) in [
        (from_backup("from-backup", Some(cut)), "from-backup"),
        (from_cell, "from-cell"),
    ] {
        if (3..end).contains(&cut) {
            assert!(
                matches!(
                    restored,
                    Err(RestoreError::CutInsideGroup { cut: at, before: 2 }) if at == cut
                ),
                "{target} {restored:?}"
            );
            assert!(!at(target).exists());
            continue;
        }
        let report = restored?;
        assert_eq!(report.ledger_head.commits, cut);
        assert_eq!(report.left_out, commits.saturating_sub(cut));
    }
    Ok(())
}

#[hegel::test(cases(16))]
fn a_cut_never_splits_a_group_of_commits(tc: TestCase) {
    let after = draw(&tc, 1_u64..5);
    let grouped_after = draw(&tc, 1_u64..after.saturating_add(1));
    let cut = draw(&tc, 1_u64..after.saturating_add(4));
    let checked =
        check_cut_in_a_group(after, grouped_after, cut).map_err(|error| error.to_string());
    assert_eq!(checked, Ok(()), "{after} {grouped_after} {cut}");
}

#[hegel::test(cases(48))]
fn a_restore_stops_at_the_first_link_change_that_used_marked_data(tc: TestCase) {
    let rare = || draw(&tc, 0_u8..4) == 0;
    let history: Vec<_> = (0..draw(&tc, 1_usize..6))
        .map(|_| Linking {
            adds: draw(&tc, 0_u8..2) == 0,
            marked_end: rare(),
            marked_read: rare(),
        })
        .collect();
    let checked = check_marked_history(&history).map_err(|error| error.to_string());
    assert_eq!(checked, Ok(()), "{history:?}");
}

const WITHOUT_LINK_ORDER: engine_release::EngineVersion = engine_release::EngineVersion {
    reads_through: engine_release::JOINED_MARKINGS_VERSION,
    ..engine_release::THIS_ENGINE
};

fn check_link_history(history: &[(bool, Vec<Change>)]) -> Result<(), Box<dyn std::error::Error>> {
    let (model, mut store) = link_store()?;
    let (mut live, mut versions) = (Rows::new(), BTreeMap::new());
    for (time, (earlier, changes)) in (2_u64..).zip(history) {
        let batch = links_batch(
            "org_demo/dev",
            time,
            changes.iter().map(|change| change.written()).collect(),
        );
        let before = (store.read().dump()?, store.verified_head()?);
        let mut outcome = if *earlier {
            with_earlier_link_order(|| store.commit(&batch))
        } else {
            store.commit(&batch)
        };
        let refused = *earlier && outcome.is_err();
        if refused {
            assert_eq!((store.read().dump()?, store.verified_head()?), before);
            outcome = store.commit(&batch);
        }
        if let Some((next, reordered)) = changed(&live, changes) {
            let expected: Vec<_> = changes
                .iter()
                .map(|change| {
                    let version = versions.entry(change.edge()).or_insert(0_u64);
                    *version = version.saturating_add(1);
                    (
                        change.of.to_owned(),
                        change.edge().map(str::to_owned),
                        *version,
                    )
                })
                .collect();
            let recorded: Vec<_> = outcome?
                .receipt()
                .body
                .linked
                .iter()
                .map(|row| {
                    (
                        row.object_type.clone(),
                        [row.link.clone(), row.source.clone(), row.target.clone()],
                        row.version,
                    )
                })
                .collect();
            assert_eq!(recorded, expected);
            assert_eq!(refused, *earlier && reordered);
            let record = store
                .export_record(store.export_commit_count()?)?
                .ok_or("the commit has no export record")?;
            let storage = record.storage_version.as_option();
            let written = if reordered {
                engine_release::LINK_ORDER_VERSION
            } else {
                engine_release::STORAGE_VERSION
            };
            assert_eq!(storage, Some(written));
            engine_release::admit_export(storage, engine_release::THIS_ENGINE)?;
            assert_eq!(
                engine_release::admit_export(storage, WITHOUT_LINK_ORDER).is_err(),
                reordered
            );
            live = next;
        } else {
            assert!(matches!(outcome, Err(CellError::LinkTaken { .. })));
            assert_eq!((store.read().dump()?, store.verified_head()?), before);
        }
        assert_links(&store, &live)?;
    }
    assert_restores(&store, model, &live)
}

fn assert_restores(
    store: &HostStore,
    model: Model,
    live: &Rows,
) -> Result<(), Box<dyn std::error::Error>> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("restored.sqlite");
        let mut exporter = Exporter::local(&dir.path().join("export"))?;
        export_all(store, &mut exporter).await;
        let report = super::common::restore_with_source_identity(
            &mut exporter,
            &path,
            model.clone(),
            "org_demo/dev",
        )
        .await?;
        assert_eq!(report.ledger_head, store.read().verify_ledger()?);
        let restored = HostStore::open(&path, model, StoreOptions::default())?;
        assert_links(&restored, live)?;
        assert_eq!(
            restored.read().dump()?,
            with_gap(store.read().dump()?, &report)
        );
        Ok(())
    })
}

#[hegel::test(cases(200))]
fn link_changes_do_not_depend_on_their_order_and_restore_as_recorded(tc: TestCase) {
    let history: Vec<_> = (0..draw(&tc, 1_usize..7))
        .map(|_| {
            let earlier = draw(&tc, 0_u8..2) == 0;
            let changes = (0..draw(&tc, 1_usize..5))
                .map(|_| drawn_change(&tc))
                .collect();
            (earlier, changes)
        })
        .collect();
    if let Err(error) = check_link_history(&history) {
        panic!("{error}");
    }
}

#[test]
fn one_link_named_by_two_subtypes_keeps_its_given_order() {
    let add = Change {
        of: "restore.Left",
        link: "peer",
        source: "a",
        target: "x",
        note: Some("n"),
    };
    let remove = Change {
        of: "restore.Right",
        note: None,
        ..add
    };
    for earlier in [false, true] {
        for pair in [vec![add, remove], vec![remove, add]] {
            check_link_history(&[(earlier, pair)]).expect("the history restores");
        }
    }
}

#[test]
fn only_a_move_that_needs_the_new_order_is_marked() {
    let change = |source, target, note| Change {
        of: "restore.Whole",
        link: "mark",
        source,
        target,
        note,
    };
    let link = |source, target| change(source, target, Some("n"));
    let unlink = |source, target| change(source, target, None);
    for (held, changes, marked) in [
        (
            vec![link("a", "x")],
            vec![link("b", "x"), unlink("a", "x")],
            true,
        ),
        (
            vec![link("a", "x")],
            vec![unlink("a", "x"), link("b", "x")],
            false,
        ),
        (vec![], vec![link("b", "x"), unlink("a", "x")], false),
        (vec![], vec![link("a", "x")], false),
    ] {
        let live = held.iter().map(|change| (change.row(), "n")).collect();
        assert_eq!(
            changed(&live, &changes).map(|(_, needs)| needs),
            Some(marked)
        );
        let mut history = vec![(false, changes)];
        if !held.is_empty() {
            history.insert(0, (false, held));
        }
        check_link_history(&history).expect("the history restores");
    }
}

fn check_newer_record(commits: u64, above: u32) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let (source, target, staging) = (
        dir.path().join("source.sqlite"),
        dir.path().join("target.sqlite"),
        dir.path().join("staging"),
    );
    let mut store = HostStore::open(&source, model(), StoreOptions::default())?;
    store.bind("scope", "org_demo/dev")?;
    for n in 1..=commits {
        store.commit(&batch(n))?;
    }
    let mut record = store.export_record(commits)?.ok_or("no last record")?;
    drop(store);
    let newer = engine_release::THIS_ENGINE
        .reads_through
        .saturating_add(above);
    record.storage_version = norn_cell::export::ExportStorageVersion::from_option(Some(newer));
    let raw = rusqlite::Connection::open(&source)?;
    let changed = raw.execute(
        "UPDATE _norn_export_journal SET record = ?1, hash = ?2 WHERE commit_seq = ?3",
        rusqlite::params![
            String::from_utf8(record.bytes()?)?,
            record.hash()?,
            i64::try_from(commits)?
        ],
    )?;
    drop(raw);
    assert_eq!(changed, 1);
    let restored = HostStore::restore_proven_prefix_sync(
        &source,
        &target,
        &staging,
        Some(commits),
        StoreOptions::default(),
        None,
    );
    assert!(
        matches!(
            &restored,
            Err(RestoreError::Cell(CellError::EngineDowngrade { cell, .. })) if *cell == newer
        ),
        "{restored:?}"
    );
    assert_eq!((staging.exists(), target.exists()), (false, false));
    Ok(())
}

#[hegel::test(cases(8))]
fn a_record_this_engine_cannot_read_stops_a_restore_before_it_writes(tc: TestCase) {
    let (commits, above) = (draw(&tc, 1_u64..5), draw(&tc, 1_u32..5));
    if let Err(error) = check_newer_record(commits, above) {
        panic!("{error}");
    }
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
