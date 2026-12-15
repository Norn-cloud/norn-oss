use norn_testkit::hegel::generators as gs;
use serde_json::{Value, json};
#[test]
fn marked_treasury_writes_require_a_reveal_grant() {
    crate::checker_fixture::hegel(256, |tc| {
        let roles = tc.draw(gs::vecs(gs::from_regex("[a-z]{1,10}")).max_size(4));
        let mut doc: Value = serde_json::from_str(include_str!("fixtures/v2/treasury.json"))
            .expect("property fixture");
        let cleared = !roles.is_empty();
        *doc.pointer_mut("/6/payload/rules/5/allOf/0/role/anyOf")
            .expect("reveal roles") = json!(roles);
        let artifacts: Vec<norn_ir::ArtifactEnvelope> =
            serde_json::from_value(doc).expect("property fixture");
        let diagnostics = norn_checker::v2_ext::check(&artifacts, &[]);
        assert_eq!(
            diagnostics.iter().any(|d| d.code.as_str() == "v2.ifc.flow"),
            !cleared
        );
    });
}

fn vault_action_decl(case: &str, hi: i64) -> Value {
    let (bal_ty, amt_ty) = (
        json!({"kind": "int", "lo": 0, "hi": hi}),
        json!({"kind": "int", "lo": 1, "hi": hi}),
    );
    let slice = json!([{"key": "triggerObject", "name": "vault", "objectType": "treasury.Vault"}]);
    let bin = |id: &str, prop: &str, fun: &str, out: Value, rty: Value, swap: bool| {
        let (lhs, rhs) = if swap { (1, 0) } else { (0, 1) };
        json!({"ruleId": id, "ruleVersion": "3", "params": {"amount": amt_ty}, "output": out,
            "slice": slice, "program": {"params": [{"name": "amount", "ty": amt_ty}],
            "body": {"lets": [
                {"id": 0, "ty": bal_ty, "op": {"kind": "read", "path": {"alias": "vault", "property": prop}}},
                {"id": 1, "ty": amt_ty, "op": {"kind": "param", "param": 0}},
                {"id": 2, "ty": rty, "op": {"kind": "bin", "fun": fun, "lhs": lhs, "rhs": rhs}}
            ], "result": 2}}})
    };
    let sub_rule = bin(
        "treasury.disburse.write.vault.balance",
        "balance",
        "sub",
        bal_ty.clone(),
        json!({"kind": "int", "lo": hi.saturating_neg(), "hi": hi}),
        false,
    );
    let guard_prop = if case == "untrusted_guard" {
        "feed"
    } else {
        "balance"
    };
    let guard_rule = bin(
        "treasury.disburse.refuse.0",
        guard_prop,
        "gt",
        json!({"kind": "bool"}),
        json!({"kind": "bool"}),
        true,
    );
    let mut writes = vec![
        json!({"binding": "vault", "objectType": "treasury.Vault", "property": "balance", "rule": sub_rule}),
    ];
    if case == "public_write" || case == "public_lifecycle" {
        let (prop, ty, val) = if case == "public_write" {
            (
                "label",
                json!({"kind": "text", "maxBytes": 32}),
                json!({"kind": "text", "value": "used"}),
            )
        } else {
            (
                "status",
                json!({"kind": "enum", "values": ["open", "closed"]}),
                json!({"kind": "enum", "value": "closed"}),
            )
        };
        writes.push(json!({"binding": "vault", "objectType": "treasury.Vault", "property": prop, "rule": {
            "ruleId": format!("treasury.disburse.write.vault.{prop}"), "ruleVersion": "3",
            "params": {"amount": amt_ty}, "output": ty, "slice": slice,
            "program": {"params": [{"name": "amount", "ty": amt_ty}],
                "body": {"lets": [{"id": 0, "ty": ty, "op": {"kind": "const", "value": val}}], "result": 0}}}}));
    }
    let mode = if case == "unmarked_consume" {
        "consume"
    } else {
        "pin"
    };
    let preconditions = if case == "implicit_range" {
        json!([])
    } else {
        json!([{"refusal": "treasury.insufficient_funds", "rule": guard_rule, "payload": {}}])
    };
    let commands = if case == "external_command" {
        json!([{"connector": "erp", "operation": "create", "doctype": "Journal"}])
    } else {
        json!([])
    };
    let timers = if case == "timer" {
        json!([{"id": "t1", "after": "PT1H", "action": "treasury.disburse"}])
    } else {
        json!([])
    };
    let mut action_decl = json!({
        "contract": {"actionId": "treasury.disburse", "actionVersion": "2", "bindings": [{"name": "vault", "objectType": "treasury.Vault", "mode": mode}]},
        "inputSchema": {"amount": amt_ty}, "slice": slice, "writes": writes, "preconditions": preconditions,
        "refusals": ["treasury.insufficient_funds"], "access": "treasury.policy", "scope": ["org", "environment"],
        "commands": commands, "timers": timers
    });
    match case {
        "no_confidential" => {}
        "untrusted_outcome" => {
            action_decl["confidentialOutcome"] = json!(["treasury.balance", "untrusted.feed"]);
        }
        "wrong_marking" => action_decl["confidentialOutcome"] = json!(["treasury.other"]),
        _ => action_decl["confidentialOutcome"] = json!(["treasury.balance"]),
    }
    action_decl
}

