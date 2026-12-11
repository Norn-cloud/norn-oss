#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    missing_docs,
    reason = "integration-test crate"
)]

//! A tool binding's declared effect: queries take no dedup contract;
//! a command takes a provider key, a reconcile query, or both, and nothing
//! else; each refusal names its stable code and payload pointer.

use std::collections::BTreeSet;

use norn_checker::{
    EFFECT_INVALID, EFFECT_KEY_FIXED, EFFECT_KEY_NOT_INPUT, EFFECT_NO_DEDUP_CONTRACT,
    EFFECT_QUERY_CONTRACT, EFFECT_RECONCILE_NOT_QUERY, Effect, EffectRefusal,
    EntityArtifactSetContext, TOOL_EFFECT_EXTENSION, check_artifact_set, check_effect,
    check_reconcile, codes, decode_artifact_json,
};
use norn_ir::ArtifactEnvelope;
use serde_json::{Value, json};

#[rustfmt::skip]
fn submit_schema() -> Value {
    json!({"type":"object","properties":{"requestRef":{"type":"string"},"amount":{"type":"integer"},"note":{"type":["string"]},"tags":{"type":["string","null"]}},"required":["requestRef","amount"]})
}

fn codes_of(result: Result<Effect, Vec<EffectRefusal>>) -> Vec<(&'static str, String)> {
    result
        .expect_err("refused")
        .into_iter()
        .map(|refusal| (refusal.code, refusal.pointer))
        .collect()
}

