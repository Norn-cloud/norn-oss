use crate::support::{
    Cell, HookCell, add_link, array_schema, assert_hegel, closed_schema, commit_links,
    core_cmp_int, core_dec_ty, core_empty_list, core_int_ty, core_prog, core_text_ty, demo_scope,
    fact_value, fk, j, jv, key, main_turn, new_cell, put_commit, rec, scalar_schema,
};
use norn_ir::{ActionRoot, ActionRuleRef, DecisionOutput, LinkChangeOp, ObjectTypeDef, RuleRoot};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial, ActionOutcome,
    ActionReadAuthzRequest, ActionReadTypeAuthzRequest, ActionRefusal, CellHost, DecisionBinding,
    DecisionRefusal, EnvelopeKind, EnvelopeLimits, FactState, FactVersion, LinkKey,
    SynchronousRule, TurnEnvelopeLimits, TurnEnvelopeMeter, TypeCatalog, commit_action,
    commit_action_with_meter, commit_decision, load_slice,
};
use norn_testkit::hegel::generators as gs;
use serde_json::{Value, json};
use std::collections::BTreeMap;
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
    j(
        r#"[{"name":"schedule.Agent","properties":[{"id":"agent_id","type":{"kind":"text"}}]},{"name":"schedule.Plan","properties":[{"id":"plan_id","type":{"kind":"text"}},{"id":"status","type":{"kind":"enum","values":[{"value":"draft"},{"value":"committed"}]},"default":"draft"}],"lifecycles":[{"property":"status","initial":["draft"],"terminal":["committed"],"transitions":[{"id":"commit_plan","from":["draft"],"to":"committed"}]}]},{"name":"schedule.Commitment","properties":[{"id":"commitment_id","type":{"kind":"text"}},{"id":"agent_id","type":{"kind":"text"}},{"id":"starts_at","type":{"kind":"timestamp","timezone":"utc"}},{"id":"ends_at","type":{"kind":"timestamp","timezone":"utc"}},{"id":"start_min","type":{"kind":"integer"}},{"id":"end_min","type":{"kind":"integer"}},{"id":"hours","type":{"kind":"decimal","scale":2,"additivity":{"kind":"additive"}}}],"links":[{"id":"for_agent","target":"schedule.Agent","cardinality":{"to":"one","from":"many"}},{"id":"for_plan","target":"schedule.Plan","cardinality":{"to":"one","from":"many"}}]}]"#,
    )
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
    facts: &Value,
    links: &Value,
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
        "outputs":fields,"rules":[{"_id":"row_0","facts":facts,"links":links,"commands":core_empty_list(),"timers":core_empty_list()}]}},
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
type LinkRow<'a> = (
    &'a str,
    String,
    &'a str,
    &'a str,
    Option<&'a str>,
    Option<&'a str>,
);

