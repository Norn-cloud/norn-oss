//! Two-run checks of the Cell's governed disclosure API.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ObjectTypeDef, RuntimeValue};
use serde::Serialize;
use serde_json::{Value, json};

use crate::classification::{ClassificationLabel, ClassificationLevel};
use crate::disclosure::{
    AuthorityGrants, CallerAuthority, DeclassificationGrant, DisclosureError, DisclosureRole,
};
use crate::test_door::TestCommit as _;
use crate::{
    CellStore, CommitBatch, FactWriteRow, InstalledDefinitionInput, MAIN_WORLD,
    MarkingDeclassification, Model, SqliteCell,
};

const OBJECT: &str = "ifc.Record";
const HIDDEN_TYPE: &str = "ifc.SecretRecord";
const SCOPE: &str = "example/dev";
const CALL: &str = "ifc.record/turn";

const PROTECTED: [(&str, &str, &str); 5] = [
    ("high", "restricted.high", "high"),
    ("secret", "restricted.secret", "critical"),
    ("alpha", "compartment.alpha", "high"),
    ("beta", "compartment.beta", "high"),
    ("resident", "local_only.device", "low"),
];

fn envelope(id: &str, payload: &Value) -> Value {
    json!({
        "irVersion":"0.1", "artifactId":id, "kind":"entity", "namespace":"ifc",
        "name":id, "version":"1.0.0", "lifecycle":"draft", "scope":{}, "dependencies":[],
        "provenance":{"source":"system"}, "payload":payload
    })
}

fn model() -> (Model, InstalledDefinitionInput) {
    let properties = std::iter::once(json!({"id":"name","type":{"kind":"text"}}))
        .chain(PROTECTED.iter().map(|(field, marking, _)| {
            json!({"id":field,"type":{"kind":"text"},"markings":[marking],"constraints":{"nullable":true}})
        }))
        .collect::<Vec<_>>();
    let object = json!({"name":OBJECT,"properties":properties});
    let object_def: ObjectTypeDef = serde_json::from_value(object.clone()).expect("object type");
    let hidden = json!({
        "name":HIDDEN_TYPE, "extends":OBJECT, "properties":[],
        "markings":["restricted.secret", "local_only.device"]
    });
    let hidden_def = serde_json::from_value(hidden.clone()).expect("classified subtype");
    let mut definitions = crate::kernel_record_types();
    definitions.extend([object_def, hidden_def]);
    let model = Model::from_definitions(&definitions, &[]).expect("model");
    let markings: Vec<_> = PROTECTED.iter().map(|(_, marking, severity)| {
        json!({"id":marking, "label":marking, "severity":severity, "category":marking, "mask":{"kind":"redacted"}})
    }).collect();
    let artifacts = vec![
        envelope(
            "ifc.Record.entity",
            &json!({"entityVersion":"2.0","objectType":object}),
        ),
        envelope(
            "ifc.SecretRecord.entity",
            &json!({"entityVersion":"2.0","objectType":hidden}),
        ),
        envelope(
            "ifc.markings.entity",
            &json!({"entityVersion":"2.0","markings":markings}),
        ),
    ];
    let bytes = RuntimeValue::from_json(json!(artifacts))
        .expect("artifacts")
        .canonical_json()
        .expect("canonical");
    (
        model,
        InstalledDefinitionInput {
            canonical_set: String::from_utf8(bytes).expect("UTF-8"),
            registry: Vec::new(),
            receipt_sha256: "ifc-test-admission".to_owned(),
            admission_receipt: None,
            readmission: None,
            diff: json!({}),
            installed_at: 1,
            layout: None,
        },
    )
}

fn fact(object_type: &str, key: &str, fields: Value) -> FactWriteRow {
    FactWriteRow::Put {
        object_type: object_type.to_owned(),
        key: key.to_owned(),
        values: serde_json::from_value(fields).expect("fact values"),
    }
}

fn batch(logical_time: u64, writes: Vec<FactWriteRow>) -> CommitBatch {
    CommitBatch {
        scope: SCOPE.to_owned(),
        world: MAIN_WORLD.to_owned(),
        logical_time,
        writes,
        ..CommitBatch::default()
    }
}

