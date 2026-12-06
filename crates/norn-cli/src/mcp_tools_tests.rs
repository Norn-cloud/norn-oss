//! Lean MCP schema ↔ clap pinning, actionable argument refusals, `detail` summaries and the
//! confined `norn.test` tool.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use clap::{ArgAction, CommandFactory as _};
use norn_ir::{RuntimeObject, RuntimeValue};
use serde_json::{Value, json};

use super::{ParamKind, TOOL_SPECS, call_tool};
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
fn confined_imports_fold_parent_dirs_within_the_root_and_the_fd_walker_refuses_them() {
    let ws = Workspace::new("confined-imports");
    ws.write("src/shared/types.ts", "export type TicketNote = string\n");
    ws.write(
        "src/app/model.ts",
        &format!("import type {{ TicketNote }} from \"../shared/types\"\n{TICKET_TS}"),
    );
    let compiled = call(
        &ws,
        "norn.compile",
        &json!({ "path": "src/app/model.ts", "org": "org_ops", "env": "dev" }),
    );
    assert!(
        compiled.get("count").and_then(Value::as_u64).unwrap() >= 1,
        "{compiled}"
    );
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
