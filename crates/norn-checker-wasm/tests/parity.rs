#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    missing_docs,
    reason = "integration-test crate"
)]

//! The checker ABI natively.
//!
//! Runs every case of `tests/parity/cases.json` through the ABI and checks it
//! against the checker called directly. With `NORN_CHECKER_WASM_PARITY_OUT`
//! set, each case's output is also written to `<dir>/<name>.out`; the CI job
//! `checker-wasm` then runs `tests/parity/parity.mjs` against the built npm
//! package and requires byte-identical output for every case.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use norn_checker::{EntityArtifactSetContext, decode_artifact_json, diagnostics_to_json};
use norn_checker_wasm::{
    analyze_structural_with_context_json, canonical_runtime_value_json, check_agent_json,
    check_artifact_set_json, check_expression_json, evaluate_expression_json,
    function_contract_json, lifecycle_diagrams_json, rule_grades_json, version_json,
};
use norn_ir::ResourceLimitProfile;
use norn_ui_checker::check_artifact_set_with_flow_source_map;
use serde_json::Value;

const OUT_ENV: &str = "NORN_CHECKER_WASM_PARITY_OUT";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn cases() -> Vec<Value> {
    let manifest: Value =
        serde_json::from_str(include_str!("parity/cases.json")).expect("cases.json parses");
    manifest["cases"].as_array().expect("cases array").clone()
}

fn read(path: &str) -> String {
    std::fs::read_to_string(repo_root().join(path))
        .unwrap_or_else(|error| panic!("{path}: {error}"))
}

/// Add the legacy inline editor metadata used by the parity regression.
fn inline_layout(mut artifact: Value) -> Value {
    let graph = artifact
        .pointer_mut("/payload/graph")
        .and_then(Value::as_object_mut)
        .expect("inline-layout fixture has a graph");
    graph.insert(
        "viewport".to_owned(),
        serde_json::json!({ "x": 12.5, "y": -4, "zoom": 1.25 }),
    );
    graph["nodes"]
        .as_array_mut()
        .and_then(|nodes| nodes.first_mut())
        .and_then(Value::as_object_mut)
        .expect("inline-layout fixture has a node")
        .insert(
            "description".to_owned(),
            Value::String("editor-only node description".to_owned()),
        );
    graph["edges"]
        .as_array_mut()
        .and_then(|edges| edges.first_mut())
        .and_then(Value::as_object_mut)
        .expect("inline-layout fixture has an edge")
        .insert(
            "targetHandle".to_owned(),
            Value::String("editor-target".to_owned()),
        );
    artifact
}

fn array_text(case: &Value, key: &str) -> String {
    let inline_layout_on = case["inlineLayoutOn"].as_str() == Some(key);
    let files: Vec<String> = case[key].as_array().map_or_default(|paths| {
        paths
            .iter()
            .map(|path| {
                let source = read(path.as_str().expect("path string"));
                if inline_layout_on {
                    let artifact: Value = serde_json::from_str(&source).expect("fixture JSON");
                    serde_json::to_string(&inline_layout(artifact)).expect("inline JSON")
                } else {
                    source
                }
            })
            .collect()
    });
    format!("[{}]", files.join(","))
}

fn artifacts_text(case: &Value) -> String {
    case["artifactsText"]
        .as_str()
        .map_or_else(|| array_text(case, "artifacts"), str::to_owned)
}

fn context_text(case: &Value) -> String {
    let mut members = vec![format!("\"base\":{}", array_text(case, "base"))];
    if let Some(extra) = case["context"].as_object() {
        members.extend(
            extra
                .iter()
                .map(|(key, value)| format!("{}:{value}", Value::from(key.as_str()))),
        );
    }
    format!("{{{}}}", members.join(","))
}

fn evaluation_input_text(case: &Value) -> String {
    if let Some(input) = case["inputJson"].as_str() {
        return input.to_owned();
    }
    if let Some(bytes) = case["inputJsonBytes"].as_u64() {
        let prefix = "{\"context\":{\"padding\":\"";
        let suffix = "\"}}";
        let bytes = usize::try_from(bytes).expect("input fixture size fits usize");
        let padding_bytes = bytes
            .checked_sub(prefix.len())
            .and_then(|remaining| remaining.checked_sub(suffix.len()))
            .expect("input fixture size fits JSON envelope");
        return format!("{prefix}{}{suffix}", "a".repeat(padding_bytes));
    }
    let Some(count) = case["inputSelectionCount"].as_u64() else {
        return "{}".to_owned();
    };
    let count = usize::try_from(count).expect("selection fixture count fits usize");
    let records = std::iter::repeat_n("{\"qty\":1}", count)
        .collect::<Vec<_>>()
        .join(",");
    format!("{{\"selection\":[{records}]}}")
}

