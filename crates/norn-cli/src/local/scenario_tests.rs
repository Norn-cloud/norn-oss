use crate::test_support::TempWorkspace;
use norn_testkit::hegel::generators as gs;
use std::error::Error;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::scenario::{TestArgs, execute_test, execute_test_confined};

fn args_for(scenarios: Vec<PathBuf>) -> TestArgs {
    TestArgs {
        selection: super::scenario::ScenarioSelection {
            scenarios,
            schema: false,
        },
        explore: super::explore::ExploreArgs::default(),
        pack: super::scenario::TestPack::default(),
        scope: super::scenario::ScenarioScope::default(),
        json: true,
    }
}

use crate::test_support::TICKET_TS;

#[test]
fn installed_time_laws_check_wall_clock_and_elapsed_seconds() {
    crate::test_support::assert_hegel(1, |_| {
        let ws = TempWorkspace::new("materialized-window")?;
        let source = ws.write(
            "schedule.ts",
            include_str!("../../../../tools/norn-ts/examples/materialized-window.ts"),
        )?;
        let cases = ws.write(
            "schedule.scenario.json",
            include_str!("../../../../tools/norn-ts/examples/materialized-window.scenario.json"),
        )?;
        let mut args = args_for(vec![cases]);
        args.pack.source = Some(source);
        args.pack.foundation.foundation = true;
        let run = execute_test(&args);
        assert_eq!(run.exit_code, 0, "{run:?}");
        Ok(())
    });
}

#[test]
fn literal_intervals_normalize_offsets_and_keep_half_open_endpoints() -> Result<(), Box<dyn Error>>
{
    let ws = TempWorkspace::new("interval-literals")?;
    let template = include_str!("../../../../tools/norn-ts/examples/materialized-window.ts");
    let checks = r#"Norn.refuseIf(starts >= ends, improper),
        Norn.refuseIf(!E.intervalsOverlap("2026-03-08T01:30:00-05:00", "2026-03-08T09:30:00+02:00", "2026-03-08T07:29:59.999999999Z", "2026-03-08T07:35:00Z"), improper),
        Norn.refuseIf(E.intervalsOverlap("2026-03-08T01:30:00-05:00", "2026-03-08T09:30:00+02:00", "2026-03-08T07:30:00Z", "2026-03-08T07:35:00Z"), improper),"#;
    let tested = template.replace("Norn.refuseIf(starts >= ends, improper),", checks);
    assert_ne!(tested, template);
    let source = ws.write("check.ts", &tested)?;
    let cases = ws.write(
        "check.scenario.json",
        include_str!("../../../../tools/norn-ts/examples/materialized-window.scenario.json"),
    )?;
    let mut args = args_for(vec![cases]);
    args.pack.source = Some(source);
    args.pack.foundation.foundation = true;
    let run = execute_test(&args);
    assert_eq!(run.exit_code, 0, "{run:?}");
    let invalid = tested.replace("09:30:00+02:00", "09:30:00+24:00");
    args.pack.source = Some(ws.write("invalid.ts", &invalid)?);
    let run = execute_test(&args);
    assert_ne!(run.exit_code, 0);
    assert!(format!("{run:?}").contains("NORN-V2-LITERAL"), "{run:?}");
    Ok(())
}

#[test]
fn declared_unique_key_conflict_rolls_back_and_allows_a_new_value() {
    crate::test_support::assert_hegel(1, |_| {
        let ws = TempWorkspace::new("unique-write")?;
        let source = ws.write(
            "purchasing.ts",
            include_str!("../../../../fixtures/examples/purchase-requests/src/purchasing.ts"),
        )?;
        let create = |id: &str, code: &str, key: &str, expect: Value| {
            json!({
                "op": "action", "actionId": "purchasing.supplier_create",
                "actor": { "userId": "writer", "roles": ["member"] },
                "input": { "ids": {"supplier": id}, "input": {
                    "id": id, "code": code, "label": "Supplier", "currency": "EGP"
                }},
                "idempotencyKey": key, "expect": expect
            })
        };
        let scenario = json!({
            "name": "unique write", "org": "org_test", "env": "dev",
            "steps": [
                create("one", "A", "first", json!({"assertReceipt":true})),
                create("two", "A", "duplicate", json!({"refusalCode":"action.write.unique_conflict"})),
                create("two", "B", "corrected", json!({"assertReceipt":true}))
            ]
        });
        let path = ws.write("unique.scenario.json", &scenario.to_string())?;
        let mut args = args_for(vec![path]);
        args.pack.source = Some(source);
        args.pack.foundation.foundation = true;
        let run = execute_test(&args);
        assert_eq!(run.exit_code, 0, "{run:?}");
        Ok(())
    });
}

