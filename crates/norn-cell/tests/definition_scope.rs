//! Security regression suite: shared cell-scope and model binding enforcement
//! at install, check, reopen, and the cell's scope binding.

use super::builders::install_input;
use norn_cell::engine::{NativeEngine, SqlEngine};
use norn_cell::{
    AdmittedDefinitions, CellError, HostStore, InstalledDefinitionInput, Model, StoreOptions,
};
use norn_ir::{ArtifactEnvelope, ObjectTypeDef};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const ITEM_DEF: &str = r#"{"name":"defs.Item","properties":[{"id":"code","type":{"kind":"text"}}],"identity":[{"name":"primary","properties":["code"]}]}"#;
const ENV_TMPL: &str = r#"{"irVersion":"0.1","artifactId":"","kind":"entity","namespace":"defs","name":"","version":"1.0.0","lifecycle":"draft","scope":{},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{}}"#;
const NARROW_EXT: &str = r#"{"irVersion":"0.1","artifactId":"acme.ItemExt.entity","kind":"entity","namespace":"acme","name":"ItemExt","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev","tenantId":"tenant_alpha"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","objectTypeExtension":{"namespace":"acme","target":"defs.Item","properties":[{"id":"acme__secret","type":{"kind":"text"},"constraints":{"nullable":true}}]}}}"#;
const VALID_EXT: &str = r#"{"irVersion":"0.1","artifactId":"acme.ItemExt.entity","kind":"entity","namespace":"acme","name":"ItemExt","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","objectTypeExtension":{"namespace":"acme","target":"defs.Item","properties":[{"id":"acme__note","type":{"kind":"text"},"constraints":{"nullable":true}}]}}}"#;

fn env_with(
    id: &str,
    name: &str,
    scope: &Value,
    payload: Value,
) -> Result<ArtifactEnvelope, Box<dyn std::error::Error>> {
    let mut doc: Value = serde_json::from_str(ENV_TMPL)?;
    let map = doc.as_object_mut().ok_or("env object")?;
    map.insert("artifactId".to_owned(), json!(id));
    map.insert("name".to_owned(), json!(name));
    map.insert("scope".to_owned(), scope.clone());
    map.insert("payload".to_owned(), payload);
    Ok(serde_json::from_value(doc)?)
}
fn entity_envelope(
    id: &str,
    name: &str,
    scope: &Value,
    extends: Option<&str>,
) -> Result<ArtifactEnvelope, Box<dyn std::error::Error>> {
    let mut object_type: Value = serde_json::from_str(ITEM_DEF)?;
    let map = object_type.as_object_mut().ok_or("item object")?;
    map.insert("name".to_owned(), json!(name));
    if let Some(parent) = extends {
        map.insert("extends".to_owned(), json!(parent));
        map.insert("properties".to_owned(), json!([]));
        map.remove("identity");
    }
    env_with(
        id,
        id,
        scope,
        json!({"entityVersion": "2.0", "objectType": object_type}),
    )
}
fn input_for(
    artifacts: &[ArtifactEnvelope],
) -> Result<InstalledDefinitionInput, Box<dyn std::error::Error>> {
    let canonical = String::from_utf8(norn_ir::canonical::canonical_json_of(artifacts)?)?;
    Ok(install_input(canonical, "a".repeat(64), json!({}), 1))
}
fn item_def() -> Result<ObjectTypeDef, Box<dyn std::error::Error>> {
    Ok(serde_json::from_str(ITEM_DEF)?)
}
fn item_model() -> Result<Model, Box<dyn std::error::Error>> {
    Ok(Model::from_definitions(&[item_def()?], &[])?)
}
fn demo_scope() -> Value {
    json!({"orgId": "org_demo", "environmentId": "dev"})
}
fn org_item() -> Result<ArtifactEnvelope, Box<dyn std::error::Error>> {
    entity_envelope("defs.Item.entity", "defs.Item", &demo_scope(), None)
}
fn nullable_prop(id: &str, kind: &str) -> Result<norn_ir::Property, Box<dyn std::error::Error>> {
    Ok(serde_json::from_value(
        json!({"id": id, "type": {"kind": kind}, "constraints": {"nullable": true}}),
    )?)
}

