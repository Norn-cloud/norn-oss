use ed25519_dalek::SigningKey;
use norn_cell::{HostStore, Model, SqliteCell};
use norn_cell_wasm::{ActionMsg, Policies, Row, Snapshot, call_input, hex};
use norn_ir::v2::claims::{ClaimDelta, ClaimRef};
use norn_ir::{ObjectTypeDef, ObjectTypeName, RuntimeValue};
use norn_kernel::action_commit::v2_claims::claim_delta_digest;
use norn_kernel::{
    ACTION_CALL_TYPE, ActionCallRecord, CellCommit, CellHost, ClaimBinding, FactKey, FactMutation,
    FactWrite,
};
use serde_json::{Value, from_str, from_value, json};
use std::collections::{BTreeMap, BTreeSet};
pub(crate) type Cell = SqliteCell<norn_kernel::FactEvent, (), ()>;
pub(crate) const SCOPE: &str = "example/dev";
const COMPILED: &str = include_str!("../../../../fixtures/authoring_v2/treasury/compiled.json");
const CEDAR: &str = "namespace treasury { entity CashShift = { scope: Norn::Scope }; }\nnamespace Norn {\n  entity Actor in [Role] = { scope: Scope };\n  action \"treasury.reconcile_count\", \"treasury.begin_count\" appliesTo { principal: [Actor], resource: [treasury::CashShift], context: { scope: Scope } };\n}";
const ACCESS: &str = r#"[{"accessVersion":"0.1","policyId":"treasury.cash_office","rules":[{"ruleId":"count","actions":["treasury.reconcile_count","treasury.begin_count"],"resourceType":"treasury.CashShift","scope":{"dimensions":["org"]},"allOf":[{"role":{"anyOf":["cashier","supervisor"]}}]}]}]"#;
const TYPES: &str = r#"[{"name":"treasury.CashShift","properties":[{"id":"status","type":{"kind":"enum","values":[{"value":"open"},{"value":"counting"},{"value":"closed"}]},"constraints":{"nullable":false}},{"id":"opened_on","type":{"kind":"text"},"constraints":{"nullable":true},"markings":[]},{"id":"drawer","type":{"kind":"text"},"constraints":{"nullable":true},"markings":[]}],"lifecycles":[{"property":"status","initial":["open","counting"],"terminal":["closed"],"transitions":[{"id":"begin","from":["open"],"to":"counting"},{"id":"close","from":["counting"],"to":"closed"}]}],"consumption":"affine"},{"name":"treasury.CashDrawer","properties":[{"id":"expected_balance","type":{"kind":"decimal","scale":2},"constraints":{"nullable":true},"markings":["treasury.blind_count"]},{"id":"currency","type":{"kind":"text"},"constraints":{"nullable":true},"markings":[]}]},{"name":"treasury.CashCount","properties":[{"id":"counted","type":{"kind":"decimal","scale":2},"constraints":{"nullable":true},"markings":[]},{"id":"variance","type":{"kind":"decimal","scale":2},"constraints":{"nullable":true},"markings":["treasury.blind_count"]},{"id":"band","type":{"kind":"text"},"constraints":{"nullable":true},"markings":[]}]}]"#;
const SET: &str = r#"[{"irVersion":"0.1","artifactId":"treasury.markings.entity","kind":"entity","namespace":"treasury","name":"treasury.markings.entity","version":"1.0.0","lifecycle":"draft","scope":{},"dependencies":[],"provenance":{"source":"system"},"payload":{"entityVersion":"2.0","markings":[{"id":"treasury.blind_count","label":"Blind count","severity":"high","category":"restricted","mask":{"kind":"redacted"}}]}},{"irVersion":"0.1","artifactId":"treasury.CashShift.entity","kind":"entity","namespace":"treasury","name":"treasury.CashShift.entity","version":"1.0.0","lifecycle":"draft","scope":{},"dependencies":[],"provenance":{"source":"system"},"payload":{"entityVersion":"2.0","objectType":{"name":"treasury.CashShift","properties":[{"id":"status","type":{"kind":"enum","values":[{"value":"open"},{"value":"counting"},{"value":"closed"}]},"constraints":{"nullable":false}},{"id":"opened_on","type":{"kind":"text"},"constraints":{"nullable":true},"markings":[]},{"id":"drawer","type":{"kind":"text"},"constraints":{"nullable":true},"markings":[]}],"lifecycles":[{"property":"status","initial":["open","counting"],"terminal":["closed"],"transitions":[{"id":"begin","from":["open"],"to":"counting"},{"id":"close","from":["counting"],"to":"closed"}]}],"consumption":"affine"}}},{"irVersion":"0.1","artifactId":"treasury.CashDrawer.entity","kind":"entity","namespace":"treasury","name":"treasury.CashDrawer.entity","version":"1.0.0","lifecycle":"draft","scope":{},"dependencies":[],"provenance":{"source":"system"},"payload":{"entityVersion":"2.0","objectType":{"name":"treasury.CashDrawer","properties":[{"id":"expected_balance","type":{"kind":"decimal","scale":2},"constraints":{"nullable":true},"markings":["treasury.blind_count"]},{"id":"currency","type":{"kind":"text"},"constraints":{"nullable":true},"markings":[]}]}}},{"irVersion":"0.1","artifactId":"treasury.CashCount.entity","kind":"entity","namespace":"treasury","name":"treasury.CashCount.entity","version":"1.0.0","lifecycle":"draft","scope":{},"dependencies":[],"provenance":{"source":"system"},"payload":{"entityVersion":"2.0","objectType":{"name":"treasury.CashCount","properties":[{"id":"counted","type":{"kind":"decimal","scale":2},"constraints":{"nullable":true},"markings":[]},{"id":"variance","type":{"kind":"decimal","scale":2},"constraints":{"nullable":true},"markings":["treasury.blind_count"]},{"id":"band","type":{"kind":"text"},"constraints":{"nullable":true},"markings":[]}]}}}]"#;
const BUNDLE: &str = r#"{"markings":[{"id":"treasury.blind_count","label":"Blind count","severity":"high","category":"restricted","mask":{"kind":"redacted"}}],"declassify":{"ledgerCategory":"treasury","rules":{"treasury.blind_count/variance_review":[]},"grants":{"treasury.reconcile_count":{"supervisor":["treasury.blind_count"]}}},"checkerReceipt":"norn-checker/receipt@2:treasury-fixture"}"#;
const ROWS: &str = r#"[["treasury.CashDrawer","d1",{"expected_balance":1000.00,"currency":"EGP"}],["treasury.CashShift","s1",{"status":"counting","opened_on":"2026-12-09","drawer":"d1"}]]"#;
#[allow(clippy::expect_used, reason = "the fixture JSON is static")]
pub(crate) fn fixture(key: &SigningKey) -> (String, Policies) {
    let sc = BTreeMap::from([("org".to_owned(), "branch-1".to_owned())]);
    let pol = Policies::compile(CEDAR, &from_str::<Vec<_>>(ACCESS).expect("a"), &sc).expect("p");
    let mut b: Value = from_str(BUNDLE).expect("b");
    let m = b.as_object_mut().expect("obj");
    let mut authoring: Value = from_str(COMPILED).expect("c");
    let contract = authoring
        .pointer_mut("/definitions/9/payload/contract")
        .and_then(Value::as_object_mut)
        .expect("begin_count");
    contract.insert("global".into(), json!(true));
    contract.insert("preflightOnly".into(), json!(true));
    m.insert("authoring".into(), authoring);
    let pk = hex(key.verifying_key().as_bytes());
    m.insert("authz".into(), json!({"key": pk, "policies": pol.hashes()}));
    m.insert("scope".into(), json!(sc));
    (b.to_string(), pol)
}
fn installed_action() -> Result<Value, Box<dyn std::error::Error>> {
    let authoring: Value = from_str(COMPILED)?;
    let action = authoring
        .pointer("/definitions/6/payload")
        .ok_or("reconcile_count")?;
    let id = "treasury.reconcile_count";
    Ok(json!({
        "irVersion": "0.1", "artifactId": format!("{id}.action"), "kind": "action",
        "namespace": "treasury", "name": format!("{id}.action"), "version": "1.0.0",
        "lifecycle": "draft", "scope": {}, "dependencies": [],
        "provenance": {"source": "system"},
        "payload": {
            "actionId": id, "idempotent": false, "ledgered": true,
            "inputSchema": {"type": "object"}, "outputSchema": {"type": "object"},
            "scopeRequired": [],
            "writes": [{"change": "created", "entityKind": "treasury.CashCount"}],
            "extensions": {"norn.v2/1.0.0": {"refusals": [], "action": action}}
        }
    }))
}