fn confidential_vault_artifacts(case: &str, hi: i64) -> Vec<norn_ir::ArtifactEnvelope> {
    let ext = "norn.v2/1.0.0";
    let bal_ty = json!({"kind": "int", "lo": 0, "hi": hi});
    let env = |kind: &str, name: &str, payload: Value| {
        json!({"irVersion": "0.1", "artifactId": format!("treasury.{name}.{kind}"), "kind": kind,
            "namespace": "treasury", "name": name, "version": "1.0.0", "lifecycle": "draft",
            "scope": {"orgId": "org_demo", "environmentId": "dev"}, "dependencies": [],
            "provenance": {"source": "authoring_sdk"}, "payload": payload})
    };
    let action_decl = vault_action_decl(case, hi);
    let docs = vec![
        env(
            "entity",
            "markings",
            json!({"entityVersion": "2.0", "markings": [
                {"id": "treasury.balance", "label": "Balance", "severity": "high", "category": "treasury", "mask": {"kind": "null"}},
                {"id": "treasury.other", "label": "Other", "severity": "high", "category": "treasury", "mask": {"kind": "null"}},
                {"id": "untrusted.feed", "label": "Feed", "severity": "moderate", "category": "untrusted", "mask": {"kind": "null"}}
            ]}),
        ),
        env(
            "entity",
            "Vault",
            json!({"entityVersion": "2.0",
            "objectType": {"name": "treasury.Vault", "properties": [
                {"id": "label", "type": {"kind": "text"}}, {"id": "status", "type": {"kind": "text"}},
                {"id": "balance", "type": {"kind": "integer"}, "markings": ["treasury.balance"]},
                {"id": "feed", "type": {"kind": "integer"}, "markings": ["untrusted.feed"]}
            ]},
            "extensions": {ext: {"object": {"name": "treasury.Vault", "version": "1.0.0",
                "lifecycle": {"states": ["open", "closed"], "initial": "open"},
                "properties": {
                    "label": {"type": {"kind": "text", "maxBytes": 32}},
                    "status": {"type": {"kind": "enum", "values": ["open", "closed"]}},
                    "balance": {"type": bal_ty, "markings": ["treasury.balance"]},
                    "feed": {"type": bal_ty, "markings": ["untrusted.feed"]}
                }}}}}),
        ),
        env(
            "action",
            "disburse",
            json!({"actionId": "treasury.disburse", "scopeRequired": ["orgId", "environmentId"],
            "idempotent": false, "ledgered": true, "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
            "outputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
            "access": {"artifactId": "treasury.policy.policy", "version": "1.0.0"},
            "extensions": {ext: {"action": action_decl, "refusals": [{"code": "treasury.insufficient_funds", "category": "precondition"}]}}}),
        ),
    ];
    serde_json::from_value(Value::Array(docs)).expect("confidential vault fixture")
}

#[test]
fn confidential_outcome_admits_marked_exact_arithmetic_and_refuses_public_or_untrusted_leaks() {
    let cases = [
        ("explicit_guard", false, None),
        ("implicit_range", false, None),
        ("no_confidential", true, None),
        ("public_write", true, Some("treasury.Vault.label")),
        ("public_lifecycle", true, Some("treasury.Vault.status")),
        ("external_command", true, Some("external commands")),
        ("timer", true, Some("timers")),
        ("unmarked_consume", true, Some("consume")),
        ("untrusted_guard", true, Some("Norn.endorse")),
        ("untrusted_outcome", true, Some("Norn.endorse")),
        ("wrong_marking", true, Some("exceeds confidentialOutcome")),
    ];
    crate::checker_fixture::hegel(32, |tc| {
        let hi = tc.draw(gs::integers::<i64>().min_value(10).max_value(100_000));
        for (case, want_flow, want_substr) in cases {
            let diags = norn_checker::v2_ext::check(&confidential_vault_artifacts(case, hi), &[]);
            let flows: Vec<_> = diags
                .iter()
                .filter(|d| d.code.as_str() == "v2.ifc.flow")
                .collect();
            assert_eq!(
                !flows.is_empty(),
                want_flow,
                "case={case} hi={hi}: {diags:?}"
            );
            if let Some(sub) = want_substr {
                assert!(
                    flows.iter().any(|d| d.message.contains(sub)),
                    "case={case}: {flows:?}"
                );
            }
        }
    });
}
