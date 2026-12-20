use ed25519_dalek::SigningKey;
use norn_cell_wasm::{self as wasm, ActionMsg, Ctx, Definitions, Grant, LocalCell, Principal};
use norn_ir::RuntimeValue;
use norn_kernel::{CellCommit, CellHost, FactKey, FactMutation};
use serde_json::{Value, from_str, json};
use std::collections::{BTreeMap, BTreeSet};
#[path = "support/treasury.rs"]
mod treasury;
use treasury::{SCOPE, fixture, msg, seeded};
type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;
#[test]
fn decision_actions_load_but_cannot_run_locally() -> Res {
    let (definitions, _) = fixture(&SigningKey::from_bytes(&[7; 32]));
    let mut bundle: Value = from_str(&definitions)?;
    let actions = bundle["authoring"]["definitions"]
        .as_array_mut()
        .ok_or("definitions")?;
    let payload = &mut actions
        .iter_mut()
        .find(|def| def["binding"] == "beginCount")
        .ok_or("action")?["payload"];
    payload["decisionBasis"] = json!("companyMandate");
    payload["systemParams"] =
        json!({(norn_ir::v2::decision::DECISION_CAPABILITY): {"kind":"bool"}});
    let defs = Definitions::from_json(&bundle.to_string())?;
    assert!(defs.actions.contains_key("treasury.reconcile_count"));
    assert_eq!(
        defs.actions
            .get("treasury.begin_count")
            .ok_or("begin")?
            .def
            .unsupported_wasm_clause(),
        Some("decisionBasis")
    );
    Ok(())
}

#[test]
fn preflight_never_reuses_an_unreadable_or_deleted_replay_slot() -> Res {
    let signer = SigningKey::from_bytes(&[7; 32]);
    let (definitions, policies) = fixture(&signer);
    let defs = Definitions::from_json(&definitions)?;
    let [sup, ..]: [Principal; 4] = from_str(PRINCIPALS)?;
    let raw: Vec<(&str, &str)> = from_str(KEYS)?;
    let keys: Vec<_> = raw
        .into_iter()
        .map(|(ty, id)| FactKey::new(ty, id))
        .collect();
    let cell = seeded()?;
    let consumed = cell.consumed_claims(&keys)?;
    let input = msg("reconcile_count", "t1");
    let grant = Grant {
        now_ms: 10,
        ttl_ms: 10,
        nonce: "replay".into(),
        key: &signer,
    };
    let token = policies.issue(&defs, &sup, &input, grant)?;
    let ctx = Ctx {
        defs: &defs,
        host: &cell,
        principal: &sup,
        consumed: &consumed,
        now_ms: 10,
        authz: &policies,
    };
    let commit = wasm::decide(&ctx, &input).commit.ok_or("fresh commit")?;
    let write = commit
        .writes
        .iter()
        .find(|write| write.key.object_type.as_str() == norn_kernel::ACTION_CALL_TYPE)
        .ok_or("replay slot")?;
    assert_eq!(write.expected, norn_kernel::FactVersion::ABSENT);
    let FactMutation::Put { values } = &write.mutation else {
        return Err("missing replay payload".into());
    };
    let base = wasm::Snapshot::capture(&cell, sup, &keys, consumed, 10)?;
    let vacant = LocalCell::load(&definitions, &serde_json::to_string(&base)?)?;
    assert!(vacant.preflight(&input, Some(&token), 10).can_run);
    for (version, stored, code) in [
        (1, Some(values.clone()), "commit.v2.replayed"),
        (1, None, "commit.v2.replay_mismatch"),
        (0, Some(values.clone()), "commit.v2.replay_mismatch"),
        (1, Some(BTreeMap::new()), "commit.v2.replay_mismatch"),
    ] {
        let mut snapshot = base.clone();
        snapshot.rows.push(wasm::Row {
            object_type: write.key.object_type.clone(),
            key: write.key.key.clone(),
            version,
            values: stored,
            markings: BTreeMap::new(),
        });
        let local = LocalCell::load(&definitions, &serde_json::to_string(&snapshot)?)?;
        let denied = local.preflight(&input, None, 10);
        assert_eq!(
            denied.refusal.ok_or("missing token")?.code,
            "authz.token_missing"
        );
        let answer = local.preflight(&input, Some(&token), 10);
        assert!(!answer.can_run && answer.optimistic_preview.is_none());
        assert_eq!(answer.refusal.ok_or("occupied slot")?.code, code);
    }
    Ok(())
}

