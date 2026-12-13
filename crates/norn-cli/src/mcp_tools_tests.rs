//! Lean MCP schema ↔ clap pinning, actionable argument refusals, `detail` summaries and the
//! confined `norn.test` tool.

use crate::test_support::{TICKET_TS, TempWorkspace};
use norn_testkit::hegel::generators as gs;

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
fn oracle_every_advertised_argument_is_a_matching_clap_argument() {
    let mut root = Cli::command();
    root.build();
    norn_testkit::finite::check_property(TOOL_SPECS, |spec| {
        let mut command = root.find_subcommand(spec.op).unwrap();
        if let Some(sub) = spec.subcommand {
            command = command.find_subcommand(sub).unwrap();
        }
        for param in spec.params {
            let (mut args, key) = (command.get_arguments(), param.key);
            let arg = args.find(|arg| arg.get_id().as_str() == key);
            let arg = arg.unwrap_or_else(|| panic!("norn {} has no `{key}`", spec.op));
            let (action, possible) = (arg.get_action(), arg.get_possible_values());
            let repeats = matches!(action, ArgAction::Append);
            let offered = |v: &&str| possible.iter().any(|p| p.get_name() == *v);
            let held = match param.kind {
                ParamKind::Flag => !action.takes_values(),
                ParamKind::TextList => repeats,
                ParamKind::Text => action.takes_values() && !repeats,
                ParamKind::Choice(values) => values.iter().all(offered),
            };
            assert!(held, "norn {} `{key}`", spec.op);
        }
    });
}

#[test]
fn confined_imports_fold_parent_dirs_within_the_root_and_the_fd_walker_refuses_them() {
    crate::test_support::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("src/([.][.]/src/){1,5}shared/types[.]ts"));
        let ws = TempWorkspace::new("confined-imports").unwrap();
        let note = "export type TicketNote = string\n";
        ws.write("src/shared/types.ts", note).unwrap();
        let model = format!("import type {{ TicketNote }} from \"../shared/types\"\n{TICKET_TS}");
        ws.write("src/app/model.ts", &model).unwrap();
        let req = json!({ "path": "src/app/model.ts", "org": "org_ops", "env": "dev" });
        assert!(call(&ws, "norn.compile", &req)["count"].as_u64().unwrap() >= 1);
        let mut budget = crate::authoring::InvocationBudget::new();
        let root = crate::authoring::TrustedDir::open(ws.path()).unwrap();
        let path = std::path::Path::new(generated.as_str());
        let refused = root.probe_confined_file_rel(path, &mut budget).unwrap_err();
        assert!(refused.contains("must stay inside directory"), "{refused}");
        Ok(())
    });
}

#[test]
fn mcp_explain_dispatches_outline_role_and_who_can_read() {
    crate::test_support::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("cash[a-z]{4}"));
        let ws = TempWorkspace::new("mcp-explain-semantic").unwrap();
        let sc = json!({"orgId":"org_demo","environmentId":"dev"});
        ws.write("defs.json", &json!([{"artifactId":"hr.Shift.entity","dependencies":[],"irVersion":"0.1","kind":"entity","lifecycle":"active","name":"Shift","namespace":"hr","payload":{"entityVersion":"2.0","objectType":{"name":"hr.Shift","identity":[{"name":"primary","properties":["id"]}],"properties":[{"id":"id","type":{"kind":"text"}},{"id":"cashier_id","type":{"kind":"text"}}]}},"provenance":{"source":"system","sourcePath":"test"},"scope":sc,"version":"1.0.0"},{"artifactId":"hr.access.policy","dependencies":[],"irVersion":"0.1","kind":"policy","lifecycle":"active","name":"Access","namespace":"hr","payload":{"accessVersion":"0.1","policyId":"hr.access","rules":[{"ruleId":"own","actions":["norn.read"],"resourceType":"hr.Shift","scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":[generated.as_str()]}},{"resource":{"name":"cashier_id","op":"eq","value":{"principalAttribute":"id"}}}]}]},"provenance":{"source":"system","sourcePath":"test"},"scope":sc,"version":"1.0.0"}]).to_string()).unwrap();
        let explain = |req: Value| call(&ws, "norn.explain", &req);
        let outline = json!({"kind":"outline","defs":"defs.json","format":"json","detail":"full"});
        assert_eq!(explain(outline)["objects"][0]["name"], "hr.Shift");
        let role = json!({"kind":"role","id":generated.as_str(),"defs":"defs.json","format":"json","detail":"full"});
        let readable = explain(role)["readableTypes"][0]["resourceType"].take();
        assert_eq!(readable, "hr.Shift");
        for (cashier, want) in [("u:1", true), ("u:2", false)] {
            let vals = format!(r#"{{"cashier_id":"{cashier}"}}"#);
            let req = json!({"kind":"object","id":"hr.Shift","who_can_read":true,"defs":"defs.json","format":"json","principal":"u:1","role":[generated.as_str()],"resource":"s1","resource_values":vals,"revision":"r1","detail":"full"});
            assert_eq!(explain(req)["decision"]["directReadAllowed"], want);
        }
        Ok(())
    });
}
