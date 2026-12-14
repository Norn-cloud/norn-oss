use super::{ParamKind, TOOL_SPECS, build_argv, call_tool};
use crate::Cli;
use crate::test_support::{TICKET_TS, TempWorkspace};
use clap::CommandFactory as _;
use norn_ir::{RuntimeObject, RuntimeValue};
use norn_testkit::hegel::generators as gs;
use serde_json::{Value, json};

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
fn every_advertised_argument_round_trips_through_its_clap_argument() {
    crate::test_support::assert_hegel(64, |tc| {
        let spec = &TOOL_SPECS
            [tc.draw(gs::integers::<usize>().max_value(TOOL_SPECS.len().saturating_sub(1)))];
        let (mut sent, mut arguments) = (Vec::new(), serde_json::Map::new());
        for param in spec.params {
            if !spec.required.contains(&param.key) && !tc.draw(gs::booleans()) {
                continue;
            }
            let words = tc.draw(
                gs::vecs(gs::from_regex("[a-z][a-z0-9_]{0,8}"))
                    .min_size(1)
                    .max_size(3),
            );
            let (value, texts) = match param.kind {
                ParamKind::TextList => (json!(words), words),
                ParamKind::Text => (json!(words[0]), vec![words[0].clone()]),
                ParamKind::Choice(values) => {
                    let choice = values[words.len().checked_rem(values.len()).unwrap_or(0)];
                    (json!(choice), vec![choice.to_owned()])
                }
                ParamKind::Flag => (
                    json!(words.len() > 1),
                    vec!["true".to_owned(); usize::from(words.len() > 1)],
                ),
            };
            arguments.insert(param.key.to_owned(), value);
            sent.push((param.key, param.kind == ParamKind::Flag, texts));
        }
        let built =
            build_argv(spec.op, args(&Value::Object(arguments))).map_err(|r| r.explanation)?;
        let matches = Cli::command()
            .ignore_errors(true)
            .try_get_matches_from(&built.argv)?;
        let mut matched = matches.subcommand().ok_or("no subcommand")?.1;
        if spec.subcommand.is_some() {
            matched = matched.subcommand().ok_or("no nested subcommand")?.1;
        }
        for (key, flag, texts) in sent {
            let raw = matched
                .get_raw(key)
                .into_iter()
                .flatten()
                .map(|v| v.to_string_lossy().into_owned());
            let got: Vec<String> = if flag {
                vec!["true".to_owned(); usize::from(matched.get_flag(key))]
            } else {
                raw.collect()
            };
            assert_eq!(got, texts, "norn {} `{key}`: {:?}", spec.op, built.argv);
        }
        Ok(())
    });
}

#[test]
fn confined_imports_fold_parent_dirs_within_the_root_and_the_fd_walker_refuses_them() {
    crate::test_support::assert_hegel(8, |tc| {
        let hops = tc.draw(gs::integers::<usize>().min_value(1).max_value(5));
        let sub = tc.draw(gs::from_regex("[a-z]{2,6}").fullmatch(true));
        let leaf = tc.draw(gs::from_regex("[a-z]{2,6}[.]ts").fullmatch(true));
        let ws = TempWorkspace::new("confined-imports").unwrap();
        ws.write(
            &format!("src/{sub}/{leaf}"),
            "export type TicketNote = string\n",
        )
        .unwrap();
        let stem = leaf.trim_end_matches(".ts");
        let model = format!("import type {{ TicketNote }} from \"../{sub}/{stem}\"\n{TICKET_TS}");
        ws.write("src/app/model.ts", &model).unwrap();
        let req = json!({ "path": "src/app/model.ts", "org": "org_ops", "env": "dev" });
        assert!(call(&ws, "norn.compile", &req)["count"].as_u64().unwrap() >= 1);
        let mut budget = crate::authoring::InvocationBudget::new();
        let root = crate::authoring::TrustedDir::open(ws.path()).unwrap();
        let folded = format!("src/{}{sub}/{leaf}", "../src/".repeat(hops));
        let refused = root
            .probe_confined_file_rel(std::path::Path::new(&folded), &mut budget)
            .unwrap_err();
        assert!(refused.contains("must stay inside directory"), "{refused}");
        Ok(())
    });
}