#[test]
fn list_rule_refuses_only_executions_that_exhaust_the_meter() -> Result<(), Box<dyn Error>> {
    let ws = TempWorkspace::new("metered-list")?;
    let source = ws.write(
        "meter.ts",
        include_str!("../../tests/fixtures/v2/list_fuel.ts"),
    )?;
    let create = |key: &str, count: u32, expect: Value| {
        json!({
            "op": "action", "actionId": "meter.record",
            "actor": {"userId": "one", "roles": ["clerk"]},
            "idempotencyKey": key,
            "input": {"ids": {"series": key}, "input": {"samples": (0..count).collect::<Vec<_>>()}},
            "expect": expect,
        })
    };
    let small = create("small", 3, json!({"assertReceipt": true}));
    let scenario = json!({
        "name": "rule budgets", "org": "org_demo", "env": "dev",
        "steps": [
            small,
            create("large", 100, json!({"refusalCode": "core.fuel"})),
            create("large", 2, json!({"assertReceipt": true})),
            small
        ]
    });
    let path = ws.write("meter.scenario.json", &scenario.to_string())?;
    let mut args = args_for(vec![path]);
    args.pack.source = Some(source);
    args.pack.foundation.foundation = true;
    let run = execute_test(&args);
    assert_eq!(run.exit_code, 0, "{run:?}");
    Ok(())
}

#[test]
fn live_count_pins_scopes_and_records_once() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/v2/count_recording.scenario.json");
    let run = execute_test(&args_for(vec![path]));
    assert_eq!(run.exit_code, 0, "{run:?}");
}

#[test]
fn an_active_grant_issued_by_the_counter_does_not_authorize_a_count() -> Result<(), Box<dyn Error>>
{
    let ws = TempWorkspace::new("count-grant")?;
    let source = include_str!("../../tests/fixtures/v2/count_recording.ts").replace(
        "Norn.refuseIf(ctx.input.principal === ctx.actor.id, invalid)",
        "Norn.refuseIf(E.len(ctx.input.principal) === 0, invalid)",
    );
    ws.write("survey.ts", &source)?;
    let owner = json!({"userId":"owner","roles":["owner","registrar","lead"]});
    let action = |id: &str, ids: Value, input: Value, expect: Value| {
        json!({"op":"action","actionId":format!("survey.{id}"),"idempotencyKey":id,
            "actor":owner,"input":{"ids":ids,"input":input},"expect":expect})
    };
    let doc = json!({
        "name":"self-issued authority","org":"org_demo","env":"dev",
        "pack":{"source":"survey.ts"},"basePacks":["foundation"],
        "steps":[
            action("register_site", json!({"site":"north"}), json!({"code":"north","label":"North","company":"one"}), json!({"assertReceipt":true})),
            action("grant_authority", json!({"auth":"one"}), json!({"principal":"owner","site":"north","company":"one"}), json!({"assertReceipt":true})),
            action("open_visit", json!({"site":"north","visit":"v"}), json!({"visit_ref":"ref"}), json!({"assertReceipt":true})),
            action("begin_count", json!({"visit":"v","auth":"one"}), json!({}), json!({"refusalCode":"action.target_not_found"})),
            {"op":"get_object","type":"survey.Visit","id":"v","actor":owner,"expect":{"version":1,"fields":{"status":"open","counted_by":""}}}
        ]
    });
    let path = ws.write("self-issued.json", &doc.to_string())?;
    let run = execute_test(&args_for(vec![path]));
    assert_eq!(run.exit_code, 0, "{run:?}");
    Ok(())
}