fn links_prog(rows: &[LinkRow<'_>]) -> Value {
    let (text_ty, mut lets, mut reads, mut items) =
        (core_text_ty(), Vec::new(), BTreeMap::new(), Vec::new());
    let link_ty = json!({"kind":"record","members":{"link":text_ty,"op":text_ty,"sourceKey":text_ty,"sourceType":text_ty,"targetKey":text_ty,"targetType":text_ty}});
    let mut push = |ty: Value, op: Value| -> u32 {
        let id = u32::try_from(lets.len()).unwrap();
        lets.push(json!({"id":id,"ty":ty,"op":op}));
        id
    };
    let txt = |v: &str| json!({"kind":"const","value":{"kind":"text","value":v}});
    for (op, src, role, tty, in_prop, lit) in rows {
        let (op_id, src_ty_id, src_id, role_id, target_ty_id) = (
            push(text_ty.clone(), txt(op)),
            push(text_ty.clone(), txt(ITEM)),
            push(text_ty.clone(), txt(src)),
            push(text_ty.clone(), txt(role)),
            push(text_ty.clone(), txt(tty)),
        );
        let target_id = if let Some(prop) = in_prop {
            if let Some(&cached) = reads.get(prop) {
                cached
            } else {
                let id = push(
                    text_ty.clone(),
                    json!({"kind":"read","path":{"alias":"event","hops":["input"],"property":prop}}),
                );
                reads.insert(prop, id);
                id
            }
        } else {
            push(text_ty.clone(), txt(lit.unwrap()))
        };
        items.push(push(
            link_ty.clone(),
            json!({"kind":"record","fields":{"link":role_id,"op":op_id,"sourceKey":src_id,"sourceType":src_ty_id,"targetKey":target_id,"targetType":target_ty_id}}),
        ));
    }
    let out = push(
        json!({"kind":"list","elem":link_ty,"maxLen":items.len().max(1)}),
        json!({"kind":"list","items":items}),
    );
    core_prog(lets, out)
}
fn batch(count: usize, two_roles: bool) -> (Value, Value) {
    let (t, it, d2, mut lets, mut items) = (
        core_text_ty(),
        core_int_ty(),
        core_dec_ty(2),
        Vec::new(),
        Vec::new(),
    );
    let vt = json!({"kind":"record","members":{"agent_id":t,"commitment_id":t,"end_min":it,"ends_at":t,"hours":d2,"start_min":it,"starts_at":t}});
    let ft = json!({"kind":"record","members":{"key":t,"objectType":t,"op":t,"values":vt}});
    let mut push = |ty: Value, op: Value| -> u32 {
        let id = u32::try_from(lets.len()).unwrap();
        lets.push(json!({"id":id,"ty":ty,"op":op}));
        id
    };
    let txt = |v: &str| json!({"kind":"const","value":{"kind":"text","value":v}});
    let (aid, cop, tyc, smin, emin, hrs) = (
        push(
            t.clone(),
            json!({"kind":"read","path":{"alias":"event","hops":["input"],"property":"agent_id"}}),
        ),
        push(t.clone(), txt("create")),
        push(t.clone(), txt(ITEM)),
        push(
            it.clone(),
            json!({"kind":"const","value":{"kind":"int","value":660}}),
        ),
        push(
            it,
            json!({"kind":"const","value":{"kind":"int","value":690}}),
        ),
        push(
            d2,
            json!({"kind":"const","value":{"kind":"decimal","value":"0.50"}}),
        ),
    );
    let mut lrows = Vec::new();
    for i in 1..=count {
        let key = format!("C-batch-{i:02}");
        let (k, sa, ea) = (
            push(t.clone(), txt(&key)),
            push(t.clone(), txt(&format!("2026-11-23T11:{i:02}:00Z"))),
            push(t.clone(), txt(&format!("2026-11-23T11:{i:02}:30Z"))),
        );
        let v = push(
            vt.clone(),
            json!({"kind":"record","fields":{"agent_id":aid,"commitment_id":k,"end_min":emin,"ends_at":ea,"hours":hrs,"start_min":smin,"starts_at":sa}}),
        );
        items.push(push(
            ft.clone(),
            json!({"kind":"record","fields":{"key":k,"objectType":tyc,"op":cop,"values":v}}),
        ));
        lrows.push(("add", key, "for_agent", AGENT, Some("agent_id"), None));
    }
    if two_roles {
        for i in 1..=count {
            lrows.push((
                "add",
                format!("C-batch-{i:02}"),
                "for_plan",
                PLAN,
                Some("plan_id"),
                None,
            ));
        }
    }
    let out = push(
        json!({"kind":"list","elem":ft,"maxLen":items.len().max(1)}),
        json!({"kind":"list","items":items}),
    );
    (core_prog(lets, out), links_prog(&lrows))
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
        "inputSchema":plan_input(predicate),"outputSchema":empty, "writes":[{"entityKind":PLAN,"change":"modified"}],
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
        let (overlap_guard, disjoint_guard) = {
            let it = core_int_ty();
            let ov = core_prog(
                vec![
                    json!({"id":0,"ty":{"kind":"instant"},"op":{"kind":"read","path":{"alias":"input","property":"slot_start"}}}),
                    json!({"id":1,"ty":{"kind":"instant"},"op":{"kind":"read","path":{"alias":"input","property":"slot_end"}}}),
                    json!({"id":2,"ty":{"kind":"instant"},"op":{"kind":"read","path":{"alias":"input","property":"window_start"}}}),
                    json!({"id":3,"ty":{"kind":"instant"},"op":{"kind":"read","path":{"alias":"input","property":"window_end"}}}),
                    json!({"id":4,"ty":{"kind":"bool"},"op":{"kind":"intervals-overlap","aStart":0,"aEnd":1,"bStart":2,"bEnd":3}}),
                ],
                4,
            );
            let elem = json!({"kind":"record","members":{"starts_at":{"kind":"instant"},"ends_at":{"kind":"instant"},"start_min":it,"end_min":it}});
            let dj = core_prog(
                vec![
                    json!({"id":0,"ty":{"kind":"list","elem":elem,"maxLen":256},"op":{"kind":"read","path":{"alias":"slice","property":"existing"}}}),
                    json!({"id":1,"ty":it,"op":{"kind":"read","path":{"alias":"input","property":"slot_start_min"}}}),
                    json!({"id":2,"ty":it,"op":{"kind":"read","path":{"alias":"input","property":"slot_end_min"}}}),
                    json!({"id":3,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":true}}}),
                    json!({"id":4,"ty":{"kind":"bool"},"op":{"kind":"fold","list":0,"init":3,"acc":5,"elem":6,"step":{"lets":[
                        {"id":7,"ty":{"kind":"instant"},"op":{"kind":"field","record":6,"field":"starts_at"}},
                        {"id":8,"ty":{"kind":"instant"},"op":{"kind":"field","record":6,"field":"ends_at"}},
                        {"id":9,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"lt","lhs":7,"rhs":8}},
                        {"id":10,"ty":it,"op":{"kind":"field","record":6,"field":"end_min"}},
                        {"id":11,"ty":it,"op":{"kind":"field","record":6,"field":"start_min"}},
                        {"id":12,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"le","lhs":10,"rhs":1}},
                        {"id":13,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ge","lhs":11,"rhs":2}},
                        {"id":14,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"or","lhs":12,"rhs":13}},
                        {"id":15,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"and","lhs":9,"rhs":14}},
                        {"id":16,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"and","lhs":5,"rhs":15}}
                    ],"result":16}}}),
                ],
                4,
            );
            (ov, dj)
        };
        guards.extend([overlap_guard, disjoint_guard]);
    }
    if aggregate {
        let mut count = selection;
        count["name"] = json!("existing_count");
        count["objectType"] = json!(ITEM);
        count["aggregate"] = json!({"kind":"count"});
        action["aggregates"] = json!([count]);
        guards.push(core_cmp_int("aggregates", &[], "existing_count", "ge", 0));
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
    let endpoints = [("for_agent", AGENT, "A1"), ("for_plan", PLAN, "P1")];
    let rules = [batch_rule(3, false)];
    let catalog = TypeCatalog::new(&types).with_action_rules(&rules);
    let budget_action = action(50, true, true);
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
    assert_batch(&cell, 1, &endpoints[..1], false);
    assert_hegel(|tc| {
        let two_roles = tc.draw(gs::booleans());
        let range = if two_roles { (1, 10) } else { (16, 18) };
        let count = tc.draw(gs::integers::<u8>().min_value(range.0).max_value(range.1));
        let events = u32::from(count).saturating_mul(2).saturating_add(2);
        let count = usize::from(count);
        let budget_rules = [batch_rule(count, two_roles)];
        let budget_catalog = TypeCatalog::new(&types).with_action_rules(&budget_rules);
        let invocation = standard_call(&budget_action);
        let mut cell = seeded(&types);
        let result = commit_action(&mut cell, &budget_catalog, &invocation, &ALLOW);
        if two_roles {
            assert!(matches!(result, Ok(ActionOutcome::Committed { .. })));
            assert_batch(&cell, count, &endpoints, true);
        } else {
            assert!(matches!(
                result,
                Err(ActionRefusal::Decision(DecisionRefusal::EnvelopeExceeded {
                    kind: EnvelopeKind::Events,
                    limit: 32,
                    actual
                })) if usize::try_from(events).is_ok_and(|expected| actual == expected)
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
            commit_action_with_meter(&mut cell, &budget_catalog, &invocation, &ALLOW, &mut meter)
                .unwrap();
            assert_eq!(meter.used().events, u64::from(events));
        }
        let day = tc.draw(gs::integers::<u8>().min_value(23).max_value(25));
        let start = tc.draw(gs::integers::<u16>().max_value(1409));
        let clock = |minute: u16| format!("{:02}:{:02}", minute / 60, minute % 60);
        let end = start.saturating_add(30);
        let (date, from, to) = (format!("2026-11-{day}"), clock(start), clock(end));
        let mut host = HookCell::on_commit_once(seeded(&types), move |cell| {
            put_item(cell, "C-phantom", &date, &from, &to, 0);
        });
        let result = commit_action(&mut host, &catalog, &standard_call(&action), &ALLOW);
        let stale = day == 23;
        if stale {
            assert_eq!(result.unwrap_err().code(), "action.aggregate_stale_read");
        } else {
            assert!(matches!(result, Ok(ActionOutcome::Committed { .. })));
        }
        assert_batch(&host.cell(), 3, &endpoints[..1], !stale);
    });
}
#[test]
fn predicates_and_aggregates_conceal_hidden_members_before_limits() {
    let types = types();
    let rules = [batch_rule(1, false)];
    norn_testkit::finite::check_property(
        [true, false].into_iter().flat_map(|predicate| {
            [0, 300_000].into_iter().flat_map(move |bytes| {
                [Some("C1"), None]
                    .into_iter()
                    .filter(move |h| predicate || h.is_some())
                    .map(move |hidden| (predicate, bytes, hidden))
            })
        }),
        |(predicate, bytes, hidden)| {
            let max = 1;
            let ids = ["C1"];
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
            if hidden.is_some() {
                assert_eq!(refusal.code(), HIDDEN);
                assert!(matches!(refusal, ActionRefusal::TargetNotFound));
            } else {
                assert_eq!(refusal.code(), "action.slice_unavailable");
            }
            assert_eq!(cell.load(&fk(PLAN, "P1")).unwrap(), before);
            assert_eq!(cell.ledger().len(), ledger);
            assert_batch(&cell, 1, &[], false);
        },
    );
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
fn decision_writer_enforces_target_cardinality_and_source_write_permission() {
    let types = types();
    let (facts, _) = batch(2, false);
    norn_testkit::finite::check_property([false, true], |cardinality| {
        let mut cell = seeded(&types);
        let mut doc = serde_json::to_value(action(50, true, false)).unwrap();
        let links = if cardinality {
            put(&mut cell, AGENT, "A2", json!({"agent_id":"A2"}));
            doc["slice"].as_array_mut().unwrap().push(
                json!({"name":"all_agents","objectType":AGENT,"key":{"predicate":{"maxItems":10}}}),
            );
            links_prog(&[
                (
                    "add",
                    "C-batch-01".into(),
                    "for_agent",
                    AGENT,
                    None,
                    Some("A1"),
                ),
                (
                    "add",
                    "C-batch-01".into(),
                    "for_agent",
                    AGENT,
                    None,
                    Some("A2"),
                ),
            ])
        } else {
            links_prog(&[(
                "add",
                "C-batch-01".into(),
                "for_agent",
                AGENT,
                None,
                Some("A-MISSING"),
            )])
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
    });
    let action = action(50, true, false);
    let invocation = standard_call(&action);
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
        let links = links_prog(&[(op, "C0".into(), "for_agent", AGENT, None, Some("A1"))]);
        let rules = [rule(
            &core_empty_list(),
            &links,
            &[op],
            &["for_agent"],
            false,
        )];
        let catalog = TypeCatalog::new(&types).with_action_rules(&rules);
        let result = commit_action(
            &mut cell,
            &catalog,
            &invocation,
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
#[test]
fn decision_links_refuse_untrusted_properties_and_uncaptured_endpoints() {
    let types: Vec<ObjectTypeDef> = j(r#"[
        {"name":"doc.Node","properties":[{"id":"node_id","type":{"kind":"text"}}],"links":[
            {"id":"annotated","target":"doc.Node","cardinality":{"to":"many","from":"many"},"properties":[
                {"id":"role","type":{"kind":"text"}},{"id":"computed_tag","type":{"kind":"text"},"computed":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":65536},"op":{"kind":"read","path":{"alias":"self","property":"role"}}}],"result":0}}}]},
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
    assert_hegel(|tc| {
        let first = key(&tc);
        let nodes = [first.clone(), format!("{first}-peer")];
        let mut cell = new_cell().with_types(types.clone());
        for id in &nodes {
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
        let docs = load_slice(&cell, nodes.iter().map(|id| fk(DOCUMENT, id))).unwrap();
        let mut hierarchy =
            load_slice(&cell, [fk("hier.Base", "B1"), fk("hier.Parent", "P1")]).unwrap();
        hierarchy.insert(
            fk("hier.OwnedSub", "O1"),
            FactState {
                version: FactVersion(1),
                values: Some(rec(json!({"id":"O1","seq":1}))),
            },
        );
        let parent = ("hier.Parent", "P1");
        let owned = ("hier.OwnedSub", "O1");
        let mut cases = vec![
            (
                &hierarchy,
                true,
                change("remove", ("hier.Base", "B1"), "peer", ("hier.Base", "B2")),
            ),
            (
                &hierarchy,
                true,
                change("remove", ("hier.Sub", "B1"), "peer", ("hier.Base", "B1")),
            ),
        ];
        for op in ["add", "remove"] {
            cases.push((
                &hierarchy,
                true,
                change(op, parent, "related", ("hier.Base", "O1")),
            ));
            cases.push((&hierarchy, true, change(op, parent, "children", owned)));
        }
        let mut spy = HookCell::new(cell);
        for (role, values) in [
            ("annotated", json!({"role":"owner","sneaky":"injected"})),
            ("annotated", json!({"role":"owner","computed_tag":"forged"})),
            ("bare", json!({"unexpected":1})),
        ] {
            let mut proposed = change(
                "add",
                (DOCUMENT, nodes[0].as_str()),
                role,
                (DOCUMENT, nodes[1].as_str()),
            );
            proposed["values"] = values;
            cases.push((&docs, false, proposed));
        }
        for (slice, track_reads, proposed) in cases {
            let result = commit_decision(&mut spy, &catalog, slice, &turn, &output(&[proposed]));
            assert_eq!(result.unwrap_err().code(), INVALID);
            if track_reads {
                assert_eq!(spy.link_loads(), 0);
            }
        }
    });
}
#[test]
fn approved_intent_binds_predicate_membership() {
    assert_hegel(|tc| {
        let member = format!("C-m-{}", key(&tc));
        let types = types();
        let rules = [batch_rule(1, false)];
        let catalog = TypeCatalog::new(&types).with_action_rules(&rules);
        let action = action(50, true, false);
        let mut request = standard_call(&action);
        let mut cell = seeded(&types);
        crate::support::grant(&cell, &catalog, &mut request, &ALLOW);
        put_item(&mut cell, &member, "2026-11-23", "14:00", "15:00", 0);
        let err = commit_action(&mut cell, &catalog, &request, &ALLOW).unwrap_err();
        assert_eq!(err.code(), "action.approved_intent_changed");
    });
}
