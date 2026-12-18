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

pub(super) fn committed(output: &impl Serialize, receipt_hash: &str) -> (StatusCode, String) {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Accepted<'a, T> {
        ok: bool,
        output: &'a T,
        receipt_hash: &'a str,
    }
    render(
        StatusCode::OK,
        &Accepted {
            ok: true,
            output,
            receipt_hash,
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
