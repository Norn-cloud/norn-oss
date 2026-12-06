//! Lean MCP schema ↔ clap pinning, actionable argument refusals, `detail` summaries and the
//! confined `norn.test` tool.

use crate::test_support::{TICKET_TS, TempWorkspace};

use clap::{ArgAction, CommandFactory as _};
use norn_ir::{RuntimeObject, RuntimeValue};
use serde_json::{Value, json};

use super::{ParamKind, TOOL_SPECS, call_tool};
use crate::Cli;

fn args(value: &Value) -> RuntimeObject {
    let parsed = RuntimeValue::from_json_text(value.to_string()).unwrap();
    parsed.as_object().cloned().unwrap()
}

fn call(ws: &TempWorkspace, tool: &str, arguments: &Value) -> Value {
    let output = call_tool(tool, args(arguments), ws.path())
        .unwrap_or_else(|refusal| panic!("{tool} refused: {}", refusal.explanation));
    serde_json::from_slice(&output.value.canonical_json().unwrap()).unwrap()
}

#[test]
fn every_advertised_argument_is_a_matching_clap_argument() {
    let mut root = Cli::command();
    root.build();
    for spec in TOOL_SPECS {
        let mut subcmd = root.find_subcommand(spec.op).unwrap();
        if let Some(sub) = spec.subcommand {
            subcmd = subcmd.find_subcommand(sub).unwrap();
        }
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
fn confined_imports_fold_parent_dirs_within_the_root_and_the_fd_walker_refuses_them() {
    let ws = TempWorkspace::new("confined-imports").unwrap();
    ws.write("src/shared/types.ts", "export type TicketNote = string\n")
        .unwrap();
    ws.write(
        "src/app/model.ts",
        &format!("import type {{ TicketNote }} from \"../shared/types\"\n{TICKET_TS}"),
    )
    .unwrap();
    let compiled = call(
        &ws,
        "norn.compile",
        &json!({ "path": "src/app/model.ts", "org": "org_ops", "env": "dev" }),
    );
    assert!(
        compiled.get("count").and_then(Value::as_u64).unwrap() >= 1,
        "{compiled}"
    );
    let root = crate::authoring::TrustedDir::open(ws.path()).unwrap();
    let mut budget = crate::authoring::InvocationBudget::new();
    let refused = root
        .probe_confined_file_rel(
            std::path::Path::new("src/../src/shared/types.ts"),
            &mut budget,
        )
        .unwrap_err();
    assert!(refused.contains("must stay inside directory"), "{refused}");
}
