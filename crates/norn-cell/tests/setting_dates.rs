use super::builders::install_input;
use super::common::{export_all, restore_with_source_identity};
use norn_cell::engine::NativeEngine;
use norn_cell::export::Exporter;
use norn_cell::model::{ModelDefinitionSnapshot, StatedMarkings};
use norn_cell::test_door::with_earlier_install_checks;
use norn_cell::{CellError, HostStore, InstalledDefinitionInput, Model, StoreOptions};
use norn_ir::{ArtifactEnvelope, RuntimeValue};
use serde_json::{Value as Json, json};

type Outcome<T> = Result<T, Box<dyn std::error::Error>>;
type Dates = (&'static str, Option<&'static str>);

const SCOPE: &str = "example/a";
const READABLE: Dates = ("2026-01-01", None);
const UNREADABLE: [Dates; 3] = [
    ("soon", None),
    ("2026-01-01", Some("2026-02-30")),
    ("", Some("later")),
];

fn artifact(kind: &str, name: &str, payload: &Json) -> Json {
    json!({"irVersion": "0.1", "artifactId": format!("yard.{name}.{kind}"),
        "kind": kind, "namespace": "yard", "name": name, "version": "1.0.0",
        "lifecycle": "active", "scope": {}, "dependencies": [],
        "provenance": {"source": "system"}, "payload": payload})
}

fn setting(name: &str, (from, to): Dates) -> Json {
    let mut payload = json!({"settingVersion": "0.1", "settingKey": format!("yard.{name}"),
        "valueType": "boolean", "value": true, "effectiveFrom": from,
        "review": {"state": "active"}, "scopeRequired": []});
    if let Some(to) = to {
        payload["effectiveTo"] = json!(to);
    }
    artifact("setting", name, &payload)
}

fn unreadable(name: &str, (from, to): Dates) -> Vec<String> {
    [("effectiveFrom", Some(from)), ("effectiveTo", to)]
        .into_iter()
        .filter_map(|(field, text)| text.map(|text| (field, text)))
        .filter(|(_, text)| *text != READABLE.0)
        .map(|(field, text)| format!("yard.{name} ({field} {text:?}) in yard.{name}.setting"))
        .collect()
}

fn definitions(
    settings: &[Json],
    with_type: bool,
    at: u64,
) -> Outcome<(Model, InstalledDefinitionInput)> {
    let object =
        json!({"name": "yard.Box", "properties": [{"id": "label", "type": {"kind": "text"}}]});
    let mut set = settings.to_vec();
    let mut object_types = Vec::new();
    if with_type {
        object_types.push(serde_json::from_value(object.clone())?);
        let payload = json!({"entityVersion": "2.0", "objectType": object});
        set.push(artifact("entity", "Box", &payload));
    }
    let artifacts: Vec<ArtifactEnvelope> = serde_json::from_value(json!(set))?;
    let model = Model::from_snapshot(
        &ModelDefinitionSnapshot {
            object_types,
            property_types: Vec::new(),
            interfaces: Vec::new(),
            binding_indexes: Vec::new(),
            law_artifacts: Vec::new(),
            setting_artifacts: serde_json::from_value(json!(settings))?,
            membership: None,
            derived_aggregates: Vec::new(),
            reversals: Vec::new(),
        },
        &StatedMarkings::of_artifacts(&artifacts)?,
    )?;
    let canonical = RuntimeValue::from_json(json!(set))?.canonical_json()?;
    let set = String::from_utf8(canonical)?;
    Ok((
        model,
        install_input(set, format!("{at:064x}"), json!({}), at),
    ))
}

fn check_change(with_type: bool, kept: Dates, added: Dates) -> Outcome<()> {
    let (first, first_input) = definitions(&[setting("kept", kept)], with_type, 1)?;
    let mut store = HostStore::open_in_memory(first.clone())?;
    store.bind("scope", SCOPE)?;
    with_earlier_install_checks(|| store.install_definitions(first, first_input, Some(0), SCOPE))?;
    let commits = store.export_commit_count()?;
    let change = [setting("kept", kept), setting("added", added)];
    let (second, second_input) = definitions(&change, with_type, 2)?;
    let mut expected = unreadable("kept", kept);
    expected.extend(unreadable("added", added));
    expected.sort();
    for refused in [
        store.check_definitions(&second, &second_input, Some(1)),
        store.install_definitions(second.clone(), second_input.clone(), Some(1), SCOPE),
    ] {
        let Err(CellError::SettingDatesUnreadable {
            settings: mut named,
        }) = refused
        else {
            return Err(format!("the change is not refused for its dates: {refused:?}").into());
        };
        named.sort();
        assert_eq!(named, expected);
    }
    assert_eq!(store.read().active_definitions_version()?, Some(1));
    assert_eq!(store.export_commit_count()?, commits);
    let corrected = [setting("kept", READABLE), setting("added", READABLE)];
    let (third, third_input) = definitions(&corrected, with_type, 3)?;
    store.install_definitions(third, third_input, Some(1), SCOPE)?;
    assert_eq!(store.read().active_definitions_version()?, Some(2));
    Ok(())
}

#[test]
fn a_definition_change_names_every_unreadable_setting_date_and_writes_nothing() -> Outcome<()> {
    for with_type in [false, true] {
        for dates in UNREADABLE {
            for (kept, added) in [(dates, READABLE), (READABLE, dates), (dates, dates)] {
                check_change(with_type, kept, added)?;
            }
        }
    }
    Ok(())
}

async fn check_repeat(with_type: bool, dates: Dates) -> Outcome<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("cell.sqlite");
    let (model, input) = definitions(&[setting("kept", dates)], with_type, 1)?;
    let provision = || -> Result<HostStore<NativeEngine>, CellError> {
        let engine = NativeEngine::open(&path, StoreOptions::default())?;
        HostStore::provision_definitions(engine, model.clone(), &input, SCOPE)
    };
    let first = with_earlier_install_checks(provision)?;
    let commits = first.export_commit_count()?;
    drop(first);
    let again = provision()?;
    assert_eq!(again.read().active_definitions_version()?, Some(1));
    assert_eq!(again.export_commit_count()?, commits);
    drop(again);
    let opened = HostStore::open(&path, model.clone(), StoreOptions::default())?;
    let mut exporter = Exporter::local(&directory.path().join("export"))?;
    export_all(&opened, &mut exporter).await;
    let target = directory.path().join("restored.sqlite");
    let report = restore_with_source_identity(&mut exporter, &target, model.clone(), SCOPE).await?;
    assert_eq!(report.ledger_head, opened.read().verify_ledger()?);
    let restored = HostStore::open(&target, model, StoreOptions::default())?;
    assert_eq!(
        restored.read().installed_definitions(None)?,
        opened.read().installed_definitions(None)?
    );
    drop(restored);
    let laws = HostStore::diagnose_store(&target, Some(5))?.laws;
    let laws = laws.ok_or("the history isn't proven")?;
    assert_eq!(laws.is_ok(), !with_type, "{laws:?}");
    Ok(())
}

#[test]
fn a_repeated_setup_a_reopening_and_a_restore_keep_the_installed_settings() -> Outcome<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    for with_type in [false, true] {
        for dates in UNREADABLE {
            runtime.block_on(check_repeat(with_type, dates))?;
        }
    }
    Ok(())
}
