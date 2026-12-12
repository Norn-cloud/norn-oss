use std::collections::BTreeSet;

use ed25519_dalek::SigningKey;
use norn_cell_wasm::{
    ActionMsg, CapabilityToken, Ctx, Definitions, Grant, LocalCell, Principal, REFRESH, Snapshot,
    decide,
};
use norn_ir::RuntimeValue;
use norn_kernel::{CellCommit, CellHost, FactKey};
use serde_json::{Value, json};

#[path = "support/treasury.rs"]
mod treasury;
use treasury::{BLIND, Cell, SCOPE, fixture, keys, msg, principal, seeded};

#[test]
#[rustfmt::skip]
fn local_preflight_equals_the_server_and_its_preview_equals_the_commit() -> Result<(), Box<dyn std::error::Error>> {
    let (key, mut cell) = (SigningKey::from_bytes(&[7; 32]), seeded()?);
    let (definitions, policies) = fixture(&key);
    let defs = Definitions::from_json(&definitions)?;
    let (supervisor, revoked, mut cases) = (principal("sam", &["supervisor"], true), principal("sam", &[], true), Vec::new());
    let issue = |who: &Principal, m: &ActionMsg, now_ms: u64| policies.issue(&defs, who, m, Grant { now_ms, ttl_ms: 10, nonce: format!("n{now_ms}"), key: &key });
    let local = |cases: &mut Vec<Value>, cell: &Cell, who: &Principal, m: &ActionMsg, token: Option<CapabilityToken>, now_ms: u64| -> Result<norn_cell_wasm::Preflight, Box<dyn std::error::Error>> {
        let snapshot = serde_json::to_string(&Snapshot::capture(cell, who.clone(), &keys(), cell.consumed_claims(&keys())?, 10)?)?;
        let preflight = LocalCell::load(&definitions, &snapshot)?.preflight(m, token.as_ref(), now_ms);
        let name = format!("{}:{}:{}:{}", who.subject, m.action_id.trim_start_matches("treasury."), m.idempotency_key, preflight.refusal.as_ref().map_or("ok", |r| r.code.as_str()));
        cases.push(json!({"name": name, "snapshot": snapshot, "msg": m, "token": token, "nowMs": now_ms, "preflight": preflight}));
        Ok(preflight)
    };
    let both = |cases: &mut Vec<Value>, cell: &Cell, who: &Principal, m: &ActionMsg| -> Result<norn_cell_wasm::Decided, Box<dyn std::error::Error>> {
        let preflight = local(cases, cell, who, m, Some(issue(who, m, 10)?), 10)?;
        let server = decide(&Ctx { defs: &defs, host: cell, principal: who, consumed: &cell.consumed_claims(&keys())?, now_ms: 10, authz: &policies }, m);
        assert_eq!(preflight, server.preflight, "{}/{}: local and server preflights differ", m.action_id, m.idempotency_key);
        Ok(server)
    };
    let code = |decided: norn_cell_wasm::Decided| decided.preflight.refusal.map(|r| r.code);
    let (ivy, cal) = (principal("ivy", &[], true), principal("cal", &["cashier"], false));
    for (who, action, code, masked) in [(&ivy, "reconcile_count", "authz.denied", None), (&cal, "reconcile_count", "ifc.uncleared", Some("/count/variance")), (&ivy, "begin_count", "authz.denied", None)] {
        let refused = both(&mut cases, &cell, who, &msg(action, "t1"))?.preflight;
        let refusal = refused.refusal.ok_or("refused")?;
        let stage = refusal.reason.as_ref().and_then(|r| r.values.get("stage")).cloned();
        assert_eq!((refused.can_run, refusal.format.as_str(), refusal.code.as_str(), refusal.explanation.is_empty(), stage), (false, "norn/refusal@2", code, false, masked.map(|_| RuntimeValue::String("declassify".into()))), "{refusal:?}");
        assert_eq!(refused.reveal_prompt.map(|p| p.pointer), masked.map(str::to_owned));
    }
    let probe = |counted: &str| { let mut m = msg("probe_count", counted); m.input.insert("counted".into(), RuntimeValue::String(counted.into())); m };
    let guesses = [both(&mut cases, &cell, &cal, &probe("990.00"))?, both(&mut cases, &cell, &cal, &probe("1010.00"))?].map(code);
    assert_eq!(guesses, [Some("ifc.uncleared".to_owned()), Some("ifc.uncleared".to_owned())], "a guess either side of the balance must refuse alike");
    let aliased = msg("merge_shifts", "t1");
    let alias_server = decide(&Ctx { defs: &defs, host: &cell, principal: &supervisor, consumed: &BTreeSet::new(), now_ms: 10, authz: &policies }, &aliased);
    assert_eq!((code(alias_server), local(&mut cases, &cell, &supervisor, &aliased, None, 10)?.refusal.map(|r| r.code)), (Some("claims.already_consumed".to_owned()), Some("claims.already_consumed".to_owned())));
    let closed = both(&mut cases, &cell, &supervisor, &msg("begin_count", "t1"))?.preflight.refusal.ok_or("not open")?;
    assert_eq!((closed.code.as_str(), closed.reason.as_ref().map(|r| r.law.as_str()), closed.explanation.as_str()), ("treasury.shift_not_open", Some("treasury.begin_count.refuse.shift_not_open"), "shift.status must be open."));
    let seen = |who: Principal| Snapshot::capture(&cell, who, &keys(), BTreeSet::new(), 10).map(|s| s.rows.iter().any(|row| row.values.as_ref().is_some_and(|v| v.contains_key("expected_balance"))));
    assert_eq!((seen(cal.clone())?, seen(supervisor.clone())?), (false, true));
    let reconcile = |turn: &str| msg("reconcile_count", turn);
    let stale = local(&mut cases, &cell, &supervisor, &reconcile("t1"), Some(issue(&supervisor, &reconcile("t1"), 10)?), 10)?;
    let fresh = local(&mut cases, &cell, &revoked, &reconcile("t1"), Some(issue(&supervisor, &reconcile("t1"), 10)?), 10)?;
    let server = decide(&Ctx { defs: &defs, host: &cell, principal: &revoked, consumed: &BTreeSet::new(), now_ms: 19, authz: &policies }, &reconcile("t1"));
    assert_eq!((stale.can_run, fresh.can_run, server.preflight.refusal.map(|r| r.code), server.commit.is_none()), (true, false, Some("authz.denied".to_owned()), true));
    let admitted = both(&mut cases, &cell, &supervisor, &reconcile("t1"))?;
    let (preview, commit) = (admitted.preflight.optimistic_preview.ok_or("preview")?, admitted.commit.ok_or("commit")?);
    let exact = commit.writes.iter().find_map(|w| match &w.mutation { norn_kernel::FactMutation::Put { values } => values.get("variance").cloned(), norn_kernel::FactMutation::Delete => None });
    assert_eq!((preview.output.get("count").and_then(|count| count.get("variance")), exact.map(|v| matches!(v, RuntimeValue::Number(_)))), (Some(&RuntimeValue::String("-10.00".into())), Some(true)), "a decimal crosses the wire as canonical text and commits as an exact number");
    cell.commit_v2(CellCommit { events: cell.lifecycle_events(&commit.writes)?, writes: commit.writes, ..CellCommit::empty() }, &commit.admitted, None, None, None)?;
    let stored = cell.load(&FactKey::new("treasury.CashCount", "c-t1"))?.values.ok_or("row")?;
    assert_eq!(stored.get("band"), preview.output.get("count").and_then(|count| count.get("band")));
    assert_eq!(preview.changes.iter().map(|c| (c.property.as_str(), &c.after)).collect::<Vec<_>>().last(), Some(&("status", &RuntimeValue::String("closed".into()))));
    let replayed = both(&mut cases, &cell, &supervisor, &reconcile("t1"))?;
    assert_eq!((replayed.preflight.refusal.map(|r| r.code), replayed.replayed.map(|r| r.derived_values.len())), (Some("commit.v2.replayed".to_owned()), Some(preview.changes.len())));
    assert_eq!(code(both(&mut cases, &cell, &supervisor, &reconcile("t2"))?), Some("claims.already_consumed".to_owned()));
    let mut bad = issue(&supervisor, &reconcile("t3"), 10)?;
    bad.signature = bad.signature.chars().rev().collect();
    let agent = Principal { kind: "agent".into(), ..supervisor.clone() };
    for (who, token, now_ms, code) in [(&supervisor, Some(issue(&supervisor, &reconcile("t3"), 0)?), 10, "authz.token_expired"), (&supervisor, Some(issue(&supervisor, &reconcile("t3"), 10)?), 25, "authz.token_expired"),
        (&supervisor, Some(issue(&supervisor, &msg("begin_count", "t3"), 10)?), 10, "authz.token_mismatch"), (&agent, Some(issue(&supervisor, &reconcile("t3"), 10)?), 10, "authz.token_mismatch"),
        (&supervisor, Some(bad), 10, "authz.token_invalid"), (&supervisor, None, 10, "authz.token_missing")] {
        let refused = local(&mut cases, &cell, who, &reconcile("t3"), token, now_ms)?;
        assert_eq!((refused.can_run, refused.refusal.map(|r| (r.code, r.explanation, r.retryable))), (false, Some((code.to_owned(), REFRESH.to_owned(), true))), "{code} at {now_ms}");
    }
    let drawer = |markings: Value| -> Result<_, Box<dyn std::error::Error>> {
        let rows = json!([{"objectType": "treasury.CashDrawer", "key": "d9", "version": 1, "values": {"currency": "EGP", "expected_balance": "5.00"}, "markings": markings}]);
        let host = serde_json::from_value::<Snapshot>(json!({"principal": cal, "rows": rows, "nowMs": 10}))?.host();
        let captured = Snapshot::capture(&host, cal.clone(), &[FactKey::new("treasury.CashDrawer", "d9")], BTreeSet::new(), 10)?;
        Ok(captured.rows.first().and_then(|row| row.values.as_ref()).map(|values| values.keys().cloned().collect::<Vec<_>>()))
    };
    assert_eq!((drawer(json!({"": [], "currency": []}))?, drawer(json!({"": [BLIND], "currency": [], "expected_balance": []}))?), (Some(vec!["currency".to_owned()]), None));
    if let Some(dir) = std::env::var_os("NORN_CELL_WASM_PARITY_OUT") {
        std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(std::path::Path::new(&dir).join("cases.json"), json!({"definitions": definitions, "cases": cases}).to_string()))?;
    }
    Ok(())
}

