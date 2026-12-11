use std::collections::BTreeMap;

use ed25519_dalek::SigningKey;
use norn_cell::{HostStore, InstalledDefinitionInput, Model, SqliteCell};
use norn_cell_wasm::{ActionMsg, Policies, Principal, hex};
use norn_ir::{ObjectTypeDef, RuntimeValue};
use norn_kernel::{CellCommit, CellHost, FactKey, FactMutation, FactWrite};
use serde_json::{Value, from_value, json};

pub(crate) type Cell = SqliteCell<norn_kernel::FactEvent, (), ()>;

pub(crate) const SCOPE: &str = "example/dev";
const COMPILED: &str = include_str!("../../../../fixtures/authoring_v2/treasury/compiled.json");
pub(crate) const BLIND: &str = "treasury.blind_count";

#[allow(clippy::expect_used, reason = "the fixture JSON is static")]
#[rustfmt::skip]
pub(crate) fn fixture(key: &SigningKey) -> (String, Policies) {
    let cedar = r#"namespace treasury { entity CashShift = { scope: Norn::Scope }; }
namespace Norn {
  entity Actor in [Role] = { scope: Scope };
  action "treasury.reconcile_count", "treasury.begin_count", "treasury.probe_count" appliesTo { principal: [Actor], resource: [treasury::CashShift], context: { scope: Scope } };
}"#;
    let access: Vec<_> = from_value(json!([{"accessVersion": "0.1", "policyId": "treasury.cash_office", "rules": [{"ruleId": "count", "actions": ["treasury.reconcile_count", "treasury.begin_count", "treasury.probe_count"],
        "resourceType": "treasury.CashShift", "scope": {"dimensions": ["org"]}, "allOf": [{"role": {"anyOf": ["cashier", "supervisor"]}}]}]}])).expect("access");
    let scope = BTreeMap::from([("org".to_owned(), "branch-1".to_owned())]);
    let policies = Policies::compile(cedar, &access, &scope).expect("policies");
    let mut authoring = serde_json::from_str::<Value>(COMPILED).expect("compiled treasury");
    let defs = authoring.get_mut("definitions").and_then(Value::as_array_mut).expect("definitions");
    let mut probe = defs.iter().find(|d| d.pointer("/payload/contract/actionId") == Some(&json!("treasury.reconcile_count"))).expect("reconcile").clone();
    let variance = probe.pointer("/payload/writes").and_then(Value::as_array).and_then(|w| w.iter().find(|w| w.get("property") == Some(&json!("variance")))).cloned().expect("variance");
    for (pointer, value) in [("/payload/contract/actionId", json!("treasury.probe_count")), ("/payload/contract/bindings/0/mode", json!("pin")), ("/payload/writes", json!([variance])),
        ("/payload/writes/0/rule/output/lo", json!("0")), ("/payload/preconditions", json!([])), ("/payload/refusals", json!([]))] {
        *probe.pointer_mut(pointer).expect("probe field") = value;
    }
    let shift = |name: &str| json!({"mode": "consume", "name": name, "objectType": "treasury.CashShift"});
    defs.extend([probe, json!({"kind": "action", "payload": {"access": "treasury.cash_office", "scope": ["branch"], "contract": {"actionId": "treasury.merge_shifts", "actionVersion": "2", "bindings": [shift("a"), shift("b")]}}})]);
    (json!({
        "authoring": authoring,
        "markings": [{"id": BLIND, "label": "Blind count", "severity": "high", "category": "restricted", "mask": {"kind": "redacted"}}],
        "declassify": {"ledgerCategory": "treasury", "rules": {"treasury.blind_count/variance_review": []}},
        "authz": {"key": hex(key.verifying_key().as_bytes()), "policies": policies.hashes()},
        "scope": scope,
        "checkerReceipt": "norn-checker/receipt@2:treasury-fixture",
    }).to_string(), policies)
}

