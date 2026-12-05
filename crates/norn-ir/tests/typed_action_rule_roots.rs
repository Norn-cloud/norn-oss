#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]

//! Typed Action and Rule roots.
//!
//! Every Action/Rule fixture decodes through the lenient envelope root *and*
//! through the strict typed root (`ActionRoot` / `RuleRoot`), and both
//! re-encode to the same canonical JSON. The two new envelope fixtures pin
//! their Norn1 canonical hashes.

use norn_canonical::HashProfile;
use norn_ir::{ActionRoot, ActionUiEffect, WriteChange};

const ACTION_FIXTURE: &str = include_str!("../../../fixtures/ir/retail-reorder.action.json");

fn canonical_hash(bytes: &[u8]) -> String {
    HashProfile::Norn1
        .hash_json(bytes)
        .expect("JSON should canonicalize")
}

fn payload_json(source: &str) -> serde_json::Value {
    let envelope: serde_json::Value = serde_json::from_str(source).expect("fixture should parse");
    envelope
        .get("payload")
        .cloned()
        .expect("fixture should contain a payload")
}

/// Decode a payload into its typed root and assert the canonical JSON is
/// unchanged by the typed round-trip.
fn assert_typed_roundtrip<T>(name: &str, payload: &serde_json::Value) -> T
where
    T: serde::de::DeserializeOwned + serde::Serialize,
{
    let typed: T = serde_json::from_value(payload.clone())
        .unwrap_or_else(|error| panic!("{name} should decode into its typed root: {error}"));
    let reencoded = serde_json::to_vec(&typed).expect("typed root should encode");
    let source = serde_json::to_vec(payload).expect("payload should encode");
    assert_eq!(
        canonical_hash(&reencoded),
        canonical_hash(&source),
        "{name} canonical JSON changed after typed round-trip"
    );
    typed
}

#[test]
fn action_ui_effects_are_versioned_and_effects_are_derived_from_commands() {
    let mut payload = payload_json(ACTION_FIXTURE);
    payload["commands"] = serde_json::json!([{
        "connector": "erpnext",
        "operation": "create",
        "doctype": "Purchase Request"
    }]);
    payload["uiEffects"] = serde_json::json!({
        "effectsVersion": "0.1",
        "irreversible": true,
        "destructive": true,
        "money": ["currency.USD"],
        "errorCodes": ["payment.declined"],
        "resultCodes": ["payment.posted"]
    });
    let action: ActionRoot = assert_typed_roundtrip("action UI effects", &payload);
    let effects = action.effective_ui_effects();
    assert_eq!(
        effects,
        std::collections::BTreeSet::from([
            ActionUiEffect::External,
            ActionUiEffect::Async,
            ActionUiEffect::Idempotent,
            ActionUiEffect::Irreversible,
            ActionUiEffect::Destructive,
            ActionUiEffect::Money {
                currency_ref: "currency.USD".to_owned()
            },
            ActionUiEffect::Error {
                code: "OutcomeUnknown".to_owned()
            },
            ActionUiEffect::Error {
                code: "payment.declined".to_owned()
            },
            ActionUiEffect::Result {
                code: "payment.posted".to_owned()
            },
        ])
    );

    let mut deleted_action = action;
    deleted_action.writes.push(norn_ir::ActionWrite {
        entity_kind: "retail.PurchaseRequest".to_owned(),
        change: WriteChange::Deleted,
    });
    assert!(
        deleted_action
            .effective_ui_effects()
            .contains(&ActionUiEffect::Destructive)
    );
}

#[test]
fn trace_context_rejects_bidi_controls_line_separators_c1_and_nul() {
    let valid = norn_ir::TraceContext {
        trace_id: "trace-ok-1".to_owned(),
        intent_ref: Some("goal:approve-so-1".to_owned()),
        session_digest: Some(norn_ir::function::Digest(format!(
            "sha256:{}",
            "a".repeat(64)
        ))),
    };
    assert_eq!(valid.validate(), Ok(()));

    assert!(serde_json::from_value::<norn_ir::TraceContext>(serde_json::json!(["tr-1"])).is_err());

    let forbidden_samples = [
        ("bidi RLO U+202E", "tr\u{202e}1"),
        ("bidi LRI U+2066", "tr\u{2066}1"),
        ("bidi ALM U+061C", "tr\u{061c}1"),
        ("bidi LRM U+200E", "tr\u{200e}1"),
        ("bidi RLM U+200F", "tr\u{200f}1"),
        ("bidi PDI U+2069", "tr\u{2069}1"),
        ("interior line separator U+2028", "tr\u{2028}1"),
        ("interior paragraph separator U+2029", "tr\u{2029}1"),
        ("C1 control NEL U+0085", "tr\u{0085}1"),
        ("NUL U+0000", "tr\u{0000}1"),
    ];
    for (label, sample) in forbidden_samples {
        let bad_trace_id = norn_ir::TraceContext {
            trace_id: sample.to_owned(),
            intent_ref: None,
            session_digest: None,
        };
        assert_eq!(
            bad_trace_id.validate(),
            Err(norn_ir::TraceContextError::InvalidTraceId),
            "trace_id must reject {label}"
        );

        let bad_intent_ref = norn_ir::TraceContext {
            trace_id: "trace-ok".to_owned(),
            intent_ref: Some(sample.to_owned()),
            session_digest: None,
        };
        assert_eq!(
            bad_intent_ref.validate(),
            Err(norn_ir::TraceContextError::InvalidIntentRef),
            "intent_ref must reject {label}"
        );
    }
}
