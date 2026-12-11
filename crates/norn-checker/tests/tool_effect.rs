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
    let bad_cases: [(Value, Value, Value, Vec<(&'static str, &str)>); 10] = [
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
