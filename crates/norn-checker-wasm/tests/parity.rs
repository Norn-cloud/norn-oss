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
use norn_ui_checker::check_artifact_set_with_flow_source_map;
use serde_json::Value;

const OUT_ENV: &str = "NORN_CHECKER_WASM_PARITY_OUT";

fn cases() -> Vec<Value> {
    let m: Value = serde_json::from_str(include_str!("parity/cases.json")).expect("cases");
    m["cases"].as_array().expect("cases array").clone()
}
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
            let laws = read("fixtures/law-ir/laws.json");
            let old = r#""self.amount != self.approved_amount""#;
            assert_eq!(laws.matches(old).count(), 1);
            let replacement = case.get("predicate").map(Value::to_string);
            let laws = laws.replace(old, replacement.as_deref().unwrap_or(old));
            let base = read("fixtures/law-ir/entities.json");
            w::check_artifact_set_json(&laws, &format!(r#"{{"base":{base}}}"#))
        }
        "checkArtifactSet" => w::check_artifact_set_json(&arts(), &context_text(case)),
        "lifecycleDiagrams" => w::lifecycle_diagrams_json(&arts()),
        "ruleGrades" => w::rule_grades_json(&arts()),
        "analyzeStructural" => {
            w::analyze_structural_with_context_json(&arts(), &context_text(case))
        }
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
            let input = format!(
                r#"{{"probe":{},"exercises":[{{"surface":"web","expectedAccess":"allowed","outcome":{{"projection":{}}}}}]}}"#,
                read(s("probe")),
                read(s("report"))
            );
            return w::compare_clients_json(&input).expect("commerce client comparison");
        }
        "version" => Ok(w::version_json()),
        other => panic!("unknown call {other}"),
    };
    res.unwrap_or_else(|e| format!("error: {e}"))
}

#[test]
fn writes_native_outputs_for_the_wasm_parity_run() {
    let dir = std::env::var_os(OUT_ENV).map(PathBuf::from);
    if let Some(path) = &dir {
        std::fs::create_dir_all(path).expect("output dir");
    }
    let mut names = BTreeSet::new();
    for case in &cases() {
        let name = case["name"].as_str().expect("name");
        assert!(names.insert(name), "duplicate case {name}");
        let core = case.get("expectedCore");
        let expected = core.or_else(|| case.get("expectedAdmission"));
        if expected.is_none() && dir.is_none() {
            continue;
        }
        let actual = run(case);
        if let Some(expected) = expected {
            if expected == "error" {
                let prefix = case["errorPrefix"].as_str().unwrap_or("error: ");
                assert!(actual.starts_with(prefix), "{case}: {actual}");
            } else {
                let report: Value = serde_json::from_str(&actual).expect("ABI report");
                for (key, value) in expected.as_object().expect("expected report fields") {
                    assert_eq!(report.get(key.as_str()), Some(value), "{name}: {key}");
                }
            }
        }
        if let Some(path) = &dir {
            std::fs::write(path.join(format!("{name}.out")), actual).expect("write");
        }
    }
}

#[test]
fn check_matches_the_checker_called_directly() {
    for c in cases() {
        if c["call"] != "checkArtifactSet" || c.get("artifactsText").is_some() {
            continue;
        }
        let name = c["name"].as_str().expect("name");
        let dec = |k| -> Vec<_> {
            let xs: Vec<Value> = serde_json::from_str(&array_text(&c, k)).expect("arr");
            xs.iter()
                .map(|v| {
                    let row = decode_artifact_json(v).expect("art");
                    norn_ir::runtime::encode(&row).expect("fixture")
                })
                .collect()
        };
        let srcs = ReceiptSources::new(&dec("artifacts"), &dec("base")).expect("sources");
        let ten = &c["context"]["tenant"];
        let ns = norn_ir::ExtensionNamespace(ten["namespace"].as_str().unwrap_or_default().into());
        let tenant = ten["tenantId"].as_str().map(|tenant_id| TenantLayer {
            tenant_id,
            namespace: &ns,
        });
        let fsm: Option<_> =
            serde_json::from_value(c["context"]["flowSourceMap"].clone()).expect("fsm");
        let ctx = EntityArtifactSetContext {
            registry: &BTreeSet::new(),
            base: srcs.base(),
            tenant,
        };
        let lim = ResourceLimitProfile::norn_limits_v1();
        let direct = check_artifact_set_with_flow_source_map(&srcs, &ctx, &lim, fsm.as_ref())
            .expect("receipt");
        let out = run(&c);
        let abi: Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{out}: {e}"));
        let diag = norn_checker::diagnostics_to_json(&direct.diagnostics).to_string();
        let rcpt = String::from_utf8(direct.receipt.canonical_json().expect("c")).expect("utf-8");
        assert_eq!(abi["diagnostics"].to_string(), diag, "{name}: diagnostics");
        assert_eq!(abi["receipt"].to_string(), rcpt, "{name}: receipt");
        assert_eq!(abi["admitted"], direct.receipt.admitted, "{name}: admitted");
    }
    let base = read("fixtures/law-ir/entities.json");
    for envelope in serde_json::from_str::<Vec<norn_ir::ArtifactEnvelope>>(&base).expect("law base")
    {
        let payload = envelope.payload.to_json_value();
        let direct: norn_ir::EntityRoot = payload.decode().expect("direct entity");
        let wire = serde_json::to_value(payload).expect("entity metadata");
        let round_trip = serde_json::from_value::<norn_ir::EntityRoot>(wire).expect("typed entity");
        assert_eq!(round_trip, direct, "{}", envelope.artifact_id);
    }
    let laws = read("fixtures/law-ir/laws.json");
    let pv = |s: String| serde_json::from_str::<Value>(&s).expect("json");
    for t in ["", r#","tenant":{"tenantId":"t1","namespace":"acme"}"#] {
        let ctx = format!(r#"{{"base":{base}{t}}}"#);
        let obs = pv(w::analyze_obligations_json(&laws, &ctx).expect("obs"));
        let hon = pv(w::law_honesty_with_context_json(&laws, &ctx).expect("hon"));
        let arr = hon.as_array().expect("entries");
        let chk = w::check_artifact_set_json(&laws, &ctx).expect("chk");
        assert_eq!(pv(chk.clone())["admitted"], true, "{chk}");
        let side = pv(w::grades_sidecar_with_context_json(&laws, &ctx, &chk).expect("side"));
        assert!(obs["format"].is_string() && side["format"].is_string());
        assert!(!arr.is_empty() && arr.iter().all(|e| e["proof"] != "unknown"));
    }
}