#[test]
fn saved_counts_defer_only_the_bound_action_to_the_server() -> Res {
    let (definitions, policies) = fixture(&SigningKey::from_bytes(&[7; 32]));
    let mut bundle: Value = from_str(&definitions)?;
    let payload = &mut bundle["authoring"]["definitions"]
        .as_array_mut()
        .ok_or("definitions")?
        .iter_mut()
        .find(|def| def["binding"] == "beginCount")
        .ok_or("action")?["payload"];
    payload["decisionBasis"] = json!("beginCount");
    payload["countBinding"] = json!({
        "subject":"shift","actorField":"counted_by","authority":"auth",
        "issuerField":"issued_by","principalField":"principal","activeField":"status",
        "scopeField":"site","authorityScopeField":"site"
    });
    let defs = Definitions::from_json(&bundle.to_string())?;
    assert_eq!(
        defs.actions
            .get("treasury.begin_count")
            .ok_or("begin")?
            .def
            .unsupported_wasm_clause(),
        Some("countBinding")
    );
    let cell = seeded()?;
    let [sup, ..]: [Principal; 4] = from_str(PRINCIPALS)?;
    let ctx = Ctx {
        defs: &defs,
        host: &cell,
        principal: &sup,
        consumed: &BTreeSet::new(),
        now_ms: 10,
        authz: &policies,
    };
    let count = wasm::decide(&ctx, &msg("begin_count", "one"));
    assert!(count.commit.is_none() && count.preflight.optimistic_preview.is_none());
    assert_eq!(
        count.preflight.refusal.ok_or("local refusal")?.code,
        "v2.wasm.unsupported_clause"
    );
    let other = wasm::decide(&ctx, &msg("reconcile_count", "two"));
    assert!(other.preflight.can_run && other.commit.is_some());
    Ok(())
}

#[test]
fn named_writes_need_the_server_catalog_before_preview_or_commit() -> Res {
    let (definitions, policies) = fixture(&SigningKey::from_bytes(&[7; 32]));
    let mut bundle: Value = from_str(&definitions)?;
    let count = bundle["authoring"]["definitions"]
        .as_array_mut()
        .ok_or("definitions")?
        .iter_mut()
        .find(|def| def["binding"] == "CashCount")
        .ok_or("count")?;
    count["payload"]["properties"]["counted"]["named"] = json!("treasury.total");
    let defs = Definitions::from_json(&bundle.to_string())?;
    let cell = seeded()?;
    let [sup, ..]: [Principal; 4] = from_str(PRINCIPALS)?;
    let ctx = Ctx {
        defs: &defs,
        host: &cell,
        principal: &sup,
        consumed: &BTreeSet::new(),
        now_ms: 10,
        authz: &policies,
    };
    let request = msg("reconcile_count", "t1");
    let local = wasm::decide(&ctx, &request);
    assert!(
        !local.preflight.can_run
            && local.preflight.optimistic_preview.is_none()
            && local.commit.is_none()
    );
    assert_eq!(
        local.preflight.refusal.ok_or("local refusal")?.code,
        "v2.wasm.unsupported_clause"
    );
    let plain = serde_json::from_value(json!({"name":"treasury.CashCount","properties":[
        {"id":"counted","type":{"kind":"decimal","scale":2}}
    ]}))?;
    let unrelated = norn_kernel::TypeCatalog::new([&plain]);
    let mismatched = wasm::decide_with_catalog(&ctx, &request, Some(&unrelated));
    assert!(!mismatched.preflight.can_run && mismatched.commit.is_none());
    let object = serde_json::from_value(json!({"name":"treasury.CashCount","properties":[
        {"id":"counted","type":{"kind":"ref","name":"treasury.total"}}
    ]}))?;
    for (max, ok) in [("990.00", true), ("989.99", false)] {
        let types = [serde_json::from_value(json!({"name":"treasury.total",
            "type":{"kind":"decimal","scale":2},"constraints":{"max":max}}))?];
        let catalog = norn_kernel::TypeCatalog::new([&object]).with_property_types(&types);
        let result = wasm::decide_with_catalog(&ctx, &request, Some(&catalog));
        assert_eq!(
            result.preflight.can_run, ok,
            "{max}: {:?}",
            result.preflight.refusal
        );
        assert_eq!(result.preflight.optimistic_preview.is_some(), ok);
        assert_eq!(result.commit.is_some(), ok);
        if !ok {
            assert_eq!(
                result.preflight.refusal.ok_or("server refusal")?.code,
                "core.out_of_range"
            );
        }
    }
    Ok(())
}

