use std::collections::BTreeSet;

use ed25519_dalek::SigningKey;
use norn_cell_wasm::{
    CapabilityToken, Ctx, Definitions, Grant, LocalCell, Principal, REFRESH, Snapshot, decide,
};
use norn_ir::RuntimeValue;
use norn_kernel::{CellCommit, CellHost, FactKey};
use serde_json::{Value, json};

#[path = "support/treasury.rs"]
mod treasury;
use treasury::{Cell, fixture, keys, msg, principal, seeded};

#[test]
#[rustfmt::skip]
fn local_preflight_equals_the_server_and_its_preview_equals_the_commit() -> Result<(), Box<dyn std::error::Error>> {
    let (key, mut cell, consumed) = (SigningKey::from_bytes(&[7; 32]), seeded()?, BTreeSet::new());
    let (definitions, policies) = fixture(&key);
    let defs = Definitions::from_json(&definitions)?;
    let (supervisor, revoked, mut cases) = (principal("sam", &["supervisor"], true), principal("sam", &[], true), Vec::new());
    let issue = |who: &Principal, action: &str, now_ms: u64| policies.issue(&defs, who, &msg(action, "t1"), Grant { now_ms, ttl_ms: 10, nonce: format!("n{now_ms}"), key: &key });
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
    let server = decide(&Ctx { defs: &defs, host: &cell, principal: &revoked, consumed: &consumed, now_ms: 19, authz: &policies }, &msg("reconcile_count", "t1"));
    assert_eq!((stale.can_run, fresh.can_run, server.preflight.refusal.map(|r| r.code), server.commit.is_none()), (true, false, Some("authz.denied".to_owned()), true));
    let admitted = both(&mut cases, &cell, &supervisor, "reconcile_count", "t1")?;
    let (preview, commit) = (admitted.preflight.optimistic_preview.ok_or("preview")?, admitted.commit.ok_or("commit")?);
    cell.commit_v2(CellCommit { writes: commit.writes, ..CellCommit::empty() }, &commit.admitted, None, None, None)?;
    let stored = cell.load(&FactKey::new("treasury.CashCount", "c-t1"))?.values.ok_or("row")?;
    assert_eq!(stored.get("band"), preview.output.get("count").and_then(|count| count.get("band")));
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
    if let Some(dir) = std::env::var_os("NORN_CELL_WASM_PARITY_OUT") {
        std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(std::path::Path::new(&dir).join("cases.json"), json!({"definitions": definitions, "cases": cases}).to_string()))?;
    }
    Ok(())
}
