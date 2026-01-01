//! Lean MCP schema ↔ clap pinning, actionable argument refusals, `detail` summaries and the
//! confined `norn.test` tool.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use clap::{ArgAction, CommandFactory as _};
use norn_ir::{RuntimeObject, RuntimeValue};
use serde_json::{Value, json};

use super::{Detail, ParamKind, TOOL_SPECS, build_argv, call_tool};
use crate::Cli;

static SEQ: AtomicU64 = AtomicU64::new(0);

struct Workspace(PathBuf);

impl Workspace {
    fn new(label: &str) -> Self {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "norn-cli-mcp-tools-{label}-{}-{seq}",
            std::process::id()
        ));
        if root.exists() {
            std::fs::remove_dir_all(&root).unwrap();
        }
        std::fs::create_dir_all(&root).unwrap();
        Self(std::fs::canonicalize(&root).unwrap())
    }

    fn write(&self, rel: &str, text: &str) {
        let path = self.0.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        if let Err(_cleanup) = std::fs::remove_dir_all(&self.0) {}
    }
}

const TICKET_TS: &str = r#"import { Schema } from "effect"
import { Norn } from "@norn/authoring"

export const Ticket = Norn.type({
  name: "ops.Ticket",
  title: "Ticket",
  version: "0.1.0",
  properties: Schema.Struct({ ticket_id: Schema.String }),
  identity: [{ name: "primary", properties: ["ticket_id"] }],
})
"#;

fn args(value: &Value) -> RuntimeObject {
    let parsed = RuntimeValue::from_json_text(value.to_string()).unwrap();
    parsed.as_object().cloned().unwrap()
}

fn call(ws: &Workspace, tool: &str, arguments: &Value) -> Value {
    let output = call_tool(tool, args(arguments), &ws.0)
        .unwrap_or_else(|refusal| panic!("{tool} refused: {}", refusal.explanation));
    serde_json::from_slice(&output.value.canonical_json().unwrap()).unwrap()
}

fn refusal(ws: &Workspace, tool: &str, arguments: &Value) -> String {
    call_tool(tool, args(arguments), &ws.0).map_or_else(
        |refusal| refusal.explanation,
        |output| format!("unexpected success: {:?}", output.value),
    )
}

#[test]
fn every_advertised_argument_is_a_matching_clap_argument() {
    let mut root = Cli::command();
    root.build();
    for spec in TOOL_SPECS {
        let subcmd = root.find_subcommand(spec.op).unwrap();
        for param in spec.params {
            let arg = subcmd
                .get_arguments()
                .find(|arg| arg.get_id().as_str() == param.key)
                .unwrap_or_else(|| panic!("norn {} has no `{}`", spec.op, param.key));
            let repeats = matches!(arg.get_action(), ArgAction::Append);
            match param.kind {
                ParamKind::Flag => assert!(!arg.get_action().takes_values(), "{}", param.key),
                ParamKind::TextList => assert!(repeats, "{} must repeat", param.key),
                ParamKind::Text => {
                    assert!(arg.get_action().takes_values() && !repeats, "{}", param.key);
                }
                ParamKind::Choice(values) => {
                    let accepted: Vec<String> = arg
                        .get_possible_values()
                        .iter()
                        .map(|value| value.get_name().to_owned())
                        .collect();
                    assert!(values.iter().all(|v| accepted.iter().any(|a| a == v)));
                }
            }
        }
    }
}