#[test]
#[rustfmt::skip]
fn a_pinned_cell_refuses_stray_deltas_and_a_what_if_fork_never_moves_or_unmasks_its_parent() -> Result<(), Box<dyn std::error::Error>> {
    let ((definitions, _), cell) = (fixture(&SigningKey::from_bytes(&[7; 32])), seeded()?);
    let load = |who: Principal| -> Result<LocalCell, Box<dyn std::error::Error>> { Ok(LocalCell::load(&definitions, &serde_json::to_string(&Snapshot::capture(&cell, who, &keys(), BTreeSet::new(), 10)?.pinned(SCOPE, 3))?)?) };
    let read = |local: &LocalCell, query: &Value| -> Result<Value, Box<dyn std::error::Error>> { Ok(serde_json::from_str(&local.query_json(&query.to_string())?)?) };
    let (drawer, open) = (json!({"objectType": "treasury.CashDrawer", "select": ["expected_balance"]}), json!({"objectType": "treasury.CashShift", "where": {"status": "counting"}, "select": ["status"]}));
    for (who, before, after) in [(principal("sam", &["supervisor"], true), json!({"expected_balance": "1000.00"}), json!({"expected_balance": "990.00"})), (principal("cal", &["cashier"], false), json!({}), json!({}))] {
        let parent = load(who)?;
        let fork = parent.fork_json(Some(json!({"rows": [{"objectType": "treasury.CashDrawer", "key": "d1", "values": {"expected_balance": "990.00"}}]}).to_string().as_str()))?;
        assert_eq!((read(&fork, &drawer)?.pointer("/rows/0/values"), read(&fork, &open)?.pointer("/rows/0/key"), read(&parent, &drawer)?.pointer("/rows/0/values")), (Some(&after), Some(&json!("s1")), Some(&before)), "a fork reads its overlay, never unmasks it, never writes through");
    }
    let mut local = load(principal("sam", &["supervisor"], true))?;
    for (scope, base, version, refused) in [("other/dev", 3, 4, Some("delta.scope_mismatch")), (SCOPE, 2, 4, Some("delta.out_of_order")), (SCOPE, 3, 3, Some("delta.not_advancing")), (SCOPE, 3, 4, None), (SCOPE, 3, 5, Some("delta.out_of_order"))] {
        assert_eq!(local.apply(&json!({"scopeKey": scope, "baseVersion": base, "version": version}).to_string()).err().map(|e| e.0.split(':').next().unwrap_or_default().to_owned()).as_deref(), refused, "{scope}@{base}->{version}");
    }
    assert_eq!(read(&local, &drawer)?.get("version"), Some(&json!(4)));
    Ok(())
}

#[test]
#[rustfmt::skip]
fn conformance_corpus_answers_match_the_manifest() -> Result<(), Box<dyn std::error::Error>> {
    const MANIFEST: &str = include_str!("../../../fixtures/v2_conformance/manifest.json");
    let answer = norn_cell_wasm::conformance_json(MANIFEST)?;
    let (got, manifest): (Value, Value) = (serde_json::from_str(&answer)?, serde_json::from_str(MANIFEST)?);
    for (section, key, want) in [("parity", "value", "want"), ("builtins", "value", "want"), ("unsupported", "construct", "construct")] {
        let (rows, answers) = (manifest.get(section).and_then(Value::as_array).ok_or(section)?, got.get(section).and_then(Value::as_array).ok_or(section)?);
        assert_eq!(answers.iter().map(|answer| answer.get(key)).collect::<Vec<_>>(), rows.iter().map(|row| row.get(want)).collect::<Vec<_>>(), "{section}");
    }
    if let Some(dir) = std::env::var_os("NORN_CELL_WASM_PARITY_OUT").map(std::path::PathBuf::from) { std::fs::create_dir_all(&dir)?; std::fs::write(dir.join("conformance.json"), answer)?; }
    Ok(())
}