#[test]
fn registry_targets_without_a_core_declaration_defer_to_the_live_contract() -> Res {
    let (definitions, policies) = fixture(&SigningKey::from_bytes(&[7; 32]));
    let mut bundle: Value = from_str(&definitions)?;
    let cell = seeded()?;
    let [sup, ..]: [Principal; 4] = from_str(PRINCIPALS)?;
    let request = msg("reconcile_count", "registry");
    let shift = serde_json::from_value(json!({"name":"treasury.CashShift","properties":[
        {"id":"status","type":{"kind":"ref","name":"treasury.state"}}
    ]}))?;
    let incomplete = Definitions::from_json(&definitions)?;
    bundle["authoring"]["definitions"]
        .as_array_mut()
        .ok_or("definitions")?
        .retain(|def| def["binding"] != "CashShift");
    let defs = Definitions::from_json(&bundle.to_string())?;
    let ctx = Ctx {
        defs: &defs,
        host: &cell,
        principal: &sup,
        consumed: &BTreeSet::new(),
        now_ms: 10,
        authz: &policies,
    };
    let local = wasm::decide(&ctx, &request);
    assert!(
        !local.preflight.can_run
            && local.preflight.optimistic_preview.is_none()
            && local.commit.is_none()
    );
    assert_eq!(
        local.preflight.refusal.ok_or("local refusal")?.code,
        "v2.wasm.unsupported_clause"
    );
    for (max, ok) in [(6, true), (5, false)] {
        let types = [serde_json::from_value(json!({"name":"treasury.state",
            "type":{"kind":"text"},"constraints":{"maxLength":max},"markings":["treasury.restricted"]}))?];
        let catalog = norn_kernel::TypeCatalog::new([&shift]).with_property_types(&types);
        let result = wasm::decide_with_catalog(&ctx, &request, Some(&catalog));
        assert_eq!(
            result.preflight.can_run, ok,
            "{max}: {:?}",
            result.preflight.refusal
        );
        assert_eq!(result.commit.is_some(), ok);
        assert_eq!(result.preflight.optimistic_preview.is_some(), ok);
        if let Some(preview) = result.preflight.optimistic_preview {
            let state = preview
                .output
                .get("shift")
                .and_then(|values| values.get("status"));
            assert_eq!(state, Some(&RuntimeValue::Null));
        } else {
            assert_eq!(
                result.preflight.refusal.ok_or("server refusal")?.code,
                "core.out_of_range"
            );
        }
        let mismatched = wasm::decide_with_catalog(
            &Ctx {
                defs: &incomplete,
                ..ctx
            },
            &request,
            Some(&catalog),
        );
        assert!(!mismatched.preflight.can_run && mismatched.commit.is_none());
    }
    Ok(())
}

