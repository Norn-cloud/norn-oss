mod reuse;

use crate::test_support::TempWorkspace;
use norn_testkit::hegel::generators as gs;
use std::error::Error;
use std::path::{Path, PathBuf};

use norn_api::{local_cell::LocalActor, principal::AttrValue};
use serde_json::{Value, json};

use super::pack::PackInput;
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
fn resolution_policies_settle_or_send_to_review() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let models = root.join("../norn-authoring/tests/fixtures/v2/dx");
    for name in ["resolve", "resolve_currency"] {
        let scenario = format!("tests/fixtures/v2/{name}.scenario.json");
        let mut args = args_for(vec![root.join(scenario)]);
        args.pack.source = Some(models.join(format!("{name}.ts")));
        args.pack.foundation.foundation = true;
        let run = execute_test(&args);
        assert_eq!(run.exit_code, 0, "{name}: {run:?}");
    }
}

#[test]
fn a_resolution_keeps_the_markings_of_its_candidates_and_cases() -> Result<(), Box<dyn Error>> {
    let scenario =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/v2/resolve.scenario.json");
    let source = include_str!("../../../norn-authoring/tests/fixtures/v2/dx/resolve.ts");
    let access = r#"roles: ["clerk"]"#;
    let reveal = r#"roles: ["clerk"], reveal: { clerk: ["ledger.secret"] }"#;
    for (property, ty, disputed) in [
        ("bank_amount", "amount", true),
        ("settled", "T.bool()", false),
    ] {
        let open = format!("    {property}: {ty},");
        assert!(source.contains(&open) && source.contains(access));
        let marked = format!(r#"    {property}: T.protected("ledger.secret", {ty}),"#);
        let ws = TempWorkspace::new(property)?;
        let model = source.replace(&open, &marked).replace(access, reveal);
        let mut args = args_for(vec![scenario.clone()]);
        args.pack.source = Some(ws.write("model.ts", &model)?);
        args.pack.foundation.foundation = true;
        let run = execute_test(&args);
        assert_eq!(run.exit_code, 1, "{property}: {run:?}");
        for (field, flows) in [
            ("paid", true),
            ("paid_source", true),
            ("paid_outcome", true),
            ("paid_reason", true),
            ("disputed", disputed),
        ] {
            let flow = format!("ledger.settle_paid.write.payment.{field}: marked");
            let found = run.stdout.contains(&flow);
            assert_eq!(found, flows, "{property} {field}: {run:?}");
        }
        let refused = run.stdout.contains("v2.ifc.flow");
        assert!(refused, "{property}: {run:?}");
    }
    Ok(())
}

fn installed_policy(name: &str, rules: &[Value]) -> String {
    json!([{
        "irVersion": "0.1", "artifactId": format!("floor.{name}.policy"), "kind": "policy",
        "namespace": "floor", "name": name, "version": "1.0.0", "lifecycle": "active",
        "scope": {"orgId": "org_demo", "environmentId": "dev"}, "provenance": {"source": "system"},
        "dependencies": [{"artifactId": "floor.Expense.entity", "kind": "entity", "version": "1.0.0", "required": true}],
        "payload": {"accessVersion": "0.1", "policyId": format!("floor.{name}"), "rules": rules}
    }])
    .to_string()
}

fn slice_policy() -> String {
    let own = |name: &str| json!({"resource": {"name": name, "op": "eq", "value": {"principalAttribute": name}}});
    let slice = |role: &str, conditions: &[Value]| {
        let mut all_of = vec![json!({"role": {"anyOf": [role]}})];
        all_of.extend_from_slice(conditions);
        json!({"ruleId": role, "actions": ["norn.read.slice"], "resourceType": "floor.Expense",
            "scope": {"dimensions": ["org", "environment"]}, "allOf": all_of})
    };
    installed_policy(
        "slices",
        &[
            slice("teller", &[own("company"), own("branch")]),
            slice("clerk", &[]),
        ],
    )
}

fn approval(
    roles: &[&str],
    attributes: &Value,
    record: &str,
    (key, preflight): (&str, bool),
    expect: &Value,
) -> Value {
    json!({"op":"action","actionId":"floor.approve","preflight":preflight,"idempotencyKey":key,
        "actor":{"userId":"probe","roles":roles,"attributes":attributes},
        "input":{"ids":{"expense":record},"input":{}},"expect":expect})
}

fn approval_probes(
    records: &[(&str, &str, &str)],
    (company, branch): (Option<&str>, Option<&str>),
    attributes: &serde_json::Map<String, Value>,
) -> Vec<Value> {
    let attributes = json!(attributes);
    let (admitted, missing, denied) = (
        json!({"ok":true}),
        json!({"refusalCode":"action.target_not_found"}),
        json!({"refusalCode":"action.permission_denied"}),
    );
    let mut steps = Vec::new();
    for &(id, of, at) in records.iter().chain([&("e-absent", "", "")]) {
        let granted = if of == "north" { &admitted } else { &denied };
        let own = company == Some(of) && branch == Some(at);
        let (manages, reads) = if own {
            (&admitted, granted)
        } else {
            (&missing, &missing)
        };
        let every = if of.is_empty() { &missing } else { granted };
        for (roles, expect) in [
            (&["manager"][..], manages),
            (&["courier"], manages),
            (&["approver"], &missing),
            (&["approver", "cashier"], reads),
            (&["approver", "teller"], reads),
            (&["approver", "clerk"], every),
            (&["auditor"], &denied),
        ] {
            let key = format!("probe-{company:?}-{branch:?}-{id}-{}", roles.join("+"));
            for preflight in [true, false] {
                if preflight || expect != &admitted {
                    steps.push(approval(roles, &attributes, id, (&key, preflight), expect));
                }
            }
        }
    }
    steps
}

fn approval_retries() -> Vec<Value> {
    let west = json!({"company":"north","branch":"west"});
    [
        (
            &["approver", "cashier"][..],
            json!({"assertReceipt":true,"replayed":false}),
        ),
        (
            &["approver"],
            json!({"refusalCode":"action.target_not_found"}),
        ),
        (&["approver", "cashier"], json!({"replayed":true})),
    ]
    .iter()
    .map(|(roles, expect)| approval(roles, &west, "e-nw", ("retry", false), expect))
    .collect()
}

#[test]
fn scoped_access_admits_exactly_the_callers_company_and_branch() -> Result<(), Box<dyn Error>> {
    let ws = TempWorkspace::new("scoped-access")?;
    ws.write(
        "scoped.ts",
        include_str!("../../tests/fixtures/v2/scoped.ts"),
    )?;
    let mut doc: Value =
        serde_json::from_str(include_str!("../../tests/fixtures/v2/scoped.scenario.json"))?;
    let records = [
        ("e-ne", "north", "east"),
        ("e-nw", "north", "west"),
        ("e-se", "south", "east"),
        ("e-sw", "south", "west"),
        ("e-c1", "north", "east"),
        ("e-m1", "north", "east"),
    ];
    ws.write("slices.artifacts.json", &slice_policy())?;
    let steps = doc["steps"].as_array_mut().ok_or("steps")?;
    steps.push(json!({"op":"apply","artifacts":"slices.artifacts.json",
        "actor":{"userId":"o1","roles":["owner"]},"expect":{"ok":true}}));
    for company in [Some("north"), Some("south"), None] {
        for branch in [Some("east"), Some("west"), None] {
            let attributes: serde_json::Map<String, Value> =
                [("company", company), ("branch", branch)]
                    .into_iter()
                    .filter_map(|(name, value)| Some((name.to_owned(), json!(value?))))
                    .collect();
            let actor = json!({"userId":"probe","roles":["manager"],"attributes":attributes});
            let in_scope =
                |record: &(&str, &str, &str)| company == Some(record.1) && branch == Some(record.2);
            for record in &records {
                let expect = if in_scope(record) {
                    json!({"fields":{"company":record.1,"branch":record.2}})
                } else {
                    json!({"ok":false,"refusalCode":"object.not_found"})
                };
                steps.push(
                    json!({"op":"get_object","type":"floor.Expense","id":record.0,
                    "actor":actor,"expect":expect}),
                );
            }
            steps.extend(approval_probes(&records, (company, branch), &attributes));
            let admitted = records.iter().filter(|record| in_scope(record)).count();
            steps.push(
                json!({"op":"list_objects","type":"floor.Expense","actor":actor,
                "expect":{"count":admitted}}),
            );
        }
    }
    for (id, free) in [("e-se", false), ("e-ne", false), ("e-free", true)] {
        for (role, company, expect) in [
            (
                "manager",
                "north",
                if free {
                    json!({"ok":true})
                } else {
                    json!({"refusalCode":"action.id_unavailable"})
                },
            ),
            (
                "manager",
                "south",
                json!({"refusalCode":"action.permission_denied"}),
            ),
            (
                "auditor",
                "north",
                json!({"refusalCode":"action.permission_denied"}),
            ),
        ] {
            for preflight in [true, false] {
                if !preflight && expect.get("ok").is_some() {
                    continue;
                }
                steps.push(
                    json!({"op":"action","actionId":"floor.file","preflight":preflight,
                    "idempotencyKey":format!("reuse-{id}-{role}-{company}"),
                    "actor":{"userId":"probe","roles":[role],"attributes":{"company":"north","branch":"east"}},
                    "input":{"ids":{"expense":id},"input":{"company":company,"branch":"east"}},"expect":expect}),
                );
            }
        }
    }
    for (role, id, preflight, expect) in [
        ("owner", "p1", true, "action.id_unavailable"),
        ("owner", "p1", false, "action.id_unavailable"),
        ("auditor", "p1", true, "action.permission_denied"),
        ("auditor", "p-free", true, "action.permission_denied"),
    ] {
        steps.push(
            json!({"op":"action","actionId":"floor.open","preflight":preflight,
            "idempotencyKey":format!("open-{id}-{role}"),
            "actor":{"userId":"probe","roles":[role]},
            "input":{"ids":{"period":id},"input":{}},"expect":{"refusalCode":expect}}),
        );
    }
    steps.extend(approval_retries());
    let path = ws.write("scoped.scenario.json", &doc.to_string())?;
    let mut args = args_for(vec![path]);
    args.pack.foundation.foundation = true;
    let run = execute_test(&args);
    assert_eq!(run.exit_code, 0, "{run:?}");
    Ok(())
}

#[test]
fn a_snapshot_returns_only_what_the_caller_can_read() -> Result<(), Box<dyn Error>> {
    let ws = TempWorkspace::new("snapshot-reads")?;
    let source = include_str!("../../tests/fixtures/v2/scoped.ts");
    let base = ["foundation".into(), ws.write("scoped.ts", source)?];
    let slices = PackInput::Artifacts(ws.write("slices.artifacts.json", &slice_policy())?);
    let cell = super::boot_local_cell("org_demo", "dev", None, None, &base, Some(&slices))
        .map_err(|failure| format!("{:?}", failure.into_output()))?;
    let call = |roles: &[&str], path: &str, body: &Value| -> Result<Value, Box<dyn Error>> {
        let roles = roles.iter().map(|role| (*role).to_owned()).collect();
        let actor = LocalActor::new("probe", roles).attested().with_attributes(
            [("company", "north"), ("branch", "east")]
                .map(|(name, value)| (name.to_owned(), AttrValue::String(value.to_owned())))
                .into(),
        );
        let request = norn_api::HttpRequest {
            method: "POST".to_owned(),
            path: format!("/v2/actions/floor.{path}"),
            query: "orgId=org_demo&environmentId=dev".to_owned(),
            headers: std::collections::BTreeMap::new(),
            body: body.to_string(),
        };
        let response = cell.dispatch(&request, Some(&actor));
        assert_eq!(response.status, 200, "{path}: {}", response.body);
        Ok(serde_json::from_str(&response.body)?)
    };
    let filed = json!({"ids":{"expense":"e1"},"input":{"company":"north","branch":"east"},"idempotencyKey":"file"});
    call(&["manager"], "file", &filed)?;
    let approve = json!({"ids":{"expense":"e1"},"input":{},"idempotencyKey":"approve"});
    for roles in [&["manager"][..], &["approver", "cashier"]] {
        let full = call(roles, "approve/snapshot", &approve)?;
        assert_eq!(full.pointer("/rows/0/values/branch"), Some(&json!("east")));
        assert_eq!(full.get("unpredictable"), None);
    }
    for roles in [
        &["approver", "teller"][..],
        &["approver", "clerk"],
        &["courier"],
    ] {
        let partial = call(roles, "approve/snapshot", &approve)?;
        assert_eq!(partial.get("rows"), Some(&json!([])), "{roles:?}");
        assert_eq!(partial.get("unpredictable"), Some(&json!(true)));
    }
    Ok(())
}

#[test]
fn an_installed_policy_cannot_widen_a_scoped_role() -> Result<(), Box<dyn Error>> {
    let ws = TempWorkspace::new("scoped-overlap")?;
    ws.write(
        "scoped.ts",
        include_str!("../../tests/fixtures/v2/scoped.ts"),
    )?;
    let owner = json!({"userId": "o1", "roles": ["owner"]});
    let mut steps = Vec::new();
    for (role, expect) in [
        ("inspector", json!({"ok": true})),
        (
            "manager",
            json!({"ok": false, "refusalCode": "defs.refused"}),
        ),
    ] {
        let rule = json!({
            "ruleId": "read_all", "actions": ["norn.read"], "resourceType": "floor.Expense",
            "scope": {"dimensions": ["org", "environment"]}, "allOf": [{"role": {"anyOf": [role]}}]
        });
        let name = format!("{role}.artifacts.json");
        ws.write(&name, &installed_policy("wide", &[rule]))?;
        steps.push(json!({"op": "plan", "artifacts": name, "actor": owner, "expect": expect}));
    }
    let path = ws.write(
        "overlap.scenario.json",
        &json!({"name": "overlap", "org": "org_demo", "env": "dev", "pack": {"source": "scoped.ts"}, "steps": steps}).to_string(),
    )?;
    let mut args = args_for(vec![path]);
    args.pack.foundation.foundation = true;
    let run = execute_test(&args);
    assert_eq!(run.exit_code, 0, "{run:?}");
    Ok(())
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
fn a_repeat_returns_the_recorded_result_only_while_its_authority_holds()
-> Result<(), Box<dyn Error>> {
    let declared = crate::test_support::authorized_visit()?;
    let undeclared = declared.replace("\n  authority: \"auth\",\n", "\n");
    assert_ne!(declared, undeclared);
    let ended = json!({"refusalCode":"action.recorded_access_ended"});
    for (source, after) in [(declared, ended), (undeclared, json!({"replayed":true}))] {
        let ws = TempWorkspace::new("ended-authority")?;
        ws.write("survey.ts", &source)?;
        let action = |id: &str, key: &str, user: &str, ids: Value, input: Value, expect: Value| {
            json!({"op":"action","actionId":format!("survey.{id}"),"idempotencyKey":key,
                "actor":{"userId":user,"roles":["owner"]},
                "input":{"ids":ids,"input":input},"expect":expect})
        };
        let open = |key: &str, user: &str, visit: &str, expect: Value| {
            action(
                "open_visit",
                key,
                user,
                json!({"site":"north","auth":"one","visit":visit}),
                json!({"visit_ref":visit}),
                expect,
            )
        };
        let doc = json!({
            "name":"ended authority","org":"org_demo","env":"dev",
            "pack":{"source":"survey.ts"},"basePacks":["foundation"],
            "steps":[
                action("register_site", "site", "admin", json!({"site":"north"}), json!({"code":"north","label":"North","company":"one"}), json!({"assertReceipt":true})),
                action("grant_authority", "grant", "admin", json!({"auth":"one"}), json!({"principal":"lead","site":"north","company":"one"}), json!({"assertReceipt":true})),
                open("first", "lead", "v", json!({"assertReceipt":true})),
                open("first", "lead", "v", json!({"replayed":true})),
                open("first", "other", "v", json!({"refusalCode":"action.idempotency_conflict"})),
                action("suspend_authority", "suspend", "admin", json!({"auth":"one"}), json!({}), json!({"assertReceipt":true})),
                open("first", "lead", "v", after),
                open("first", "other", "v", json!({"refusalCode":"action.idempotency_conflict"})),
                open("second", "lead", "w", json!({"refusalCode":"survey.invalid"})),
                {"op":"get_object","type":"survey.Visit","id":"v","actor":{"userId":"lead","roles":["owner"]},"expect":{"version":1,"fields":{"status":"open"}}}
            ]
        });
        let path = ws.write("ended.json", &doc.to_string())?;
        let run = execute_test(&args_for(vec![path]));
        assert_eq!(run.exit_code, 0, "{run:?}");
    }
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