#[rustfmt::skip]
pub(crate) fn seeded() -> Result<Cell, Box<dyn std::error::Error>> {
    let (text, money) = (json!({"kind": "text"}), json!({"kind": "decimal", "scale": 2}));
    let prop = |id: &str, ty: &Value, marked: bool| json!({"id": id, "type": ty, "constraints": {"nullable": true}, "markings": if marked { vec![BLIND] } else { vec![] }});
    let status = json!({"id": "status", "type": {"kind": "enum", "values": [{"value": "open"}, {"value": "counting"}, {"value": "closed"}]}, "constraints": {"nullable": false}});
    let lifecycle = json!({"property": "status", "initial": ["open", "counting"], "terminal": ["closed"], "transitions": [{"id": "begin", "from": ["open"], "to": "counting"}, {"id": "close", "from": ["counting"], "to": "closed"}]});
    let types = [
        json!({"name": "treasury.CashShift", "properties": [status, prop("opened_on", &text, false), prop("drawer", &text, false)], "lifecycles": [lifecycle], "consumption": "affine"}),
        json!({"name": "treasury.CashDrawer", "properties": [prop("expected_balance", &money, true), prop("currency", &text, false)]}),
        json!({"name": "treasury.CashCount", "properties": [prop("counted", &money, false), prop("variance", &money, true), prop("band", &text, false)]}),
    ];
    let mut defs = norn_cell::kernel_record_types_recording_claim_deltas();
    let env = |id: &str, payload: Value| json!({"irVersion": "0.1", "artifactId": id, "kind": "entity", "namespace": "treasury", "name": id,
        "version": "1.0.0", "lifecycle": "draft", "scope": {}, "dependencies": [], "provenance": {"source": "system"}, "payload": payload});
    let mut set = vec![env("treasury.markings.entity", json!({"entityVersion": "2.0", "markings": [{"id": BLIND, "label": "Blind count", "severity": "high", "category": "restricted", "mask": {"kind": "redacted"}}]}))];
    for ty in types {
        defs.push(from_value::<ObjectTypeDef>(ty.clone())?);
        set.push(env(&format!("{}.entity", ty.get("name").and_then(Value::as_str).ok_or("name")?), json!({"entityVersion": "2.0", "objectType": ty})));
    }
    let canonical = String::from_utf8(RuntimeValue::from_json(Value::Array(set))?.canonical_json()?)?;
    let (model, mut store) = (Model::from_definitions(&defs, &[])?, HostStore::open_in_memory(Model::from_definitions(&defs, &[])?)?);
    let input: InstalledDefinitionInput = from_value(json!({"canonicalSet": canonical, "receiptSha256": "treasury", "diff": {}, "installedAt": 1}))?;
    store.install_definitions(model, input, Some(0), SCOPE)?;
    let mut cell = SqliteCell::new(store, SCOPE, |_| ())?;
    let mut writes = Vec::new();
    for (ty, id, text) in [("treasury.CashDrawer", "d1", r#"{"expected_balance": 1000.00, "currency": "EGP"}"#), ("treasury.CashShift", "s1", r#"{"status": "counting", "opened_on": "2026-12-09", "drawer": "d1"}"#)] {
        let RuntimeValue::Object(values) = RuntimeValue::from_json_text(text)? else { return Err("row".into()) };
        let key = FactKey::new(ty, id);
        writes.push(FactWrite { expected: cell.load(&key)?.version, key, mutation: FactMutation::Put { values } });
    }
    cell.commit(CellCommit { writes, ..CellCommit::empty() })?;
    Ok(cell)
}

#[rustfmt::skip]
pub(crate) fn principal(subject: &str, roles: &[&str], cleared: bool) -> Principal {
    let clearance = if cleared { vec![norn_ir::MarkingId(BLIND.into())] } else { Vec::new() };
    Principal { subject: subject.into(), kind: "user".into(), roles: roles.iter().map(|role| (*role).to_owned()).collect(), clearance }
}

#[allow(clippy::expect_used, reason = "the fixture JSON is static")]
#[rustfmt::skip]
pub(crate) fn msg(action: &str, turn: &str) -> ActionMsg {
    let (ids, input) = match action {
        "begin_count" => (json!({"shift": "s1"}), json!({})),
        "merge_shifts" => (json!({"a": "s1", "b": "s1"}), json!({})),
        _ => (json!({"shift": "s1", "drawer": "d1", "count": format!("c-{turn}")}), json!({"counted": "990.00"})),
    };
    from_value(json!({"actionId": format!("treasury.{action}"), "ids": ids, "input": input, "idempotencyKey": turn})).expect("action message")
}

#[rustfmt::skip]
pub(crate) fn keys() -> Vec<FactKey> {
    let turns = ["t1", "t2", "t3"].into_iter().flat_map(|turn| [("treasury.CashCount", format!("c-{turn}")), ("norn.ActionCall", format!("treasury.reconcile_count/{turn}"))]);
    [("treasury.CashShift", "s1"), ("treasury.CashDrawer", "d1")].map(|(ty, key)| (ty, key.to_owned())).into_iter().chain(turns).map(|(ty, key)| FactKey::new(ty, key)).collect()
}