fn run(case: &Value) -> String {
    let result = match case["call"].as_str().expect("call") {
        "checkArtifactSet" => check_artifact_set_json(&artifacts_text(case), &context_text(case)),
        "lifecycleDiagrams" => lifecycle_diagrams_json(&artifacts_text(case)),
        "ruleGrades" => rule_grades_json(&artifacts_text(case)),
        "analyzeStructural" => {
            analyze_structural_with_context_json(&artifacts_text(case), &context_text(case))
        }
        "checkExpression" => check_expression_json(
            case["expr"].as_str().expect("expr"),
            &artifacts_text(case),
            case["expectedType"].as_str().expect("expectedType"),
            case["selfType"].as_str(),
        ),
        "evaluateExpression" => Ok(evaluate_expression_json(
            case["expr"].as_str().expect("expr"),
            &evaluation_input_text(case),
            case["profile"].as_str(),
        )),
        "canonicalRuntimeValue" => {
            canonical_runtime_value_json(case["value"].as_str().expect("value"))
        }
        "functionContract" => function_contract_json(
            &read(case["manifest"].as_str().expect("manifest")),
            case["invocation"].as_str().map(read).as_deref(),
            case["receipt"].as_str().map(read).as_deref(),
        ),
        "checkAgent" => check_agent_json(
            case["agentJson"].as_str().expect("agentJson"),
            case["contextJson"].as_str().expect("contextJson"),
        ),
        "version" => Ok(version_json()),
        other => panic!("unknown call {other}"),
    };
    result.unwrap_or_else(|error| format!("error: {error}"))
}

fn json_of(output: &str) -> Value {
    serde_json::from_str(output).unwrap_or_else(|error| panic!("{output}: {error}"))
}

#[test]
fn writes_native_outputs_for_the_wasm_parity_run() {
    let cases = cases();
    let name = |case: &Value| case["name"].as_str().expect("name").to_owned();
    assert_eq!(
        cases.iter().map(name).collect::<BTreeSet<_>>().len(),
        cases.len()
    );
    if let Some(dir) = std::env::var_os(OUT_ENV) {
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("output directory");
        for case in &cases {
            std::fs::write(dir.join(format!("{}.out", name(case))), run(case))
                .expect("write output");
        }
    }
}

#[test]
fn check_matches_the_checker_called_directly() {
    for case in cases()
        .into_iter()
        .filter(|case| case["call"] == "checkArtifactSet" && case.get("artifactsText").is_none())
    {
        let name = case["name"].as_str().expect("name");
        let decode = |key: &str| -> Vec<_> {
            serde_json::from_str::<Vec<Value>>(&array_text(&case, key))
                .expect("fixture array parses")
                .iter()
                .map(|value| decode_artifact_json(value).expect("fixture decodes"))
                .collect()
        };
        let base = decode("base");
        let namespace = norn_ir::ExtensionNamespace(
            case["context"]["tenant"]["namespace"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        );
        let tenant = case["context"]["tenant"]["tenantId"]
            .as_str()
            .map(|tenant_id| norn_checker::TenantLayer {
                tenant_id,
                namespace: &namespace,
            });
        let registry = BTreeSet::new();
        let flow_source_map = case["context"]["flowSourceMap"].as_object().map(|_| {
            serde_json::from_value(case["context"]["flowSourceMap"].clone())
                .expect("flow source map decodes")
        });
        let direct = check_artifact_set_with_flow_source_map(
            &fixture_sources(&decode("artifacts"), &base),
            &EntityArtifactSetContext {
                registry: &registry,
                base: &base,
                tenant,
            },
            &ResourceLimitProfile::norn_limits_v1(),
            flow_source_map.as_ref(),
        )
        .expect("receipt");
        let abi = json_of(&run(&case));
        assert_eq!(
            abi["diagnostics"].to_string(),
            diagnostics_to_json(&direct.diagnostics).to_string(),
            "{name}: diagnostics"
        );
        assert_eq!(
            abi["receipt"].to_string(),
            String::from_utf8(direct.receipt.canonical_json().expect("canonical")).expect("utf-8"),
            "{name}: receipt"
        );
        assert_eq!(abi["admitted"], direct.receipt.admitted, "{name}: admitted");
    }
}

fn fixture_sources(
    artifacts: &[norn_ir::ArtifactEnvelope],
    base: &[norn_ir::ArtifactEnvelope],
) -> norn_checker::receipt::ReceiptSources {
    let candidates = norn_ir::runtime::encode(artifacts).expect("fixture");
    let installed = norn_ir::runtime::encode(base).expect("fixture");
    norn_checker::receipt::ReceiptSources::new(
        candidates.as_array().expect("fixture"),
        installed.as_array().expect("fixture"),
    )
    .expect("fixture")
}
