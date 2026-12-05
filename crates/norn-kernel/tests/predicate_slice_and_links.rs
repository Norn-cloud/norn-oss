#![allow(
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used,
    reason = "integration test fixtures and assertions"
)]

use crate::support::{
    Cell, HookCell, add_link, array_schema, closed_schema, commit_links, demo_scope, fact_value,
    fk, j, jv, main_turn, new_cell, put_commit, rec, scalar_schema,
};
use norn_ir::{ActionRoot, ActionRuleRef, DecisionOutput, LinkChangeOp, ObjectTypeDef, RuleRoot};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial, ActionOutcome,
    ActionReadAuthzRequest, ActionReadTypeAuthzRequest, ActionRefusal, CellHost, DecisionBinding,
    DecisionRefusal, EnvelopeKind, EnvelopeLimits, FactEvent, FactState, FactVersion, LinkKey,
    Prepared, SynchronousRule, TurnEnvelopeLimits, TurnEnvelopeMeter, TypeCatalog, commit_action,
    commit_action_with_meter, commit_decision, commit_decision_with_meter, decision_cell_commit,
    decision_cell_commit_with_host, decision_cell_commit_with_host_and_meter, load_partition_slice,
    load_slice, prepare_action_intent, prepare_decision, prepare_decision_with_limits,
    prepare_decision_with_source_owned_targets,
};
use norn_testkit::expect_test::expect;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;

const AGENT: &str = "schedule.Agent";
const PLAN: &str = "schedule.Plan";
const ITEM: &str = "schedule.Commitment";
const INVALID: &str = "decision.invalid_output";
const HIDDEN: &str = "action.target_not_found";
const ABSENT: FactVersion = FactVersion::ABSENT;
const DOCUMENT: &str = "doc.Node";
const START: &str = "2026-11-23T00:00:00Z";
const END: &str = "2026-11-24T00:00:00Z";

fn types() -> Vec<ObjectTypeDef> {
    j(r#"[
        {"name":"schedule.Agent","properties":[{"id":"agent_id","type":{"kind":"text"}}]},
        {"name":"schedule.Plan","properties":[{"id":"plan_id","type":{"kind":"text"}},
            {"id":"status","type":{"kind":"enum","values":[{"value":"draft"},{"value":"committed"}]},"default":"draft"}],
         "lifecycles":[{"property":"status","initial":["draft"],"terminal":["committed"],
            "transitions":[{"id":"commit_plan","from":["draft"],"to":"committed"}]}]},
        {"name":"schedule.Commitment","properties":[
            {"id":"commitment_id","type":{"kind":"text"}},{"id":"agent_id","type":{"kind":"text"}},
            {"id":"starts_at","type":{"kind":"timestamp","timezone":"utc"}},
            {"id":"ends_at","type":{"kind":"timestamp","timezone":"utc"}},
            {"id":"start_min","type":{"kind":"integer"}},{"id":"end_min","type":{"kind":"integer"}},
            {"id":"hours","type":{"kind":"decimal","scale":2,"additivity":{"kind":"additive"}}}],
         "links":[{"id":"for_agent","target":"schedule.Agent","cardinality":{"to":"one","from":"many"}},
                  {"id":"for_plan","target":"schedule.Plan","cardinality":{"to":"one","from":"many"}}]}
    ]"#)
}

fn plan_input(slots: bool) -> Value {
    let mut fields = vec![
        ("plan_id", "string"),
        ("agent_id", "string"),
        ("window_start", "string"),
        ("window_end", "string"),
    ];
    if slots {
        fields.extend([
            ("slot_start", "string"),
            ("slot_end", "string"),
            ("slot_start_min", "integer"),
            ("slot_end_min", "integer"),
        ]);
    }
    scalar_schema(&fields)
}

