#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]

use super::support::{assert_typed_roundtrip, payload_json};
use norn_ir::{ActionRoot, ActionUiEffect, WriteChange};

const ACTION_FIXTURE: &str = include_str!("../../../fixtures/ir/retail-reorder.action.json");

#[test]
fn action_ui_effects_are_versioned_and_effects_are_derived_from_commands() {
    use ActionUiEffect as Effect;
    use ActionUiEffect::{Async, Destructive, External, Idempotent, Irreversible};
    crate::assert_hegel(32, |tc| {
        let currency_ref = tc.draw(hegel::generators::from_regex(r"currency\.[A-Z]{3}"));
        let mut payload = payload_json(ACTION_FIXTURE);
        payload["commands"] = serde_json::json!([
            {"connector": "erpnext", "operation": "create", "doctype": "Purchase Request"}
        ]);
        payload["uiEffects"] = serde_json::json!({
            "effectsVersion": "0.1", "irreversible": true, "destructive": true,
            "money": [currency_ref], "errorCodes": ["payment.declined"],
            "resultCodes": ["payment.posted"]
        });
        let action: ActionRoot = assert_typed_roundtrip("action UI effects", &payload);
        let error = |code: &str| Effect::Error { code: code.into() };
        let fixed = [External, Async, Idempotent, Irreversible, Destructive];
        let codes = [error("OutcomeUnknown"), error("payment.declined")];
        let mut expected: std::collections::BTreeSet<_> = fixed.into_iter().chain(codes).collect();
        let result = Effect::Result {
            code: "payment.posted".into(),
        };
        expected.extend([Effect::Money { currency_ref }, result]);
        assert_eq!(action.effective_ui_effects(), expected);
        let mut deleted_action = action;
        let change = WriteChange::Deleted;
        let entity_kind = "retail.PurchaseRequest".to_owned();
        deleted_action.writes.push(norn_ir::ActionWrite {
            entity_kind,
            change,
        });
        assert!(deleted_action.effective_ui_effects().contains(&Destructive));
    });
}

#[test]
fn trace_context_rejects_bidi_controls_line_separators_c1_and_nul() {
    use hegel::generators as gs;
    use norn_ir::{TraceContext, TraceContextError as Error};
    let forbidden =
        "[\\x00-\\x1f\\x7f-\\x9f\u{061C}\u{200E}\u{200F}\u{2028}-\u{202E}\u{2066}-\u{2069}]";
    assert!(serde_json::from_value::<TraceContext>(serde_json::json!(["tr-1"])).is_err());
    crate::assert_hegel(128, |tc| {
        let head = tc.draw(gs::from_regex("[a-z0-9:.-]{1,20}"));
        let tail = tc.draw(gs::from_regex("[a-z0-9:.-]{1,20}"));
        let bad = format!("{head}{}{tail}", tc.draw(gs::from_regex(forbidden)));
        let digest = tc.draw(gs::from_regex("sha256:[0-9a-f]{64}"));
        let valid = TraceContext {
            trace_id: format!("{head}{tail}"),
            intent_ref: Some(format!("{tail}{head}")),
            session_digest: Some(norn_ir::function::Digest(digest)),
        };
        assert_eq!(valid.validate(), Ok(()));
        let bad_id = TraceContext {
            trace_id: bad.clone(),
            ..valid.clone()
        };
        assert_eq!(bad_id.validate(), Err(Error::InvalidTraceId), "{bad:?}");
        let bad_ref = TraceContext {
            intent_ref: Some(bad.clone()),
            ..valid
        };
        assert_eq!(bad_ref.validate(), Err(Error::InvalidIntentRef), "{bad:?}");
    });
}
