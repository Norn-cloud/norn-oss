mod effective_settings;
mod reuse;
mod shared_catalog;

use crate::test_support::TempWorkspace;
use norn_testkit::hegel::generators as gs;
use std::error::Error;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::scenario::{TestArgs, execute_test, execute_test_confined};

fn args_for(scenarios: Vec<PathBuf>) -> TestArgs {
    TestArgs {
        jobs: std::num::NonZeroUsize::MIN,
        progress: false,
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

const V2_TICKET_TS: &str = r#"
import { Norn, T } from "@norn/authoring/v2"

export const ops = Norn.domain({
  namespace: "ops",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "ops.desk",
})

export const Ticket = Norn.object(ops, {
  name: "Ticket",
  implements: ["ops.WorkItem"],
  properties: {
    subject: T.text({ maxBytes: 64 }),
  },
})

export const open = Norn.action(ops, {
  id: "open",
  produces: { ticket: Ticket },
  input: { subject: Ticket.properties.subject },
  decide: (ctx) => ({ write: { ticket: { subject: ctx.input.subject } } }),
})

export const desk = Norn.access(ops, {
  id: "desk",
  roles: ["member"],
})
"#;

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
        Norn.refuseIf(E.intervalsOverlap("2026-03-08T01:30:00-05:00", "2026-03-08T09:30:00+02:00", "2026-03-08T07:30:00Z", "2026-03-08T07:35:00Z"), improper),
        Norn.refuseIf(!E.fold(E.list(T.list(T.text({ maxBytes: 16 }), { maxLen: 1 }), ["2026-03-08T06:30"]), true, (accepted, clockEntry) => {
          const suffix = ":00"
          const dayZone = "UTC"
          const localWall = "2026-03-08T06:30:00"
          const stepOpen = "2026-03-08T07:30:00+01:00"
          const aliasOpen = stepOpen
          const slotUtc = E.resolveLocalTimestamp(clockEntry + suffix, dayZone, "reject")
          const stepFinish = E.addSeconds(aliasOpen, 3600)
          return accepted &&
            E.intervalsOverlap(stepOpen, stepFinish, slotUtc, stepFinish) &&
            E.secondsBetween(aliasOpen, stepFinish) === 3600 &&
            E.secondsBetween(slotUtc, E.resolveLocalTimestamp(localWall, dayZone, "reject")) === 0 &&
            stepOpen === "2026-03-08T07:30:00+01:00" && suffix === ":00"
        }), improper),"#;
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
    for (name, literal) in [
        ("invalid.ts", "09:30:00+02:00"),
        ("invalid-step.ts", "07:30:00+01:00"),
    ] {
        let invalid = tested.replace(literal, "09:30:00+24:00");
        assert_ne!(invalid, tested);
        args.pack.source = Some(ws.write(name, &invalid)?);
        let run = execute_test(&args);
        assert_ne!(run.exit_code, 0);
        assert!(format!("{run:?}").contains("NORN-V2-LITERAL"), "{run:?}");
    }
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
fn keyed_list_corrections_keep_surviving_groups_in_one_bounded_pass() -> Result<(), Box<dyn Error>>
{
    let workspace = TempWorkspace::new("keyed-correction")?;
    let source = workspace.write(
        "model.ts",
        include_str!("../../tests/fixtures/v2/list_queries.ts"),
    )?;
    let prior = (1..=100)
        .map(|i| json!({"page":i,"token":i,"group":1}))
        .collect::<Vec<_>>();
    let pages = (1..=100).map(|i| format!("{i:071}")).collect::<Vec<_>>();
    let mut revision = pages.clone();
    *revision.first_mut().ok_or("pages")? = "z".repeat(71);
    let links = (3..=100)
        .map(|i| json!({"token":i,"owner":2}))
        .collect::<Vec<_>>();
    let revise = |key: &str, role: &str, after: &[String], groups: &[Value], expect: Value| {
        json!({
            "op": "action", "actionId": "archive.revise",
            "actor": { "userId":"reader", "roles":[role] }, "idempotencyKey":key,
            "input":{"ids":{"batch":key},"input":{"prior":prior,"before":pages,"after":after,"links":groups}},
            "expect": expect,
        })
    };
    let refused = json!({"refusalCode":"archive.inconsistent"});
    let accepted = revise(
        "good",
        "clerk",
        &revision,
        &links,
        json!({"assertReceipt":true}),
    );
    let mut moved = pages.clone();
    moved.reverse();
    let mut duplicate = links.clone();
    duplicate.push(json!({"token":3,"owner":2}));
    let path = workspace.write("correction.scenario.json", &json!({
        "name":"retained groups","org":"org_demo","env":"dev",
        "steps":[
            revise("split","clerk",&revision,&[],refused.clone()),
            revise("moved","clerk",&moved,&links,refused.clone()),
            revise("duplicate","clerk",&revision,&duplicate,refused),
            revise("good","viewer",&revision,&links,json!({"refusalCode":"action.permission_denied"})),
            accepted, accepted
        ]
    }).to_string())?;
    let mut args = args_for(vec![path]);
    args.pack.source = Some(source);
    args.pack.foundation.foundation = true;
    let run = execute_test(&args);
    assert_eq!(run.exit_code, 0, "{run:?}");
    Ok(())
}

#[test]
fn a_local_rename_cannot_flip_a_module_predicate() -> Result<(), Box<dyn Error>> {
    let workspace = TempWorkspace::new("declaration-scope")?;
    let source = include_str!("../../../norn-authoring/tests/fixtures/v2/dx/lexical.ts");
    let renamed = source
        .replace("const threshold = 2", "const limit = 2")
        .replace("active: threshold === 2", "active: limit === 2");
    assert_ne!(source, renamed);
    let call = json!({
        "op":"action","actionId":"lab.take","actor":{"userId":"reader","roles":["clerk"]},
        "input":{"ids":{"batch":"one"},"input":{
            "include":true,"rows":[{"group":1,"pos":1},{"group":1,"pos":2}]
        }},
        "idempotencyKey":"same-request","expect":{"assertReceipt":true}
    });
    let path = workspace.write(
        "take.json",
        &json!({
            "name":"definition site","org":"org_demo","env":"dev","steps":[call,call]
        })
        .to_string(),
    )?;
    for (name, body) in [("shadow.ts", source), ("renamed.ts", renamed.as_str())] {
        let mut args = args_for(vec![path.clone()]);
        args.pack.source = Some(workspace.write(name, body)?);
        args.pack.foundation.foundation = true;
        let run = execute_test(&args);
        assert_eq!(run.exit_code, 0, "{name}: {run:?}");
    }
    Ok(())
}

#[test]
fn skipped_group_labels_do_not_evaluate_their_value_branch() -> Result<(), Box<dyn Error>> {
    let workspace = TempWorkspace::new("conditional-label")?;
    let source = workspace.write("model.ts", r#"import { Norn, T, E } from "@norn/authoring/v2"
export const lab = Norn.domain({ namespace:"lab", version:"1.0.0", scope:["org","environment"], access:"lab.ops", timezone:"UTC" })
const Slot = T.int({lo:1,hi:10})
const Rows = T.list(T.record({ group: Slot, pos:Slot }),{maxLen:10})
export const Batch = Norn.object(lab, { name:"Batch", implements:["core.Process"], properties:{rows:Rows} })
export const bad = Norn.refusal(lab,{code:"inconsistent"})
export const take = Norn.action(lab,{
  id:"take", produces:{batch:Batch}, input:{rows:Batch.properties.rows,include:T.bool()}, refusal:[bad],
  decide:ctx=>({
    refuse:[Norn.refuseIf(!E.agreeBy(ctx.input.rows, ["group"], row => {
      const offset = row.pos - 1
      return {
        when: ctx.input.include || offset > 0,
        value: E.gt(E.div(E.int(1), offset, {scale:2,rounding:"half_even"}), E.dec("0.00")),
      }
    }),bad)],
    write:{batch:{rows:ctx.input.rows}},
  }),
})
export const ops=Norn.access(lab,{id:"ops",roles:["clerk"]})"#)?;
    let take = |key: &str, include: bool, expect: Value| {
        json!({
            "op":"action","actionId":"lab.take","actor":{"userId":"reader","roles":["clerk"]},
            "idempotencyKey":key,"input":{"ids":{"batch":key},"input":{
                "rows":[{"group":1,"pos":1},{"group":1,"pos":2}], "include":include,
            }},"expect":expect,
        })
    };
    let path = workspace.write(
        "labels.json",
        &json!({
            "name":"selected only", "org":"org_demo","env":"dev","steps":[
                take("filtered", false, json!({"assertReceipt":true})),
                take("included", true, json!({"refusalCode":"core.trap"})),
            ]
        })
        .to_string(),
    )?;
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
            "v2/count_recording",
            "v2/batch/rows",
            "v2/batch/linked",
            "v2/batch/marked",
            "v2/batch/purchasing",
            "v2/batch/upgrade",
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

fn ticket_steps(ms: u32, member: &Value, guest: &Value, subject: &str) -> Vec<Value> {
    let input = json!({"ids": {"ticket": "t1"}, "input": {"subject": subject}});
    vec![
        json!({"op": "advance_clock", "ms": ms}),
        json!({"op": "action", "actionId": "ops.open", "idempotencyKey": "k1", "actor": member, "input": input, "expect": {"assertReceipt": true}}),
        json!({"op": "action", "actionId": "ops.open", "idempotencyKey": "k1", "actor": member, "input": input, "expect": {"replayed": true}}),
        json!({"op": "action", "actionId": "ops.open", "idempotencyKey": "k2", "actor": guest, "input": {"ids": {"ticket": "t2"}, "input": {"subject": "denied"}}, "expect": {"refusalCode": "action.permission_denied"}}),
        json!({"op": "get_object", "type": "ops.Ticket", "id": "t1", "actor": member, "expect": {"fields": {"subject": subject}}}),
        json!({"op": "get_object", "type": "ops.Ticket", "id": "t1", "actor": guest, "expect": {"refusalCode": "authz.denied"}}),
    ]
}

#[test]
fn confined_runs_compile_inside_the_workspace_and_refuse_escapes() {
    crate::test_support::assert_hegel(4, |tc| {
        let link = tc.draw(gs::from_regex("link[a-z]{3,6}[.]json").fullmatch(true));
        let ms = tc.draw(gs::integers::<u32>().min_value(1).max_value(5000));
        let org = tc.draw(gs::from_regex("org_[a-z]{3,6}").fullmatch(true));
        let parent = TempWorkspace::new("confined")?;
        let ws = parent.path().join("ws");
        parent.write("ws/src/model.ts", V2_TICKET_TS)?;
        parent.write("outside.ts", V2_TICKET_TS)?;
        let member = json!({"userId": "m1", "roles": ["member"]});
        let guest = json!({"userId": "g1", "roles": ["guest"]});
        let ok_doc = json!({"name": "boots", "org": org, "env": "dev", "pack": {"source": "../src/model.ts"}, "steps": ticket_steps(ms, &member, &guest, "hello")});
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
        scratch.write("src/ticket.ts", V2_TICKET_TS)?;
        let compiled_path = scratch.path().join("compiled.json");
        let mut retired_args = crate::authoring::CompileArgs {
            path: scratch.path().to_path_buf(),
            out: Some(compiled_path.clone()),
            ..Default::default()
        };
        retired_args.metadata.pack_json = true;
        let retired = crate::authoring::execute_compile(&retired_args);
        assert!(
            retired.exit_code == 2 && retired.stderr.contains("--pack-json"),
            "{retired:?}"
        );
        let args = crate::authoring::CompileArgs {
            path: scratch.path().to_path_buf(),
            out: Some(compiled_path.clone()),
            ..Default::default()
        };
        let compiled = crate::authoring::execute_compile(&args);
        assert_eq!(compiled.exit_code, 0, "{compiled:?}");
        let artifacts: Value = serde_json::from_str(&std::fs::read_to_string(&compiled_path)?)?;
        let items = artifacts.as_array().ok_or("compiled artifacts array")?;
        assert!(items.iter().any(
            |item| item.get("artifactId").and_then(Value::as_str) == Some("ops.Ticket.entity")
        ));
        for item in items {
            assert_eq!(
                (
                    item.pointer("/scope/orgId").and_then(Value::as_str),
                    item.pointer("/scope/environmentId").and_then(Value::as_str),
                ),
                (Some(org.as_str()), Some(env.as_str()))
            );
        }
        let foreign_org = format!("{org}_other");
        let wrong_scope = scratch.write(
            "wrong-scope.json",
            &json!({"name": "wrong-scope", "org": foreign_org, "env": env, "pack": {"artifacts": compiled_path.to_string_lossy()}, "steps": [{"op": "advance_clock", "ms": ms}]}).to_string(),
        )?;
        let foreign = execute_test(&args_for(vec![wrong_scope]));
        assert_eq!(foreign.exit_code, 1, "{foreign:?}");
        assert!(
            serde_json::from_str::<Value>(&foreign.stdout)?
                .pointer("/scenarios/0/startupError")
                .and_then(Value::as_str)
                .is_some_and(|err| err.contains("defs.refused")),
            "{foreign:?}"
        );
        let bundle_path = scratch.path().join("bundle.json");
        let bundle = json!({
            "artifacts": artifacts,
            "questions": [{"file":"src/ticket.ts","payload":{"name":"ops.broken_standalone","objectSet":{"kind":"object_type","objectType":"ops.Ticket"},"aggregate":{"kind":"metric","metric":"ops.nonexistent_metric"},"window":{"basis":"effective","from":"2026-01-01T00:00:00Z","to":"2027-01-01T00:00:00Z","freshness":{"kind":"live","maxAgeMs":86_400_000}}}}]
        });
        std::fs::write(&bundle_path, bundle.to_string())?;
        let reader = json!({"userId": reader_id, "roles": ["member"]});
        let guest = json!({"userId": "g1", "roles": ["guest"]});
        for (name, steps, exit) in [
            (
                "unreferenced",
                ticket_steps(ms, &reader, &guest, "hello"),
                0,
            ),
            (
                "referenced",
                vec![
                    json!({"op": "question", "question": "ops.broken_standalone", "actor": reader, "expect": {"ok": true}}),
                ],
                1,
            ),
            (
                "referenced-refused",
                vec![
                    json!({"op": "question", "question": "ops.broken_standalone", "actor": reader, "expect": {"refusalCode": "request.invalid"}}),
                ],
                0,
            ),
        ] {
            let p = scratch.write(&format!("{name}.json"), &json!({"name": name, "org": org, "env": env, "pack": {"artifacts": bundle_path.to_string_lossy()}, "steps": steps}).to_string())?;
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
fn snapshot_text_invariant_meters_declared_bytes_and_still_refuses_invalid_values()
-> Result<(), Box<dyn Error>> {
    let workspace = TempWorkspace::new("snapshot-text")?;
    let source = workspace.write(
        "meter.ts",
        include_str!("../../tests/fixtures/v2/snapshot_text.ts"),
    )?;
    let record = |key: &str, id: &str, code: &str, label: &str, expect: Value| {
        json!({
            "op": "action", "actionId": "meter.record",
            "actor": { "userId": "one", "roles": ["clerk"] },
            "idempotencyKey": key,
            "input": { "ids": { "entry": key }, "input": { "id": id, "code": code, "label": label } },
            "expect": expect,
        })
    };
    let allowed = json!({"assertReceipt": true});
    let violates_invariant = json!({"refusalCode": "meter.cost.clean"});
    let too_long = json!({"refusalCode": "action.invalid_input"});
    let edge = "é".repeat(32);
    let label = "é".repeat(64);
    let first = record(
        "first",
        "base-cost",
        "base-cost",
        "Default cost",
        allowed.clone(),
    );
    let scenario = json!({
        "name": "typed snapshot limits", "org": "org_demo", "env": "dev",
        "steps": [
            first,
            record("second", &edge, "other", &label, violates_invariant.clone()),
            record("second", &edge, &edge, " trailing ", violates_invariant),
            record("second", &format!("{edge}x"), &edge, &label, too_long.clone()),
            record("second", &edge, &edge, &format!("{label}x"), too_long),
            record("second", &edge, &edge, &label, allowed),
            first
        ]
    });
    let path = workspace.write("text.scenario.json", &scenario.to_string())?;
    let mut args = args_for(vec![path]);
    args.pack.source = Some(source);
    args.pack.foundation.foundation = true;
    let run = execute_test(&args);
    assert_eq!(run.exit_code, 0, "{run:?}");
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

#[test]
fn quantity_journal_runs_typed_sum_view_replay_refusal_and_post() -> Result<(), Box<dyn Error>> {
    use norn_api::{
        LocalActor,
        actions::{ActionAnswer, ActionCallOutcome as Outcome, ActionQuery},
        scope::ScopeQuery,
    };

    let ws = TempWorkspace::new("quantity-journal")?;
    let source = crate::test_support::quantity_journal();
    let pack = super::pack::PackInput::Source(ws.write("book.ts", &source)?);
    let base = [PathBuf::from("foundation")];
    let cell = super::boot_local_cell("org_demo", "dev", None, None, &base, Some(&pack))
        .map_err(|err| format!("{:?}", err.into_output()))?;
    let (org, env) = (Some("org_demo".to_owned()), Some("dev".to_owned()));
    let scope = ScopeQuery {
        org_id: org.clone(),
        environment_id: env.clone(),
    };
    let action_scope = ActionQuery {
        org_id: org,
        environment_id: env,
        version: None,
    };
    let writer = LocalActor::new("clerk", vec!["writer".to_owned()]);
    let call = |action: &str, key: &str, id: &str, input: Value| {
        let body = json!({"idempotencyKey": key, "ids": {"voucher": id}, "input": input});
        cell.call_action(&action_scope, Some(&writer), action, &body.to_string())
    };
    let create = |key, id, amount| call("book.create", key, id, json!({"amount": amount}));
    let post = |key, id| call("book.post", key, id, json!({}));
    let outcome = |res: Result<ActionAnswer, _>| -> Result<Outcome, String> {
        match res.map_err(|e| super::format_refusal(&e))? {
            ActionAnswer::Receipt(receipt) => Ok(receipt.outcome),
            ActionAnswer::Pending(pending) => Err(format!("unexpected pending: {pending}")),
        }
    };
    let pending = || -> Result<Value, Box<dyn Error>> {
        let view = cell
            .query_view(&scope, Some(&writer), "book.pending", None)
            .map_err(|e| super::format_refusal(&e))?;
        Ok(serde_json::to_value(view.rows)?)
    };
    assert_eq!(outcome(create("c1", "v1", "0.01"))?, Outcome::Committed);
    assert_eq!(outcome(create("c2", "v2", "0.02"))?, Outcome::Committed);
    assert_eq!(pending()?, json!([{"posted": false, "rows": "0.03"}]));
    assert_eq!(outcome(create("c1", "v1", "0.01"))?, Outcome::Replayed);
    let bad = create("bad", "v3", "0.04").err().ok_or("bad")?;
    assert_eq!(bad.code, "action.invalid_input");
    assert_eq!(outcome(post("p1", "v1"))?, Outcome::Committed);
    let dup = post("p2", "v1").err().ok_or("dup")?;
    assert_eq!(dup.code, "book.already_posted");
    let voucher = cell
        .get_object(&scope, Some(&writer), "book.Voucher", "v1")
        .map_err(|e| super::format_refusal(&e))?;
    let values = voucher.values.as_ref().ok_or("voucher values")?;
    let mass = norn_ir::RuntimeValue::Number(norn_ir::Decimal::parse("0.01")?);
    let posted = norn_ir::RuntimeValue::Bool(true);
    let (debit, credit) = (values.get("debit"), values.get("credit"));
    assert_eq!(
        (voucher.version, debit, credit, values.get("posted")),
        (Some(2), Some(&mass), Some(&mass), Some(&posted))
    );
    assert_eq!(pending()?, json!([{"posted": false, "rows": "0.02"}]));
    Ok(())
}