const DQ: &str = r#"{"objectType":"treasury.CashDrawer","select":["expected_balance"]}"#;
const MANIFEST: &str = include_str!("../../../fixtures/v2_conformance/manifest.json");
const KEYS: &str = r#"[["treasury.CashShift","s1"],["treasury.CashDrawer","d1"],["treasury.CashCount","c-t1"],["norn.ActionCall","treasury.reconcile_count/t1"],["treasury.CashCount","c-t2"],["norn.ActionCall","treasury.reconcile_count/t2"],["treasury.CashCount","c-t3"],["norn.ActionCall","treasury.reconcile_count/t3"]]"#;
const PRINCIPALS: &str = r#"[{"subject":"sam","kind":"user","roles":["supervisor"],"clearance":["treasury.blind_count"]},{"subject":"ivy","kind":"user","roles":[],"clearance":["treasury.blind_count"]},{"subject":"cal","kind":"user","roles":["cashier"],"clearance":[]},{"subject":"sam","kind":"agent","roles":["supervisor"],"clearance":["treasury.blind_count"]}]"#;
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "end-to-end local preflight vs server parity test"
)]
fn local_preflight_equals_the_server_and_its_preview_equals_the_commit() -> Res {
    fn rcode(pf: &wasm::Preflight) -> Option<&str> {
        pf.refusal.as_ref().map(|r| r.code.as_str())
    }
    let (key, mut cell) = (SigningKey::from_bytes(&[7; 32]), seeded()?);
    let (definitions, policies) = fixture(&key);
    let defs = Definitions::from_json(&definitions)?;
    let [sup, ivy, cal, agent]: [Principal; 4] = from_str(PRINCIPALS)?;
    let raw: Vec<(&str, &str)> = from_str(KEYS)?;
    let ks: Vec<_> = raw.into_iter().map(|(t, k)| FactKey::new(t, k)).collect();
    let mut cases = Vec::new();
    let pin =
        wasm::Snapshot::capture(&cell, sup.clone(), &ks, BTreeSet::new(), 10)?.pinned(SCOPE, 3);
    let mut loc = LocalCell::load(&definitions, &serde_json::to_string(&pin)?)?;
    let mut head = 3;
    let check_oracle =
        |head: &mut i32, s: &str, b: i32, v: i32| match (s != SCOPE, b != *head, v <= *head) {
            (true, _, _) => Some("delta.scope_mismatch"),
            (_, true, _) => Some("delta.out_of_order"),
            (_, _, true) => Some("delta.not_advancing"),
            _ => {
                *head = v;
                None
            }
        };
    for s in ["other/dev", SCOPE] {
        for b in 1..=6 {
            for v in 1..=7 {
                let d = json!({"scopeKey": s, "baseVersion": b, "version": v}).to_string();
                let err = loc.apply(&d).err();
                let got = err.as_ref().and_then(|e| e.0.split(':').next());
                assert_eq!(got, check_oracle(&mut head, s, b, v));
                let q: Value = from_str(&loc.query_json(DQ)?)?;
                assert_eq!(q.get("version"), Some(&json!(head)));
            }
        }
    }
    let issue = |w: &Principal, m: &ActionMsg| {
        let g = Grant {
            now_ms: 10,
            ttl_ms: 10,
            nonce: "n10".into(),
            key: &key,
        };
        policies.issue(&defs, w, m, g)
    };
    let mut run_local = |c: &treasury::Cell,
                         w: &Principal,
                         m: &ActionMsg,
                         tok: Option<wasm::CapabilityToken>,
                         t|
     -> Res<_> {
        let seen = c.consumed_claims(&ks)?;
        let snap = serde_json::to_string(&wasm::Snapshot::capture(c, w.clone(), &ks, seen, 10)?)?;
        let pf = LocalCell::load(&definitions, &snap)?.preflight(m, tok.as_ref(), t);
        let name = format!("{}:{}", w.subject, rcode(&pf).unwrap_or("ok"));
        let r = json!({"name": name, "snapshot": snap, "msg": m, "token": tok, "nowMs": t, "preflight": pf});
        cases.push(r);
        Ok(pf)
    };
    let mut assert_differential = |c: &treasury::Cell, w: &Principal, m: &ActionMsg| -> Res<_> {
        let pf = run_local(c, w, m, Some(issue(w, m)?), 10)?;
        let consumed = c.consumed_claims(&ks)?;
        let ctx = Ctx {
            defs: &defs,
            host: c,
            principal: w,
            consumed: &consumed,
            now_ms: 10,
            authz: &policies,
        };
        let srv_reference = wasm::decide(&ctx, m);
        assert_eq!(pf, srv_reference.preflight);
        Ok(srv_reference)
    };
    let cleared_cashier = Principal {
        clearance: sup.clearance.clone(),
        ..cal.clone()
    };
    for (w, a, want) in [
        (&cleared_cashier, "reconcile_count", "ifc.uncleared"),
        (&ivy, "reconcile_count", "authz.denied"),
        (&cal, "reconcile_count", "ifc.uncleared"),
        (&sup, "begin_count", "treasury.shift_not_open"),
    ] {
        let pf = assert_differential(&cell, w, &msg(a, "t1"))?.preflight;
        assert!(!pf.can_run && rcode(&pf) == Some(want));
    }
    let ok = assert_differential(&cell, &sup, &msg("reconcile_count", "t1"))?;
    assert!(ok.preflight.can_run, "{:?}", ok.preflight.refusal);
    let (prev, com) = (
        ok.preflight.optimistic_preview.ok_or("p")?,
        ok.commit.ok_or("c")?,
    );
    let exact = com.writes.iter().find_map(|w| match &w.mutation {
        FactMutation::Put { values } => values.get("variance").cloned(),
        FactMutation::Delete => None,
    });
    let cnt = prev.output.get("count").ok_or("count")?;
    let want_v = RuntimeValue::String("-10.00".into());
    assert!(ok.preflight.can_run && matches!(exact, Some(RuntimeValue::Number(_))));
    assert_eq!(cnt.get("variance"), Some(&want_v));
    let mut commit = CellCommit::empty();
    commit.events = cell.lifecycle_events(&com.writes)?;
    commit.writes = com.writes;
    cell.commit_v2(commit, &com.admitted, None, None, None)?;
    let row = cell
        .load(&FactKey::new("treasury.CashCount", "c-t1"))?
        .values
        .ok_or("r")?;
    assert_eq!(row.get("band"), cnt.get("band"));
    for (turn, code) in [
        ("t1", "commit.v2.replayed"),
        ("t2", "claims.already_consumed"),
    ] {
        let pf = assert_differential(&cell, &sup, &msg("reconcile_count", turn))?.preflight;
        assert_eq!(rcode(&pf), Some(code));
    }
    let m3 = msg("reconcile_count", "t3");
    let g = issue(&sup, &m3)?;
    let mut bad = g.clone();
    bad.signature = g.signature.chars().rev().collect();
    for (w, tok, at, code) in [
        (&sup, None, 15, "authz.token_missing"),
        (&sup, Some(bad), 15, "authz.token_invalid"),
        (&agent, Some(g.clone()), 15, "authz.token_mismatch"),
        (&sup, Some(g), 20, "authz.token_expired"),
    ] {
        let r = run_local(&cell, w, &m3, tok, at)?;
        let ok = r
            .refusal
            .as_ref()
            .is_some_and(|x| x.code == code && x.explanation == wasm::REFRESH && x.retryable);
        assert!(!r.can_run && ok);
    }
    if let Some(dir) = std::env::var_os("NORN_CELL_WASM_PARITY_OUT").map(std::path::PathBuf::from) {
        std::fs::create_dir_all(&dir)?;
        let out = json!({"definitions": definitions, "cases": cases}).to_string();
        std::fs::write(dir.join("cases.json"), out)?;
        let conformance = wasm::conformance_json(MANIFEST)?;
        std::fs::write(dir.join("conformance.json"), conformance)?;
    }
    Ok(())
}