#[test]
fn oracle_batched_scenarios_match_isolated_cells() {
    crate::test_support::assert_hegel(2, |tc| {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let all = [
            "projection/stock",
            "v2/stock",
            "v2/treasury",
            "v2/vault",
            "v2/sealed",
            "v2/till",
            "v2/rows",
            "explore/chaos",
        ]
        .map(|name| dir.join(format!("{name}.scenario.json")));
        let paths = tc.draw(gs::permutations(all.as_slice()));
        let run = |files| -> Result<Value, Box<dyn Error>> {
            let output = execute_test(&args_for(files));
            assert_eq!(output.exit_code, 0, "{output:?}");
            Ok(serde_json::from_str(&output.stdout)?)
        };
        let batch = run(paths.clone())?;
        for (i, path) in paths.into_iter().enumerate() {
            let single = run(vec![path])?;
            assert_eq!(
                batch.pointer(&format!("/scenarios/{i}")),
                Some(single.pointer("/scenarios/0").ok_or("missing scenario")?)
            );
        }
        Ok(())
    });
}

fn confined(root: &Path, scenarios: Vec<PathBuf>) -> crate::authoring::CommandOutput {
    execute_test_confined(&args_for(scenarios), root)
}

#[test]
fn confined_runs_compile_inside_the_workspace_and_refuse_escapes() {
    crate::test_support::assert_hegel(4, |tc| {
        let link = tc.draw(gs::from_regex("link[a-z]{3,6}[.]json").fullmatch(true));
        let ms = tc.draw(gs::integers::<u32>().min_value(1).max_value(5000));
        let org = tc.draw(gs::from_regex("org_[a-z]{3,6}").fullmatch(true));
        let parent = TempWorkspace::new("confined")?;
        let ws = parent.path().join("ws");
        parent.write("ws/src/model.ts", TICKET_TS)?;
        parent.write("outside.ts", TICKET_TS)?;
        let ok_doc = json!({"name":"boots","org":org,"env":"dev","pack":{"source":"../src/model.ts"},"steps":[{"op":"advance_clock","ms":ms}]});
        parent.write("ws/scenarios/ok.json", &ok_doc.to_string())?;
        let run = |path: &str| confined(&ws, vec![PathBuf::from(path)]);
        let ok = run("scenarios");
        assert!(
            ok.exit_code == 0 && serde_json::from_str::<Value>(&ok.stdout)?["ok"] == json!(true),
            "{ok:?}"
        );
        let esc_doc = json!({"name":"escape","org":org,"env":"dev","pack":{"source":"../outside.ts"},"steps":[]});
        parent.write("ws/escape.json", &esc_doc.to_string())?;
        let escaped = run("escape.json");
        assert!(
            escaped.exit_code == 2
                && escaped.stderr.contains("working directory")
                && run("../outside.ts").exit_code == 2,
            "{escaped:?}"
        );
        #[cfg(unix)]
        {
            let outside = parent.write(
                "outside.json",
                r#"{"name":"o","org":"o","env":"e","steps":[]}"#,
            )?;
            std::os::unix::fs::symlink(&outside, ws.join(&link))?;
            let linked = run(&link);
            assert!(
                linked.exit_code == 2 && linked.stderr.contains("symlink"),
                "{linked:?}"
            );
        }
        Ok(())
    });
}

