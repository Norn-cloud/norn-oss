#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    missing_docs,
    reason = "integration-test crate"
)]
//! Native checker ABI parity runner for `tests/parity/cases.json`.
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use norn_checker::receipt::ReceiptSources;
use norn_checker::{EntityArtifactSetContext, TenantLayer, decode_artifact_json};
use norn_checker_wasm as w;
use norn_ir::ResourceLimitProfile;
use norn_testkit::hegel::{Hegel, generators as gs};
use norn_ui_checker::check_artifact_set_with_flow_source_map;
use serde_json::Value;

const OUT_ENV: &str = "NORN_CHECKER_WASM_PARITY_OUT";
fn read(path: &str) -> String {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../{path}"));
    std::fs::read_to_string(p).unwrap_or_else(|e| panic!("{path}: {e}"))
}
fn inline_layout(src: &str) -> String {
    let mut a: Value = serde_json::from_str(src).expect("fixture JSON");
    let g = a.pointer_mut("/payload/graph").expect("graph");
    g["viewport"] = serde_json::json!({"x":12.5,"y":-4,"zoom":1.25});
    g["nodes"][0]["description"] = "editor-only node description".into();
    g["edges"][0]["targetHandle"] = "editor-target".into();
    a.to_string()
}
fn array_text(case: &Value, key: &str) -> String {
    let inline = case["inlineLayoutOn"].as_str() == Some(key);
    let mut files = Vec::new();
    for p in case[key].as_array().into_iter().flatten() {
        let src = read(p.as_str().expect("path"));
        files.push(if inline { inline_layout(&src) } else { src });
    }
    format!("[{}]", files.join(","))
}
fn context_text(case: &Value) -> String {
    let mut parts = vec![format!("\"base\":{}", array_text(case, "base"))];
    for (k, v) in case["context"].as_object().into_iter().flatten() {
        parts.push(format!("{}:{v}", Value::from(k.as_str())));
    }
    format!("{{{}}}", parts.join(","))
}
fn run(case: &Value) -> String {
    let s = |k: &str| case[k].as_str().expect(k);
    let file = case["programFile"].as_str().map(read);
    let program = || file.as_deref().unwrap_or_else(|| s("programJson"));
    let raw = case["artifactsText"].as_str();
    let arts = || raw.map_or_else(|| array_text(case, "artifacts"), str::to_owned);
    let context = || context_text(case);
    let res = match s("call") {
        "checkPolicyOverlay" => {
            let mut base = read("crates/norn-checker/tests/fixtures/v2/treasury.json");
            for (id, policy) in case["policies"].as_object().expect("policies") {
                let key = format!(r#""ruleId":"{id}""#);
                assert_eq!(base.matches(&key).count(), 1);
                base = base.replace(&key, &format!(r#"{key},"onUnknown":{policy}"#));
            }
            let mut feed: Value = serde_json::from_str(&read(s("connector"))).expect("feed");
            let mapping = &mut feed["payload"]["mappings"][0];
            mapping["targetObjectKind"] = "treasury.CashCount".into();
            mapping["coverage"] = "partial".into();
            w::check_artifact_set_json(&format!("[{feed}]"), &format!(r#"{{"base":{base}}}"#))
        }
        "checkLawSet" => {
            let raw = read("fixtures/law-ir/laws.json");
            let mut set: Vec<Value> = serde_json::from_str(&raw).expect("laws");
            let matches = |law: &&mut Value| law["artifactId"] == "erpnext.approved_amount.law";
            let mut found = set.iter_mut().filter(matches);
            let body =
                &mut found.next().expect("approval")["payload"]["response"]["expression"]["body"];
            assert!(found.next().is_none() && body.is_object());
            for (path, value) in case["mutations"].as_object().into_iter().flatten() {
                body.pointer_mut(path).expect(path).clone_from(value);
            }
            let laws = serde_json::to_string(&set).expect("laws");
            let base = read("fixtures/law-ir/entities.json");
            w::check_artifact_set_json(&laws, &format!(r#"{{"base":{base}}}"#))
        }
        "checkArtifactSet" => w::check_artifact_set_json(&arts(), &context()),
        "lifecycleDiagrams" => w::lifecycle_diagrams_json(&arts()),
        "ruleGrades" => w::rule_grades_json(&arts()),
        "analyzeStructural" => w::analyze_structural_with_context_json(&arts(), &context()),
        "checkCoreProgram" => w::check_core_program_json(program()),
        "evaluateCoreProgram" => {
            w::evaluate_core_program_json(program(), case["inputsJson"].as_str().unwrap_or("{}"))
        }
        "canonicalRuntimeValue" => w::canonical_runtime_value_json(s("value")),
        "functionContract" => w::function_contract_json(
            &read(s("manifest")),
            case["invocation"].as_str().map(read).as_deref(),
            case["receipt"].as_str().map(read).as_deref(),
        ),
        "checkAgent" => w::check_agent_json(s("agentJson"), s("contextJson")),
        "compareClients" => {
            let probe = read(s("probe"));
            let rep = w::compare_completeness_json(&probe).expect("commerce projection");
            let inp = format!(
                r#"{{"probe":{probe},"exercises":[{{"surface":"web","expectedAccess":"allowed","outcome":{{"projection":{rep}}}}}]}}"#
            );
            return w::compare_clients_json(&inp).expect("commerce client comparison");
        }
        "version" => Ok(w::version_json()),
        other => panic!("unknown call {other}"),
    };
    res.unwrap_or_else(|e| format!("error: {e}"))
}
fn decoded(text: &str) -> Vec<norn_ir::RuntimeValue> {
    let xs: Vec<Value> = serde_json::from_str(text).expect("artifact array");
    let enc =
        |v: &Value| norn_ir::runtime::encode(&decode_artifact_json(v).expect("a")).expect("f");
    xs.iter().map(enc).collect()
}
fn assert_matches_the_direct_checker(case: &Value) {
    let env = case["baseText"].as_str();
    let base = env.map_or_else(|| array_text(case, "base"), str::to_owned);
    for envelope in serde_json::from_str::<Vec<norn_ir::ArtifactEnvelope>>(&base).expect("base") {
        let payload = envelope.payload.to_json_value();
        let typed = serde_json::from_value(serde_json::to_value(&payload).expect("wire")).ok();
        let direct = payload.decode::<norn_ir::EntityRoot>().ok();
        assert_eq!(typed, direct, "{}", envelope.artifact_id);
    }
    if case.get("call").is_none() {
        return;
    }
    let out = run(case);
    let artifacts = decoded(&array_text(case, "artifacts"));
    let srcs = ReceiptSources::new(&artifacts, &decoded(&base)).expect("sources");
    let ten = &case["context"]["tenant"];
    let ns = norn_ir::ExtensionNamespace(ten["namespace"].as_str().unwrap_or_default().into());
    let tenant = ten["tenantId"].as_str().map(|tenant_id| TenantLayer {
        tenant_id,
        namespace: &ns,
    });
    let fsm: Option<_> =
        serde_json::from_value(case["context"]["flowSourceMap"].clone()).expect("f");
    let ctx = EntityArtifactSetContext {
        registry: &BTreeSet::new(),
        base: srcs.base(),
        tenant,
    };
    let lim = ResourceLimitProfile::norn_limits_v1();
    let direct =
        check_artifact_set_with_flow_source_map(&srcs, &ctx, &lim, fsm.as_ref()).expect("r");
    let abi: Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{out}: {e}"));
    let mut diag = norn_checker::diagnostics_to_json(&direct.diagnostics);
    diag.sort_all_objects();
    let rcpt = String::from_utf8(direct.receipt.canonical_json().expect("c")).expect("utf-8");
    assert_eq!(abi["diagnostics"].to_string(), diag.to_string(),);
    assert_eq!(abi["receipt"].to_string(), rcpt, "receipt");
    assert_eq!(abi["admitted"], direct.receipt.admitted, "admitted");
}
#[test]
fn writes_native_outputs_for_the_wasm_parity_run() {
    let dir = std::env::var_os(OUT_ENV).map(PathBuf::from);
    let mut data: Value = serde_json::from_str(include_str!("parity/cases.json")).expect("cases");
    let checked = data["cases"].as_array_mut().expect("cases");
    for case in checked.iter() {
        let actual = run(case);
        if let Some(path) = &dir {
            std::fs::create_dir_all(path).expect("output dir");
            let name = case["name"].as_str().expect("name");
            std::fs::write(path.join(format!("{name}.out")), actual).expect("write");
        }
    }
    checked.retain(|c| c["call"] == "checkArtifactSet" && c.get("artifactsText").is_none());
    checked.push(serde_json::json!({"baseText": read("fixtures/law-ir/entities.json")}));
    Hegel::new(|tc| {
        let at = tc.draw(gs::integers::<usize>().max_value(checked.len().saturating_sub(1)));
        let mut case = checked[at].clone();
        for key in ["artifacts", "base"] {
            if let Some(paths) = case[key].as_array_mut() {
                let keep = tc.draw(gs::vecs(gs::booleans()).max_size(paths.len()));
                let mut iter = keep.into_iter();
                paths.retain(|_| iter.next().unwrap_or(false));
            }
        }
        assert_matches_the_direct_checker(&case);
    })
    .run();
}
