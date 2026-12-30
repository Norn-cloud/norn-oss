use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;

use super::obligations::{Obligation, QueryMode};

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
#[serde(rename_all = "kebab-case")]
struct Verification {
    success: bool,
    is_verifying_entire_crate: bool,
    verified: u64,
    #[serde(flatten)]
    diagnostics: Diagnostics,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Diagnostics {
    encountered_error: bool,
    encountered_vir_error: bool,
    errors: u64,
}

#[derive(Deserialize)]
struct Response {
    #[serde(rename = "verification-results")]
    result: Verification,
    #[serde(rename = "times-ms")]
    times: Times,
}

pub(super) fn verify(module: &str, output: &str, expected: &[Obligation]) -> Result<(), String> {
    let Response { result, times } = serde_json::from_str(output)
        .map_err(|error| format!("{module}: missing or malformed Verus result: {error}"))?;
    if !result.success
        || !result.is_verifying_entire_crate
        || result.diagnostics.encountered_error
        || result.diagnostics.encountered_vir_error
        || result.diagnostics.errors != 0
        || result.verified == 0
        || !expected.iter().any(|entry| entry.mode == QueryMode::Exec)
    {
        return Err(format!(
            "{module}: incomplete proof verification or no required contracts"
        ));
    }
    let stem = Path::new(module)
        .file_stem()
        .and_then(std::ffi::OsStr::to_str)
        .ok_or_else(|| format!("{module}: missing proof unit name"))?;
    let mut verified = BTreeMap::new();
    for query in times.smt.modules.into_iter().flat_map(|m| m.queries) {
        if !query.success {
            return Err(format!(
                "{module}: failed verification for {}",
                query.function
            ));
        }
        let item = query
            .function
            .split_once("::")
            .filter(|(root, _)| *root == stem)
            .map_or(query.function.as_str(), |(_, rest)| rest);
        if expected.iter().any(|entry| entry.function == item)
            && verified.insert(item.to_owned(), query.mode).is_some()
        {
            return Err(format!(
                "{module}: ambiguous verification result for {item}"
            ));
        }
    }
    for obligation in expected {
        let (mode, kind) = match obligation.mode {
            QueryMode::Exec => ("exec", "executable"),
            QueryMode::Proof => ("proof", "proof"),
        };
        let observed = verified
            .get(&obligation.function)
            .and_then(Option::as_deref);
        if observed != Some(mode) {
            return Err(format!(
                "{module}: no successful {kind} query for {} (mode {observed:?})",
                obligation.function,
            ));
        }
    }
    Ok(())
}

pub(super) fn verify_queries(
    module: &str,
    output: &str,
    expected: &BTreeMap<String, String>,
) -> Result<(), String> {
    let Response { result, times } = serde_json::from_str(output)
        .map_err(|error| format!("{module}: missing or malformed Verus result: {error}"))?;
    let expected_count =
        u64::try_from(expected.len()).map_err(|err| format!("{module}: query count: {err}"))?;
    if !result.success
        || !result.is_verifying_entire_crate
        || result.diagnostics.encountered_error
        || result.diagnostics.encountered_vir_error
        || result.diagnostics.errors != 0
        || result.verified < expected_count
        || expected.is_empty()
    {
        return Err(format!("{module}: incomplete handoff proof"));
    }
    let stem = Path::new(module)
        .file_stem()
        .and_then(std::ffi::OsStr::to_str)
        .ok_or_else(|| format!("{module}: missing proof unit name"))?;
    let mut verified = BTreeMap::new();
    for query in times.smt.modules.into_iter().flat_map(|m| m.queries) {
        if !query.success {
            return Err(format!(
                "{module}: failed verification for {}",
                query.function
            ));
        }
        let item = query
            .function
            .split_once("::")
            .filter(|(root, _)| *root == stem)
            .map_or(query.function.as_str(), |(_, rest)| rest);
        if expected.contains_key(item) && verified.insert(item.to_owned(), query.mode).is_some() {
            return Err(format!(
                "{module}: ambiguous verification result for {item}"
            ));
        }
    }
    for (symbol, expected_mode) in expected {
        let observed = verified.get(symbol).and_then(Option::as_deref);
        if observed != Some(expected_mode.as_str()) {
            return Err(format!(
                "{module}: incorrect or missing handoff query {symbol} (expected {expected_mode}, got {observed:?})"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Obligation, QueryMode, verify};

    #[test]
    fn unrelated_or_proof_only_result_cannot_replace_the_required_executable() {
        let expected = [Obligation {
            mode: QueryMode::Exec,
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
        let required = [
            expected[0].clone(),
            Obligation {
                mode: QueryMode::Proof,
                function: "sound".to_owned(),
                contract: "proof fn sound() ensures true,".to_owned(),
                contract_sha256: "b".repeat(64),
            },
        ];
        let record = record("unit::validate", "exec");
        assert!(verify("unit.rs", &record, &required).is_err());
        let check = |name, mode, repeat| {
            let mut answer: serde_json::Value = serde_json::from_str(&record).unwrap();
            let queries =
                answer["times-ms"]["smt"]["smt-run-module-times"][0]["function-breakdown"]
                    .as_array_mut()
                    .unwrap();
            let query = serde_json::json!({"function": name, "mode:": mode, "success": true});
            queries.push(query.clone());
            if repeat {
                queries.push(query);
            }
            answer["verification-results"]["verified"] = 2.into();
            verify("unit.rs", &answer.to_string(), &required).is_ok()
        };
        assert!(check("unit::sound", "proof", false));
        assert!(!check("other::sound", "proof", false));
        assert!(!check("sound", "exec", false));
        assert!(!check("sound", "proof", true));
    }

    #[test]
    fn verify_queries_accepts_proof_only_and_rejects_mismatched_modes() {
        let mut expected = super::BTreeMap::new();
        expected.insert("lemma_a".to_owned(), "proof".to_owned());
        expected.insert("exec_b".to_owned(), "exec".to_owned());
        for (verified_count, mode_b, expect_ok) in [
            (2_u64, "exec", true),
            (3_u64, "exec", true),
            (1_u64, "exec", false),
            (2_u64, "proof", false),
        ] {
            let response = serde_json::json!({
                "verification-results": {
                    "success": true,
                    "is-verifying-entire-crate": true,
                    "encountered-error": false,
                    "encountered-vir-error": false,
                    "errors": 0,
                    "verified": verified_count,
                },
                "times-ms": {
                    "smt": {
                        "smt-run-module-times": [{
                            "function-breakdown": [
                                {"function": "bridge::lemma_a", "mode:": "proof", "success": true},
                                {"function": "bridge::exec_b", "mode:": mode_b, "success": true},
                            ]
                        }]
                    }
                }
            })
            .to_string();
            assert_eq!(
                super::verify_queries("verification/engine/bridge.rs", &response, &expected)
                    .is_ok(),
                expect_ok
            );
        }
    }
}