#[test]
fn pack_json_manifest_scope_and_lazy_standalone_questions() {
    crate::test_support::assert_hegel(4, |tc| {
        let org = tc.draw(gs::from_regex("org_[a-z]{3,6}").fullmatch(true));
        let env = tc.draw(gs::from_regex("[a-z]{3,6}").fullmatch(true));
        let reader_id = tc.draw(gs::from_regex("reader[a-z]{3,6}").fullmatch(true));
        let ms = tc.draw(gs::integers::<u32>().min_value(1).max_value(5000));
        let scratch = TempWorkspace::new("pack-json-lazy-q")?;
        scratch.write("norn.json", &json!({"format":"norn-project/1","name":"demo-app","sources":["src"],"scope":{"orgId":org,"environmentId":env}}).to_string())?;
        scratch.write("src/ticket.ts", TICKET_TS)?;
        let bundle_path = scratch.path().join("bundle.json");
        let mut args = crate::authoring::CompileArgs {
            path: scratch.path().to_path_buf(),
            out: Some(bundle_path.clone()),
            ..Default::default()
        };
        (args.scope.tool_root, args.metadata.pack_json) =
            (Some(crate::test_support::tools_norn_ts_root()), true);
        assert_eq!(crate::authoring::execute_compile(&args).exit_code, 0);
        let mut bundle: Value = serde_json::from_str(&std::fs::read_to_string(&bundle_path)?)?;
        assert_eq!(
            bundle
                .pointer("/artifacts/0/scope/orgId")
                .and_then(Value::as_str),
            Some(org.as_str())
        );
        bundle["questions"] = json!([{"file":"src/ticket.ts","payload":{"name":"ops.broken_standalone","objectSet":{"kind":"object_type","objectType":"ops.Ticket"},"aggregate":{"kind":"metric","metric":"ops.nonexistent_metric"},"window":{"basis":"effective","from":"2026-01-01T00:00:00Z","to":"2027-01-01T00:00:00Z","freshness":{"kind":"live","maxAgeMs":86_400_000}}}}]);
        std::fs::write(&bundle_path, bundle.to_string())?;
        let reader = json!({"userId": reader_id, "roles": ["member"]});
        for (name, step, exit) in [
            ("unreferenced", json!({"op": "advance_clock", "ms": ms}), 0),
            (
                "referenced",
                json!({"op": "question", "question": "ops.broken_standalone", "actor": reader, "expect": {"ok": true}}),
                1,
            ),
        ] {
            let p = scratch.write(&format!("{name}.json"), &json!({"name": name, "org": org, "env": env, "pack": {"artifacts": bundle_path.to_string_lossy()}, "steps": [step]}).to_string())?;
            assert_eq!(execute_test(&args_for(vec![p])).exit_code, exit, "{name}");
        }
        Ok(())
    });
}

#[test]
fn owned_line_resolves_only_its_bound_document() -> Result<(), Box<dyn Error>> {
    let ws = TempWorkspace::new("owned-document")?;
    ws.write("rows.ts", include_str!("../../tests/fixtures/v2/rows.ts"))?;
    let action = |id: &str, key: &str, ids: Value, input: Value, expect: Value| {
        json!({
            "op":"action","actor":{"userId":"c1","roles":["clerk"]},"actionId":format!("rows.{id}"),
            "idempotencyKey":key,"input":{"ids":ids,"input":input},"expect":expect
        })
    };
    let ok = json!({"assertReceipt":true});
    let missing = json!({"refusalCode":"action.target_not_found"});
    let invoice = json!({"invoice":"inv1"});
    let other = json!({"invoice":"inv2"});
    let line = "b96bbb63b58f25f101d059447ae5ba89";
    let lines = json!({"lines":[{"sku":"A","qty":1}]});
    let steps = [
        action("create", "first", invoice.clone(), json!({}), ok.clone()),
        action("create", "second", other, json!({}), ok.clone()),
        action("fill", "f1", invoice.clone(), lines.clone(), ok.clone()),
        action(
            "fill",
            "f1",
            invoice.clone(),
            lines.clone(),
            json!({"replayed":true}),
        ),
        action(
            "inspect",
            "wrong",
            json!({"line":line,"invoice":"inv2"}),
            json!({}),
            missing.clone(),
        ),
        action("fill", "update", invoice.clone(), lines, ok.clone()),
        action(
            "inspect",
            "derive",
            json!({"line":line}),
            json!({}),
            ok.clone(),
        ),
        json!({"op":"get_object","actor":{"userId":"c1","roles":["clerk"]},"type":"rows.Invoice","id":"inv1","expect":{"fields":{"note":"A"}}}),
        action("fill", "clear", invoice, json!({"lines":[]}), ok),
        action("inspect", "gone", json!({"line":line}), json!({}), missing),
    ];
    let doc = json!({"name":"owned","org":"org_demo","env":"dev","pack":{"source":"rows.ts"},"steps":steps});
    let path = ws.write("owned.json", &doc.to_string())?;
    let output = execute_test(&args_for(vec![path]));
    assert_eq!(output.exit_code, 0, "{output:?}");
    Ok(())
}

