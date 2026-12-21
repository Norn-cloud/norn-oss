use super::{
    ActionMsg, BTreeSet, CellHost, Ctx, Definitions, FactKey, Grant, KEYS, LocalCell, PRINCIPALS,
    Principal, Res, RuntimeValue, SigningKey, Value, fixture, from_str, json, msg, seeded,
    treasury, wasm,
};

fn patch_action_rule_body(definitions: &str, binding: &str, pointer: &str) -> Res<String> {
    let mut bundle: Value = from_str(definitions)?;
    let rule = bundle
        .pointer_mut("/authoring/definitions")
        .and_then(Value::as_array_mut)
        .ok_or("definitions")?
        .iter_mut()
        .find(|def| def.get("binding").and_then(Value::as_str) == Some(binding))
        .and_then(|action| action.get_mut("payload"))
        .and_then(|payload| payload.pointer_mut(pointer))
        .ok_or("target rule")?;
    let ty = rule.get("output").ok_or("missing output")?;
    let body = if pointer == "/preconditions/1/rule" {
        json!({
            "lets":[
                {"id":0,"ty":{"kind":"date"},"op":{"kind":"const","value":{"kind":"date","value":"2026-12-09"}}},
                {"id":1,"ty":{"kind":"option","inner":ty},"op":{"kind":"read-setting","key":"treasury.pause","asOf":0}},
                {"id":2,"ty":ty,"op":{"kind":"un","fun":"is-some","arg":1}}
            ],
            "result":2
        })
    } else {
        json!({
            "lets":[{"id":0, "ty":ty, "op":{"kind":"read-setting","key":"treasury.limit"}}],
            "result":0
        })
    };
    let program = rule
        .get_mut("program")
        .and_then(Value::as_object_mut)
        .ok_or("program")?;
    program.insert("body".into(), body);
    program.remove("tables");
    Ok(bundle.to_string())
}

fn assert_unsupported_read_setting_refusal(refusal: Option<&wasm::RefusalV2>) -> Res {
    let refusal = refusal.ok_or("expected unsupported_clause refusal")?;
    assert_eq!(refusal.code, "v2.wasm.unsupported_clause");
    assert!(refusal.message.contains("readSetting"));
    Ok(())
}

struct ReadSettingFixture<'a> {
    definitions: &'a str,
    snapshot: &'a str,
    cell: &'a treasury::Cell,
    principal: &'a Principal,
    consumed: &'a BTreeSet<norn_ir::v2::claims::ClaimRef>,
    policies: &'a wasm::Policies,
    signer: &'a SigningKey,
    req: &'a ActionMsg,
    shift_query: &'a wasm::Query,
    count_query: &'a wasm::Query,
}

fn assert_reconcile_read_setting_refused(
    env: &ReadSettingFixture<'_>,
    pointer: &str,
    nonce: &str,
) -> Res {
    let patched = patch_action_rule_body(env.definitions, "reconcileCount", pointer)?;
    let defs = Definitions::from_json(&patched)?;
    let action = defs
        .actions
        .get("treasury.reconcile_count")
        .ok_or("reconcile_count")?;
    assert_eq!(defs.unsupported_wasm_clause(action), Some("readSetting"));
    let sibling = defs
        .actions
        .get("treasury.begin_count")
        .ok_or("begin_count")?;
    assert_eq!(defs.unsupported_wasm_clause(sibling), None);

    let ctx = Ctx {
        defs: &defs,
        host: env.cell,
        principal: env.principal,
        consumed: env.consumed,
        now_ms: 10,
        authz: env.policies,
    };
    let host_decided = wasm::decide(&ctx, env.req);
    assert!(
        !host_decided.preflight.can_run
            && host_decided.preflight.optimistic_preview.is_none()
            && host_decided.commit.is_none()
    );
    assert_unsupported_read_setting_refusal(host_decided.preflight.refusal.as_ref())?;

    let token = env.policies.issue(
        &defs,
        env.principal,
        env.req,
        Grant {
            now_ms: 10,
            ttl_ms: 20,
            nonce: nonce.into(),
            key: env.signer,
        },
    )?;
    let mut local = LocalCell::load(&patched, env.snapshot)?;
    let shift_before = local.query(env.shift_query);
    let count_before = local.query(env.count_query);
    assert_eq!(count_before.rows.len(), 0);

    let pf = local.preflight(env.req, Some(&token), 10);
    assert!(!pf.can_run && pf.optimistic_preview.is_none());
    assert_unsupported_read_setting_refusal(pf.refusal.as_ref())?;

    let decided = local.decide(env.req, Some(&token), 10);
    assert!(
        !decided.preflight.can_run
            && decided.preflight.optimistic_preview.is_none()
            && decided.commit.is_none()
    );
    assert_unsupported_read_setting_refusal(decided.preflight.refusal.as_ref())?;
    assert_eq!(local.query(env.shift_query), shift_before);
    assert_eq!(local.query(env.count_query), count_before);
    assert_eq!(
        env.cell
            .load(&FactKey::new("treasury.CashShift", "s1"))?
            .values
            .and_then(|values| values.get("status").cloned()),
        Some(RuntimeValue::String("counting".into()))
    );
    assert!(
        env.cell
            .load(&FactKey::new("treasury.CashCount", "c-t1"))?
            .values
            .is_none()
    );
    Ok(())
}