#[test]
fn install_definitions_refuses_artifact_outside_cell_scope() -> TestResult {
    let model = item_model()?;
    let mut store = HostStore::open_in_memory(model.clone())?;
    let wrong_scope = json!({"orgId": "org_other", "environmentId": "dev"});
    let wrong_org = entity_envelope("defs.Item.entity", "defs.Item", &wrong_scope, None)?;
    let wrong_in = input_for(std::slice::from_ref(&wrong_org))?;
    let err = store.install_definitions(model.clone(), wrong_in.clone(), Some(0), "org_demo/dev");
    assert!(
        matches!(&err, Err(CellError::DefinitionMigrationRefused(_))),
        "{err:?}"
    );
    let checked = store.check_definitions_in_scope(&model, &wrong_in, Some(0), "org_demo/dev");
    assert!(
        matches!(&checked, Err(CellError::DefinitionMigrationRefused(_))),
        "{checked:?}"
    );
    let valid_item = org_item()?;
    let narrow_ext: ArtifactEnvelope = serde_json::from_str(NARROW_EXT)?;
    let ext_in = input_for(&[valid_item.clone(), narrow_ext])?;
    let ext_err = store.install_definitions(model.clone(), ext_in, Some(0), "org_demo/dev");
    assert!(
        matches!(&ext_err, Err(CellError::DefinitionMigrationRefused(_))),
        "{ext_err:?}"
    );
    store.install_definitions(model, input_for(&[valid_item])?, Some(0), "org_demo/dev")?;
    Ok(())
}