#[test]
fn write_only_pin_uses_the_linked_target() -> Result<(), Box<dyn Error>> {
    let ws = TempWorkspace::new("linked-target")?;
    ws.write(
        "linked.ts",
        include_str!("../../tests/fixtures/v2/linked.ts"),
    )?;
    let actor = json!({"userId":"c","roles":["clerk"]});
    let action = |name: &str, ids: Value, expect: Value| {
        json!({
            "op":"action","actor":actor,"actionId":format!("store.{name}"),
            "idempotencyKey":format!("{name}-{ids}"),"input":{"ids":ids,"input":{}},"expect":expect
        })
    };
    let check = |id: &str, ready: bool| {
        json!({
            "op":"get_object","actor":actor,"type":"store.Item","id":id,"expect":{"fields":{"ready":ready}}
        })
    };
    let receipt = json!({"assertReceipt":true});
    let steps = [
        action("add", json!({"item":"a"}), receipt.clone()),
        action("add", json!({"item":"b"}), receipt.clone()),
        action("tag", json!({"item":"a","tag":"t"}), receipt.clone()),
        action(
            "mark",
            json!({"item":"b","tag":"t"}),
            json!({"refusalCode":"action.target_not_found"}),
        ),
        check("a", false),
        check("b", false),
        action("mark", json!({"tag":"t"}), receipt.clone()),
        check("a", true),
        action("mark", json!({"item":"a","tag":"t"}), receipt.clone()),
        check("b", false),
        action("open_batch", json!({"batch":"group"}), receipt.clone()),
        action("mark_batch", json!({"batch":"group","item":"b"}), receipt),
        check("b", true),
    ];
    let doc = json!({"name":"linked","org":"org_demo","env":"dev","pack":{"source":"linked.ts"},"steps":steps});
    let path = ws.write("linked.json", &doc.to_string())?;
    let output = execute_test(&args_for(vec![path]));
    assert_eq!(output.exit_code, 0, "{output:?}");
    Ok(())
}

#[test]
fn reveal_requires_the_granted_role_and_marking() -> Result<(), Box<dyn Error>> {
    let ws = TempWorkspace::new("reveal")?;
    ws.write(
        "marked.ts",
        include_str!("../../tests/fixtures/v2/marked.ts"),
    )?;
    let reveal = |role: &str, property: &str, expected: Value| {
        let mut step = json!({"op":"reveal","actor":{"userId":role,"roles":[role]},
            "type":"store.Item","id":"a","property":property,"purpose":"review",
            "idempotencyKey":format!("{role}-{property}")});
        if let (Some(fields), Value::Object(assertions)) = (step.as_object_mut(), expected) {
            fields.extend(assertions);
        }
        step
    };
    let steps = [
        json!({"op":"action","actionId":"store.add","actor":{"userId":"c","roles":["clerk"]},
               "idempotencyKey":"add","input":{"ids":{"item":"a"},"input":{}},"expect":{"assertReceipt":true}}),
        reveal(
            "clerk",
            "price",
            json!({"expectedVersion":2,"expectStatus":403}),
        ),
        reveal(
            "auditor",
            "price",
            json!({"expectedVersion":2,"expectStatus":412,"expect":{"refusalCode":"object.version_mismatch"}}),
        ),
        reveal("auditor", "flag", json!({"expectStatus":403})),
        reveal(
            "auditor",
            "price",
            json!({"expectedVersion":1,"expectValue":true,"expectMarkings":["store.secret"]}),
        ),
    ];
    let doc = json!({"name":"reveal","org":"org_demo","env":"dev","pack":{"source":"marked.ts"},"steps":steps});
    let path = ws.write("marked.json", &doc.to_string())?;
    let output = execute_test(&args_for(vec![path]));
    assert_eq!(output.exit_code, 0, "{output:?}");
    Ok(())
}