#[test]
#[rustfmt::skip]
fn check_effect_admits_valid_and_refuses_invalid_contracts() {
    let schema = submit_schema();
    let cmd = |provider_key: Option<&str>, reconcile: Option<&str>| Effect::Command {
        provider_key: provider_key.map(str::to_owned),
        reconcile: reconcile.map(str::to_owned),
    };
    assert_eq!(check_effect(&json!({"kind": "query"}), &schema, &json!({})), Ok(Effect::Query));
    assert_eq!(Effect::Query.kind(), "query");
    let both = check_effect(
        &json!({"kind": "command", "providerKey": "note", "reconcile": "status-binding"}),
        &schema,
        &json!({"amount": {"fixed": 5}}),
    );
    assert_eq!(both, Ok(cmd(Some("note"), Some("status-binding"))));
    assert_eq!(both.expect("admitted").kind(), "command");
    for (effect, want) in [
        (json!({"kind": "command", "providerKey": "requestRef"}), cmd(Some("requestRef"), None)),
        (json!({"kind": "command", "reconcile": "status-binding"}), cmd(None, Some("status-binding"))),
    ] {
        assert_eq!(check_effect(&effect, &schema, &json!({})), Ok(want));
    }
    let bad_cases = [
        (json!({"kind": "query", "providerKey": "requestRef", "reconcile": "b"}), schema.clone(), json!({}), vec![(EFFECT_QUERY_CONTRACT, "/effect/providerKey"), (EFFECT_QUERY_CONTRACT, "/effect/reconcile")]),
        (json!({"kind": "command"}), schema.clone(), json!({}), vec![(EFFECT_NO_DEDUP_CONTRACT, "/effect")]),
        (json!({"kind": "command", "providerKey": "missing"}), schema.clone(), json!({}), vec![(EFFECT_KEY_NOT_INPUT, "/effect/providerKey")]),
        (json!({"kind": "command", "providerKey": "amount"}), schema.clone(), json!({}), vec![(EFFECT_KEY_NOT_INPUT, "/effect/providerKey")]),
        (json!({"kind": "command", "providerKey": "tags"}), schema.clone(), json!({}), vec![(EFFECT_KEY_NOT_INPUT, "/effect/providerKey")]),
        (json!({"kind": "command", "providerKey": "constructor"}), schema.clone(), json!({}), vec![(EFFECT_KEY_NOT_INPUT, "/effect/providerKey")]),
        (json!({"kind": "command", "providerKey": "toString"}), schema.clone(), json!({}), vec![(EFFECT_KEY_NOT_INPUT, "/effect/providerKey")]),
        (json!({"kind": "command", "providerKey": "requestRef"}), schema.clone(), json!({"requestRef": {"fixed": "r-1"}}), vec![(EFFECT_KEY_FIXED, "/effect/providerKey")]),
        (json!({"kind": "command", "providerKey": "requestRef"}), json!({"type": "object"}), json!({}), vec![(EFFECT_KEY_NOT_INPUT, "/effect/providerKey")]),
        (json!({"kind": "command", "providerKey": " ", "reconcile": 7, "retry": true}), schema.clone(), json!({}), vec![(EFFECT_INVALID, "/effect/retry"), (EFFECT_INVALID, "/effect/providerKey"), (EFFECT_INVALID, "/effect/reconcile")]),
    ];
    for (effect, s, mapping, want) in bad_cases {
        let want: Vec<(&'static str, String)> = want.into_iter().map(|(c, p)| (c, p.to_owned())).collect();
        assert_eq!(codes_of(check_effect(&effect, &s, &mapping)), want, "{effect}");
    }
    for effect in [json!(null), json!("query"), json!([]), json!({}), json!({"kind": "write"}), json!({"kind": 1})] {
        let refused = codes_of(check_effect(&effect, &schema, &json!({})));
        assert_eq!((refused.len(), refused[0].0), (1, EFFECT_INVALID), "{effect}");
    }
}

#[test]
fn a_reconcile_binding_must_exist_and_be_a_query() {
    assert_eq!(
        check_reconcile("status-binding", Some(&Effect::Query)),
        Ok(())
    );
    let command = Effect::Command {
        provider_key: Some("requestRef".to_owned()),
        reconcile: None,
    };
    for target in [Some(&command), None] {
        let refused = check_reconcile("other", target).expect_err("refused");
        assert_eq!(
            (refused.code, refused.pointer.as_str()),
            (EFFECT_RECONCILE_NOT_QUERY, "/effect/reconcile")
        );
    }
}

#[test]
fn every_effect_code_is_registered() {
    for code in [
        EFFECT_INVALID,
        EFFECT_QUERY_CONTRACT,
        EFFECT_NO_DEDUP_CONTRACT,
        EFFECT_KEY_NOT_INPUT,
        EFFECT_KEY_FIXED,
        EFFECT_RECONCILE_NOT_QUERY,
    ] {
        assert!(codes::lookup(code).is_some(), "{code}");
    }
}

#[rustfmt::skip]
fn connector_envelope(id: &str, tool_effect: Option<Value>) -> ArtifactEnvelope {
    let mut payload = json!({
        "auth": {"authId":"acme_api_key","kind":"api_key","name":"Authorization","placement":"header","prefix":"Bearer ","secretRef":"secrets.acme.api_key"},
        "connectorVersion": "0.1",
        "mappings": [{"externalSource":"acme","kind":"external_id","resourceId":"payments","sourcePath":"/id","targetObjectKind":"acme.Payment"}],
        "resources": [{"cursorParam":"starting_after","endpoint":"/v1/payments","itemsPath":"/data","kind":"cursor","missingItemsIsEmpty":true,"nextCursorPath":"/data/0/id","resourceId":"payments"}]
    });
    if let Some(ext) = tool_effect {
        payload["extensions"] = json!({TOOL_EFFECT_EXTENSION: ext});
    }
    let raw = json!({
        "artifactId": id, "dependencies": [], "irVersion": "0.1", "kind": "connector",
        "lifecycle": "active", "name": id, "namespace": "acme", "payload": payload,
        "provenance": {"source": "system", "sourcePath": "test/connector.json"},
        "scope": {}, "version": "0.1.0"
    });
    decode_artifact_json(&raw).expect("connector envelope")
}

#[test]
#[rustfmt::skip]
fn artifact_set_admission_enforces_connector_tool_effect_and_reconcile() {
    let schema = submit_schema();
    let base = vec![connector_envelope("acme.status.connector", Some(json!({"effect": {"kind": "query"}})))];
    let registry = BTreeSet::new();
    let ctx = EntityArtifactSetContext { registry: &registry, base: &base, tenant: None };
    let cases: [(&str, Option<Value>, &[&str]); 7] = [
        ("plain-connector", None, &[]),
        ("valid-query", Some(json!({"effect": {"kind": "query"}})), &[]),
        ("valid-provider-key", Some(json!({"effect": {"kind": "command", "providerKey": "requestRef"}, "inputSchema": schema})), &[]),
        ("valid-reconcile-base-query", Some(json!({"effect": {"kind": "command", "reconcile": "acme.status.connector"}, "inputSchema": schema})), &[]),
        ("missing-dedup-contract", Some(json!({"effect": {"kind": "command"}, "inputSchema": schema})), &[EFFECT_NO_DEDUP_CONTRACT]),
        ("fixed-provider-key", Some(json!({"effect": {"kind": "command", "providerKey": "requestRef"}, "inputSchema": schema, "inputMapping": {"requestRef": {"fixed": "r-1"}}})), &[EFFECT_KEY_FIXED]),
        ("reconcile-targets-command-and-missing", Some(json!({"bindings": [
            {"id": "acme.other_cmd", "effect": {"kind": "command", "providerKey": "requestRef"}, "inputSchema": schema},
            {"id": "acme.bad_reconcile_cmd", "effect": {"kind": "command", "reconcile": "acme.other_cmd"}, "inputSchema": schema},
            {"id": "acme.missing_reconcile", "effect": {"kind": "command", "reconcile": "acme.unknown"}, "inputSchema": schema}
        ]})), &[EFFECT_RECONCILE_NOT_QUERY, EFFECT_RECONCILE_NOT_QUERY]),
    ];
    for (label, ext, want_codes) in cases {
        let artifact = connector_envelope("acme.pay.connector", ext);
        let got: Vec<String> = check_artifact_set(&[artifact], &ctx)
            .into_iter()
            .filter(norn_checker::Diagnostic::is_error)
            .map(|diag| diag.code.as_str().to_owned())
            .collect();
        let want: Vec<String> = want_codes.iter().map(|code| (*code).to_owned()).collect();
        assert_eq!(got, want, "{label}");
    }
}

#[test]
#[rustfmt::skip]
fn v2_connector_function_binding_admission_table() {
    let (ext, m_ok, m_bad, prof) = ("norn.v2/1.0.0", format!("sha256:{}", "a".repeat(64)), format!("sha256:{}", "b".repeat(64)), format!("sha256:{}", "c".repeat(64)));
    let schema = submit_schema();
    let conn = connector_envelope("acme.pay.connector", Some(json!({"bindings": [{"id": "charge_idem", "effect": {"kind": "command", "providerKey": "requestRef"}, "inputSchema": schema}, {"id": "charge_query", "effect": {"kind": "query"}}, {"id": "charge_reconcile_only", "effect": {"kind": "command", "reconcile": "charge_query"}, "inputSchema": schema}]})));
    let unqual = connector_envelope("acme.unqual.connector", None);
    let env = |id: &str, kind: &str, name: &str, payload: Value| decode_artifact_json(&json!({"artifactId": id, "dependencies": [], "irVersion": "0.1", "kind": kind, "lifecycle": "draft", "name": name, "namespace": "acme", "payload": payload, "provenance": {"source": "authoring_sdk"}, "scope": {}, "version": "1.0.0"})).expect("envelope");
    let st = json!({"kind": "enum", "values": ["confirmed", "dispatched", "draft"]});
    let entity = env("acme.Order.entity", "entity", "Order", json!({"entityVersion": "2.0", "objectType": {"name": "acme.Order", "properties": [{"id": "order_id", "type": {"kind": "text"}}, {"id": "status", "type": {"kind": "enum", "values": [{"value": "draft"}, {"value": "dispatched"}, {"value": "confirmed"}]}, "default": "draft"}, {"id": "receipt_digest", "type": {"kind": "text"}, "constraints": {"nullable": true}}, {"id": "charge_id", "type": {"kind": "text"}, "constraints": {"nullable": true}}], "lifecycles": [{"property": "status", "initial": ["draft"], "terminal": ["confirmed"], "transitions": [{"id": "dispatch", "from": ["draft"], "to": "dispatched"}, {"id": "confirm", "from": ["dispatched"], "to": "confirmed"}]}]}, "extensions": {ext: {"object": {"name": "acme.Order", "version": "1.0.0", "properties": {"order_id": {"type": {"kind": "text", "maxBytes": 64}}, "status": {"type": st}, "receipt_digest": {"type": {"kind": "text", "maxBytes": 128}}, "charge_id": {"type": {"kind": "text", "maxBytes": 64}}}, "invariants": []}}}}));
    let cst = |id: &str, val: &str| json!({"ruleId": id, "ruleVersion": "3", "body": format!("\"{val}\""), "params": {}, "output": st, "slice": [], "program": {"params": [], "body": {"result": 0, "lets": [{"id": 0, "ty": st, "op": {"kind": "const", "value": {"kind": "enum", "value": val}}}]}}});
    let act_env = |id: &str, name: &str, v2: Value| env(id, "action", name, json!({"actionId": format!("acme.{name}"), "scopeRequired": ["orgId", "environmentId"], "idempotent": true, "ledgered": true, "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false}, "outputSchema": {"type": "object", "properties": {}, "additionalProperties": false}, "writes": [{"entityKind": "acme.Order", "change": "modified"}], "extensions": {ext: {"action": v2}}}));
    let confirm = act_env("acme.confirm.action", "confirm", json!({"contract": {"actionId": "acme.confirm", "actionVersion": "2", "bindings": [{"mode": "pin", "name": "order", "objectType": "acme.Order"}]}, "inputSchema": {"receipt": {"kind": "text", "maxBytes": 128}}, "slice": [], "preconditions": [], "refusals": [], "scope": [], "writes": [{"binding": "order", "objectType": "acme.Order", "property": "status", "rule": cst("acme.confirm.status", "confirmed")}], "acceptReceipt": {"binding": "order", "referenceField": "receipt", "manifestDigest": m_ok, "digestProperty": "receipt_digest", "resultBindings": {"charge_id": "charge_id"}}}));
    let plain = act_env("acme.plain.action", "plain", json!({"contract": {"actionId": "acme.plain", "actionVersion": "2", "bindings": [{"mode": "pin", "name": "order", "objectType": "acme.Order"}]}, "inputSchema": {}, "slice": [], "preconditions": [], "refusals": [], "scope": [], "writes": []}));
    let base_b = json!({"manifestDigest": m_ok, "executionProfile": prof, "receivingAction": "acme.confirm", "authority": {"kind": "service", "id": "svc.payments"}, "runBinding": "order", "dedupContract": "operationKeyIdempotent", "toolBinding": "charge_idem", "deadlineAfter": "PT1H", "freshness": "relevant_state", "pinBindings": ["order"], "retry": {"maxAttempts": 2, "maxCostUnits": 10}});
    let no_tool = { let mut b = base_b.clone(); b.as_object_mut().expect("obj").remove("toolBinding"); b };
    let (registry, base) = (BTreeSet::new(), vec![entity, conn, unqual, confirm, plain]);
    let ctx = EntityArtifactSetContext { registry: &registry, base: &base, tenant: None };
    for (label, connector_id, binding, want_codes) in [
        ("valid", "acme.pay.connector", base_b.clone(), &[][..]),
        ("manifest", "acme.pay.connector", { let mut b = base_b.clone(); b["manifestDigest"] = json!(m_bad); b }, &["function.invocation.manifest_mismatch"][..]),
        ("missing-recv", "acme.pay.connector", { let mut b = base_b.clone(); b["receivingAction"] = json!("acme.missing"); b }, &["v2.core.admit"][..]),
        ("no-accept", "acme.pay.connector", { let mut b = base_b.clone(); b["receivingAction"] = json!("acme.plain"); b }, &["v2.core.admit"][..]),
        ("no-key", "acme.pay.connector", { let mut b = base_b.clone(); b["toolBinding"] = json!("charge_reconcile_only"); b }, &[EFFECT_NO_DEDUP_CONTRACT][..]),
        ("query-tool", "acme.pay.connector", { let mut b = base_b.clone(); b["toolBinding"] = json!("charge_query"); b }, &[EFFECT_INVALID][..]),
        ("dest-cas", "acme.pay.connector", { let mut b = base_b.clone(); b["freshness"] = json!("destination_cas"); b }, &["function.invocation.freshness_shape"][..]),
        ("empty-pins", "acme.pay.connector", { let mut b = base_b.clone(); b["pinBindings"] = json!([]); b }, &["function.invocation.freshness_shape"][..]),
        ("no-tool-unqual", "acme.unqual.connector", no_tool.clone(), &[EFFECT_NO_DEDUP_CONTRACT][..]),
        ("no-tool-missing", "acme.missing.connector", no_tool, &[EFFECT_NO_DEDUP_CONTRACT][..]),
        ("blank-auth", "acme.pay.connector", { let mut b = base_b; b["authority"]["id"] = json!(" "); b }, &["v2.core.admit"][..]),
    ] {
        let dispatch = act_env("acme.dispatch.action", "dispatch", json!({"contract": {"actionId": "acme.dispatch", "actionVersion": "2", "bindings": [{"mode": "pin", "name": "order", "objectType": "acme.Order"}]}, "inputSchema": {}, "slice": [], "preconditions": [], "refusals": [], "scope": [], "writes": [{"binding": "order", "objectType": "acme.Order", "property": "status", "rule": cst("acme.dispatch.status", "dispatched")}], "commands": [{"connector": connector_id, "operation": "create", "doctype": "Charge", "fields": {"order": "ids.order"}, "functionBinding": binding}]}));
        let got: Vec<String> = check_artifact_set(&[dispatch], &ctx).into_iter().filter(norn_checker::Diagnostic::is_error).map(|d| d.code.as_str().to_owned()).collect();
        assert_eq!(got, want_codes.iter().map(|c| (*c).to_owned()).collect::<Vec<_>>(), "{label}");
    }
}

/// A webhook binding admits only over its connector's own webhook resource,
/// to a pinned mapping that reads a dataset of the connector's own source.
#[test]
fn webhook_bindings_resolve_only_to_a_mapped_dataset_of_their_own_source() {
    let parse = |text: &str| -> Value { serde_json::from_str(text).expect("json") };
    let base = [
        include_str!("../../../fixtures/packs/erpnext-rest/artifacts/erpnext.rest.mapping.json"),
        include_str!("../../../fixtures/packs/erpnext-rest/artifacts/erpnext.rest.source.json"),
    ]
    .map(|text| decode_artifact_json(&parse(text)).expect("fixture"));
    let ctx = EntityArtifactSetContext {
        registry: &BTreeSet::new(),
        base: &base,
        tenant: None,
    };
    let mut doc = parse(include_str!(
        "../../../fixtures/packs/erpnext-rest/artifacts/erpnext.rest.connector.json"
    ));
    let hook =
        json!({"kind": "webhook", "resourceId": "hook", "eventType": "e", "payloadPath": ""});
    doc["payload"]["resources"] = json!([doc["payload"]["resources"][0], hook]);
    let local = Some("connector.validation.invalid_payload");
    let set = Some("artifact_set.webhook.invalid_binding");
    let spanned = |d: &&norn_checker::Diagnostic| format!("{:?}", d.span).contains("webhook");
    for (resource, version, dataset, want) in [
        ("hook", "0.2.0", "Party", None),
        ("x", "0.2.0", "Party", local),
        ("hook", "9.9.9", "Party", set),
        ("hook", "0.2.0", "Nope", set),
    ] {
        doc["payload"]["extensions"]["norn.webhook/1"] = json!({"bindings": [{"resourceId": resource,
            "mapping": {"artifactId": "erpnext.rest.mapping", "version": version}, "dataset": dataset,
            "idPath": "/name", "signature": {"algorithm": "hmac_sha256", "header": "X-Sig",
            "secretRef": "hook_key", "encoding": "hex"}}]});
        let found = check_artifact_set(&[decode_artifact_json(&doc).expect("connector")], &ctx);
        assert_eq!(
            found.iter().find(spanned).map(|d| d.code.as_str()),
            want,
            "{found:#?}"
        );
    }
}

/// Connector admission refuses what the pull host would refuse: paging
/// members another kind declares, paging parameters the declared query also
/// sends, and extra API-key headers beside a query-placed key.
#[test]
fn connector_admission_matches_the_pull_host_on_paging_and_extra_headers() {
    let doc: Value = serde_json::from_str(include_str!(
        "../../../fixtures/packs/erpnext-rest/artifacts/erpnext.rest.connector.json"
    ))
    .expect("json");
    let offset = json!({"kind": "offset", "pageSize": 50, "limitParam": "n", "offsetParam": "at"});
    let extra = json!([{"name": "X-App-Key", "secretRef": "app_key"}]);
    let paging = "/payload/extensions/norn.pull~11/feeds/0/paging";
    let auth = "/payload/auth";
    for (pointer, member, value, admitted) in [
        (paging, None, offset.clone(), true),
        (paging, Some("size"), json!(50), false),
        (paging, Some("limitParam"), json!("limit_start"), false),
        (
            paging,
            None,
            json!({"kind": "link_header", "size": 5, "cursorParam": "order_by"}),
            false,
        ),
        (auth, Some("extraHeaders"), extra.clone(), true),
        (auth, Some("placement"), json!("query"), true),
        (
            auth,
            None,
            json!({"kind": "api_key", "authId": "a", "placement": "query",
            "name": "key", "secretRef": "s", "extraHeaders": extra.clone()}),
            false,
        ),
    ] {
        let mut doc = doc.clone();
        if let Some(at) = doc.pointer_mut(paging) {
            *at = offset.clone();
        }
        let at = doc.pointer_mut(pointer).expect("pointer");
        match member {
            Some(member) => at[member] = value.clone(),
            None => *at = value.clone(),
        }
        let found = check_artifact_set(
            &[decode_artifact_json(&doc).expect("connector")],
            &EntityArtifactSetContext {
                registry: &BTreeSet::new(),
                base: &[],
                tenant: None,
            },
        );
        let refused = found
            .iter()
            .any(|d| d.code == "connector.validation.invalid_payload");
        assert_eq!(
            !refused, admitted,
            "{pointer} {member:?} {value}: {found:#?}"
        );
    }
}