fn store(suffix: &str, hidden: bool) -> CellStore {
    let (model, input) = model();
    let mut store = CellStore::open_in_memory(model.clone()).expect("cell");
    store
        .install_definitions(model, input, Some(0), SCOPE)
        .expect("definitions");
    let mut mixed = serde_json::Map::from_iter([("name".to_owned(), json!("visible"))]);
    mixed.extend(
        PROTECTED
            .iter()
            .map(|(field, _, _)| ((*field).to_owned(), json!(format!("{field}/{suffix}")))),
    );
    store
        .commit(&batch(
            2,
            vec![
                fact(OBJECT, "visible", Value::Object(mixed)),
                fact(OBJECT, "zz-visible", json!({"name":"end"})),
            ],
        ))
        .expect("visible rows");
    if hidden {
        let batch = batch(
            3,
            vec![
                fact(HIDDEN_TYPE, "00-withheld", json!({"name":"hidden"})),
                fact(
                    norn_kernel::ACTION_CALL_TYPE,
                    CALL,
                    json!({
                        "actionId":"ifc.record", "actor":"caller", "turn":suffix, "transition":"create",
                        "from":"", "to":"created", "object":{"objectType":OBJECT,"key":"visible"}
                    }),
                ),
            ],
        );
        store
            .commit(&batch)
            .expect("classified rows and call observation");
        let changed = FactWriteRow::Put {
            object_type: OBJECT.to_owned(),
            key: "visible".to_owned(),
            values: BTreeMap::from([
                ("name".to_owned(), RuntimeValue::String("visible".into())),
                (
                    "secret".to_owned(),
                    RuntimeValue::String("updated classified value".into()),
                ),
            ]),
        };
        store
            .commit(&self::batch(4, vec![changed]))
            .expect("classify the new version");
    }
    store
}

fn authority(
    store: &CellStore,
    label: ClassificationLabel,
    scope: &str,
    declassifications: BTreeSet<DeclassificationGrant>,
) -> CallerAuthority {
    store.issue_caller_authority(AuthorityGrants {
        principal: "caller".to_owned(),
        clearance: label,
        roles: [
            DisclosureRole::Read,
            DisclosureRole::Export,
            DisclosureRole::Mirror,
            DisclosureRole::Declassify,
        ]
        .into_iter()
        .map(|role| (role, BTreeSet::from([scope.to_owned()])))
        .collect(),
        declassifications,
    })
}

fn bytes(value: &impl Serialize) -> Vec<u8> {
    serde_json::to_vec(value).expect("serializable observation")
}

fn observe(store: &CellStore) -> Vec<Vec<u8>> {
    let caller = authority(
        store,
        ClassificationLabel::default(),
        SCOPE,
        BTreeSet::new(),
    );
    let read = store.governed(&caller);
    let public = BTreeMap::from([("name".to_owned(), RuntimeValue::String("visible".into()))]);
    let secret = BTreeMap::from([("secret".to_owned(), RuntimeValue::String("secret/a".into()))]);
    vec![
        bytes(&read.object(OBJECT, "visible")),
        bytes(&read.object(OBJECT, "00-withheld")),
        bytes(&read.object(OBJECT, "missing")),
        bytes(&read.list(OBJECT, None, 1)),
        bytes(&read.list(OBJECT, Some("visible"), 2)),
        bytes(&read.query(OBJECT, &public, None, 3)),
        bytes(&read.query(OBJECT, &secret, None, 3)),
        bytes(&read.export(OBJECT, None, 3)),
        bytes(&read.mirror(OBJECT, None, 3)),
        bytes(&read.action_observation(CALL)),
        bytes(&read.list("ifc.Missing", None, 3)),
    ]
}