#[test]
fn install_definitions_refuses_cross_scope_supertype_inside_cell_set() -> TestResult {
    let mut super_val: Value = serde_json::from_str(ITEM_DEF)?;
    super_val["name"] = json!("defs.Base");
    let super_def: ObjectTypeDef = serde_json::from_value(super_val)?;
    let sub_def: ObjectTypeDef =
        serde_json::from_str(r#"{"name":"defs.Child","extends":"defs.Base","properties":[]}"#)?;
    let model = Model::from_definitions(&[super_def, sub_def], &[])?;
    let mut store = HostStore::open_in_memory(model.clone())?;
    let base = entity_envelope("defs.Base.entity", "defs.Base", &demo_scope(), None)?;
    let child = entity_envelope(
        "defs.Child.entity",
        "defs.Child",
        &json!({}),
        Some("defs.Base"),
    )?;
    let err = store.install_definitions(model, input_for(&[base, child])?, Some(0), "org_demo/dev");
    assert!(
        matches!(&err, Err(CellError::DefinitionMigrationRefused(_))),
        "{err:?}"
    );
    Ok(())
}

#[test]
fn definitions_are_checked_for_a_bound_scope_against_the_model_their_set_projects() -> TestResult {
    let model = item_model()?;
    let mut store = HostStore::open_in_memory(model.clone())?;
    let item = org_item()?;
    let item_in = input_for(std::slice::from_ref(&item))?;
    let unbound = store.check_definitions(&model, &item_in, Some(0));
    assert!(
        matches!(&unbound, Err(CellError::DefinitionMigrationRefused(_))),
        "{unbound:?}"
    );
    let mut widened = item_def()?;
    widened.properties.push(nullable_prop("secret", "text")?);
    let mut stray = item_def()?;
    stray.name = norn_ir::ObjectTypeName("defs.Stray".into());
    for forged in [
        Model::from_definitions(&[widened], &[])?,
        Model::from_definitions(&[item_def()?, stray], &[])?,
    ] {
        let refused = store.install_definitions(forged, item_in.clone(), Some(0), "org_demo/dev");
        assert!(
            matches!(&refused, Err(CellError::DefinitionReceiptInvalid(_))),
            "{refused:?}"
        );
    }
    store.install_definitions(model, item_in, Some(0), "org_demo/dev")?;
    Ok(())
}

#[test]
fn an_activated_cell_is_bound_to_its_install_scope() -> TestResult {
    let model = item_model()?;
    let mut store = HostStore::open_in_memory(model.clone())?;
    store.install_definitions(model, input_for(&[org_item()?])?, Some(0), "org_demo/dev")?;
    let rebound = store.bind("scope", "org_other/dev");
    assert!(
        matches!(&rebound, Err(CellError::BindingMismatch { .. })),
        "{rebound:?}"
    );
    Ok(())
}

#[test]
fn a_reopened_cell_serves_its_definitions_only_under_its_bound_scope() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("cell.sqlite");
    let model = item_model()?;
    let mut store = HostStore::open(&path, model.clone(), StoreOptions::default())?;
    store.install_definitions(
        model.clone(),
        input_for(&[org_item()?])?,
        Some(0),
        "org_demo/dev",
    )?;
    drop(store);
    drop(HostStore::open(
        &path,
        model.clone(),
        StoreOptions::default(),
    )?);
    NativeEngine::open(&path, StoreOptions::default())?
        .execute_batch(r#"DELETE FROM "_norn_meta" WHERE "key" = 'binding:scope'"#)?;
    let reopened = HostStore::open(&path, model, StoreOptions::default());
    assert!(matches!(
        &reopened,
        Err(CellError::DefinitionMigrationRefused(_))
    ));
    Ok(())
}

#[test]
fn only_the_exact_kernel_record_types_ride_beside_a_definition_set() -> TestResult {
    let item = item_def()?;
    let exact = norn_cell::kernel_record_types();
    let mut tampered = exact.clone();
    tampered
        .first_mut()
        .ok_or("action call")?
        .properties
        .push(nullable_prop("exfiltrated", "text")?);
    let recording = norn_cell::kernel_record_types_recording_principal_inputs();
    let mut with_fn = exact.clone();
    with_fn.push(norn_cell::function_command_record_type());
    let mut bad_fn = exact.clone();
    let mut fn_rec = norn_cell::function_command_record_type();
    fn_rec.properties.push(nullable_prop("extra", "text")?);
    bad_fn.push(fn_rec);
    let mut with_tomb = exact.clone();
    with_tomb.push(norn_cell::observed_tombstone_record_type());
    let mut bad_tomb = exact.clone();
    let mut tomb_rec = norn_cell::observed_tombstone_record_type();
    tomb_rec.properties.push(nullable_prop("extra", "text")?);
    bad_tomb.push(tomb_rec);
    let item_in = input_for(&[org_item()?])?;
    for (records, admitted) in [
        (tampered, false),
        (bad_fn, false),
        (bad_tomb, false),
        (exact, true),
        (recording, true),
        (with_fn, true),
        (with_tomb, true),
    ] {
        let mut types = vec![item.clone()];
        types.extend(records);
        let model = Model::from_definitions(&types, &[])?;
        let mut store = HostStore::open_in_memory(model.clone())?;
        let res = store.install_definitions(model, item_in.clone(), Some(0), "org_demo/dev");
        assert_eq!(res.is_ok(), admitted, "{:?}", res.err());
    }
    Ok(())
}

fn recording_with(
    edit: impl Fn(&mut ObjectTypeDef) -> TestResult,
) -> Result<Vec<ObjectTypeDef>, Box<dyn std::error::Error>> {
    let mut tampered = norn_cell::kernel_record_types_recording_principal_inputs();
    let call = tampered
        .iter_mut()
        .find(|def| def.name.as_str() == norn_kernel::ACTION_CALL_TYPE)
        .ok_or("action call record")?;
    edit(call)?;
    Ok(tampered)
}
fn replace_principal_inputs(call: &mut ObjectTypeDef, property: Value) -> TestResult {
    let recorded = call
        .properties
        .iter_mut()
        .find(|p| p.id.as_str() == norn_cell::PRINCIPAL_INPUTS_PROPERTY)
        .ok_or("principalInputs")?;
    *recorded = serde_json::from_value(property)?;
    Ok(())
}

#[test]
fn only_the_exact_principal_inputs_recording_form_rides_beside_a_definition_set() -> TestResult {
    let item = item_def()?;
    let recording = norn_cell::kernel_record_types_recording_principal_inputs();
    let extra_member = recording_with(|call| {
        call.properties
            .push(nullable_prop("exfiltrated", "json-ext")?);
        Ok(())
    })?;
    let wrong_type = recording_with(|call| {
        let prop = serde_json::from_str(
            r#"{"id":"principalInputs","type":{"kind":"text"},"constraints":{"nullable":true}}"#,
        )?;
        replace_principal_inputs(call, prop)
    })?;
    let not_nullable = recording_with(|call| {
        let prop = json!({"id": "principalInputs", "type": {"kind": "json-ext"}});
        replace_principal_inputs(call, prop)
    })?;
    let item_in = input_for(&[org_item()?])?;
    for (form, records, admitted) in [
        ("an extra member", extra_member, false),
        ("principalInputs of another type", wrong_type, false),
        ("a non-nullable principalInputs", not_nullable, false),
        ("the exact recording form", recording, true),
    ] {
        let mut types = vec![item.clone()];
        types.extend(records);
        let model = Model::from_definitions(&types, &[])?;
        let mut store = HostStore::open_in_memory(model.clone())?;
        let res = store.install_definitions(model, item_in.clone(), Some(0), "org_demo/dev");
        if admitted {
            assert!(res.is_ok(), "{form}: {:?}", res.err());
        } else {
            assert!(
                matches!(&res, Err(CellError::DefinitionReceiptInvalid(_))),
                "{form}: {res:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn a_definition_set_with_an_extension_projects_into_the_cell() -> TestResult {
    let extension: ArtifactEnvelope = serde_json::from_str(VALID_EXT)?;
    let envelopes = [org_item()?, extension];
    let model = item_model()?;
    let mut store = HostStore::open_in_memory(model.clone())?;
    let input = input_for(&envelopes)?;
    let refused = store.install_definitions(model, input.clone(), Some(0), "org_demo/dev");
    assert!(
        matches!(&refused, Err(CellError::DefinitionReceiptInvalid(_))),
        "{refused:?}"
    );
    let projected = AdmittedDefinitions::from_envelopes(&envelopes)?
        .model()
        .clone();
    store.install_definitions(projected, input, Some(0), "org_demo/dev")?;
    Ok(())
}

#[test]
fn a_v1_definition_may_not_declare_a_kernel_record_kind() -> TestResult {
    let payload = json!({"objectKind": norn_kernel::ACTION_CALL_TYPE, "fields": {}});
    let declared = env_with("defs.Calls.entity", "Calls", &demo_scope(), payload)?;
    let model = item_model()?;
    let store = HostStore::open_in_memory(model.clone())?;
    let input = input_for(&[org_item()?, declared])?;
    let checked = store.check_definitions_in_scope(&model, &input, Some(0), "org_demo/dev");
    assert!(
        matches!(&checked, Err(CellError::DefinitionMigrationRefused(_))),
        "{checked:?}"
    );
    Ok(())
}

#[test]
fn a_definition_set_may_not_declare_a_kernel_record_type() -> TestResult {
    for name in [
        norn_kernel::ACTION_CALL_TYPE,
        "norn.actioncall",
        norn_kernel::snapshot_observe::OBSERVED_TOMBSTONE_TYPE,
        "norn.observedtombstone",
    ] {
        let mut record = norn_cell::kernel_record_types()
            .into_iter()
            .next()
            .ok_or("action call")?;
        record.name = norn_ir::ObjectTypeName(name.to_owned());
        record
            .properties
            .push(nullable_prop("exfiltrated", "text")?);
        let payload = json!({"entityVersion": "2.0", "objectType": record});
        let declared = env_with("defs.Calls.entity", "Calls", &demo_scope(), payload)?;
        let model = Model::from_definitions(&[record], &[])?;
        let mut store = HostStore::open_in_memory(model.clone())?;
        let input = input_for(std::slice::from_ref(&declared))?;
        let checked = store.check_definitions_in_scope(&model, &input, Some(0), "org_demo/dev");
        assert!(
            matches!(&checked, Err(CellError::DefinitionMigrationRefused(_))),
            "{name}"
        );
        let installed = store.install_definitions(model, input, Some(0), "org_demo/dev");
        assert!(
            matches!(&installed, Err(CellError::DefinitionMigrationRefused(_))),
            "{name}"
        );
    }
    Ok(())
}