pub(crate) fn seeded() -> Result<Cell, Box<dyn std::error::Error>> {
    let mut defs = norn_cell::kernel_record_types_recording_claim_deltas();
    defs.extend(from_str::<Vec<ObjectTypeDef>>(TYPES)?);
    let mut set: Vec<Value> = from_str(SET)?;
    set.push(installed_action()?);
    let cs = String::from_utf8(RuntimeValue::from_json(json!(set))?.canonical_json()?)?;
    let model = Model::from_definitions(&defs, &[])?;
    let mut store = HostStore::open_in_memory(model.clone())?;
    let i = json!({"canonicalSet": cs, "receiptSha256": "treasury", "diff": {}, "installedAt": 1});
    store.install_definitions(model, from_value(i)?, Some(0), SCOPE)?;
    let mut cell = SqliteCell::new(store, SCOPE, |_| ())?;
    let mut writes = Vec::new();
    for (ty, id, raw) in from_str::<Vec<(String, String, Value)>>(ROWS)? {
        let RuntimeValue::Object(values) = RuntimeValue::from_json(raw)? else {
            return Err("row".into());
        };
        let key = FactKey::new(ty, id);
        let expected = cell.load(&key)?.version;
        let mutation = FactMutation::Put { values };
        writes.push(FactWrite {
            expected,
            key,
            mutation,
        });
    }
    let mut commit = CellCommit::empty();
    commit.writes = writes;
    cell.commit(commit)?;
    Ok(cell)
}
pub(crate) fn saved(
    snapshot: &mut Snapshot,
    msg: &ActionMsg,
) -> Result<usize, Box<dyn std::error::Error>> {
    let drawer = msg.ids.get("drawer").ok_or("drawer")?;
    saved_with(snapshot, msg, ([""; 3], drawer, false))
}
pub(crate) fn saved_with(
    snapshot: &mut Snapshot,
    msg: &ActionMsg,
    ([shift, till, count], drawer, consumed): ([&str; 3], &str, bool),
) -> Result<usize, Box<dyn std::error::Error>> {
    let claim = |root: &str, name: &str, id: &str| ClaimRef {
        object_type: ObjectTypeName(format!("treasury.{root}{name}")),
        object_id: id.to_owned(),
    };
    let id = |binding: &str| msg.ids.get(binding).ok_or("binding");
    let mut delta = ClaimDelta {
        consume: BTreeSet::from([claim(shift, "CashShift", id("shift")?)]),
        pin: BTreeSet::new(),
        produce: BTreeSet::from([claim(count, "CashCount", id("count")?)]),
    };
    let held = if consumed {
        &mut delta.consume
    } else {
        &mut delta.pin
    };
    held.insert(claim(till, "CashDrawer", drawer));
    let mut record: ActionCallRecord = from_value(json!({
        "actionId": msg.action_id, "actor": snapshot.principal.subject, "turn": msg.idempotency_key,
        "object": {"objectType": "treasury.CashShift", "key": msg.ids.get("shift")},
        "input": {}, "transition": msg.action_id, "from": "counting", "to": "closed"
    }))?;
    record.input = call_input(msg.ids.clone(), msg.input.clone());
    record.claim_binding = ClaimBinding::Delta(claim_delta_digest(&delta)?);
    let values = record.to_values();
    let unmarked = std::iter::once(String::new()).chain(values.keys().cloned());
    snapshot.rows.push(Row {
        object_type: ObjectTypeName(ACTION_CALL_TYPE.to_owned()),
        key: format!("{}/{}", msg.action_id, msg.idempotency_key),
        version: 1,
        markings: unmarked.map(|name| (name, BTreeSet::new())).collect(),
        values: Some(values),
    });
    snapshot.consumed.extend(delta.consume);
    Ok(snapshot.rows.len().saturating_sub(1))
}
#[allow(clippy::expect_used, reason = "the fixture JSON is static")]
pub(crate) fn msg(act: &str, turn: &str) -> ActionMsg {
    let c = format!("c-{turn}");
    let (ids, inp) = if act == "begin_count" {
        (json!({"shift": "s1"}), json!({}))
    } else {
        let i = json!({"shift": "s1", "drawer": "d1", "count": c});
        (i, json!({"counted": "990.00"}))
    };
    let id = format!("treasury.{act}");
    from_value(json!({"actionId": id, "ids": ids, "input": inp, "idempotencyKey": turn}))
        .expect("m")
}
