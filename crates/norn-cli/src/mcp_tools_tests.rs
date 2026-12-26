use super::{MCP_INSTRUCTIONS, ParamKind, TOOL_SPECS, build_argv};
use crate::test_support::{TempWorkspace, assert_hegel};
use crate::{Cli, authoring::InvocationBudget, authoring::TrustedDir};
use clap::CommandFactory as _;
use norn_ir::{RuntimeObject, RuntimeValue};
use norn_testkit::hegel::generators as gs;
use serde_json::{Value, json};
use std::path::Path;

const TOOLS_LIST_MAX_BYTES: usize = 4_300;

fn args(v: &Value) -> RuntimeObject {
    let parsed = RuntimeValue::from_json_text(v.to_string()).unwrap();
    parsed.as_object().cloned().unwrap()
}

#[test]
fn platform_tools_list_stays_within_token_budget() {
    let catalog = crate::mcp::capabilities_catalog_for(None, Path::new(".")).unwrap();
    let text = String::from_utf8(catalog.canonical_json().unwrap()).unwrap();
    assert!(text.len() <= TOOLS_LIST_MAX_BYTES, "{}B", text.len());
    assert!(MCP_INSTRUCTIONS.len() <= 160);
    let bad = "\"description\":\"\"|additionalProperties|Quint|ZEN";
    assert!(bad.split('|').all(|s| !text.contains(s)), "{text}");
}

#[test]
fn every_advertised_argument_round_trips_through_its_clap_argument() {
    assert_hegel(64, |tc| {
        let max = TOOL_SPECS.len().saturating_sub(1);
        let spec = &TOOL_SPECS[tc.draw(gs::integers::<usize>().max_value(max))];
        let (mut sent, mut arguments) = (Vec::new(), serde_json::Map::new());
        for p in spec.params {
            if !spec.required.contains(&p.key) && !tc.draw(gs::booleans()) {
                continue;
            }
            let word_gen = gs::vecs(gs::from_regex("[a-z][a-z0-9_]{0,8}"));
            let w = tc.draw(word_gen.min_size(1).max_size(3));
            let (value, texts) = match p.kind {
                ParamKind::TextList => (json!(w), w),
                ParamKind::Text => (json!(w[0]), vec![w[0].clone()]),
                ParamKind::Choice(vs) => {
                    let c = vs[w.len().checked_rem(vs.len()).unwrap_or(0)];
                    (json!(c), vec![c.to_owned()])
                }
                #[cfg(feature = "scenarios")]
                ParamKind::Flag => {
                    let on = w.len() > 1;
                    (json!(on), vec!["true".into(); usize::from(on)])
                }
            };
            let flag = value.is_boolean();
            arguments.insert(p.key.to_owned(), value);
            sent.push((p.key, flag, texts));
        }
        let argv = build_argv(spec.op, args(&Value::Object(arguments)))
            .map_err(|r| r.explanation)?
            .argv;
        let cmd = Cli::command().ignore_errors(true);
        let matches = cmd.try_get_matches_from(&argv)?;
        let mut m = matches.subcommand().ok_or("no subcommand")?.1;
        if spec.subcommand.is_some() {
            m = m.subcommand().ok_or("no nested subcommand")?.1;
        }
        for (key, flag, texts) in sent {
            let got: Vec<String> = if flag {
                vec!["true".into(); usize::from(m.get_flag(key))]
            } else {
                let raw = m.get_raw(key).into_iter().flatten();
                raw.map(|v| v.to_string_lossy().into_owned()).collect()
            };
            assert_eq!(got, texts, "norn {} `{key}`: {argv:?}", spec.op);
        }
        Ok(())
    });
}

const DOMAIN_V2_TS: &str = "import { Norn } from \"@norn/authoring/v2\"\nexport const ops = Norn.domain({ namespace: \"ops\", version: \"1.0.0\", scope: [\"org\", \"environment\"], access: \"ops.desk\" })\nexport const desk = Norn.access(ops, { id: \"desk\", roles: [\"agent\"] })\n";

#[test]
fn confined_imports_fold_parent_dirs_within_the_root_and_the_fd_walker_refuses_them() {
    assert_hegel(8, |tc| {
        let hops = tc.draw(gs::integers::<usize>().min_value(1).max_value(5));
        let sub = tc.draw(gs::from_regex("[a-z]{2,6}").fullmatch(true));
        let leaf = tc.draw(gs::from_regex("[a-z]{2,6}[.]ts").fullmatch(true));
        let ws = TempWorkspace::new("confined-imports").unwrap();
        let dep = format!("src/{sub}/{leaf}");
        ws.write("norn.json", r#"{"sources":["src"]}"#).unwrap();
        ws.write(&dep, DOMAIN_V2_TS).unwrap();
        let stem = leaf.trim_end_matches(".ts");
        let model = format!(
            "import {{ Norn, T }} from \"@norn/authoring/v2\"\nimport {{ ops }} from \"../{sub}/{stem}\"\nexport const Ticket = Norn.object(ops, {{ name: \"Ticket\", implements: [\"ops.WorkItem\"], properties: {{ ticket_id: T.text({{ maxBytes: 64 }}) }} }})\n"
        );
        ws.write("src/app/ticket_model.ts", &model).unwrap();
        let req = json!({ "path": ".", "org": "org_ops", "env": "dev" });
        let out = super::call_tool("norn.compile", args(&req), ws.path()).unwrap();
        assert!(!out.is_error, "{:?}", out.value);
        let doc: Value = serde_json::from_slice(&out.value.canonical_json().unwrap()).unwrap();
        assert!(doc["count"].as_u64().unwrap() >= 3, "{doc}");
        let escaped = format!(
            "import {{ Norn, T }} from \"@norn/authoring/v2\"\nimport {{ ops }} from \"{}outside/{stem}\"\nexport const Leak = Norn.object(ops, {{ name: \"Leak\", implements: [\"ops.WorkItem\"], properties: {{ ticket_id: T.text({{ maxBytes: 64 }}) }} }})\n",
            "../".repeat(hops.saturating_add(2))
        );
        ws.write("src/app/escape_model.ts", &escaped)?;
        let Err(escape_err) = super::call_tool("norn.compile", args(&req), ws.path()) else {
            return Err("expected workspace boundary refusal".into());
        };
        assert!(
            escape_err
                .explanation
                .contains("escapes workspace boundary"),
            "{}",
            escape_err.explanation
        );
        let mut b = InvocationBudget::new();
        let r = TrustedDir::open(ws.path()).unwrap();
        let f = format!("src/{}{sub}/{leaf}", "../src/".repeat(hops));
        let err = r.probe_confined_file_rel(Path::new(&f), &mut b);
        let err = err.unwrap_err();
        assert!(err.contains("must stay inside directory"), "{err}");
        Ok(())
    });
}