#[test]
fn repeated_refusal_definitions_must_agree() -> Res {
    let (definitions, _) = fixture(&SigningKey::from_bytes(&[7; 32]));
    let mut bundle: Value = from_str(&definitions)?;
    let duplicate = bundle
        .pointer("/authoring/definitions")
        .and_then(Value::as_array)
        .and_then(|items| items.iter().find(|item| item["kind"] == "refusal"))
        .ok_or("missing refusal")?
        .clone();
    bundle
        .pointer_mut("/authoring/definitions")
        .and_then(Value::as_array_mut)
        .ok_or("missing definitions")?
        .push(duplicate);
    Definitions::from_json(&bundle.to_string())?;
    let payload = bundle
        .pointer_mut("/authoring/definitions")
        .and_then(Value::as_array_mut)
        .and_then(|items| items.last_mut())
        .and_then(|item| item.get_mut("payload"))
        .and_then(Value::as_object_mut)
        .ok_or("missing duplicate")?;
    payload.insert("message".into(), json!("Conflicting declaration."));
    assert!(Definitions::from_json(&bundle.to_string()).is_err());
    Ok(())
}

fn patch_refusal(
    definitions: &str,
    code: &str,
    category: Option<&str>,
    message: Option<Value>,
) -> Res<String> {
    let mut bundle: Value = from_str(definitions)?;
    let def = bundle
        .pointer_mut("/authoring/definitions")
        .and_then(Value::as_array_mut)
        .ok_or("definitions")?
        .iter_mut()
        .find(|entry| {
            entry.get("kind").and_then(Value::as_str) == Some("refusal")
                && entry.pointer("/payload/code").and_then(Value::as_str) == Some(code)
        })
        .ok_or("refusal")?;
    let payload = def
        .get_mut("payload")
        .and_then(Value::as_object_mut)
        .ok_or("payload")?;
    if let Some(cat) = category {
        payload.insert("category".into(), json!(cat));
    }
    if let Some(copy) = message {
        payload.insert("message".into(), copy);
    }
    Ok(bundle.to_string())
}