#[test]
fn low_equivalent_states_produce_identical_disclosed_bytes() {
    let first = store("a", true);
    let second = store("b", false);
    assert_eq!(observe(&first), observe(&second));
    let caller = authority(
        &first,
        ClassificationLabel::default(),
        SCOPE,
        BTreeSet::new(),
    );
    let view = first.governed(&caller);
    let rows = view.list(OBJECT, None, 3).expect("visible list");
    assert_eq!(
        rows.iter()
            .map(crate::disclosure::DisclosedRow::id)
            .collect::<Vec<_>>(),
        ["visible", "zz-visible"]
    );
    assert_eq!(view.object(OBJECT, "00-withheld"), Ok(None));
    assert_eq!(view.action_observation(CALL), Ok(None));
    let cleared = authority(
        &first,
        ClassificationLabel::new(
            ClassificationLevel::Critical,
            ["restricted", "compartment", "local_only"].map(str::to_owned),
            true,
        ),
        SCOPE,
        BTreeSet::new(),
    );
    assert!(
        first
            .governed(&cleared)
            .action_observation(CALL)
            .expect("cleared call")
            .is_some()
    );
    assert_eq!(
        view.list("ifc.Missing", None, 3),
        Err(DisclosureError::Unavailable)
    );
}

#[test]
fn clearance_compartment_scope_and_residency_are_enforced() {
    let store = store("a", false);
    let label = ClassificationLabel::new(
        ClassificationLevel::Critical,
        ["compartment.alpha", "restricted", "local_only"].map(str::to_owned),
        true,
    );
    let caller = authority(&store, label, SCOPE, BTreeSet::new());
    let view = store.governed(&caller);
    let local = view
        .object(OBJECT, "visible")
        .expect("read")
        .expect("visible");
    let fields = local.row().fields();
    for field in ["name", "alpha", "secret", "high", "resident"] {
        assert!(fields.contains_key(field), "{field}");
    }
    assert!(!fields.contains_key("beta"));
    for batch in [view.export(OBJECT, None, 3), view.mirror(OBJECT, None, 3)] {
        let batch = batch.expect("transfer");
        let row = batch.rows().first().expect("visible row");
        assert!(!row.fields().contains_key("resident"));
        assert!(row.fields().contains_key("secret"));
    }
    let wrong_scope = authority(
        &store,
        ClassificationLabel::default(),
        "other/dev",
        BTreeSet::new(),
    );
    assert_eq!(
        store.governed(&wrong_scope).object(OBJECT, "visible"),
        Ok(None)
    );
    let other = self::store("a", false);
    assert_eq!(
        other.governed(&caller).object(OBJECT, "visible"),
        Err(DisclosureError::Unavailable)
    );
}

#[test]
fn declassification_requires_the_exact_grant_and_audits_the_version() {
    let mut cell = SqliteCell::<(), (), ()>::new(store("a", false), SCOPE, |_| ()).expect("host");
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
    let issuer = |store: &CellStore| {
        authority(
            store,
            ClassificationLabel::default(),
            SCOPE,
            [&change, &stale, &resident]
                .map(DeclassificationGrant::from)
                .into_iter()
                .collect(),
        )
    };
    let caller = issuer(cell.store());
    let head = cell.store().verified_head().expect("head");
    assert_eq!(
        cell.declassify_governed(&caller, "stale", stale),
        Err(DisclosureError::Unavailable)
    );
    assert_eq!(
        cell.declassify_governed(&caller, "resident", resident),
        Err(DisclosureError::Unavailable)
    );
    let wrong = MarkingDeclassification {
        property: "secret".to_owned(),
        ..change.clone()
    };
    assert_eq!(
        cell.declassify_governed(&caller, "wrong", wrong),
        Err(DisclosureError::Unavailable)
    );
    assert_eq!(cell.store().verified_head().expect("head"), head);
    let event = change.ledger_event().expect("canonical event");
    cell.declassify_governed(&caller, "approved", change)
        .expect("commit");
    let audit = cell.store().read().ledger(head.seq).expect("ledger");
    assert!(audit.iter().any(|entry| entry.event == event));
    let disclosed = cell
        .store()
        .governed(&caller)
        .object(OBJECT, "visible")
        .expect("read")
        .expect("visible");
    assert_eq!(
        disclosed
            .row()
            .fields()
            .get("high")
            .map(crate::disclosure::DisclosedField::value),
        Some(&RuntimeValue::String("high/a".into()))
    );
    assert!(!disclosed.row().fields().contains_key("secret"));
}