fn rule(
    facts: &str,
    links: &str,
    ops: &[&str],
    roles: &[&str],
    all_agents: bool,
) -> SynchronousRule {
    let agent = scalar_schema(&[("agent_id", "string")]);
    let item = scalar_schema(&[
        ("commitment_id", "string"),
        ("agent_id", "string"),
        ("starts_at", "string"),
        ("ends_at", "string"),
        ("start_min", "integer"),
        ("end_min", "integer"),
        ("hours", "number"),
    ]);
    let mut properties = json!({"agent":agent,"existing":array_schema(item.clone())});
    let mut required = vec!["agent", "existing"];
    if all_agents {
        properties["all_agents"] = array_schema(agent);
        required.push("all_agents");
    }
    let input = closed_schema(
        json!({
            "slice":closed_schema(properties,&required),
            "event":closed_schema(json!({"input":plan_input(true),"actor":{"type":"string"},"operationId":{"type":"string"}}), &["input","actor","operationId"])
        }),
        &["slice", "event"],
    );
    let facts_schema = closed_schema(
        json!({
            "op":{"type":"string","enum":["create"]},"objectType":{"type":"string","enum":[ITEM]},
            "key":{"type":"string"},"values":item
        }),
        &["op", "objectType", "key", "values"],
    );
    let allowed_targets = if all_agents {
        &[AGENT][..]
    } else {
        &[AGENT, PLAN][..]
    };
    let links_schema = closed_schema(
        json!({
            "op":{"type":"string","enum":ops},"sourceType":{"type":"string","enum":[ITEM]},
            "sourceKey":{"type":"string"},"link":{"type":"string","enum":roles},
            "targetType":{"type":"string","enum":allowed_targets},"targetKey":{"type":"string"}
        }),
        &[
            "op",
            "sourceType",
            "sourceKey",
            "link",
            "targetType",
            "targetKey",
        ],
    );
    let empty = closed_schema(json!({}), &[]);
    let output = closed_schema(
        json!({"facts":array_schema(facts_schema),"links":array_schema(links_schema),
         "commands":array_schema(empty.clone()),"timers":array_schema(empty)}),
        &["facts", "links", "commands", "timers"],
    );
    let fields = ["facts", "links", "commands", "timers"]
        .map(|name| json!({"id":name,"name":name,"field":name}));
    let root: RuleRoot = jv(json!({
        "ruleId":"schedule.batch_commitments","ruleVersion":"2.0","contract":"decide",
        "scopeRequired":["orgId","environmentId"],"inputSchema":input,"outputSchema":output,
        "graph":{"contentType":"application/vnd.gorules.decision","nodes":[
            {"id":"in","name":"input","type":"inputNode"},
            {"id":"decision","name":"decision","type":"decisionTableNode","content":{
                "hitPolicy":"first","inputs":[{"id":"condition","name":"condition","type":"expression"}],
                "outputs":fields,"rules":[{"_id":"row_0","condition":"","facts":facts,"links":links,"commands":"[]","timers":"[]"}]}},
            {"id":"out","name":"output","type":"outputNode"}],
            "edges":[{"id":"edge_0","sourceId":"in","targetId":"decision","type":"edge"},
                     {"id":"edge_1","sourceId":"decision","targetId":"out","type":"edge"}]}
    }));
    SynchronousRule::admit(
        ActionRuleRef {
            artifact_id: "schedule.batch_commitments.rule".into(),
            version: "1.0.0".into(),
        },
        &root,
        &BTreeMap::new(),
        DecisionBinding {
            profile_id: "norn.limits/1".into(),
            environment_hash: "env-test".into(),
        },
    )
    .unwrap()
}

fn link_expr(op: &str, source: &str, role: &str, ty: &str, target: &str) -> String {
    format!(
        "{{op: '{op}', sourceType: '{ITEM}', sourceKey: {source}, link: '{role}', targetType: '{ty}', targetKey: {target}}}"
    )
}

fn batch(count: usize, two_roles: bool) -> (String, String) {
    let tags = (1..=count)
        .map(|i| format!("'{i:02}'"))
        .collect::<Vec<_>>()
        .join(", ");
    let facts = format!(
        "map([{tags}], {{op: 'create', objectType: '{ITEM}', key: 'C-batch-' + #, values: {{commitment_id: 'C-batch-' + #, agent_id: event.input.agent_id, starts_at: '2026-11-23T11:' + # + ':00Z', ends_at: '2026-11-23T11:' + # + ':30Z', start_min: 660, end_min: 690, hours: 0.50}}}})"
    );
    let map = |role, ty, target| {
        format!(
            "map([{tags}], {})",
            link_expr("add", "'C-batch-' + #", role, ty, target)
        )
    };
    let agent = map("for_agent", AGENT, "event.input.agent_id");
    let links = if two_roles {
        format!(
            "flatten([{agent}, {}])",
            map("for_plan", PLAN, "event.input.plan_id")
        )
    } else {
        agent
    };
    (facts, links)
}

fn batch_rule(count: usize, two_roles: bool) -> SynchronousRule {
    let (facts, links) = batch(count, two_roles);
    let roles = if two_roles {
        &["for_agent", "for_plan"][..]
    } else {
        &["for_agent"][..]
    };
    rule(&facts, &links, &["add"], roles, false)
}

fn window() -> Value {
    json!({"property":"starts_at","start":"window_start","end":"window_end","startInclusive":true,"endInclusive":false})
}

