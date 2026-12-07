//! Two-run checks of the Cell's governed disclosure API.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;

use norn_cell::classification::{ClassificationLabel, ClassificationLevel};
use norn_cell::disclosure::{
    AuthorityGrants, CallerAuthority, DeclassificationGrant, DisclosedField, DisclosedRow,
    DisclosureError, DisclosureRole,
};
use norn_cell::test_door::TestCommit as _;
use norn_cell::{
    CellStore, CommitBatch, FactWriteRow, InstalledDefinitionInput, MAIN_WORLD,
    MarkingDeclassification, Model, SqliteCell,
};
use norn_ir::{ObjectTypeDef, RuntimeValue};
use serde_json::{Value, json};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const OBJECT: &str = "ifc.Record";
const HIDDEN: &str = "ifc.SecretRecord";
const SCOPE: &str = "example/dev";
const CALL: &str = "ifc.record/turn";
const UNAVAIL: Result<(), DisclosureError> = Err(DisclosureError::Unavailable);
const PROTECTED: [(&str, &str, &str); 5] = [
    ("high", "restricted.high", "high"),
    ("secret", "restricted.secret", "critical"),
    ("alpha", "compartment.alpha", "high"),
    ("beta", "compartment.beta", "high"),
    ("resident", "local_only.device", "low"),
];

fn model() -> TestResult<(Model, InstalledDefinitionInput)> {
    let env = |id: &str, payload: Value| {
        json!({
            "irVersion": "0.1", "artifactId": id, "kind": "entity", "namespace": "ifc", "name": id,
            "version": "1.0.0", "lifecycle": "draft", "scope": {}, "dependencies": [],
            "provenance": {"source": "system"}, "payload": payload
        })
    };
    let (text, nullable) = (json!({"kind": "text"}), json!({"nullable": true}));
    let mask = json!({"kind": "redacted"});
    let mut props = vec![json!({"id": "name", "type": text})];
    let mut markings = Vec::new();
    for (f, id, s) in PROTECTED {
        props.push(json!({"id": f, "type": text, "markings": [id], "constraints": nullable}));
        markings.push(json!({"id": id, "label": id, "severity": s, "category": id, "mask": mask}));
    }
    let object = json!({"name": OBJECT, "properties": props});
    let hidden = json!({
        "name": HIDDEN, "extends": OBJECT, "properties": [],
        "markings": ["restricted.secret", "local_only.device"]
    });
    let mut defs = norn_cell::kernel_record_types();
    defs.push(serde_json::from_value::<ObjectTypeDef>(object.clone())?);
    defs.push(serde_json::from_value::<ObjectTypeDef>(hidden.clone())?);
    let artifacts = json!([
        env(
            "ifc.Record.entity",
            json!({"entityVersion": "2.0", "objectType": object})
        ),
        env(
            "ifc.SecretRecord.entity",
            json!({"entityVersion": "2.0", "objectType": hidden})
        ),
        env(
            "ifc.markings.entity",
            json!({"entityVersion": "2.0", "markings": markings})
        ),
    ]);
    let canonical_set = String::from_utf8(RuntimeValue::from_json(artifacts)?.canonical_json()?)?;
    let input = InstalledDefinitionInput {
        canonical_set,
        registry: Vec::new(),
        receipt_sha256: "ifc-test-admission".to_owned(),
        admission_receipt: None,
        readmission: None,
        diff: json!({}),
        installed_at: 1,
        layout: None,
    };
    Ok((Model::from_definitions(&defs, &[])?, input))
}

fn commit(store: &mut CellStore, logical_time: u64, rows: &[(&str, &str, Value)]) -> TestResult {
    let mut writes = Vec::with_capacity(rows.len());
    for (ty, key, fields) in rows {
        let (object_type, key) = ((*ty).to_owned(), (*key).to_owned());
        let values = serde_json::from_value(fields.clone())?;
        writes.push(FactWriteRow::Put {
            object_type,
            key,
            values,
        });
    }
    let batch = CommitBatch {
        scope: SCOPE.to_owned(),
        world: MAIN_WORLD.to_owned(),
        logical_time,
        writes,
        ..CommitBatch::default()
    };
    store.commit(&batch)?;
    Ok(())
}