#[test]
fn wasm_refusal_message_propagates_plain_copy_protects_visibility_and_fails_closed() -> Res {
    let signer = SigningKey::from_bytes(&[7; 32]);
    let (definitions, policies) = fixture(&signer);
    let [sup, ..]: [Principal; 4] = from_str(PRINCIPALS)?;
    let raw: Vec<(&str, &str)> = from_str(KEYS)?;
    let keys: Vec<_> = raw
        .into_iter()
        .map(|(ty, id)| FactKey::new(ty, id))
        .collect();
    let cell = seeded()?;
    let consumed = cell.consumed_claims(&keys)?;
    let snapshot = serde_json::to_string(&wasm::Snapshot::capture(
        &cell,
        sup.clone(),
        &keys,
        consumed,
        10,
    )?)?;
    let patch_defs = |code, category, message| patch_refusal(&definitions, code, category, message);
    let copy = "Cash variance exceeds the allowed threshold.";
    let authored_json = patch_defs("treasury.variance_out_of_band", None, Some(json!(copy)))?;
    let authored_defs = Definitions::from_json(&authored_json)?;
    let mut bad_count = msg("reconcile_count", "t-copy");
    bad_count
        .input
        .insert("counted".into(), RuntimeValue::String("900.00".into()));
    let grant = Grant {
        now_ms: 10,
        ttl_ms: 10,
        nonce: "copy".into(),
        key: &signer,
    };
    let token = policies.issue(&authored_defs, &sup, &bad_count, grant)?;
    let pf = LocalCell::load(&authored_json, &snapshot)?.preflight(&bad_count, Some(&token), 10);
    let refusal = pf.refusal.ok_or("expected refusal")?;
    assert!(!pf.can_run);
    assert_eq!(refusal.code, "treasury.variance_out_of_band");
    assert_eq!(refusal.message, copy);
    assert_eq!(
        refusal
            .reason
            .as_ref()
            .and_then(|reason| reason.values.get("band")),
        Some(&RuntimeValue::String("major".into()))
    );
    let explained: wasm::Explanation =
        from_str(&wasm::explain_json(&serde_json::to_string(&refusal)?)?)?;
    assert_eq!(explained.summary, copy);

    let hidden_json = patch_defs(
        "treasury.variance_out_of_band",
        Some("visibility"),
        Some(json!("Hidden text must not appear.")),
    )?;
    let hidden_defs = Definitions::from_json(&hidden_json)?;
    let hidden_token = policies.issue(
        &hidden_defs,
        &sup,
        &bad_count,
        Grant {
            now_ms: 10,
            ttl_ms: 10,
            nonce: "hidden".into(),
            key: &signer,
        },
    )?;
    let hidden_pf =
        LocalCell::load(&hidden_json, &snapshot)?.preflight(&bad_count, Some(&hidden_token), 10);
    let hidden = hidden_pf.refusal.ok_or("expected hidden refusal")?;
    assert_eq!(hidden.message, norn_kernel::NOT_FOUND_MESSAGE);
    assert!(hidden.reason.is_none());

    for bad in [
        json!(null),
        json!(123),
        json!(""),
        json!(" padded "),
        json!("line1\nline2"),
        json!("bad {band}"),
        json!("x".repeat(norn_ir::v2::refusal::MAX_REFUSAL_MESSAGE_BYTES.saturating_add(1))),
    ] {
        let invalid_json = patch_defs("treasury.variance_out_of_band", None, Some(bad.clone()))?;
        assert!(
            Definitions::from_json(&invalid_json).is_err(),
            "expected Definitions::from_json to fail closed for {bad:?}"
        );
    }
    Ok(())
}
