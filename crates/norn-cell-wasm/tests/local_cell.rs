use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

use ed25519_dalek::SigningKey;
use norn_api::actions::v2::{Caller, HostedCell};
use norn_cell::{CellStore, InstalledDefinitionInput, Model, SqliteCell};
use norn_cell_wasm::{
    ActionMsg, CapabilityToken, Ctx, Definitions, LocalCell, Policies, Principal, REFRESH,
    Snapshot, decide, hex,
};
use norn_ir::{ObjectTypeDef, RuntimeValue};
use norn_kernel::{CellCommit, CellHost, FactKey, FactMutation, FactWrite};
use serde_json::{Value, from_value, json};

type Cell = SqliteCell<(), (), ()>;

const SCOPE: &str = "example/dev";
const COMPILED: &str = include_str!("../../../fixtures/authoring_v2/treasury/compiled.json");
const BLIND: &str = "treasury.blind_count";

#[allow(clippy::expect_used, reason = "the fixture JSON is static")]
#[rustfmt::skip]
fn fixture(key: &SigningKey) -> (String, Policies) {
    let cedar = r#"namespace treasury { entity CashShift = { scope: Norn::Scope }; }
namespace Norn {
  entity Actor in [Role] = { scope: Scope };
  action "treasury.reconcile_count", "treasury.begin_count" appliesTo { principal: [Actor], resource: [treasury::CashShift], context: { scope: Scope } };
}"#;
    let access: Vec<_> = from_value(json!([{"accessVersion": "0.1", "policyId": "treasury.cash_office", "rules": [{"ruleId": "count", "actions": ["treasury.reconcile_count", "treasury.begin_count"],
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
fn seeded() -> Result<Cell, Box<dyn std::error::Error>> {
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
    let (model, mut store) = (Model::from_definitions(&defs, &[])?, CellStore::open_in_memory(Model::from_definitions(&defs, &[])?)?);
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
fn principal(subject: &str, roles: &[&str], cleared: bool) -> Principal {
    let clearance = if cleared { vec![norn_ir::MarkingId(BLIND.into())] } else { Vec::new() };
    Principal { subject: subject.into(), kind: "user".into(), roles: roles.iter().map(|role| (*role).to_owned()).collect(), clearance }
}

#[allow(clippy::expect_used, reason = "the fixture JSON is static")]
#[rustfmt::skip]
fn msg(action: &str, turn: &str) -> ActionMsg {
    let (ids, input) = if action == "begin_count" { (json!({"shift": "s1"}), json!({})) } else { (json!({"shift": "s1", "drawer": "d1", "count": format!("c-{turn}")}), json!({"counted": "990.00"})) };
    from_value(json!({"actionId": format!("treasury.{action}"), "ids": ids, "input": input, "idempotencyKey": turn})).expect("action message")
}

#[rustfmt::skip]
fn keys() -> Vec<FactKey> {
    let turns = ["t1", "t2", "t3"].into_iter().flat_map(|turn| [("treasury.CashCount", format!("c-{turn}")), ("norn.ActionCall", format!("treasury.reconcile_count/{turn}"))]);
    [("treasury.CashShift", "s1"), ("treasury.CashDrawer", "d1")].map(|(ty, key)| (ty, key.to_owned())).into_iter().chain(turns).map(|(ty, key)| FactKey::new(ty, key)).collect()
}

#[test]
#[rustfmt::skip]
fn local_preflight_equals_the_server_and_its_preview_equals_the_commit() -> Result<(), Box<dyn std::error::Error>> {
    let (key, mut cell, consumed) = (SigningKey::from_bytes(&[7; 32]), seeded()?, BTreeSet::new());
    let (definitions, policies) = fixture(&key);
    let (defs, hosted) = (Definitions::from_json(&definitions)?, HostedCell::new(Definitions::from_json(&definitions)?, fixture(&key).1, key.clone(), 10));
    let (supervisor, revoked, mut cases) = (principal("sam", &["supervisor"], true), principal("sam", &[], true), Vec::new());
    let at = |who: &Principal, now_ms: u64| Caller { principal: who.clone(), consumed: BTreeSet::new(), now_ms };
    let issue = |who: &Principal, action: &str, now_ms: u64| hosted.capability(&at(who, now_ms), &msg(action, "t1")).map_err(|r| r.code);
    let local = |cases: &mut Vec<Value>, cell: &Cell, who: &Principal, action: &str, turn: &str, token: Option<CapabilityToken>| -> Result<norn_cell_wasm::Preflight, Box<dyn std::error::Error>> {
        let snapshot = serde_json::to_string(&Snapshot::capture(cell, who.clone(), &keys(), consumed.clone(), 10)?)?;
        let preflight = LocalCell::load(&definitions, &snapshot)?.preflight(&msg(action, turn), token.as_ref());
        let name = format!("{}:{action}:{turn}:{}", who.subject, preflight.refusal.as_ref().map_or("ok", |r| r.code.as_str()));
        cases.push(json!({"name": name, "snapshot": snapshot, "msg": msg(action, turn), "token": token, "preflight": preflight}));
        Ok(preflight)
    };
    let both = |cases: &mut Vec<Value>, cell: &Cell, who: &Principal, action: &str, turn: &str| -> Result<norn_cell_wasm::Decided, Box<dyn std::error::Error>> {
        let preflight = local(cases, cell, who, action, turn, Some(issue(who, action, 10)?))?;
        let server = decide(&Ctx { defs: &defs, host: cell, principal: who, consumed: &consumed, now_ms: 10, authz: &policies }, &msg(action, turn));
        assert_eq!(preflight, server.preflight, "{action}/{turn}: local and server preflights differ");
        Ok(server)
    };
    let (ivy, cal) = (principal("ivy", &[], true), principal("cal", &["cashier"], false));
    for (who, action, code, masked) in [(&ivy, "reconcile_count", "authz.denied", None), (&cal, "reconcile_count", "ifc.uncleared", Some("/count/variance")), (&ivy, "begin_count", "authz.denied", None)] {
        let refused = both(&mut cases, &cell, who, action, "t1")?.preflight;
        let refusal = refused.refusal.ok_or("refused")?;
        let stage = refusal.reason.as_ref().and_then(|r| r.values.get("stage")).cloned();
        assert_eq!((refused.can_run, refusal.format.as_str(), refusal.code.as_str(), refusal.explanation.is_empty(), stage), (false, "norn/refusal@2", code, false, masked.map(|_| RuntimeValue::String("declassify".into()))), "{refusal:?}");
        assert_eq!(refused.reveal_prompt.map(|p| p.pointer), masked.map(str::to_owned));
    }
    let seen = |who: Principal| Snapshot::capture(&cell, who, &keys(), BTreeSet::new(), 10).map(|s| s.rows.iter().any(|row| row.values.as_ref().is_some_and(|v| v.contains_key("expected_balance"))));
    assert_eq!((seen(cal)?, seen(supervisor.clone())?), (false, true));
    let stale = local(&mut cases, &cell, &supervisor, "reconcile_count", "t1", Some(issue(&supervisor, "reconcile_count", 10)?))?;
    let fresh = local(&mut cases, &cell, &revoked, "reconcile_count", "t1", Some(issue(&supervisor, "reconcile_count", 10)?))?;
    let server = decide(&Ctx { defs: &defs, host: &cell, principal: &revoked, consumed: &consumed, now_ms: 10, authz: &policies }, &msg("reconcile_count", "t1")).preflight;
    let commit = hosted.commit(&mut cell, &at(&revoked, 19), &msg("reconcile_count", "t1")).map(|_| ()).map_err(|r| r.code);
    assert_eq!((stale.can_run, fresh.can_run, server.can_run, commit), (true, false, false, Err("authz.denied".to_owned())));
    let admitted = both(&mut cases, &cell, &supervisor, "reconcile_count", "t1")?;
    let preview = admitted.preflight.optimistic_preview.ok_or("preview")?;
    let done = hosted.commit(&mut cell, &at(&supervisor, 10), &msg("reconcile_count", "t1")).map_err(|r| r.code)?;
    let stored = cell.load(&FactKey::new("treasury.CashCount", "c-t1"))?.values.ok_or("row")?;
    assert_eq!((stored.get("band"), &done.output), (preview.output.get("count").and_then(|count| count.get("band")), &preview.output));
    assert_eq!(preview.changes.iter().map(|c| (c.property.as_str(), &c.after)).collect::<Vec<_>>().last(), Some(&("status", &RuntimeValue::String("closed".into()))));
    assert_eq!(both(&mut cases, &cell, &supervisor, "reconcile_count", "t1")?.preflight.refusal.ok_or("replayed")?.code, "commit.v2.replayed");
    let refused = both(&mut cases, &cell, &supervisor, "reconcile_count", "t2")?.preflight.refusal.ok_or("not open")?;
    assert_eq!((refused.code.as_str(), refused.reason.as_ref().map(|r| r.law.as_str()), refused.explanation.as_str()), ("treasury.shift_not_counting", Some("treasury.reconcile_count.refuse.shift_not_counting"), "shift.status must be counting."));
    let mut bad = issue(&supervisor, "reconcile_count", 10)?;
    bad.signature = bad.signature.chars().rev().collect();
    for (token, code) in [(Some(issue(&supervisor, "reconcile_count", 0)?), "authz.token_expired"), (Some(issue(&supervisor, "begin_count", 10)?), "authz.token_mismatch"), (Some(bad), "authz.token_invalid"), (None, "authz.token_missing")] {
        let refused = local(&mut cases, &cell, &supervisor, "reconcile_count", "t3", token)?;
        assert_eq!((refused.can_run, refused.refusal.map(|r| (r.code, r.explanation, r.retryable))), (false, Some((code.to_owned(), REFRESH.to_owned(), true))));
    }
    let (Some(dir), Some(pkg)) = (std::env::var_os("NORN_CELL_WASM_PARITY_OUT"), std::env::var_os("NORN_CELL_WASM_DEMO")) else { return Ok(()) };
    std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(std::path::Path::new(&dir).join("cases.json"), json!({"definitions": definitions, "cases": cases}).to_string()))?;
    let (mut served, demo) = (seeded()?, "../../crates/norn-cell-wasm/tests/parity/demo.ts");
    #[allow(clippy::disallowed_methods, reason = "test-only: the demo reaches the hosted routes through bun")] let mut child = Command::new("bun").current_dir("../../tools/norn-ts").arg(demo).arg(pkg).arg(&dir).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
    let (mut to_demo, from_demo) = (child.stdin.take().ok_or("stdin")?, BufReader::new(child.stdout.take().ok_or("stdout")?));
    for line in from_demo.lines().map_while(Result::ok) {
        let Some((path, body)) = line.strip_prefix("POST ").and_then(|request| request.split_once(' ')) else { println!("{line}"); continue };
        let (status, answer) = hosted.dispatch(&mut served, &at(&supervisor, 10), path, body.as_bytes());
        writeln!(to_demo, "{} {answer}", status.as_u16())?;
    }
    assert!(child.wait()?.success(), "the demo against the hosted routes failed");
    Ok(())
}