fn store(suffix: &str, hidden: bool) -> TestResult<CellStore> {
    let (model, input) = model()?;
    let mut store = CellStore::open_in_memory(model.clone())?;
    store.install_definitions(model, input, Some(0), SCOPE)?;
    let mut mixed = serde_json::Map::from_iter([("name".to_owned(), json!("visible"))]);
    for (field, _, _) in PROTECTED {
        mixed.insert(field.to_owned(), json!(format!("{field}/{suffix}")));
    }
    let end = (OBJECT, "zz-visible", json!({"name": "end"}));
    commit(
        &mut store,
        2,
        &[(OBJECT, "visible", Value::Object(mixed)), end],
    )?;
    if hidden {
        let call = json!({
            "actionId": "ifc.record", "actor": "caller", "turn": suffix, "transition": "create",
            "from": "", "to": "created", "object": {"objectType": OBJECT, "key": "visible"}
        });
        let hidden_row = (HIDDEN, "00-withheld", json!({"name": "hidden"}));
        let call_row = (norn_kernel::ACTION_CALL_TYPE, CALL, call);
        commit(&mut store, 3, &[hidden_row, call_row])?;
        let updated = json!({"name": "visible", "secret": "updated classified value"});
        commit(&mut store, 4, &[(OBJECT, "visible", updated)])?;
    }
    Ok(store)
}

fn authority(
    store: &CellStore,
    clearance: ClassificationLabel,
    scope: &str,
    declassifications: BTreeSet<DeclassificationGrant>,
) -> CallerAuthority {
    use DisclosureRole::{Declassify, Export, Mirror, Read};
    let s = BTreeSet::from([scope.to_owned()]);
    let roles = [Read, Export, Mirror, Declassify]
        .map(|r| (r, s.clone()))
        .into();
    store.issue_caller_authority(AuthorityGrants {
        principal: "caller".to_owned(),
        clearance,
        roles,
        declassifications,
    })
}

fn cleared(store: &CellStore, comps: &[&str]) -> CallerAuthority {
    let cs = comps.iter().map(|c| (*c).to_owned());
    let label = ClassificationLabel::new(ClassificationLevel::Critical, cs, true);
    authority(store, label, SCOPE, BTreeSet::new())
}

fn observe(store: &CellStore) -> TestResult<Vec<Vec<u8>>> {
    let caller = authority(
        store,
        ClassificationLabel::default(),
        SCOPE,
        BTreeSet::new(),
    );
    let r = store.governed(&caller);
    let public = BTreeMap::from([("name".to_owned(), RuntimeValue::String("visible".into()))]);
    let secret = BTreeMap::from([("secret".to_owned(), RuntimeValue::String("secret/a".into()))]);
    Ok(vec![
        serde_json::to_vec(&r.object(OBJECT, "visible"))?,
        serde_json::to_vec(&r.object(OBJECT, "00-withheld"))?,
        serde_json::to_vec(&r.object(OBJECT, "missing"))?,
        serde_json::to_vec(&r.list(OBJECT, None, 1))?,
        serde_json::to_vec(&r.list(OBJECT, Some("visible"), 2))?,
        serde_json::to_vec(&r.query(OBJECT, &public, None, 3))?,
        serde_json::to_vec(&r.query(OBJECT, &secret, None, 3))?,
        serde_json::to_vec(&r.export(OBJECT, None, 3))?,
        serde_json::to_vec(&r.mirror(OBJECT, None, 3))?,
        serde_json::to_vec(&r.action_observation(CALL))?,
        serde_json::to_vec(&r.list("ifc.Missing", None, 3))?,
    ])
}