fn action(max: u32, predicate: bool, aggregate: bool) -> ActionRoot {
    let selection = json!({"filter":{"agent_id":"agent_id"},"window":window(),"maxItems":max});
    let empty = closed_schema(json!({}), &[]);
    let mut action = json!({
        "actionId":if predicate {"schedule.plan.commit"} else {"schedule.plan.agg_only"},
        "scopeRequired":["orgId","environmentId"],"idempotent":true,"ledgered":true,
        "inputSchema":plan_input(predicate),"outputSchema":empty,
        "writes":[{"entityKind":PLAN,"change":"modified"}],
        "effectProgram":{"kind":"fire_transition","objectKind":PLAN,"objectIdField":"plan_id",
            "entityArtifactId":"schedule.Plan.entity","entityArtifactVersion":"1.0.0","lifecycle":"status","transition":"commit_plan"}
    });
    let mut guards = Vec::new();
    if predicate {
        action["slice"] = json!([{"name":"agent","objectType":AGENT,"key":{"property":{"from":"input","property":"agent_id"}}},
            {"name":"existing","objectType":ITEM,"key":{"predicate":selection}}]);
        action["synchronousRule"] =
            json!({"artifactId":"schedule.batch_commitments.rule","version":"1.0.0"});
        action["writes"]
            .as_array_mut()
            .unwrap()
            .push(json!({"entityKind":ITEM,"change":"created"}));
        guards.extend([
            "intervals_overlap(timestamp(input.slot_start), timestamp(input.slot_end), timestamp(input.window_start), timestamp(input.window_end))",
            "all(slice.existing, seconds_between(timestamp(#.starts_at), timestamp(#.ends_at)) > 0 and (#.end_min <= input.slot_start_min or #.start_min >= input.slot_end_min))",
        ]);
    }
    if aggregate {
        let mut count = selection;
        count["name"] = json!("existing_count");
        count["objectType"] = json!(ITEM);
        count["aggregate"] = json!({"kind":"count"});
        action["aggregates"] = json!([count]);
        guards.push("aggregates.existing_count >= 0");
    }
    action["preconditions"] = json!(guards);
    jv(action)
}

fn minutes(stamp: &str) -> i64 {
    let (_, clock) = stamp.split_once('T').unwrap();
    let mut parts = clock.split(':');
    let hour: i64 = parts.next().unwrap().parse().unwrap();
    let minute: i64 = parts.next().unwrap().parse().unwrap();
    hour.saturating_mul(60).saturating_add(minute)
}

fn call<'a>(action: &'a ActionRoot, artifact: &'a str, id: &str, input: Value) -> ActionCall<'a> {
    ActionCall {
        action,
        action_artifact_id: artifact,
        action_version: "1.0.0",
        scope: demo_scope(),
        actor: "scheduler:lead".into(),
        approved_intent: None,
        input: rec(input),
        idempotency_key: id.into(),
        object_type: None,
        turn: main_turn(id, 2000),
        trace: None,
    }
}

fn plan_call<'a>(action: &'a ActionRoot, slots: Option<(&str, &str)>) -> ActionCall<'a> {
    let mut input = json!({"plan_id":"P1","agent_id":"A1","window_start":START,"window_end":END});
    let artifact = if let Some((start, end)) = slots {
        input["slot_start"] = json!(start);
        input["slot_end"] = json!(end);
        input["slot_start_min"] = json!(minutes(start));
        input["slot_end_min"] = json!(minutes(end));
        "schedule.plan.commit.action"
    } else {
        "schedule.plan.agg_only.action"
    };
    call(action, artifact, "commit-P1", input)
}

fn standard_call(action: &ActionRoot) -> ActionCall<'_> {
    plan_call(
        action,
        Some(("2026-11-23T11:00:00Z", "2026-11-23T12:00:00Z")),
    )
}