#[test]
fn read_setting_action_rules_refuse_locally_without_applying_changes() -> Res {
    let signer = SigningKey::from_bytes(&[19; 32]);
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
        consumed.clone(),
        10,
    )?)?;
    let req = msg("reconcile_count", "t1");
    let shift_query: wasm::Query =
        serde_json::from_value(json!({"objectType": "treasury.CashShift", "keys": ["s1"]}))?;
    let count_query: wasm::Query =
        serde_json::from_value(json!({"objectType": "treasury.CashCount", "keys": ["c-t1"]}))?;

    let plain_defs = Definitions::from_json(&definitions)?;
    let plain_action = plain_defs
        .actions
        .get("treasury.reconcile_count")
        .ok_or("plain reconcile_count")?;
    assert_eq!(plain_defs.unsupported_wasm_clause(plain_action), None);
    let plain_token = policies.issue(
        &plain_defs,
        &sup,
        &req,
        Grant {
            now_ms: 10,
            ttl_ms: 20,
            nonce: "plain-control".into(),
            key: &signer,
        },
    )?;
    let mut plain_local = LocalCell::load(&definitions, &snapshot)?;
    let plain_decided = plain_local.decide(&req, Some(&plain_token), 10);
    assert!(
        plain_decided.preflight.can_run
            && plain_decided.preflight.optimistic_preview.is_some()
            && plain_decided.commit.is_some()
    );

    let env = ReadSettingFixture {
        definitions: &definitions,
        snapshot: &snapshot,
        cell: &cell,
        principal: &sup,
        consumed: &consumed,
        policies: &policies,
        signer: &signer,
        req: &req,
        shift_query: &shift_query,
        count_query: &count_query,
    };
    for (pointer, nonce) in [
        ("/writes/0/rule", "rs-write"),
        ("/preconditions/1/rule", "rs-guard"),
        ("/preconditions/1/payload/band", "rs-guard-payload"),
    ] {
        assert_reconcile_read_setting_refused(&env, pointer, nonce)?;
    }
    Ok(())
}

#[test]
fn read_setting_refusal_keeps_plain_sibling_action_runnable() -> Res {
    let signer = SigningKey::from_bytes(&[23; 32]);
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
        consumed.clone(),
        10,
    )?)?;
    let patched = patch_action_rule_body(&definitions, "beginCount", "/writes/0/rule")?;
    let defs = Definitions::from_json(&patched)?;
    let begin_action = defs
        .actions
        .get("treasury.begin_count")
        .ok_or("begin_count")?;
    let reconcile_action = defs
        .actions
        .get("treasury.reconcile_count")
        .ok_or("reconcile_count")?;
    assert_eq!(
        defs.unsupported_wasm_clause(begin_action),
        Some("readSetting")
    );
    assert_eq!(defs.unsupported_wasm_clause(reconcile_action), None);

    let begin_req = msg("begin_count", "t1");
    let reconcile_req = msg("reconcile_count", "t1");
    let grant = |nonce: &str| Grant {
        now_ms: 10,
        ttl_ms: 20,
        nonce: nonce.into(),
        key: &signer,
    };
    let begin_token = policies.issue(&defs, &sup, &begin_req, grant("rs-begin"))?;
    let reconcile_token = policies.issue(&defs, &sup, &reconcile_req, grant("rs-reconcile"))?;
    let shift_query: wasm::Query =
        serde_json::from_value(json!({"objectType": "treasury.CashShift", "keys": ["s1"]}))?;
    let mut local = LocalCell::load(&patched, &snapshot)?;
    let shift_before = local.query(&shift_query);

    let blocked = local.decide(&begin_req, Some(&begin_token), 10);
    assert!(
        !blocked.preflight.can_run
            && blocked.preflight.optimistic_preview.is_none()
            && blocked.commit.is_none()
    );
    assert_unsupported_read_setting_refusal(blocked.preflight.refusal.as_ref())?;
    assert_eq!(local.query(&shift_query), shift_before);

    let allowed = local.decide(&reconcile_req, Some(&reconcile_token), 10);
    assert!(
        allowed.preflight.can_run
            && allowed.preflight.optimistic_preview.is_some()
            && allowed.commit.is_some()
    );
    let ctx = Ctx {
        defs: &defs,
        host: &cell,
        principal: &sup,
        consumed: &consumed,
        now_ms: 10,
        authz: &policies,
    };
    let host_allowed = wasm::decide(&ctx, &reconcile_req);
    assert!(host_allowed.preflight.can_run && host_allowed.commit.is_some());
    Ok(())
}