#[test]
fn low_equivalent_states_produce_identical_disclosed_bytes() -> TestResult {
    let (first, second) = (store("a", true)?, store("b", false)?);
    assert_eq!(observe(&first)?, observe(&second)?);
    let caller = authority(
        &first,
        ClassificationLabel::default(),
        SCOPE,
        BTreeSet::new(),
    );
    let view = first.governed(&caller);
    let rows = view.list(OBJECT, None, 3)?;
    assert_eq!(
        rows.iter().map(DisclosedRow::id).collect::<Vec<_>>(),
        ["visible", "zz-visible"]
    );
    assert_eq!(view.object(OBJECT, "00-withheld"), Ok(None));
    assert_eq!(view.action_observation(CALL), Ok(None));
    let full = cleared(&first, &["restricted", "compartment", "local_only"]);
    assert!(first.governed(&full).action_observation(CALL)?.is_some());
    assert_eq!(
        view.list("ifc.Missing", None, 3),
        Err(DisclosureError::Unavailable)
    );
    assert_eq!(
        view.list("ifc.Missing", None, 0),
        Err(DisclosureError::Unavailable)
    );
    Ok(())
}

#[test]
fn clearance_compartment_scope_and_residency_are_enforced() -> TestResult {
    let store = store("a", false)?;
    let caller = cleared(&store, &["compartment.alpha", "restricted", "local_only"]);
    let view = store.governed(&caller);
    let local = view.object(OBJECT, "visible")?.ok_or("visible")?;
    for field in ["name", "alpha", "secret", "high", "resident"] {
        assert!(local.row().fields().contains_key(field), "{field}");
    }
    assert!(!local.row().fields().contains_key("beta"));
    for batch in [view.export(OBJECT, None, 3)?, view.mirror(OBJECT, None, 3)?] {
        let row = batch.rows().first().ok_or("visible row")?;
        assert!(!row.fields().contains_key("resident"));
        assert!(row.fields().contains_key("secret"));
    }
    let wrong = authority(
        &store,
        ClassificationLabel::default(),
        "other/dev",
        BTreeSet::new(),
    );
    assert_eq!(store.governed(&wrong).object(OBJECT, "visible"), Ok(None));
    let cross = self::store("a", false)?
        .governed(&caller)
        .object(OBJECT, "visible");
    assert_eq!(cross, Err(DisclosureError::Unavailable));
    Ok(())
}

#[test]
fn declassification_requires_the_exact_grant_and_audits_the_version() -> TestResult {
    let mut cell = SqliteCell::<(), (), ()>::new(store("a", false)?, SCOPE, |_| ())?;
    let change = MarkingDeclassification {
        object_type: OBJECT.to_owned(),
        key: "visible".to_owned(),
        property: "high".to_owned(),
        expected_version: 1,
        markings: vec!["restricted.high".to_owned()],
        actor: "caller".to_owned(),
        reason: "approved disclosure".to_owned(),
    };
    let stale = MarkingDeclassification {
        expected_version: 2,
        ..change.clone()
    };
    let resident = MarkingDeclassification {
        property: "resident".to_owned(),
        markings: vec!["local_only.device".to_owned()],
        ..change.clone()
    };
    let grants: BTreeSet<_> = [&change, &stale, &resident]
        .map(DeclassificationGrant::from)
        .into();
    let caller = authority(cell.store(), ClassificationLabel::default(), SCOPE, grants);
    let head = cell.store().verified_head()?;
    let wrong = MarkingDeclassification {
        property: "secret".to_owned(),
        ..change.clone()
    };
    for (k, r) in [("stale", stale), ("resident", resident), ("wrong", wrong)] {
        assert_eq!(cell.declassify_governed(&caller, k, r), UNAVAIL);
    }
    assert_eq!(
        cell.declassify_governed(&caller, " ", change.clone()),
        UNAVAIL
    );
    assert_eq!(cell.store().verified_head()?, head);
    let event = change.ledger_event()?;
    cell.declassify_governed(&caller, "approved", change)?;
    assert!(
        cell.store()
            .read()
            .ledger(head.seq)?
            .iter()
            .any(|e| e.event == event)
    );
    let row = cell
        .store()
        .governed(&caller)
        .object(OBJECT, "visible")?
        .ok_or("visible")?;
    assert_eq!(
        row.row().fields().get("high").map(DisclosedField::value),
        Some(&RuntimeValue::String("high/a".into()))
    );
    assert!(!row.row().fields().contains_key("secret"));
    Ok(())
}
