use super::builders::install_input;
use norn_cell::model::{ModelDefinitionSnapshot, StatedMarkings};
use norn_cell::{CellError, HostStore, InstalledDefinitionInput, Model};
use norn_ir::{ArtifactEnvelope, RuntimeValue};
use serde_json::{Value as Json, json};

type Outcome<T> = Result<T, Box<dyn std::error::Error>>;

const SCOPE: &str = "example/a";
const MODELS: [Option<&str>; 3] = [None, Some("keeper"), Some("lead")];
const SETS: [&[&str]; 6] = [
    &[],
    &["keeper"],
    &["lead"],
    &["keeper", "keeper"],
    &["keeper", "lead"],
    &["lead", "keeper"],
];

fn artifact(kind: &str, name: &str, payload: &Json) -> Json {
    json!({"irVersion": "0.1", "artifactId": format!("yard.{name}.{kind}"),
        "kind": kind, "namespace": "yard", "name": name, "version": "1.0.0",
        "lifecycle": "active", "scope": {}, "dependencies": [],
        "provenance": {"source": "system"}, "payload": payload})
}

fn members(role: &str) -> Json {
    json!({"membershipVersion": "0.1", "objectType": "yard.Worker", "subject": "person",
        "status": "status", "active": ["active"], "timezone": "UTC",
        "keepers": {"property": "role", "anyOf": [role]}, "withoutRecord": []})
}

fn definitions(
    in_the_model: Option<&str>,
    in_the_set: &[&str],
    at: u64,
) -> Outcome<(Model, InstalledDefinitionInput)> {
    let properties =
        ["person", "status", "role"].map(|id| json!({"id": id, "type": {"kind": "text"}}));
    let object = json!({"name": "yard.Worker", "properties": properties});
    let entity = json!({"entityVersion": "2.0", "objectType": object});
    let mut set = vec![artifact("entity", "Worker", &entity)];
    for (role, name) in in_the_set.iter().zip(["members", "others"]) {
        set.push(artifact("membership", name, &members(role)));
    }
    let artifacts: Vec<ArtifactEnvelope> = serde_json::from_value(json!(set))?;
    let model = Model::from_snapshot(
        &ModelDefinitionSnapshot {
            object_types: vec![serde_json::from_value(object)?],
            property_types: Vec::new(),
            interfaces: Vec::new(),
            binding_indexes: Vec::new(),
            law_artifacts: Vec::new(),
            setting_artifacts: Vec::new(),
            membership: in_the_model
                .map(|role| serde_json::from_value(members(role)))
                .transpose()?,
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

#[test]
fn an_install_keeps_the_declaration_that_its_artifacts_state() -> Outcome<()> {
    for in_the_model in MODELS {
        for in_the_set in SETS {
            let (first, first_input) = definitions(None, &[], 1)?;
            let mut store = HostStore::open_in_memory(first.clone())?;
            store.bind("scope", SCOPE)?;
            store.install_definitions(first, first_input, Some(0), SCOPE)?;
            let commits = store.export_commit_count()?;
            let (next, input) = definitions(in_the_model, in_the_set, 2)?;
            let checked = store.check_definitions(&next, &input, Some(1)).map(drop);
            let installed = store
                .install_definitions(next, input, Some(1), SCOPE)
                .map(drop);
            let which = format!("{in_the_model:?} {in_the_set:?}");
            let agrees = in_the_model.as_slice() == in_the_set;
            for told in [checked, installed] {
                match told {
                    Ok(()) => assert!(agrees, "{which}"),
                    Err(CellError::DefinitionReceiptInvalid(_)) => assert!(!agrees, "{which}"),
                    Err(other) => return Err(format!("{which}: {other}").into()),
                }
            }
            let version = if agrees { 2 } else { 1 };
            let read = store.read();
            assert_eq!(read.active_definitions_version()?, Some(version), "{which}");
            let kept = in_the_model.filter(|_role| agrees);
            let kept = kept.map(|role| serde_json::from_value(members(role)));
            assert_eq!(read.model().membership().cloned(), kept.transpose()?);
            assert_eq!(store.export_commit_count()? == commits, !agrees, "{which}");
        }
    }
    Ok(())
}
