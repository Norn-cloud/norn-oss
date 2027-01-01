use serde_json::{Value, json};

pub(crate) fn load_with_context(artifacts_json: &str, context_json: &str, limit: usize) -> Value {
    match norn_checker_wasm::law_gaps_with_context_json(artifacts_json, context_json, limit) {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(parsed) => parsed,
            Err(err) => error_sidecar(&format!("invalid law-gaps JSON: {err}")),
        },
        Err(err) => error_sidecar(&err.to_string()),
    }
}

fn error_sidecar(message: &str) -> Value {
    json!({
        "format": norn_checker_wasm::LAW_GAPS_FORMAT,
        "status": "error",
        "error": message,
        "summary": {
            "totalMutants": 0,
            "evaluatedMutants": 0,
            "truncated": false,
            "skippedActions": 0,
            "unmutatedWrites": 0,
            "caughtByLaw": 0,
            "rejectedElsewhere": 0,
            "survived": 0,
            "invalidMutant": 0,
            "unknown": 0,
        },
        "mutants": [],
    })
}

pub(crate) fn summary(sidecar: &Value) -> Value {
    let survived: Vec<Value> = sidecar
        .get("mutants")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|entry| entry.get("outcome").and_then(Value::as_str) == Some("survived"))
        .map(|entry| {
            json!({
                "actionId": entry.get("actionId").cloned().unwrap_or(Value::Null),
                "kind": entry.get("kind").cloned().unwrap_or(Value::Null),
                "target": entry.get("target").cloned().unwrap_or(Value::Null),
                "reason": entry.get("reason").cloned().unwrap_or(Value::Null),
            })
        })
        .collect();
    let mut out = json!({
        "format": sidecar.get("format").cloned().unwrap_or(Value::Null),
        "status": sidecar.get("status").cloned().unwrap_or(Value::Null),
        "summary": sidecar.get("summary").cloned().unwrap_or(Value::Null),
        "survivedMutants": survived,
    });
    if let Some(error) = sidecar.get("error")
        && let Some(obj) = out.as_object_mut()
    {
        obj.insert("error".to_owned(), error.clone());
    }
    out
}

pub(crate) fn lines(sidecar: &Value) -> Vec<String> {
    let status = sidecar
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    if let Some(error) = sidecar.get("error").and_then(Value::as_str) {
        return vec![format!("lawGaps: {status} ({error})")];
    }
    let Some(sum) = sidecar.get("summary") else {
        return vec![format!("lawGaps: {status}")];
    };
    let count = |key: &str| sum.get(key).and_then(Value::as_u64).unwrap_or(0);
    let evaluated = count("evaluatedMutants");
    let total = count("totalMutants");
    let caught = count("caughtByLaw");
    let rejected = count("rejectedElsewhere");
    let survived = count("survived");
    let invalid = count("invalidMutant");
    let unknown = count("unknown");
    let mut out = vec![format!(
        "lawGaps: {status} ({evaluated}/{total} mutants: {caught} caught_by_law, {rejected} rejected_elsewhere, {survived} survived, {invalid} invalid, {unknown} unknown)"
    )];
    for entry in sidecar
        .get("mutants")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if entry.get("outcome").and_then(Value::as_str) == Some("survived") {
            let action = entry
                .get("actionId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let kind = entry
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let target = entry
                .get("target")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let reason = entry
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or_default();
            out.push(format!("  survived: {action} {kind} {target} ({reason})"));
        }
    }
    out
}

pub(crate) fn with_member(raw: &str, sidecar: &Value) -> String {
    let trimmed = raw.trim_end();
    let tail = raw.get(trimmed.len()..).unwrap_or_default();
    match trimmed.strip_suffix('}') {
        Some(body) if trimmed.starts_with('{') => {
            let separator = if body.trim_end().ends_with('{') {
                ""
            } else {
                ","
            };
            format!("{body}{separator}\"lawGaps\":{sidecar}}}{tail}")
        }
        Some(_) | None => raw.to_owned(),
    }
}
