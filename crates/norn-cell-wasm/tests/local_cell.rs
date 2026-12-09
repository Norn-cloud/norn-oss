use std::collections::{BTreeMap, BTreeSet};

use ed25519_dalek::SigningKey;
use norn_cell::{CellStore, InstalledDefinitionInput, Model, SqliteCell};
use norn_cell_wasm::{
    ActionMsg, CapabilityToken, Ctx, Definitions, Grant, LocalCell, Policies, Principal, REFRESH,
    Snapshot, decide, hex,
};
use norn_ir::{ObjectTypeDef, RuntimeValue};
use norn_kernel::{CellCommit, CellHost, FactKey, FactMutation, FactWrite};
use serde_json::{Value, from_value, json};
use sha2::{Digest, Sha256};

type Cell = SqliteCell<(), (), ()>;

const SCOPE: &str = "example/dev";
const COMPILED: &str = include_str!("../../../fixtures/authoring_v2/treasury/compiled.json");
const BLIND: &str = "treasury.blind_count";

#[allow(clippy::expect_used, reason = "the fixture JSON is static")]
#[rustfmt::skip]
fn definitions(key: &SigningKey) -> (String, Policies) {
    let cedar = r#"namespace treasury { entity CashShift = { scope: Norn::Scope }; }
namespace Norn {
  entity Actor in [Role] = { scope: Scope };
  action "treasury.reconcile_count", "treasury.start_count" appliesTo { principal: [Actor], resource: [treasury::CashShift], context: { scope: Scope } };
}"#;
    let access: Vec<_> = from_value(json!([{"accessVersion": "0.1", "policyId": "treasury.cash_office", "rules": [{"ruleId": "count", "actions": ["treasury.reconcile_count", "treasury.start_count"],
        "resourceType": "treasury.CashShift", "scope": {"dimensions": ["org"]}, "allOf": [{"role": {"anyOf": ["cashier", "supervisor"]}}]}]}])).expect("access");
    let scope = BTreeMap::from([("org".to_owned(), "branch-1".to_owned())]);
    let policies = Policies::compile(cedar, &access, &scope).expect("policies");
    (json!({
        "authoring": serde_json::from_str::<Value>(COMPILED).expect("compiled treasury"),
        "markings": [{"id": BLIND, "label": "Blind count", "severity": "high", "category": "restricted", "mask": {"kind": "redacted"}}],
        "declassify": {"ledgerCategory": "treasury", "rules": {"treasury.blind_count/variance_review": []}},
        "authz": {"key": hex(key.verifying_key().as_bytes()), "policies": policies.hashes()},
        "scope": scope,
        "checkerReceipt": "norn-checker/receipt@2:treasury-fixture",
    }).to_string(), policies)
}