#[derive(Default)]
struct Authority {
    hidden: Option<&'static str>,
    read_only: bool,
}
const ALLOW: Authority = Authority {
    hidden: None,
    read_only: false,
};
impl ActionAuthorizer for Authority {
    fn authorize(&self, request: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        if self.read_only && request.target.key == "C0" {
            return Err(ActionDenial::Forbidden {
                reason: "read-only link source".into(),
            });
        }
        Ok(())
    }
    fn authorize_read(&self, request: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        if self.hidden == Some(request.target.key.as_str()) {
            return Err(ActionDenial::Invisible);
        }
        Ok(())
    }
    fn authorize_read_type(&self, _: &ActionReadTypeAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
}

fn put(cell: &mut Cell, ty: &str, id: &str, values: Value) {
    let key = fk(ty, id);
    let before = cell.load(&key).unwrap();
    cell.commit(put_commit(key, before.version, rec(values)))
        .unwrap();
}

fn put_item(cell: &mut Cell, id: &str, date: &str, start: &str, end: &str, bytes: usize) {
    let start = format!("{date}T{start}:00Z");
    let end = format!("{date}T{end}:00Z");
    let (start_min, end_min) = (minutes(&start), minutes(&end));
    let hours = match end_min.saturating_sub(start_min) {
        30 => 0.5,
        60 => 1.0,
        other => panic!("fixture duration {other}"),
    };
    let mut values = json!({"commitment_id":id,"agent_id":"A1","starts_at":start,"ends_at":end,"start_min":start_min,"end_min":end_min,"hours":hours});
    if bytes != 0 {
        values["note"] = json!("x".repeat(bytes));
    }
    put(cell, ITEM, id, values);
}

fn seeded(types: &[ObjectTypeDef]) -> Cell {
    let mut cell = new_cell().with_types(types.to_vec());
    put(&mut cell, AGENT, "A1", json!({"agent_id":"A1"}));
    put(
        &mut cell,
        PLAN,
        "P1",
        json!({"plan_id":"P1","status":"draft"}),
    );
    put_item(&mut cell, "C0", "2026-11-23", "09:00", "10:00", 0);
    cell
}

fn assert_batch(cell: &Cell, count: usize, roles: &[(&str, &str, &str)], committed: bool) {
    let status = if committed { "committed" } else { "draft" };
    assert_eq!(
        fact_value(cell, &fk(PLAN, "P1"), "status"),
        Some(status.into())
    );
    for i in 1..=count {
        let key = fk(ITEM, &format!("C-batch-{i:02}"));
        assert_eq!(cell.load(&key).unwrap().exists(), committed);
        for &(role, ty, id) in roles {
            assert_eq!(
                cell.load_link(&LinkKey::new(key.clone(), role, fk(ty, id)))
                    .unwrap()
                    .exists(),
                committed
            );
        }
    }
}

#[test]
fn predicate_slice_phantoms_and_combined_link_budget() {
    let types = types();
    let roles = [("for_agent", AGENT, "A1"), ("for_plan", PLAN, "P1")];
    for (count, two_roles) in [(10, true), (18, false)] {
        let rules = [batch_rule(count, two_roles)];
        let catalog = TypeCatalog::new(&types).with_action_rules(&rules);
        let action = action(50, true, true);
        let call = standard_call(&action);
        let mut cell = seeded(&types);
        let result = commit_action(&mut cell, &catalog, &call, &ALLOW);
        if two_roles {
            assert!(matches!(result, Ok(ActionOutcome::Committed { .. })));
            assert_batch(&cell, count, &roles, true);
        } else {
            assert!(matches!(
                result,
                Err(ActionRefusal::Decision(DecisionRefusal::EnvelopeExceeded {
                    kind: EnvelopeKind::Events,
                    limit: 32,
                    actual: 38
                }))
            ));
            assert_eq!(cell.ledger().len(), 3);
            let mut meter = TurnEnvelopeMeter::with_limits(
                EnvelopeLimits {
                    max_events: 64,
                    ..EnvelopeLimits::V1
                },
                TurnEnvelopeLimits {
                    max_events: 64,
                    max_commands: 32,
                    max_timers: 32,
                },
            );
            commit_action_with_meter(&mut cell, &catalog, &call, &ALLOW, &mut meter).unwrap();
            assert_eq!(meter.used().events, 38);
        }
    }
    let rules = [batch_rule(3, false)];
    let catalog = TypeCatalog::new(&types).with_action_rules(&rules);
    let action = action(50, true, false);
    let mut cell = seeded(&types);
    let overlap = plan_call(
        &action,
        Some(("2026-11-23T09:30:00Z", "2026-11-23T10:30:00Z")),
    );
    assert!(matches!(
        commit_action(&mut cell, &catalog, &overlap, &ALLOW),
        Err(ActionRefusal::PreconditionFailed { reason: None, .. })
    ));
    assert_batch(&cell, 1, &roles[..1], false);
    for (date, start, end, stale) in [
        ("2026-11-23", "11:15", "11:45", true),
        ("2026-11-23", "14:00", "15:00", true),
        ("2026-11-23", "00:00", "00:30", true),
        ("2026-11-24", "00:00", "00:30", false),
        ("2026-11-25", "11:15", "11:45", false),
    ] {
        let mut host = HookCell::on_commit_once(seeded(&types), move |cell| {
            put_item(cell, "C-phantom", date, start, end, 0);
        });
        let result = commit_action(&mut host, &catalog, &standard_call(&action), &ALLOW);
        if stale {
            assert_eq!(result.unwrap_err().code(), "action.aggregate_stale_read");
        } else {
            assert!(matches!(result, Ok(ActionOutcome::Committed { .. })));
        }
        assert_batch(&host.cell(), 3, &roles[..1], !stale);
    }
}

#[test]
fn predicates_and_aggregates_conceal_hidden_members_before_limits() {
    let types = types();
    let rules = [batch_rule(1, false)];
    for (predicate, max, ids, bytes, hidden, expected) in [
        (
            true,
            2,
            &["C1", "C2"][..],
            0,
            None,
            "action.slice_unavailable",
        ),
        (true, 1, &["C1"][..], 0, Some("C1"), HIDDEN),
        (
            true,
            50,
            &["C0", "C1", "C2"][..],
            100_000,
            None,
            "action.slice_unavailable",
        ),
        (true, 50, &[][..], 0, Some("C0"), HIDDEN),
        (false, 1, &["C1"][..], 0, Some("C1"), HIDDEN),
        (false, 10, &["C1"][..], 300_000, Some("C1"), HIDDEN),
    ] {
        let catalog = TypeCatalog::new(&types);
        let catalog = if predicate {
            catalog.with_action_rules(&rules)
        } else {
            catalog
        };
        let mut cell = seeded(&types);
        for id in ids {
            put_item(&mut cell, id, "2026-11-23", "08:00", "08:30", bytes);
        }
        let before = cell.load(&fk(PLAN, "P1")).unwrap();
        let ledger = cell.ledger().len();
        let action = action(max, predicate, !predicate);
        let request = if predicate {
            standard_call(&action)
        } else {
            plan_call(&action, None)
        };
        let refusal = commit_action(
            &mut cell,
            &catalog,
            &request,
            &Authority { hidden, ..ALLOW },
        )
        .unwrap_err();
        assert_eq!(refusal.code(), expected);
        if hidden.is_some() {
            assert!(matches!(refusal, ActionRefusal::TargetNotFound));
        }
        assert_eq!(cell.load(&fk(PLAN, "P1")).unwrap(), before);
        assert_eq!(cell.ledger().len(), ledger);
        assert_batch(&cell, 1, &[], false);
    }
    let mut host = HookCell::without_predicates(seeded(&types));
    let catalog = TypeCatalog::new(&types).with_action_rules(&rules);
    assert!(matches!(
        commit_action(
            &mut host,
            &catalog,
            &standard_call(&action(1, true, false)),
            &ALLOW
        ),
        Err(ActionRefusal::TargetNotFound)
    ));
}

#[test]
fn hidden_members_past_the_scan_prefix_still_conceal() {
    let types: Vec<ObjectTypeDef> = j(
        r#"[{"name":"doc.Item","properties":[{"id":"item_id","type":{"kind":"text"}},{"id":"grp","type":{"kind":"text"}}]}]"#,
    );
    let catalog = TypeCatalog::new(&types);
    let mut host = new_cell().with_types(types.clone());
    for id in ["R1", "R2", "R3"] {
        put(&mut host, "doc.Item", id, json!({"item_id":id,"grp":"g"}));
    }
    for aggregate in [false, true] {
        let mut doc = json!({"actionId":if aggregate {"doc.item.agg_check"} else {"doc.item.pred_check"},
            "scopeRequired":["orgId","environmentId"],"idempotent":true,"ledgered":true,
            "inputSchema":scalar_schema(&[("item_id","string"),("grp","string")]),"outputSchema":closed_schema(json!({}),&[]),
            "writes":[{"entityKind":"doc.Item","change":"created"}],
            "effectProgram":{"kind":"upsert_input_object","objectIdField":"item_id","objectKind":"doc.Item",
                "entityArtifactId":"doc.Item.entity","entityArtifactVersion":"1.0.0"}});
        if aggregate {
            doc["aggregates"] = json!([{"name":"cnt","objectType":"doc.Item","filter":{"grp":"grp"},"aggregate":{"kind":"count"},"maxItems":1}]);
            doc["preconditions"] = json!(["aggregates.cnt <= 1"]);
        } else {
            doc["slice"] = json!([{"name":"rows","objectType":"doc.Item","key":{"predicate":{"filter":{"grp":"grp"},"maxItems":1}}}]);
        }
        let artifact = if aggregate {
            "doc.item.agg_check.action"
        } else {
            "doc.item.pred_check.action"
        };
        let action = jv(doc);
        let request = call(&action, artifact, "write", json!({"item_id":"W","grp":"g"}));
        let authority = Authority {
            hidden: Some("R3"),
            ..ALLOW
        };
        assert!(matches!(
            commit_action(&mut host, &catalog, &request, &authority),
            Err(ActionRefusal::TargetNotFound)
        ));
    }
}

#[test]
fn decision_writer_enforces_target_cardinality_and_source_write_permission() {
    let types = types();
    let (facts, _) = batch(2, false);
    for cardinality in [false, true] {
        let mut cell = seeded(&types);
        let mut doc = serde_json::to_value(action(50, true, false)).unwrap();
        let link = |id| link_expr("add", "'C-batch-01'", "for_agent", AGENT, id);
        let links = if cardinality {
            put(&mut cell, AGENT, "A2", json!({"agent_id":"A2"}));
            doc["slice"].as_array_mut().unwrap().push(
                json!({"name":"all_agents","objectType":AGENT,"key":{"predicate":{"maxItems":10}}}),
            );
            format!("[{},{}]", link("'A1'"), link("'A2'"))
        } else {
            format!("[{}]", link("'A-MISSING'"))
        };
        let rules = [rule(&facts, &links, &["add"], &["for_agent"], cardinality)];
        let catalog = TypeCatalog::new(&types).with_action_rules(&rules);
        let refusal =
            commit_action(&mut cell, &catalog, &standard_call(&jv(doc)), &ALLOW).unwrap_err();
        assert_eq!(refusal.code(), INVALID);
        if cardinality {
            assert!(refusal.to_string().contains("cardinality"));
        }
        assert_batch(&cell, 1, &[], false);
    }
    let action = action(50, true, false);
    let call = standard_call(&action);
    let edge = LinkKey::new(fk(ITEM, "C0"), "for_agent", fk(AGENT, "A1"));
    for op in LinkChangeOp::ALL {
        let mut cell = seeded(&types);
        if op == LinkChangeOp::Remove {
            cell.commit(commit_links(vec![add_link(
                edge.clone(),
                ABSENT,
                JsonObject::new(),
            )]))
            .unwrap();
        }
        let before = cell.load_link(&edge).unwrap();
        let ledger = cell.ledger().len();
        let op = op.as_str();
        let links = format!("[{}]", link_expr(op, "'C0'", "for_agent", AGENT, "'A1'"));
        let rules = [rule("[]", &links, &[op], &["for_agent"], false)];
        let catalog = TypeCatalog::new(&types).with_action_rules(&rules);
        let result = commit_action(
            &mut cell,
            &catalog,
            &call,
            &Authority {
                read_only: true,
                ..ALLOW
            },
        );
        assert!(
            matches!(result, Err(ActionRefusal::PermissionDenied { .. })),
            "{op}: {result:?}"
        );
        assert_eq!(cell.load_link(&edge).unwrap(), before);
        assert_eq!(cell.ledger().len(), ledger);
    }
}

fn output(links: &[Value]) -> DecisionOutput {
    jv(json!({"facts":[],"links":links,"commands":[],"timers":[]}))
}

fn change(
    op: &str,
    (ty, source): (&str, &str),
    role: &str,
    (target_type, target): (&str, &str),
) -> Value {
    json!({"op":op,"sourceType":ty,"sourceKey":source,"link":role,"targetType":target_type,"targetKey":target})
}

fn doc_link(role: &str, target: &str, values: Option<Value>) -> Value {
    let mut link = change("add", (DOCUMENT, "N1"), role, (DOCUMENT, target));
    if let Some(values) = values {
        link["values"] = values;
    }
    link
}

#[test]
fn decision_links_charge_materialized_bytes_and_turn_events() {
    let default = "v".repeat(40);
    let types: Vec<ObjectTypeDef> = jv(
        json!([{"name":DOCUMENT,"properties":[{"id":"node_id","type":{"kind":"text"}}],
        "links":[{"id":"rel","target":DOCUMENT,"cardinality":{"to":"many","from":"many"},
        "properties":[{"id":"note","type":{"kind":"text"},"default":default}]}]}]),
    );
    let catalog = TypeCatalog::new(&types);
    let mut cell = new_cell().with_types(types.clone());
    let keys = ["N1", "N2", "N3", "N4"];
    for id in keys {
        put(&mut cell, DOCUMENT, id, json!({"node_id":id}));
    }
    let slice = load_slice(&cell, keys.map(|id| fk(DOCUMENT, id))).unwrap();
    let turn = main_turn("decision", 1000);
    let oversized = output(&[doc_link(
        "rel",
        "N2",
        Some(json!({"note":"x".repeat(40_000)})),
    )]);
    let error = commit_decision(&mut cell, &catalog, &slice, &turn, &oversized).unwrap_err();
    expect!["decision.invalid_output"].assert_eq(error.code());
    assert!(error.to_string().contains("envelope bytes"));
    let omitted = output(&[doc_link("rel", "N2", None)]);
    let explicit = output(&[doc_link("rel", "N2", Some(json!({"note":default})))]);
    let exact = u64::try_from(
        norn_ir::canonical::canonical_json_of(&explicit)
            .unwrap()
            .len(),
    )
    .unwrap();
    for max in [exact.saturating_sub(1), exact] {
        let limits = EnvelopeLimits {
            max_output_bytes: max,
            ..EnvelopeLimits::V1
        };
        let result =
            decision_cell_commit_with_host(&cell, &catalog, &slice, &turn, &omitted, &limits);
        if max == exact {
            assert_eq!(result.unwrap().links.len(), 1);
        } else {
            let error = result.unwrap_err();
            assert_eq!(error.code(), INVALID);
            assert!(error.to_string().contains("envelope bytes"));
        }
    }
    for commit in [false, true] {
        let mut meter = TurnEnvelopeMeter::new(TurnEnvelopeLimits {
            max_events: 2,
            max_commands: 4,
            max_timers: 4,
        });
        let note = |text| commit.then(|| json!({"note":text}));
        let first = output(&[
            doc_link("rel", "N2", note("a")),
            doc_link("rel", "N3", note("b")),
        ]);
        let next = output(&[doc_link("rel", "N4", note("c"))]);
        let later = main_turn("exhausted", 2000);
        let refusal = if commit {
            commit_decision_with_meter(&mut cell, &catalog, &slice, &turn, &first, &mut meter)
                .unwrap();
            assert_eq!(meter.used().events, 2);
            commit_decision_with_meter(&mut cell, &catalog, &slice, &later, &next, &mut meter)
                .unwrap_err()
        } else {
            let prepared = decision_cell_commit_with_host_and_meter(
                &cell, &catalog, &slice, &turn, &first, &mut meter,
            )
            .unwrap();
            assert_eq!(prepared.links.len(), 2);
            assert_eq!(meter.used().events, 2);
            decision_cell_commit_with_host_and_meter(
                &cell, &catalog, &slice, &later, &next, &mut meter,
            )
            .unwrap_err()
        };
        assert!(matches!(
            refusal,
            DecisionRefusal::TurnEnvelopeExceeded {
                kind: EnvelopeKind::Events,
                limit: 2,
                actual: 3
            }
        ));
        assert_eq!(meter.used().events, 2);
    }
}

#[test]
fn decision_links_refuse_untrusted_properties_and_uncaptured_endpoints() {
    let types: Vec<ObjectTypeDef> = j(r#"[
        {"name":"doc.Node","properties":[{"id":"node_id","type":{"kind":"text"}}],"links":[
            {"id":"annotated","target":"doc.Node","cardinality":{"to":"many","from":"many"},"properties":[
                {"id":"role","type":{"kind":"text"}},{"id":"computed_tag","type":{"kind":"text"},"computed":"self.role"}]},
            {"id":"bare","target":"doc.Node","cardinality":{"to":"many","from":"many"}}]},
        {"name":"hier.Base","properties":[{"id":"id","type":{"kind":"text"}}],
            "links":[{"id":"peer","target":"hier.Base","cardinality":{"to":"many","from":"many"}}]},
        {"name":"hier.Sub","extends":"hier.Base","properties":[{"id":"sub_note","type":{"kind":"text"}}]},
        {"name":"hier.OwnedSub","extends":"hier.Base","properties":[{"id":"seq","type":{"kind":"integer"}}]},
        {"name":"hier.Parent","properties":[{"id":"id","type":{"kind":"text"}}],
            "links":[{"id":"children","target":"hier.OwnedSub","cardinality":{"to":"many","from":"one"}},
                {"id":"related","target":"hier.Base","cardinality":{"to":"many","from":"many"}}],
            "ownedCollections":[{"id":"children","childType":"hier.OwnedSub","rowIdProperty":"id","orderingKey":"seq",
                "cascadeOnParentDelete":true,"maxRows":10}]}
    ]"#);
    let catalog = TypeCatalog::new(&types);
    let mut cell = new_cell().with_types(types.clone());
    for id in ["N1", "N2"] {
        put(&mut cell, DOCUMENT, id, json!({"node_id":id}));
    }
    for (ty, id) in [
        ("hier.Base", "B1"),
        ("hier.Base", "B2"),
        ("hier.Parent", "P1"),
    ] {
        put(&mut cell, ty, id, json!({"id":id}));
    }
    let turn = main_turn("invalid-links", 1000);
    let docs = load_slice(&cell, ["N1", "N2"].map(|id| fk(DOCUMENT, id))).unwrap();
    for (role, values) in [
        ("annotated", json!({"role":"owner","sneaky":"injected"})),
        ("annotated", json!({"role":"owner","computed_tag":"forged"})),
        ("bare", json!({"unexpected":1})),
    ] {
        assert_eq!(
            commit_decision(
                &mut cell,
                &catalog,
                &docs,
                &turn,
                &output(&[doc_link(role, "N2", Some(values))])
            )
            .unwrap_err()
            .code(),
            INVALID
        );
    }
    let mut slice = load_slice(&cell, [fk("hier.Base", "B1"), fk("hier.Parent", "P1")]).unwrap();
    slice.insert(
        fk("hier.OwnedSub", "O1"),
        FactState {
            version: FactVersion(1),
            values: Some(rec(json!({"id":"O1","seq":1}))),
        },
    );
    let mut spy = HookCell::new(cell);
    for (op, source, role, target) in [
        ("remove", ("hier.Base", "B1"), "peer", ("hier.Base", "B2")),
        ("remove", ("hier.Sub", "B1"), "peer", ("hier.Base", "B1")),
        ("add", ("hier.Parent", "P1"), "related", ("hier.Base", "O1")),
        (
            "remove",
            ("hier.Parent", "P1"),
            "related",
            ("hier.Base", "O1"),
        ),
        (
            "add",
            ("hier.Parent", "P1"),
            "children",
            ("hier.OwnedSub", "O1"),
        ),
        (
            "remove",
            ("hier.Parent", "P1"),
            "children",
            ("hier.OwnedSub", "O1"),
        ),
    ] {
        let result = commit_decision(
            &mut spy,
            &catalog,
            &slice,
            &turn,
            &output(&[change(op, source, role, target)]),
        );
        assert_eq!(
            result.unwrap_err().code(),
            INVALID,
            "{op} {source:?} {role} {target:?}"
        );
        assert_eq!(spy.link_loads(), 0);
    }
}

#[test]
fn hostless_decision_entry_points_refuse_links_and_host_backed_commit_preserves_them() {
    let types = types();
    let catalog = TypeCatalog::new(&types);
    let cell = seeded(&types);
    let keys = [fk(ITEM, "C0"), fk(AGENT, "A1")];
    let slice = load_slice(&cell, keys.clone()).unwrap();
    let output = output(&[change("add", (ITEM, "C0"), "for_agent", (AGENT, "A1"))]);
    let turn = main_turn("hostless-link-proposal", 1000);
    let limits = &EnvelopeLimits::V1;
    let partition = load_partition_slice(
        &cell,
        &catalog,
        keys,
        &[],
        norn_ir::ResourceLimitProfile::norn_limits_v1().slice,
    )
    .unwrap();
    let refusals = [
        decision_cell_commit::<FactEvent, JsonObject, JsonObject, Infallible>(
            &catalog, &slice, &turn, &output, limits,
        )
        .unwrap_err(),
        prepare_decision::<Infallible>(&catalog, &slice, &turn, &output).unwrap_err(),
        prepare_decision_with_limits::<Infallible>(&catalog, &slice, &turn, &output, limits)
            .unwrap_err(),
        prepare_decision_with_source_owned_targets::<Infallible>(
            &catalog,
            &slice,
            &turn,
            &output,
            &BTreeSet::new(),
        )
        .unwrap_err(),
        partition
            .prepare::<Infallible>(&catalog, &turn, &output, limits)
            .unwrap_err(),
    ];
    for refusal in refusals {
        assert_eq!(refusal.code(), INVALID);
    }
    let commit =
        decision_cell_commit_with_host(&cell, &catalog, &slice, &turn, &output, limits).unwrap();
    assert_eq!(commit.links.len(), 1);
    assert_eq!(commit.links[0].key.link, "for_agent");
}

#[test]
fn approved_intent_binds_predicate_membership() {
    let types = types();
    let rules = [batch_rule(1, false)];
    let catalog = TypeCatalog::new(&types).with_action_rules(&rules);
    let action = action(50, true, false);
    let request = standard_call(&action);
    let mut cell = seeded(&types);
    let Prepared::Commit(granted) =
        prepare_action_intent(&cell, &catalog, &request, &ALLOW).unwrap()
    else {
        panic!("prepared intent")
    };
    put_item(&mut cell, "C9", "2026-11-23", "14:00", "15:00", 0);
    let request = ActionCall {
        approved_intent: Some(granted.digest),
        ..request
    };
    assert_eq!(
        commit_action(&mut cell, &catalog, &request, &ALLOW)
            .unwrap_err()
            .code(),
        "action.approved_intent_changed"
    );
}
