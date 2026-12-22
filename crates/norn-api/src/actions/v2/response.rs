use http::StatusCode;
use norn_ir::RuntimeValue;
use serde::Serialize;
use serde_json::{Value, json};

pub(super) fn render(status: StatusCode, body: &impl Serialize) -> (StatusCode, String) {
    match serde_json::to_string(body) {
        Ok(rendered) => (status, rendered),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!(super::internal()).to_string(),
        ),
    }
}

pub(super) fn committed(
    output: &impl Serialize,
    receipt_hash: &str,
    commit_seq: u64,
) -> (StatusCode, String) {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Accepted<'a, T> {
        ok: bool,
        output: &'a T,
        receipt_hash: &'a str,
        commit_seq: u64,
    }
    render(
        StatusCode::OK,
        &Accepted {
            ok: true,
            output,
            receipt_hash,
            commit_seq,
        },
    )
}

pub(super) fn denied(status: StatusCode, refusal: &impl Serialize) -> (StatusCode, String) {
    #[derive(Serialize)]
    struct Denied<'a, T> {
        ok: bool,
        refusal: &'a T,
    }
    render(status, &Denied { ok: false, refusal })
}

pub(super) fn preflight() -> (StatusCode, String) {
    (StatusCode::OK, r#"{"ok":true}"#.to_owned())
}

pub(super) fn as_value((status, wire): (StatusCode, String)) -> (StatusCode, Value) {
    match RuntimeValue::from_json_text(wire) {
        Ok(body) => (status, value(body)),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, json!(super::internal())),
    }
}

fn value(item: RuntimeValue) -> Value {
    match item {
        RuntimeValue::Null => Value::Null,
        RuntimeValue::Bool(flag) => Value::Bool(flag),
        RuntimeValue::String(text) => Value::String(text),
        RuntimeValue::Number(n) => {
            serde_json::to_value(n).unwrap_or_else(|_| Value::String(n.canonical()))
        }
        RuntimeValue::Array(items) => Value::Array(items.into_iter().map(value).collect()),
        RuntimeValue::Object(fields) => Value::Object(
            fields
                .into_iter()
                .map(|(key, item)| (key, value(item)))
                .collect(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_refusal_copy_does_not_authorize_protected_values() {
        let copy = "This review is closed.";
        let mut refusal = super::super::refusal(
            "survey.closed",
            norn_kernel::RefusalCategory::Conflict,
            copy,
        );
        refusal.reason = Some(norn_ir::RefusalReason {
            law: "survey.lock.guard".into(),
            subject: "survey.Review/private".into(),
            values: std::collections::BTreeMap::from([(
                "field".into(),
                RuntimeValue::String("retained".into()),
            )]),
            pin: None,
        });
        refusal.explanation = "private explanation".into();
        let project = |error, authored, detail| {
            let shown = super::super::project_action_error(error, authored, detail);
            as_value(super::super::denied_action(&shown))
        };
        let detailed = project(*refusal.clone(), Some(copy), true);
        assert_eq!(detailed.0, StatusCode::CONFLICT);
        assert_eq!(
            detailed.1["refusal"]["reason"]["values"]["field"],
            "retained"
        );
        let fallback = project(*refusal.clone(), None, false);
        assert_eq!(
            fallback.1["refusal"]["message"],
            "the request conflicts with current state"
        );
        assert!(!fallback.1.to_string().contains(copy));
        let (status, limited) = project(*refusal, Some(copy), false);
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(limited["refusal"]["code"], "survey.closed");
        assert_eq!(limited["refusal"]["message"], copy);
        assert_eq!(limited["refusal"]["reason"], Value::Null);
        assert_eq!(
            limited["refusal"]["explanation"],
            crate::refusal::Refusal::UNPROVEN_DETAIL
        );
        assert!(!limited.to_string().contains("private"));
    }

    #[test]
    fn value_projection_uses_text_only_for_unrepresentable_amounts()
    -> Result<(), Box<dyn std::error::Error>> {
        let output = RuntimeValue::from_json_text(
            r#"{"rows":[9007199254740993.01,-9007199254740993.01,10.01,3,true,null,"9007199254740993.01"]}"#,
        )?;
        let reply = committed(&output, "original");
        let (status, projected) = as_value(reply);
        assert_eq!(status, StatusCode::OK);
        assert_eq!(projected["receiptHash"], "original");
        assert_eq!(
            projected["output"]["rows"],
            json!([
                "9007199254740993.01",
                "-9007199254740993.01",
                10.01,
                3,
                true,
                null,
                "9007199254740993.01"
            ])
        );
        Ok(())
    }
}