#[rustfmt::skip]
fn cell() -> Result<Cell, Box<dyn std::error::Error>> {
    let (text, money) = (json!({"kind": "text"}), json!({"kind": "decimal", "scale": 2}));
    let prop = |id: &str, ty: &Value, marked: bool| json!({"id": id, "type": ty, "constraints": {"nullable": true}, "markings": if marked { vec![BLIND] } else { vec![] }});
    let types = [
        json!({"name": "treasury.CashShift", "properties": [prop("status", &text, false), prop("opened_on", &text, false), prop("drawer", &text, false)]}),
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
    let model = Model::from_definitions(&defs, &[])?;
    let mut store = CellStore::open_in_memory(model.clone())?;
    let input: InstalledDefinitionInput = from_value(json!({"canonicalSet": canonical, "receiptSha256": "treasury", "diff": {}, "installedAt": 1}))?;
    store.install_definitions(model, input, Some(0), SCOPE)?;
    let mut cell = SqliteCell::new(store, SCOPE, |_| ())?;
    let mut writes = Vec::new();
    for (ty, id, text) in [("treasury.CashDrawer", "d1", r#"{"expected_balance": 1000.00, "currency": "EGP"}"#), ("treasury.CashShift", "s1", r#"{"status": "open", "opened_on": "2026-12-09", "drawer": "d1"}"#)] {
        let RuntimeValue::Object(values) = RuntimeValue::from_json_text(text)? else { return Err("row".into()) };
        let key = FactKey::new(ty, id);
        writes.push(FactWrite { expected: cell.load(&key)?.version, key, mutation: FactMutation::Put { values } });
    }
    cell.commit(CellCommit { writes, ..CellCommit::empty() })?;
    Ok(cell)
}

#[rustfmt::skip]
fn principal(subject: &str, roles: &[&str], cleared: bool) -> Principal {
    let clearance = if cleared { vec![norn_ir::MarkingId(BLIND.into())] } else { Vec::new() };
    Principal { subject: subject.into(), kind: "user".into(), roles: roles.iter().map(|role| (*role).to_owned()).collect(), clearance }
}

#[allow(clippy::expect_used, reason = "the fixture JSON is static")]
#[rustfmt::skip]
fn msg(action: &str, turn: &str) -> ActionMsg {
    let (ids, input) = if action == "start_count" { (json!({"shift": "s1"}), json!({})) } else { (json!({"shift": "s1", "drawer": "d1", "count": "c1"}), json!({"counted": "990.00"})) };
    from_value(json!({"actionId": format!("treasury.{action}"), "ids": ids, "input": input, "idempotencyKey": turn})).expect("action message")
}

#[rustfmt::skip]
fn keys() -> Vec<FactKey> {
    let calls = ["reconcile_count/t1", "start_count/t1", "start_count/t2"].map(|call| ("norn.ActionCall", format!("treasury.{call}")));
    [("treasury.CashShift", "s1"), ("treasury.CashDrawer", "d1"), ("treasury.CashCount", "c1")].map(|(ty, key)| (ty, key.to_owned())).into_iter().chain(calls).map(|(ty, key)| FactKey::new(ty, key)).collect()
}

#[test]
#[rustfmt::skip]
fn local_preflight_equals_the_server_and_its_preview_equals_the_commit() -> Result<(), Box<dyn std::error::Error>> {
    let (key, mut cell, consumed) = (SigningKey::from_bytes(&[7; 32]), cell()?, BTreeSet::new());
    let (definitions, policies) = definitions(&key);
    let defs = Definitions::from_json(&definitions)?;
    let supervisor = principal("sam", &["supervisor"], true);
    let mut cases = Vec::new();
    let issue = |who: &Principal, action: &str, ttl_ms: u64| policies.issue(&defs, who, &msg(action, "t1"), Grant { now_ms: 10, ttl_ms, nonce: "n1".into(), key: &key });
    let local = |cases: &mut Vec<Value>, cell: &Cell, who: &Principal, action: &str, turn: &str, token: Option<CapabilityToken>| -> Result<norn_cell_wasm::Preflight, Box<dyn std::error::Error>> {
        let snapshot = serde_json::to_string(&Snapshot::capture(cell, who.clone(), &keys(), consumed.clone(), 10)?)?;
        let preflight = LocalCell::load(&definitions, &snapshot)?.preflight(&msg(action, turn), token.as_ref());
        let name = format!("{}:{action}:{turn}:{}", who.subject, preflight.refusal.as_ref().map_or("ok", |r| r.code.as_str()));
        cases.push(json!({"name": name, "snapshot": snapshot, "msg": msg(action, turn), "token": token, "preflight": preflight}));
        Ok(preflight)
    };
    let both = |cases: &mut Vec<Value>, cell: &Cell, who: &Principal, action: &str, turn: &str| -> Result<norn_cell_wasm::Decided, Box<dyn std::error::Error>> {
        let preflight = local(cases, cell, who, action, turn, Some(issue(who, action, 60_000)?))?;
        let server = decide(&Ctx { defs: &defs, host: cell, principal: who, consumed: &consumed, now_ms: 10, authz: &policies }, &msg(action, turn));
        assert_eq!(preflight, server.preflight, "{action}/{turn}: local and server preflights differ");
        Ok(server)
    };
    let table = [
        (principal("ivy", &[], true), "reconcile_count", "authz.denied", None),
        (principal("cal", &["cashier"], false), "reconcile_count", "ifc.uncleared", Some("/count/variance")),
        (supervisor.clone(), "reconcile_count", "ifc.uncleared", None),
        (principal("ivy", &[], true), "start_count", "authz.denied", None),
    ];
    for (who, action, code, masked) in &table {
        let refused = both(&mut cases, &cell, who, action, "t1")?.preflight;
        let refusal = refused.refusal.ok_or("refused")?;
        assert_eq!((refused.can_run, refusal.format.as_str(), refusal.code.as_str()), (false, "norn/refusal@2", *code), "{refusal:?}");
        assert_eq!(refused.reveal_prompt.map(|p| p.pointer), masked.map(str::to_owned));
        assert_ne!(refusal.explanation, "");
    }
    let stale = local(&mut cases, &cell, &supervisor, "start_count", "t1", Some(issue(&supervisor, "start_count", 5)?))?;
    let revoked = decide(&Ctx { defs: &defs, host: &cell, principal: &principal("sam", &[], true), consumed: &consumed, now_ms: 20, authz: &policies }, &msg("start_count", "t1"));
    assert_eq!((stale.can_run, revoked.preflight.refusal.map(|r| r.code), revoked.commit.is_none()), (true, Some("authz.denied".to_owned()), true));
    let admitted = both(&mut cases, &cell, &supervisor, "start_count", "t1")?;
    let preview = admitted.preflight.optimistic_preview.clone().ok_or("preview")?;
    let commit = admitted.commit.ok_or("commit")?;
    let receipt = cell.commit_v2(CellCommit { writes: commit.writes, ..CellCommit::empty() }, &commit.admitted)?;
    let stored = cell.load(&FactKey::new("treasury.CashShift", "s1"))?.values.ok_or("row")?;
    let output = json!({"shift": {"status": stored.get("status")}});
    assert_eq!(output, serde_json::to_value(&preview.output)?);
    assert_eq!(preview.changes.iter().map(|c| (c.property.as_str(), &c.after)).collect::<Vec<_>>(), [("status", &RuntimeValue::String("counting".into()))]);
    let replay = both(&mut cases, &cell, &supervisor, "start_count", "t1")?.preflight.refusal.ok_or("replayed")?;
    assert_eq!(replay.code, "commit.v2.replayed");
    let refused = both(&mut cases, &cell, &supervisor, "start_count", "t2")?.preflight.refusal.ok_or("not open")?;
    let fix = (refused.code.as_str(), refused.reason.as_ref().map(|r| r.law.as_str()), refused.explanation.as_str());
    assert_eq!(fix, ("treasury.shift_not_open", Some("treasury.start_count.refuse.shift_not_open"), "shift.status must be open."));
    let mut bad = issue(&supervisor, "start_count", 60_000)?;
    bad.signature = bad.signature.chars().rev().collect();
    for (token, code) in [(Some(issue(&supervisor, "start_count", 0)?), "authz.token_expired"), (Some(issue(&supervisor, "reconcile_count", 60_000)?), "authz.token_mismatch"), (Some(bad), "authz.token_invalid"), (None, "authz.token_missing")] {
        let refused = local(&mut cases, &cell, &supervisor, "start_count", "t3", token)?;
        let refusal = refused.refusal.ok_or("token refused")?;
        assert_eq!((refused.can_run, refusal.code.as_str(), refusal.explanation.as_str(), refusal.retryable), (false, code, REFRESH, true));
    }
    let hash = Sha256::digest(RuntimeValue::from_json(serde_json::to_value(&receipt)?)?.canonical_json()?);
    let server = json!({"receiptHash": format!("sha256:{hash:x}"), "output": output, "receipt": receipt});
    if let Some(dir) = std::env::var_os("NORN_CELL_WASM_PARITY_OUT").map(std::path::PathBuf::from) {
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("cases.json"), json!({"definitions": definitions, "cases": cases, "server": server}).to_string())?;
    }
    Ok(())
}
