use std::collections::BTreeSet;
use std::path::Path;

use serde::Deserialize;

use super::obligations::Obligation;

#[derive(Deserialize)]
struct Query {
    function: String,
    #[serde(rename = "mode:")]
    mode: Option<String>,
    success: bool,
}

#[derive(Deserialize)]
struct Module {
    #[serde(rename = "function-breakdown")]
    queries: Vec<Query>,
}

#[derive(Deserialize)]
struct Smt {
    #[serde(rename = "smt-run-module-times")]
    modules: Vec<Module>,
}

#[derive(Deserialize)]
struct Times {
    smt: Smt,
}

#[derive(Deserialize)]
struct Response {
    #[serde(rename = "verification-results")]
    result: serde_json::Value,
    #[serde(rename = "times-ms")]
    times: Times,
}

pub(super) fn verify(module: &str, output: &str, expected: &[Obligation]) -> Result<(), String> {
    let Response { result, times } = serde_json::from_str(output)
        .map_err(|error| format!("{module}: missing or malformed Verus result: {error}"))?;
    if result.get("success") != Some(&true.into())
        || result.get("is-verifying-entire-crate") != Some(&true.into())
        || result.get("encountered-error") != Some(&false.into())
        || result.get("encountered-vir-error") != Some(&false.into())
        || result.get("errors") != Some(&0.into())
        || !matches!(
            result.get("verified").and_then(serde_json::Value::as_u64),
            Some(1..)
        )
        || expected.is_empty()
    {
        return Err(format!(
            "{module}: incomplete proof verification or no required contracts"
        ));
    }
    let stem = Path::new(module)
        .file_stem()
        .and_then(std::ffi::OsStr::to_str)
        .ok_or_else(|| format!("{module}: missing proof unit name"))?;
    let mut verified = BTreeSet::new();
    for query in times.smt.modules.into_iter().flat_map(|m| m.queries) {
        if !query.success {
            return Err(format!(
                "{module}: failed verification for {}",
                query.function
            ));
        }
        if query.mode.as_deref() == Some("exec") {
            let item = query
                .function
                .split_once("::")
                .filter(|(root, _)| *root == stem)
                .map_or(query.function.as_str(), |(_, rest)| rest);
            if !verified.insert(item.to_owned()) {
                return Err(format!(
                    "{module}: ambiguous verification result for {item}"
                ));
            }
        }
    }
    for obligation in expected {
        if !verified.contains(&obligation.function) {
            return Err(format!(
                "{module}: no successful executable query for {} among {verified:?}",
                obligation.function
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Obligation, verify};

    #[test]
    fn unrelated_or_proof_only_result_cannot_replace_the_required_executable() {
        let expected = [Obligation {
            function: "validate".to_owned(),
            contract: "verus_spec(result => ensures result,)".to_owned(),
            contract_sha256: "a".repeat(64),
        }];
        let record = |name, mode| {
            serde_json::json!({
            "verification-results": {
                "success": true, "is-verifying-entire-crate": true,
                "encountered-error": false, "encountered-vir-error": false, "errors": 0, "verified": 1
            },
            "times-ms": {"smt": {"smt-run-module-times": [{"function-breakdown": [
                {"function": name, "mode:": mode, "success": true}
            ]}]}}
        }).to_string()
        };
        let passes = |name, mode| verify("unit.rs", &record(name, mode), &expected).is_ok();
        assert!(passes("validate", "exec"));
        assert!(!passes("unrelated", "exec"));
        assert!(!passes("other::validate", "exec"));
        assert!(!passes("validate", "proof"));
    }
}