#[test]
fn bad_arguments_get_did_you_mean_valid_keys_and_an_example() {
    let unknown = build_argv("check", args(&json!({ "sourc": "src/a.ts" }))).unwrap_err();
    assert!(
        unknown
            .explanation
            .contains("unknown argument `sourc` (did you mean `source`?)"),
        "{}",
        unknown.explanation
    );
    assert!(
        unknown
            .explanation
            .contains("Valid arguments: source, org, env")
    );
    assert!(unknown.explanation.contains(r#"Example: {"source":"#));

    let typed = build_argv("test", args(&json!({ "scenarios": [1] }))).unwrap_err();
    assert!(
        typed
            .explanation
            .contains("`scenarios` must be an array of strings"),
        "{}",
        typed.explanation
    );

    let missing = build_argv("compile", args(&json!({ "path": "src/a.ts" }))).unwrap_err();
    assert!(
        missing
            .explanation
            .contains("missing required argument `org`")
    );

    let detail = build_argv("check", args(&json!({ "detail": "ful" }))).unwrap_err();
    assert!(detail.explanation.contains("did you mean `full`"));

    let choice = build_argv("explain", args(&json!({ "kind": "law", "format": "yaml" })));
    assert!(
        choice
            .unwrap_err()
            .explanation
            .contains("one of text, json")
    );

    let ok = build_argv(
        "test",
        args(&json!({ "scenarios": ["a.json", "b"], "schema": false })),
    )
    .unwrap();
    assert_eq!(ok.argv, ["norn", "test", "--", "a.json", "b"]);
    assert_eq!(ok.detail, Detail::Summary);
}

#[test]
fn check_and_compile_summaries_drop_receipt_and_ir_bulk() {
    let ws = Workspace::new("summaries");
    ws.write("src/model.ts", TICKET_TS);
    let scope = json!({ "source": "src/model.ts", "org": "org_ops", "env": "dev" });
    let summary = call(&ws, "norn.check", &scope);
    assert_eq!(summary.get("admitted"), Some(&json!(true)), "{summary}");
    assert!(summary.get("receiptSha256").is_some(), "{summary}");
    assert!(summary.get("receipt").is_none(), "{summary}");
    assert!(summary.get("obligations").is_none(), "{summary}");
    assert!(summary.get("obligationsSummary").is_some(), "{summary}");
    let mut full_args = scope;
    full_args["detail"] = json!("full");
    let full = call(&ws, "norn.check", &full_args);
    assert!(full.get("receipt").is_some_and(Value::is_object), "{full}");
    assert!(summary.to_string().len() < full.to_string().len());

    let compile_args = json!({ "path": "src/model.ts", "org": "org_ops", "env": "dev" });
    let compiled = call(&ws, "norn.compile", &compile_args);
    assert!(compiled.get("artifacts").is_none(), "{compiled}");
    let count = compiled.get("count").and_then(Value::as_u64).unwrap();
    assert!(count >= 1);
    assert!(
        compiled
            .get("kinds")
            .and_then(Value::as_object)
            .is_some_and(|kinds| !kinds.is_empty()),
        "{compiled}"
    );
    let mut full_compile = compile_args;
    full_compile["detail"] = json!("full");
    let raw = call(&ws, "norn.compile", &full_compile);
    let artifacts = raw.get("artifacts").and_then(Value::as_array).unwrap();
    assert_eq!(u64::try_from(artifacts.len()).unwrap(), count);
}

#[test]
fn norn_test_tool_runs_confined_scenarios_and_returns_the_schema() {
    let ws = Workspace::new("test-tool");
    ws.write("src/model.ts", TICKET_TS);
    ws.write(
        "tests/boot.json",
        &json!({
            "name": "boot", "org": "org_ops", "env": "dev",
            "pack": { "source": "../src/model.ts" },
            "steps": [{ "op": "advance_clock", "ms": 1 }]
        })
        .to_string(),
    );
    let report = call(&ws, "norn.test", &json!({ "scenarios": ["tests"] }));
    assert_eq!(report.get("ok"), Some(&json!(true)), "{report}");
    assert_eq!(
        report.pointer("/scenarios/0/name"),
        Some(&json!("boot")),
        "{report}"
    );

    let schema = call(&ws, "norn.test", &json!({ "schema": true }));
    assert_eq!(schema.get("$id"), Some(&json!("norn/test-scenario@1")));

    let traversal = refusal(&ws, "norn.test", &json!({ "scenarios": ["../x.json"] }));
    assert!(traversal.contains("working directory"), "{traversal}");
    let empty = refusal(&ws, "norn.test", &json!({}));
    assert!(
        empty.contains("required arguments were not provided: <SCENARIOS>")
            && empty.contains("Example:"),
        "{empty}"
    );
    assert!(
        std::fs::read_dir(&ws.0).unwrap().count() == 2,
        "norn.test must not write into the workspace"
    );
}

fn summarize(
    summarizer: fn(norn_api::mcp::CallOutput, Detail) -> norn_api::mcp::CallOutput,
    value: &Value,
) -> Value {
    let call = norn_api::mcp::CallOutput {
        value: RuntimeValue::from_json_text(value.to_string()).unwrap(),
        is_error: false,
    };
    let summary = summarizer(call, Detail::Summary).value;
    serde_json::from_slice(&summary.canonical_json().unwrap()).unwrap()
}

#[test]
fn check_summary_caps_the_nested_checker_diagnostics_errors_first() {
    let mut findings: Vec<Value> = (0..60)
        .map(|n| json!({ "code": format!("W{n}"), "severity": "warning" }))
        .collect();
    findings.push(json!({ "code": "E1", "severity": "error" }));
    let report = json!({
        "admitted": false,
        "diagnostics": { "format": "norn-checker/diagnostics@1", "diagnostics": findings }
    });
    let summary = summarize(super::summary::summarize_check, &report);
    let kept = summary.pointer("/diagnostics/diagnostics").unwrap();
    assert_eq!(kept.as_array().map(Vec::len), Some(50), "{summary}");
    assert_eq!(kept.pointer("/0/code"), Some(&json!("E1")), "{summary}");
    assert_eq!(summary.get("diagnosticsOmitted"), Some(&json!(11)));
    assert!(
        summary
            .get("fullHint")
            .and_then(Value::as_str)
            .unwrap()
            .contains("every diagnostic")
    );
}

#[test]
fn explain_summary_keeps_closure_ends_so_scope_and_laws_survive_both_formats() {
    let closure_lines: Vec<String> = (0..100).map(|n| format!("  a{n}@1 sha{n}")).collect();
    let writers: Vec<String> = (0..60).map(|n| format!("Writer: w{n}")).collect();
    let reads: Vec<String> = (0..60).map(|n| format!("Read: r{n}")).collect();
    let text = format!(
        "law.x@1 law\nClosure: conservative whole-set invalidation inventory\n{}\nScope: {{}}\n{}\n{}\nReads: 60 declared slice entries; direct effects: 1\n  w0 -> t0\nLaw: law.x holds",
        closure_lines.join("\n"),
        writers.join("\n"),
        reads.join("\n")
    );
    let summary = summarize(super::summary::summarize_explain, &json!({ "text": text }));
    let shown = summary.get("text").and_then(Value::as_str).unwrap();
    assert!(
        shown.contains("Scope: {}") && shown.contains("Law: law.x holds"),
        "{shown}"
    );
    assert!(
        shown.contains("  a99@1 sha99") && !shown.contains("  a50@1"),
        "{shown}"
    );
    assert!(
        shown.contains("Writer: w59") && shown.contains("  w0 -> t0"),
        "{shown}"
    );
    assert_eq!(summary.get("closureOmitted"), Some(&json!(190)));
    assert!(summary.get("truncated").is_none(), "{summary}");

    let artifacts: Vec<Value> = (0..100)
        .map(|n| json!({ "artifactId": format!("a{n}") }))
        .collect();
    let report = json!({ "admitted": true, "report": {
        "scope": { "orgId": "o" },
        "closure": { "artifacts": artifacts, "types": [] },
        "laws": [{ "law": "x" }]
    }});
    let summary = summarize(super::summary::summarize_explain, &report);
    let kept = summary.pointer("/report/closure/artifacts").unwrap();
    assert_eq!(kept.as_array().map(Vec::len), Some(10), "{summary}");
    assert_eq!(kept.pointer("/9/artifactId"), Some(&json!("a99")));
    assert_eq!(summary.pointer("/report/laws/0/law"), Some(&json!("x")));
    assert_eq!(summary.get("closureOmitted"), Some(&json!(90)));
}

#[test]
fn confined_imports_fold_parent_dirs_within_the_root_and_the_fd_walker_refuses_them() {
    let ws = Workspace::new("confined-imports");
    ws.write("src/shared/types.ts", "export type TicketNote = string\n");
    ws.write(
        "src/app/model.ts",
        &format!("import type {{ TicketNote }} from \"../shared/types\"\n{TICKET_TS}"),
    );
    // A `../` import that stays inside the root still resolves (through the root handle).
    let compiled = call(
        &ws,
        "norn.compile",
        &json!({ "path": "src/app/model.ts", "org": "org_ops", "env": "dev" }),
    );
    assert!(
        compiled.get("count").and_then(Value::as_u64).unwrap() >= 1,
        "{compiled}"
    );
    // The fd-relative walker never receives a `..` in confined mode: it refuses one outright.
    let root = crate::authoring::TrustedDir::open(&ws.0).unwrap();
    let mut budget = crate::authoring::InvocationBudget::new();
    let refused = root
        .probe_confined_file_rel(
            std::path::Path::new("src/../src/shared/types.ts"),
            &mut budget,
        )
        .unwrap_err();
    assert!(refused.contains("must stay inside directory"), "{refused}");
}
