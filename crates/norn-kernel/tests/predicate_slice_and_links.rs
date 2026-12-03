//! End-to-end acceptance tests for
//! - Generic bounded `SliceKey::Predicate` fenced reads (`TXN-PHANTOM`)
//! - Checked `DecisionOutput.links: Vec<LinkChange>` for atomic multi-object
//!   `synchronousRule` writers (lifting the static 16-link cap)

use crate::support::{add_link, demo_scope, main_turn};
use std::collections::BTreeMap;
use std::convert::Infallible;

use crate::support::{
    Cell, HookCell, array_schema, closed_schema, fact_value, new_cell, put_commit, scalar_schema,
};

use norn_ir::{ActionRoot, ActionRuleRef, ObjectTypeDef, RuleRoot};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial, ActionOutcome,
    ActionReadAuthzRequest, ActionReadTypeAuthzRequest, ActionRefusal, CellHost, DecisionBinding,
    DecisionRefusal, EnvelopeKind, EnvelopeLimits, FactEvent, FactKey, FactSlice, FactState,
    LinkKey, SynchronousRule, TurnEnvelopeLimits, TurnEnvelopeMeter, TypeCatalog, commit_action,
    commit_action_with_meter, commit_decision, commit_decision_with_meter, decision_cell_commit,
    decision_cell_commit_with_host, decision_cell_commit_with_host_and_meter, load_partition_slice,
    prepare_decision, prepare_decision_with_limits, prepare_decision_with_source_owned_targets,
};
use serde_json::{Value, json};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn object(value: Value) -> TestResult<JsonObject> {
    Ok(serde_json::from_value(value)?)
}

fn schedule_types() -> TestResult<Vec<ObjectTypeDef>> {
    Ok(serde_json::from_value(json!([
        {
            "name": "schedule.Agent",
            "properties": [
                {"id": "agent_id", "type": {"kind": "text"}}
            ]
        },
        {
            "name": "schedule.Plan",
            "properties": [
                {"id": "plan_id", "type": {"kind": "text"}},
                {"id": "status", "type": {"kind": "enum", "values": [
                    {"value": "draft"},
                    {"value": "committed"}
                ]}, "default": "draft"}
            ],
            "lifecycles": [{
                "property": "status",
                "initial": ["draft"],
                "terminal": ["committed"],
                "transitions": [{
                    "id": "commit_plan",
                    "from": ["draft"],
                    "to": "committed"
                }]
            }]
        },
        {
            "name": "schedule.Commitment",
            "properties": [
                {"id": "commitment_id", "type": {"kind": "text"}},
                {"id": "agent_id", "type": {"kind": "text"}},
                {"id": "starts_at", "type": {"kind": "timestamp", "timezone": "utc"}},
                {"id": "ends_at", "type": {"kind": "timestamp", "timezone": "utc"}},
                {"id": "start_min", "type": {"kind": "integer"}},
                {"id": "end_min", "type": {"kind": "integer"}},
                {"id": "hours", "type": {"kind": "decimal", "scale": 2, "additivity": {"kind": "additive"}}}
            ],
            "links": [
                {"id": "for_agent", "target": "schedule.Agent", "cardinality": {"to": "one", "from": "many"}},
                {"id": "for_plan", "target": "schedule.Plan", "cardinality": {"to": "one", "from": "many"}}
            ]
        }
    ]))?)
}

fn commitment_schema() -> Value {
    scalar_schema(&[
        ("commitment_id", "string"),
        ("agent_id", "string"),
        ("starts_at", "string"),
        ("ends_at", "string"),
        ("start_min", "integer"),
        ("end_min", "integer"),
        ("hours", "number"),
    ])
}

fn plan_input_schema(with_slot: bool) -> Value {
    let mut fields = vec![
        ("plan_id", "string"),
        ("agent_id", "string"),
        ("window_start", "string"),
        ("window_end", "string"),
    ];
    if with_slot {
        fields.extend([
            ("slot_start", "string"),
            ("slot_end", "string"),
            ("slot_start_min", "integer"),
            ("slot_end_min", "integer"),
        ]);
    }
    scalar_schema(&fields)
}

fn writer_input_schema(include_all_agents: bool) -> Value {
    let agent = scalar_schema(&[("agent_id", "string")]);
    let mut slice = serde_json::Map::from_iter([
        ("agent".into(), agent.clone()),
        ("existing".into(), array_schema(commitment_schema())),
    ]);
    let mut required = vec!["agent", "existing"];
    if include_all_agents {
        slice.insert("all_agents".into(), array_schema(agent));
        required.push("all_agents");
    }
    closed_schema(
        json!({
            "slice": closed_schema(Value::Object(slice), &required),
            "event": closed_schema(json!({
                "input": plan_input_schema(true),
                "actor": {"type": "string"},
                "operationId": {"type": "string"}
            }), &["input", "actor", "operationId"]),
        }),
        &["slice", "event"],
    )
}

fn writer_output_schema(op_enum: &[&str], link_enum: &[&str], target_enum: &[&str]) -> Value {
    let facts = closed_schema(
        json!({
            "op": {"type": "string", "enum": ["create"]},
            "objectType": {"type": "string", "enum": ["schedule.Commitment"]},
            "key": {"type": "string"},
            "values": commitment_schema(),
        }),
        &["op", "objectType", "key", "values"],
    );
    let links = closed_schema(
        json!({
            "op": {"type": "string", "enum": op_enum},
            "sourceType": {"type": "string", "enum": ["schedule.Commitment"]},
            "sourceKey": {"type": "string"},
            "link": {"type": "string", "enum": link_enum},
            "targetType": {"type": "string", "enum": target_enum},
            "targetKey": {"type": "string"},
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
    let empty = json!({"type": "object", "additionalProperties": false, "properties": {}});
    closed_schema(
        json!({
            "facts": array_schema(facts), "links": array_schema(links),
            "commands": array_schema(empty.clone()), "timers": array_schema(empty)
        }),
        &["facts", "links", "commands", "timers"],
    )
}

fn admit_writer_rule(
    facts_expr: &str,
    links_expr: &str,
    op_enum: &[&str],
    link_enum: &[&str],
    target_enum: &[&str],
    include_all_agents: bool,
) -> TestResult<SynchronousRule> {
    let root: RuleRoot = serde_json::from_value(json!({
        "ruleId": "schedule.batch_commitments",
        "ruleVersion": "2.0",
        "contract": "decide",
        "scopeRequired": ["orgId", "environmentId"],
        "inputSchema": writer_input_schema(include_all_agents),
        "outputSchema": writer_output_schema(op_enum, link_enum, target_enum),
        "graph": {
            "contentType": "application/vnd.gorules.decision",
            "nodes": [
                {"id": "in", "name": "input", "type": "inputNode"},
                {
                    "id": "decision",
                    "name": "decision",
                    "type": "decisionTableNode",
                    "content": {
                        "hitPolicy": "first",
                        "inputs": [{"id": "condition", "name": "condition", "type": "expression"}],
                        "outputs": [
                            {"id": "out_facts", "name": "facts", "field": "facts"},
                            {"id": "out_links", "name": "links", "field": "links"},
                            {"id": "out_commands", "name": "commands", "field": "commands"},
                            {"id": "out_timers", "name": "timers", "field": "timers"}
                        ],
                        "rules": [{
                            "_id": "row_0",
                            "condition": "",
                            "out_facts": facts_expr,
                            "out_links": links_expr,
                            "out_commands": "[]",
                            "out_timers": "[]"
                        }]
                    }
                },
                {"id": "out", "name": "output", "type": "outputNode"}
            ],
            "edges": [
                {"id": "edge_0", "sourceId": "in", "targetId": "decision", "type": "edge"},
                {"id": "edge_1", "sourceId": "decision", "targetId": "out", "type": "edge"}
            ]
        }
    }))?;

    Ok(SynchronousRule::admit(
        ActionRuleRef {
            artifact_id: "schedule.batch_commitments.rule".to_owned(),
            version: "1.0.0".to_owned(),
        },
        &root,
        &BTreeMap::new(),
        DecisionBinding {
            profile_id: "norn.limits/1".to_owned(),
            environment_hash: "env-test".to_owned(),
        },
    )?)
}

fn batch_writer_rule(
    facts_expr: &str,
    links_expr: &str,
    link_enum: &[&str],
) -> TestResult<SynchronousRule> {
    admit_writer_rule(
        facts_expr,
        links_expr,
        &["add"],
        link_enum,
        &["schedule.Agent", "schedule.Plan"],
        false,
    )
}

fn commitment_window() -> Value {
    json!({"property":"starts_at", "start":"window_start", "end":"window_end",
           "startInclusive":true, "endInclusive":false})
}

fn commitment_count(max_items: u32) -> Value {
    json!({"name":"existing_count", "objectType":"schedule.Commitment",
           "filter":{"agent_id":"agent_id"}, "window":commitment_window(),
           "aggregate":{"kind":"count"}, "maxItems":max_items})
}

fn schedule_action(max_items: u32, with_duplicate_aggregate: bool) -> TestResult<ActionRoot> {
    let aggregates = if with_duplicate_aggregate {
        json!([commitment_count(max_items)])
    } else {
        json!([])
    };
    let mut preconditions = vec![
        "intervals_overlap(timestamp(input.slot_start), timestamp(input.slot_end), timestamp(input.window_start), timestamp(input.window_end))",
        "all(slice.existing, seconds_between(timestamp(#.starts_at), timestamp(#.ends_at)) > 0 and (#.end_min <= input.slot_start_min or #.start_min >= input.slot_end_min))",
    ];
    if with_duplicate_aggregate {
        preconditions.push("aggregates.existing_count >= 0");
    }
    Ok(serde_json::from_value(json!({
        "actionId": "schedule.plan.commit",
        "scopeRequired": ["orgId", "environmentId"],
        "idempotent": true,
        "ledgered": true,
        "inputSchema": plan_input_schema(true),
        "outputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
        "slice": [
            {
                "name": "agent",
                "objectType": "schedule.Agent",
                "key": {"property": {"from": "input", "property": "agent_id"}}
            },
            {
                "name": "existing",
                "objectType": "schedule.Commitment",
                "key": {
                    "predicate": {
                        "filter": {"agent_id": "agent_id"},
                        "window": commitment_window(),
                        "maxItems": max_items
                    }
                }
            }
        ],
        "aggregates": aggregates,
        "preconditions": preconditions,
        "writes": [
            {"entityKind": "schedule.Plan", "change": "modified"},
            {"entityKind": "schedule.Commitment", "change": "created"}
        ],
        "synchronousRule": {
            "artifactId": "schedule.batch_commitments.rule",
            "version": "1.0.0"
        },
        "effectProgram": {
            "kind": "fire_transition",
            "objectKind": "schedule.Plan",
            "objectIdField": "plan_id",
            "entityArtifactId": "schedule.Plan.entity",
            "entityArtifactVersion": "1.0.0",
            "lifecycle": "status",
            "transition": "commit_plan"
        }
    }))?)
}

fn hhmm_minutes(iso_utc: &str) -> TestResult<i64> {
    let time = iso_utc.split('T').nth(1).ok_or("missing iso time")?;
    let mut parts = time.split(':');
    let hh: i64 = parts.next().ok_or("missing hh")?.parse()?;
    let mm: i64 = parts.next().ok_or("missing mm")?.parse()?;
    Ok(hh.saturating_mul(60).saturating_add(mm))
}

fn schedule_call<'a>(
    action: &'a ActionRoot,
    plan_id: &str,
    slot_start: &str,
    slot_end: &str,
) -> TestResult<ActionCall<'a>> {
    Ok(ActionCall {
        action,
        action_artifact_id: "schedule.plan.commit.action",
        action_version: "1.0.0",
        scope: demo_scope(),
        actor: "scheduler:lead".to_owned(),
        approved_intent: None,
        input: object(json!({
            "plan_id": plan_id,
            "agent_id": "A1",
            "window_start": "2026-11-23T00:00:00Z",
            "window_end": "2026-11-24T00:00:00Z",
            "slot_start": slot_start,
            "slot_end": slot_end,
            "slot_start_min": hhmm_minutes(slot_start)?,
            "slot_end_min": hhmm_minutes(slot_end)?
        }))?,
        idempotency_key: format!("commit-{plan_id}"),
        object_type: None,
        turn: main_turn(format!("turn-{plan_id}"), 2_000),
        trace: None,
    })
}

fn plan_call(action: &ActionRoot) -> TestResult<ActionCall<'_>> {
    schedule_call(action, "P1", "2026-11-23T11:00:00Z", "2026-11-23T12:00:00Z")
}

struct Authorizer {
    hidden_key: Option<&'static str>,
}

impl ActionAuthorizer for Authorizer {
    fn authorize(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
    fn authorize_read(&self, request: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        if self.hidden_key == Some(request.target.key.as_str()) {
            return Err(ActionDenial::Invisible);
        }
        Ok(())
    }
    fn authorize_read_type(&self, _: &ActionReadTypeAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
}

const ALLOW: Authorizer = Authorizer { hidden_key: None };

fn put_fact(cell: &mut Cell, object_type: &str, id: &str, values: Value) -> TestResult {
    let key = FactKey::new(object_type, id);
    let expected = cell.load(&key)?.version;
    cell.commit(put_commit(key, expected, object(values)?))
        .map_err(|err| format!("seed commit failed: {err:?}"))?;
    Ok(())
}

fn put_commitment(
    cell: &mut Cell,
    id: &str,
    start: &str,
    end: &str,
    note: Option<&str>,
) -> TestResult {
    let minutes = (hhmm_minutes(start)?, hhmm_minutes(end)?);
    let hours = match minutes.1.saturating_sub(minutes.0) {
        30 => 0.5,
        60 => 1.0,
        duration => return Err(format!("unexpected fixture duration {duration}").into()),
    };
    let mut values = json!({
        "commitment_id": id, "agent_id": "A1", "starts_at": start, "ends_at": end,
        "start_min": minutes.0, "end_min": minutes.1, "hours": hours,
    });
    if let Some(note) = note {
        values
            .as_object_mut()
            .ok_or("commitment properties must be an object")?
            .insert("note".into(), json!(note));
    }
    put_fact(cell, "schedule.Commitment", id, values)
}

fn seeded_cell() -> TestResult<Cell> {
    let mut cell = new_cell().with_types(schedule_types()?);
    put_fact(&mut cell, "schedule.Agent", "A1", json!({"agent_id": "A1"}))?;
    put_fact(
        &mut cell,
        "schedule.Plan",
        "P1",
        json!({"plan_id": "P1", "status": "draft"}),
    )?;
    put_commitment(
        &mut cell,
        "C0",
        "2026-11-23T09:00:00Z",
        "2026-11-23T10:00:00Z",
        None,
    )?;
    Ok(cell)
}

fn batch_expressions(count: usize) -> (String, String) {
    let tags = (1..=count)
        .map(|idx| format!("'{idx:02}'"))
        .collect::<Vec<_>>()
        .join(", ");
    let facts = format!(
        "map([{tags}], {{op: 'create', objectType: 'schedule.Commitment', key: 'C-batch-' + #, values: {{commitment_id: 'C-batch-' + #, agent_id: event.input.agent_id, starts_at: '2026-11-23T11:' + # + ':00Z', ends_at: '2026-11-23T11:' + # + ':30Z', start_min: 660, end_min: 690, hours: 0.50}}}})"
    );
    let links = format!(
        "map([{tags}], {{op: 'add', sourceType: 'schedule.Commitment', sourceKey: 'C-batch-' + #, link: 'for_agent', targetType: 'schedule.Agent', targetKey: event.input.agent_id}})"
    );
    (facts, links)
}

fn make_batch_rule(count: usize) -> TestResult<SynchronousRule> {
    let (facts, links) = batch_expressions(count);
    batch_writer_rule(&facts, &links, &["for_agent"])
}

#[test]
fn atomic_multi_object_rule_commits_above_16_links_under_v1_and_enforces_combined_budget()
-> TestResult {
    let types = schedule_types()?;

    // 1. Under default `EnvelopeLimits::V1` (`max_events = 32`), 10 commitments x 2 links
    //    (20 links > old 16-link cap, total 1 + 10 + 20 = 31 <= 32) commits atomically.
    let tags = (1..=10)
        .map(|idx| format!("'{idx:02}'"))
        .collect::<Vec<_>>()
        .join(", ");
    let facts_10 = format!(
        "map([{tags}], {{op: 'create', objectType: 'schedule.Commitment', key: 'C-batch-' + #, values: {{commitment_id: 'C-batch-' + #, agent_id: event.input.agent_id, starts_at: '2026-11-23T11:' + # + ':00Z', ends_at: '2026-11-23T11:' + # + ':30Z', start_min: 660, end_min: 690, hours: 0.50}}}})"
    );
    let links_20 = format!(
        "flatten([map([{tags}], {{op: 'add', sourceType: 'schedule.Commitment', sourceKey: 'C-batch-' + #, link: 'for_agent', targetType: 'schedule.Agent', targetKey: event.input.agent_id}}), map([{tags}], {{op: 'add', sourceType: 'schedule.Commitment', sourceKey: 'C-batch-' + #, link: 'for_plan', targetType: 'schedule.Plan', targetKey: event.input.plan_id}})])"
    );
    let rule_20 = batch_writer_rule(&facts_10, &links_20, &["for_agent", "for_plan"])?;
    let catalog_20 = TypeCatalog::new(&types).with_action_rules(std::slice::from_ref(&rule_20));
    let mut cell = seeded_cell()?;

    // Also verifies deduplication when both a predicate slice and an aggregate
    // read the exact same PredicateQuery.
    let action = schedule_action(50, true)?;
    let request = plan_call(&action)?;
    let outcome = commit_action(&mut cell, &catalog_20, &request, &ALLOW)?;
    assert!(matches!(outcome, ActionOutcome::Committed { .. }));

    // Primary transition committed.
    let plan = cell.load(&FactKey::new("schedule.Plan", "P1"))?;
    assert_eq!(
        plan.values
            .as_ref()
            .and_then(|v| v.get("status"))
            .and_then(norn_ir::RuntimeValue::as_str),
        Some("committed")
    );
    // All 10 commitments and all 20 typed links persisted atomically (above old 16-link cap).
    for idx in 1..=10 {
        let key = format!("C-batch-{idx:02}");
        assert!(
            cell.load(&FactKey::new("schedule.Commitment", &key))?
                .exists(),
            "commitment {key} should exist"
        );
        for (link_name, target_type, target_key) in [
            ("for_agent", "schedule.Agent", "A1"),
            ("for_plan", "schedule.Plan", "P1"),
        ] {
            let link = LinkKey::new(
                FactKey::new("schedule.Commitment", &key),
                link_name,
                FactKey::new(target_type, target_key),
            );
            assert!(
                cell.load_link(&link)?.exists(),
                "link {link_name} for {key} should exist"
            );
        }
    }

    // 2. Combined `events + links` budget: 1 plan + 18 commitments + 18 links = 37 > 32
    //    refuses under default `EnvelopeLimits::V1` and commits + charges 37 under a
    //    wider per-decision limit with `TurnEnvelopeMeter`.
    verify_combined_events_and_links_budget(&types, &request)?;
    Ok(())
}

fn verify_combined_events_and_links_budget(
    types: &[ObjectTypeDef],
    request: &ActionCall<'_>,
) -> TestResult {
    let (facts_18, links_18) = batch_expressions(18);
    let rule_18 = batch_writer_rule(&facts_18, &links_18, &["for_agent"])?;
    let catalog_18 = TypeCatalog::new(types).with_action_rules(std::slice::from_ref(&rule_18));
    let mut cell_v1 = seeded_cell()?;
    let Err(refusal) = commit_action(&mut cell_v1, &catalog_18, request, &ALLOW) else {
        return Err("20 events + 18 links should exceed V1 max_events 32".into());
    };
    assert!(
        matches!(
            refusal,
            ActionRefusal::Decision(DecisionRefusal::EnvelopeExceeded {
                kind: EnvelopeKind::Events,
                limit: 32,
                actual: 38,
            })
        ),
        "expected combined events+links EnvelopeExceeded, got {refusal:?}"
    );

    let mut cell_wide = seeded_cell()?;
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
    commit_action_with_meter(&mut cell_wide, &catalog_18, request, &ALLOW, &mut meter).map_err(
        |err| format!("18 commitments + 18 links should commit under 64-event cap: {err:?}"),
    )?;
    assert_eq!(meter.used().events, 38);
    Ok(())
}

#[test]
fn overlapping_commitment_in_predicate_slice_refuses_with_zero_writes() -> TestResult {
    let types = schedule_types()?;
    let rule = make_batch_rule(2)?;
    let catalog = TypeCatalog::new(&types).with_action_rules(std::slice::from_ref(&rule));
    let mut cell = seeded_cell()?;

    let action = schedule_action(50, false)?;
    // Overlaps existing C0 (09:00..10:00).
    let request = schedule_call(
        &action,
        "P1",
        "2026-11-23T09:30:00Z",
        "2026-11-23T10:30:00Z",
    )?;
    let refusal =
        commit_action(&mut cell, &catalog, &request, &ALLOW).expect_err("overlap refused");
    assert!(
        matches!(
            refusal,
            norn_kernel::ActionRefusal::PreconditionFailed { reason: None, .. }
        ),
        "expected runtime overlap refusal (reason: None), got {refusal:?}"
    );
    assert!(
        !cell
            .load(&FactKey::new("schedule.Commitment", "C-batch-01"))?
            .exists()
    );
    let plan = cell.load(&FactKey::new("schedule.Plan", "P1"))?;
    assert_eq!(
        plan.values
            .as_ref()
            .and_then(|v| v.get("status"))
            .and_then(norn_ir::RuntimeValue::as_str),
        Some("draft")
    );
    Ok(())
}

#[test]
fn concurrent_phantom_insertion_refuses_with_zero_partial_writes() -> TestResult {
    let types = schedule_types()?;
    let rule = make_batch_rule(3)?;
    let catalog = TypeCatalog::new(&types).with_action_rules(std::slice::from_ref(&rule));
    let action = schedule_action(50, false)?;
    let request = plan_call(&action)?;
    for (date, start, end, stale) in [
        ("2026-11-23", "11:15", "11:45", true),
        ("2026-11-23", "14:00", "15:00", true),
        ("2026-11-23", "00:00", "00:30", true),
        ("2026-11-24", "00:00", "00:30", false),
        ("2026-11-25", "11:15", "11:45", false),
    ] {
        let mut host = HookCell::on_commit_once(seeded_cell()?, move |cell| {
            assert!(
                put_commitment(
                    cell,
                    "C-phantom",
                    &format!("{date}T{start}:00Z"),
                    &format!("{date}T{end}:00Z"),
                    None,
                )
                .is_ok()
            );
        });
        let result = commit_action(&mut host, &catalog, &request, &ALLOW);
        if stale {
            assert_eq!(
                result
                    .expect_err("captured window must fence insertions")
                    .code(),
                "action.aggregate_stale_read"
            );
        } else {
            assert!(matches!(result?, ActionOutcome::Committed { .. }));
        }
        let cell = host.cell();
        let wanted = if stale { "draft" } else { "committed" };
        assert_eq!(
            fact_value(&*cell, &FactKey::new("schedule.Plan", "P1"), "status"),
            Some(wanted.into())
        );
        for index in 1..=3 {
            let key = FactKey::new("schedule.Commitment", format!("C-batch-{index:02}"));
            assert_eq!(cell.load(&key)?.exists(), !stale);
            let edge = LinkKey::new(key, "for_agent", FactKey::new("schedule.Agent", "A1"));
            assert_eq!(cell.load_link(&edge)?.exists(), !stale);
        }
    }
    Ok(())
}

#[test]
fn predicate_slice_bound_and_byte_overflow_refuse_fail_closed_never_truncate() -> TestResult {
    let types = schedule_types()?;
    let rule = make_batch_rule(1)?;
    let catalog = TypeCatalog::new(&types).with_action_rules(std::slice::from_ref(&rule));
    let padding = "x".repeat(100_000);
    for (ids, max_items, note) in [
        (&["C1", "C2"][..], 2, None),
        (&["C0", "C1", "C2"][..], 50, Some(padding.as_str())),
    ] {
        let mut cell = seeded_cell()?;
        for id in ids {
            put_commitment(
                &mut cell,
                id,
                "2026-11-23T08:00:00Z",
                "2026-11-23T08:30:00Z",
                note,
            )?;
        }
        let action = schedule_action(max_items, false)?;
        let before = cell.ledger().len();
        let refusal = commit_action(&mut cell, &catalog, &plan_call(&action)?, &ALLOW)
            .expect_err("predicate count and bytes must be bounded");
        assert_eq!(refusal.code(), "action.slice_unavailable");
        assert_eq!(cell.ledger().len(), before);
        assert!(
            !cell
                .load(&FactKey::new("schedule.Commitment", "C-batch-01"))?
                .exists()
        );
    }
    Ok(())
}

#[test]
fn unauthorized_predicate_member_and_invalid_decision_links_refuse_with_zero_writes() -> TestResult
{
    let types = schedule_types()?;
    let (facts_expr, links_expr) = batch_expressions(2);
    let rule = batch_writer_rule(&facts_expr, &links_expr, &["for_agent"])?;
    let catalog = TypeCatalog::new(&types).with_action_rules(std::slice::from_ref(&rule));
    let mut cell = seeded_cell()?;
    let action = schedule_action(50, false)?;
    let request = plan_call(&action)?;

    // 1. Unauthorized predicate member refuses as target_not_found with zero writes.
    let hidden = Authorizer {
        hidden_key: Some("C0"),
    };
    let refusal = commit_action(&mut cell, &catalog, &request, &hidden).expect_err("hidden member");
    assert_eq!(refusal.code(), "action.target_not_found");
    assert!(
        !cell
            .load(&FactKey::new("schedule.Commitment", "C-batch-01"))?
            .exists()
    );

    // 2. Dangling link target (uncaptured agent A-MISSING) refuses with zero writes.
    let bad_target_links = "[{op: 'add', sourceType: 'schedule.Commitment', sourceKey: 'C-batch-01', link: 'for_agent', targetType: 'schedule.Agent', targetKey: 'A-MISSING'}]";
    let bad_rule = batch_writer_rule(&facts_expr, bad_target_links, &["for_agent"])?;
    let bad_catalog = TypeCatalog::new(&types).with_action_rules(std::slice::from_ref(&bad_rule));
    let refusal = commit_action(&mut cell, &bad_catalog, &request, &ALLOW)
        .expect_err("dangling link target must refuse");
    assert_eq!(refusal.code(), "decision.invalid_output");
    assert!(
        !cell
            .load(&FactKey::new("schedule.Commitment", "C-batch-01"))?
            .exists()
    );

    // 3. Cardinality violation: `for_agent` is to-one, emitting two targets for the same commitment refuses with zero writes.
    put_fact(&mut cell, "schedule.Agent", "A2", json!({"agent_id": "A2"}))?;
    let mut two_agent_action = schedule_action(50, false)?;
    two_agent_action.slice.push(serde_json::from_value(json!({
        "name": "all_agents",
        "objectType": "schedule.Agent",
        "key": {"predicate": {"maxItems": 10}}
    }))?);
    let card_links = "[{op: 'add', sourceType: 'schedule.Commitment', sourceKey: 'C-batch-01', link: 'for_agent', targetType: 'schedule.Agent', targetKey: 'A1'}, {op: 'add', sourceType: 'schedule.Commitment', sourceKey: 'C-batch-01', link: 'for_agent', targetType: 'schedule.Agent', targetKey: 'A2'}]";
    let card_rule = admit_writer_rule(
        &facts_expr,
        card_links,
        &["add"],
        &["for_agent"],
        &["schedule.Agent"],
        true,
    )?;
    let card_catalog = TypeCatalog::new(&types).with_action_rules(std::slice::from_ref(&card_rule));
    let card_call = plan_call(&two_agent_action)?;
    let refusal = commit_action(&mut cell, &card_catalog, &card_call, &ALLOW)
        .expect_err("to-one cardinality violation must refuse");
    assert_eq!(refusal.code(), "decision.invalid_output");
    assert!(
        refusal.to_string().contains("cardinality"),
        "expected link cardinality refusal, got: {refusal}"
    );
    assert!(
        !cell
            .load(&FactKey::new("schedule.Commitment", "C-batch-01"))?
            .exists()
    );
    assert_eq!(
        cell.load(&FactKey::new("schedule.Plan", "P1"))?
            .values
            .as_ref()
            .and_then(|v| v.get("status"))
            .and_then(norn_ir::RuntimeValue::as_str),
        Some("draft")
    );
    Ok(())
}

struct ReadOnlySourceAuthorizer {
    forbidden_write_key: &'static str,
}

impl ActionAuthorizer for ReadOnlySourceAuthorizer {
    fn authorize(&self, request: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        if request.target.key == self.forbidden_write_key {
            return Err(ActionDenial::Forbidden {
                reason: "read-only actor on link source".to_owned(),
            });
        }
        Ok(())
    }
    fn authorize_read(&self, _: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
    fn authorize_read_type(&self, _: &ActionReadTypeAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
}

#[test]
fn blocker1_read_only_actor_on_link_source_is_refused_for_add_and_remove() -> TestResult {
    let types = schedule_types()?;
    let action = schedule_action(50, false)?;
    let request = plan_call(&action)?;
    let authz = ReadOnlySourceAuthorizer {
        forbidden_write_key: "C0",
    };
    let edge = LinkKey::new(
        FactKey::new("schedule.Commitment", "C0"),
        "for_agent",
        FactKey::new("schedule.Agent", "A1"),
    );
    for op in norn_ir::LinkChangeOp::ALL {
        let operation = op.as_str();
        let expression = format!(
            "[{{op: '{operation}', sourceType: 'schedule.Commitment', sourceKey: 'C0', link: 'for_agent', targetType: 'schedule.Agent', targetKey: 'A1'}}]"
        );
        let rule = if op == norn_ir::LinkChangeOp::Add {
            batch_writer_rule("[]", &expression, &["for_agent"])?
        } else {
            admit_writer_rule(
                "[]",
                &expression,
                &[operation],
                &["for_agent"],
                &["schedule.Agent"],
                false,
            )?
        };
        let catalog = TypeCatalog::new(&types).with_action_rules(std::slice::from_ref(&rule));
        let mut cell = seeded_cell()?;
        if op == norn_ir::LinkChangeOp::Remove {
            cell.commit(crate::support::commit_links(vec![add_link(
                edge.clone(),
                norn_kernel::FactVersion::ABSENT,
                JsonObject::new(),
            )]))?;
        }
        let before = cell.load_link(&edge)?;
        let ledger = cell.ledger().len();
        let refusal = commit_action(&mut cell, &catalog, &request, &authz)
            .expect_err("read-only access must refuse link mutation");
        assert!(
            matches!(refusal, ActionRefusal::PermissionDenied { .. }),
            "{operation}: {refusal:?}"
        );
        assert_eq!(cell.load_link(&edge)?, before, "{operation}");
        assert_eq!(cell.ledger().len(), ledger, "{operation}");
    }
    Ok(())
}

#[test]
fn blocker2_hidden_row_over_max_items_and_unenumerable_scan_refuse_as_target_not_found()
-> TestResult {
    let types = schedule_types()?;
    let rule = make_batch_rule(1)?;
    let catalog = TypeCatalog::new(&types).with_action_rules(std::slice::from_ref(&rule));
    let mut cell = seeded_cell()?;
    // Add a 2nd matching commitment C1 that is hidden from the actor.
    put_commitment(
        &mut cell,
        "C1",
        "2026-11-23T08:00:00Z",
        "2026-11-23T08:30:00Z",
        None,
    )?;

    // 1 readable row (C0) + 1 hidden row (C1) with maxItems = 1:
    // Must conceal as TargetNotFound, NEVER leak existence via SliceUnavailable.
    let action = schedule_action(1, false)?;
    let request = plan_call(&action)?;
    let hide_c1 = Authorizer {
        hidden_key: Some("C1"),
    };
    let refusal = commit_action(&mut cell, &catalog, &request, &hide_c1)
        .expect_err("hidden overflow row must refuse as TargetNotFound");
    assert!(
        matches!(refusal, ActionRefusal::TargetNotFound),
        "expected TargetNotFound (no hidden-row existence oracle), got {refusal:?}"
    );

    // 2. Host returning Ok(None) (byte overflow during scan before per-record authz)
    //    must also conceal as TargetNotFound.
    let mut none_host = HookCell::without_predicates(seeded_cell()?);
    let refusal = commit_action(&mut none_host, &catalog, &request, &ALLOW)
        .expect_err("Ok(None) scan must conceal as TargetNotFound");
    assert!(
        matches!(refusal, ActionRefusal::TargetNotFound),
        "expected TargetNotFound on Ok(None) scan, got {refusal:?}"
    );
    Ok(())
}

fn doc_node_fixture(default: Option<&str>) -> TestResult<(Vec<ObjectTypeDef>, Cell, FactSlice)> {
    let mut note = serde_json::Map::from_iter([
        ("id".into(), json!("note")),
        ("type".into(), json!({"kind":"text"})),
    ]);
    if let Some(value) = default {
        note.insert("default".into(), json!(value));
    }
    let types: Vec<ObjectTypeDef> = serde_json::from_value(json!([{
        "name":"doc.Node", "properties":[{"id":"node_id", "type":{"kind":"text"}}],
        "links":[{"id":"rel","target":"doc.Node","cardinality":{"to":"many","from":"many"},
                  "properties":[note]}]
    }]))?;
    let mut cell = new_cell().with_types(types.clone());
    let keys = ["N1", "N2", "N3", "N4"];
    for id in keys {
        put_fact(&mut cell, "doc.Node", id, json!({"node_id": id}))?;
    }
    let slice = norn_kernel::load_slice(&cell, keys.map(|id| FactKey::new("doc.Node", id)))?;
    Ok((types, cell, slice))
}

fn linked_output(links: &[Value]) -> TestResult<norn_ir::DecisionOutput> {
    Ok(serde_json::from_value(
        json!({"facts": [], "links": links, "commands": [], "timers": []}),
    )?)
}

fn doc_link(link: &str, target: &str, values: Option<Value>) -> Value {
    let mut fields = serde_json::Map::from_iter([
        ("op".into(), json!("add")),
        ("sourceType".into(), json!("doc.Node")),
        ("sourceKey".into(), json!("N1")),
        ("link".into(), json!(link)),
        ("targetType".into(), json!("doc.Node")),
        ("targetKey".into(), json!(target)),
    ]);
    if let Some(values) = values {
        fields.insert("values".into(), values);
    }
    Value::Object(fields)
}

#[test]
fn blocker3_decision_links_enforce_max_output_bytes_and_charge_turn_envelope_meter() -> TestResult {
    let (types, mut cell, slice) = doc_node_fixture(None)?;
    let catalog = TypeCatalog::new(&types);

    // 1. Oversized LinkChange::Add.values (> 32 KiB EnvelopeLimits::V1.max_output_bytes) refuses.
    let huge_note = "x".repeat(40_000);
    let oversized = linked_output(&[doc_link("rel", "N2", Some(json!({"note": huge_note})))])?;
    let turn = main_turn("turn-oversized".to_owned(), 1_000);
    let refusal = commit_decision(&mut cell, &catalog, &slice, &turn, &oversized)
        .expect_err("oversized link values must refuse");
    assert_eq!(refusal.code(), "decision.invalid_output");
    assert!(
        refusal.to_string().contains("envelope bytes"),
        "expected envelope bytes refusal, got: {refusal}"
    );

    // 2. Link-only decisions charge TurnEnvelopeMeter and refuse once exhausted.
    let mut meter = TurnEnvelopeMeter::new(TurnEnvelopeLimits {
        max_events: 2,
        max_commands: 4,
        max_timers: 4,
    });
    let two_links = linked_output(&[
        doc_link("rel", "N2", Some(json!({"note": "a"}))),
        doc_link("rel", "N3", Some(json!({"note": "b"}))),
    ])?;
    commit_decision_with_meter(&mut cell, &catalog, &slice, &turn, &two_links, &mut meter)?;
    assert_eq!(meter.used().events, 2);

    let third_link = linked_output(&[doc_link("rel", "N4", Some(json!({"note": "c"})))])?;
    let turn2 = main_turn("turn-link-exhausted".to_owned(), 2_000);
    let refusal =
        commit_decision_with_meter(&mut cell, &catalog, &slice, &turn2, &third_link, &mut meter)
            .expect_err("link-only commit past turn meter must refuse");
    assert!(
        matches!(
            refusal,
            DecisionRefusal::TurnEnvelopeExceeded {
                kind: EnvelopeKind::Events,
                limit: 2,
                actual: 3,
            }
        ),
        "expected TurnEnvelopeExceeded, got {refusal:?}"
    );
    assert_eq!(meter.used().events, 2);
    Ok(())
}

#[test]
fn blocker4_rejects_unknown_and_forged_computed_keys_in_link_values() -> TestResult {
    let types: Vec<ObjectTypeDef> = serde_json::from_value(json!([
        {
            "name": "doc.Node",
            "properties": [{"id": "node_id", "type": {"kind": "text"}}],
            "links": [
                {
                    "id": "annotated",
                    "target": "doc.Node",
                    "cardinality": {"to": "many", "from": "many"},
                    "properties": [
                        {"id": "role", "type": {"kind": "text"}},
                        {"id": "computed_tag", "type": {"kind": "text"}, "computed": "self.role"}
                    ]
                },
                {
                    "id": "bare",
                    "target": "doc.Node",
                    "cardinality": {"to": "many", "from": "many"}
                }
            ]
        }
    ]))?;
    let catalog = TypeCatalog::new(&types);
    let mut cell = new_cell().with_types(types.clone());
    put_fact(&mut cell, "doc.Node", "N1", json!({"node_id": "N1"}))?;
    put_fact(&mut cell, "doc.Node", "N2", json!({"node_id": "N2"}))?;
    let slice: FactSlice = ["N1", "N2"]
        .into_iter()
        .map(|id| {
            let key = FactKey::new("doc.Node", id);
            let state = cell.load(&key).expect("load");
            (key, state)
        })
        .collect();
    let turn = main_turn("turn-bad-values".to_owned(), 1_000);

    for (label, link, values) in [
        (
            "unknown key on a link with properties",
            "annotated",
            json!({"role": "owner", "sneaky": "injected"}),
        ),
        (
            "forged computed key on a link with properties",
            "annotated",
            json!({"role": "owner", "computed_tag": "forged"}),
        ),
        (
            "unknown key on a link with zero properties",
            "bare",
            json!({"unexpected": 1}),
        ),
    ] {
        let output = linked_output(&[doc_link(link, "N2", Some(values))])?;
        let Err(refusal) = commit_decision(&mut cell, &catalog, &slice, &turn, &output) else {
            return Err(format!("{label}: must refuse").into());
        };
        assert_eq!(refusal.code(), "decision.invalid_output", "{label}");
    }
    Ok(())
}

#[test]
fn hostless_decision_entry_points_refuse_links_and_host_backed_commit_preserves_them() -> TestResult
{
    let types = schedule_types()?;
    let catalog = TypeCatalog::new(&types);
    let cell = seeded_cell()?;
    let keys = [
        FactKey::new("schedule.Commitment", "C0"),
        FactKey::new("schedule.Agent", "A1"),
    ];
    let slice = norn_kernel::load_slice(&cell, keys.clone())?;
    let output = linked_output(&[json!({
        "op":"add", "sourceType":"schedule.Commitment", "sourceKey":"C0",
        "link":"for_agent", "targetType":"schedule.Agent", "targetKey":"A1",
    })])?;
    let turn = main_turn("hostless-link-proposal", 1_000);
    let limits = &EnvelopeLimits::V1;
    let partition = load_partition_slice(
        &cell,
        &catalog,
        keys,
        &[],
        norn_ir::ResourceLimitProfile::norn_limits_v1().slice,
    )?;
    for (entry, result) in [
        (
            "cell commit",
            decision_cell_commit::<FactEvent, JsonObject, JsonObject, Infallible>(
                &catalog, &slice, &turn, &output, limits,
            ),
        ),
        (
            "prepare",
            prepare_decision::<Infallible>(&catalog, &slice, &turn, &output),
        ),
        (
            "prepare with limits",
            prepare_decision_with_limits::<Infallible>(&catalog, &slice, &turn, &output, limits),
        ),
        (
            "prepare with source ownership",
            prepare_decision_with_source_owned_targets::<Infallible>(
                &catalog,
                &slice,
                &turn,
                &output,
                &std::collections::BTreeSet::new(),
            ),
        ),
        (
            "partition prepare",
            partition.prepare::<Infallible>(&catalog, &turn, &output, limits),
        ),
    ] {
        assert_eq!(
            result.expect_err("hostless link proposal").code(),
            "decision.invalid_output",
            "{entry}"
        );
    }
    let commit = decision_cell_commit_with_host(&cell, &catalog, &slice, &turn, &output, limits)?;
    assert_eq!(commit.links.len(), 1);
    assert_eq!(commit.links[0].key.link, "for_agent");
    Ok(())
}

fn hierarchy_fixture() -> TestResult<(Vec<ObjectTypeDef>, Cell, FactSlice)> {
    let types: Vec<ObjectTypeDef> = serde_json::from_value(json!([
        {
            "name": "hier.Base",
            "properties": [{"id": "id", "type": {"kind": "text"}}],
            "links": [
                {"id": "peer", "target": "hier.Base", "cardinality": {"to": "many", "from": "many"}}
            ]
        },
        {
            "name": "hier.Sub",
            "extends": "hier.Base",
            "properties": [{"id": "sub_note", "type": {"kind": "text"}}]
        },
        {
            "name": "hier.OwnedSub",
            "extends": "hier.Base",
            "properties": [{"id": "seq", "type": {"kind": "integer"}}]
        },
        {
            "name": "hier.Parent",
            "properties": [{"id": "id", "type": {"kind": "text"}}],
            "links": [
                {"id": "children", "target": "hier.OwnedSub", "cardinality": {"to": "many", "from": "one"}},
                {"id": "related", "target": "hier.Base", "cardinality": {"to": "many", "from": "many"}}
            ],
            "ownedCollections": [{
                "id": "children",
                "childType": "hier.OwnedSub",
                "rowIdProperty": "id",
                "orderingKey": "seq",
                "cascadeOnParentDelete": true,
                "maxRows": 10
            }]
        }
    ]))?;
    let mut base_cell = new_cell().with_types(types.clone());
    put_fact(&mut base_cell, "hier.Base", "B1", json!({"id": "B1"}))?;
    put_fact(&mut base_cell, "hier.Base", "B2", json!({"id": "B2"}))?;
    put_fact(&mut base_cell, "hier.Parent", "P1", json!({"id": "P1"}))?;
    let mut slice = FactSlice::new();
    for (ty, id) in [("hier.Base", "B1"), ("hier.Parent", "P1")] {
        let key = FactKey::new(ty, id);
        let state = base_cell.load(&key)?;
        slice.insert(key, state);
    }
    slice.insert(
        FactKey::new("hier.OwnedSub", "O1"),
        FactState {
            version: norn_kernel::FactVersion(1),
            values: Some(object(json!({"id": "O1", "seq": 1}))?),
        },
    );
    Ok((types, base_cell, slice))
}

#[test]
fn blocker7_remove_validates_capture_subtypes_and_concrete_protected_and_owned_links() -> TestResult
{
    let (types, base_cell, slice) = hierarchy_fixture()?;
    let catalog = TypeCatalog::new(&types);

    let turn = main_turn("turn-b7".to_owned(), 1_000);

    let mut spy = HookCell::new(base_cell);
    // Every case refuses as invalid output BEFORE host.load_link.
    for (label, change) in [
        // B2 is NOT in the slice.
        (
            "uncaptured remove",
            json!({ "op": "remove", "sourceType": "hier.Base", "sourceKey": "B1",
                "link": "peer", "targetType": "hier.Base", "targetKey": "B2" }),
        ),
        // The slice has `hier.Base/B1`; the Remove claims `hier.Sub/B1`.
        (
            "subtype mismatch on remove",
            json!({ "op": "remove", "sourceType": "hier.Sub", "sourceKey": "B1",
                "link": "peer", "targetType": "hier.Base", "targetKey": "B1" }),
        ),
        // The link declares a `hier.Base` target, but the concrete slice object `O1`
        // is `hier.OwnedSub` (an owned child type): refused for both Add and Remove.
        (
            "protected concrete subtype add",
            json!({ "op": "add", "sourceType": "hier.Parent", "sourceKey": "P1",
                "link": "related", "targetType": "hier.Base", "targetKey": "O1" }),
        ),
        (
            "protected concrete subtype remove",
            json!({ "op": "remove", "sourceType": "hier.Parent", "sourceKey": "P1",
                "link": "related", "targetType": "hier.Base", "targetKey": "O1" }),
        ),
        // The owned-collection owning link (`children` on `hier.Parent`).
        (
            "owned-collection link add",
            json!({ "op": "add", "sourceType": "hier.Parent", "sourceKey": "P1",
                "link": "children", "targetType": "hier.OwnedSub", "targetKey": "O1" }),
        ),
        (
            "owned-collection link remove",
            json!({ "op": "remove", "sourceType": "hier.Parent", "sourceKey": "P1",
                "link": "children", "targetType": "hier.OwnedSub", "targetKey": "O1" }),
        ),
    ] {
        let output: norn_ir::DecisionOutput = serde_json::from_value(json!({
            "facts": [], "links": [change], "commands": [], "timers": []
        }))?;
        let Err(refusal) = commit_decision(&mut spy, &catalog, &slice, &turn, &output) else {
            return Err(format!("{label}: must refuse").into());
        };
        assert_eq!(refusal.code(), "decision.invalid_output", "{label}");
        assert_eq!(
            spy.link_loads(),
            0,
            "{label}: host.load_link must not be called"
        );
    }
    Ok(())
}

// =========================================================================
// Round-2 adversarial regression tests (Blockers 3b, 6, 7a, 7b)
// =========================================================================

fn r2_agg_only_action(max_items: u32) -> TestResult<ActionRoot> {
    Ok(serde_json::from_value(json!({
        "actionId": "schedule.plan.agg_only",
        "scopeRequired": ["orgId", "environmentId"],
        "idempotent": true,
        "ledgered": true,
        "inputSchema": plan_input_schema(false),
        "outputSchema": {"type": "object", "additionalProperties": false, "properties": {}},
        "aggregates": [commitment_count(max_items)],
        "preconditions": ["aggregates.existing_count >= 0"],
        "writes": [{"entityKind": "schedule.Plan", "change": "modified"}],
        "effectProgram": {
            "kind": "fire_transition",
            "objectKind": "schedule.Plan",
            "objectIdField": "plan_id",
            "entityArtifactId": "schedule.Plan.entity",
            "entityArtifactVersion": "1.0.0",
            "lifecycle": "status",
            "transition": "commit_plan"
        }
    }))?)
}

#[test]
fn r2_blocker3b_fresh_aggregate_authorizes_before_bound_and_byte_overflow() -> TestResult {
    let types = schedule_types()?;
    let catalog = TypeCatalog::new(&types);
    let mut cell = seeded_cell()?;
    put_commitment(
        &mut cell,
        "C1",
        "2026-11-23T08:00:00Z",
        "2026-11-23T08:30:00Z",
        None,
    )?;
    let action = r2_agg_only_action(1)?;
    let request = ActionCall {
        action: &action,
        action_artifact_id: "schedule.plan.agg_only.action",
        action_version: "1.0.0",
        scope: demo_scope(),
        actor: "scheduler:lead".to_owned(),
        approved_intent: None,
        input: object(json!({
            "plan_id": "P1", "agent_id": "A1",
            "window_start": "2026-11-23T00:00:00Z", "window_end": "2026-11-24T00:00:00Z"
        }))?,
        idempotency_key: "agg-only-1".to_owned(),
        object_type: None,
        turn: main_turn("turn-agg-only".to_owned(), 2_000),
        trace: None,
    };
    let hide_c1 = Authorizer {
        hidden_key: Some("C1"),
    };
    // Hidden overflow row MUST refuse as TargetNotFound, NEVER AggregateBoundExceeded.
    let refusal = commit_action(&mut cell, &catalog, &request, &hide_c1)
        .expect_err("hidden aggregate overflow row must conceal as TargetNotFound");
    assert!(
        matches!(refusal, ActionRefusal::TargetNotFound),
        "got {refusal:?}"
    );

    // Hidden oversized row MUST also conceal as TargetNotFound, NEVER AggregateBytesExceeded.
    let big_action = r2_agg_only_action(10)?;
    let big_request = ActionCall {
        action: &big_action,
        idempotency_key: "agg-only-bytes".to_owned(),
        ..request
    };
    put_commitment(
        &mut cell,
        "C1",
        "2026-11-23T08:00:00Z",
        "2026-11-23T08:30:00Z",
        Some(&"z".repeat(300_000)),
    )?;
    let refusal = commit_action(&mut cell, &catalog, &big_request, &hide_c1)
        .expect_err("hidden oversized aggregate row must conceal as TargetNotFound");
    assert!(
        matches!(refusal, ActionRefusal::TargetNotFound),
        "got {refusal:?}"
    );
    Ok(())
}

#[test]
fn r2_blocker7a_omitted_link_values_default_overhead_charges_materialized_bytes() -> TestResult {
    let default_val = "v".repeat(40);
    let (types, cell, slice) = doc_node_fixture(Some(&default_val))?;
    let catalog = TypeCatalog::new(&types);
    let omitted = linked_output(&[doc_link("rel", "N2", None)])?;
    let materialized = linked_output(&[doc_link("rel", "N2", Some(json!({"note": default_val})))])?;
    let exact_materialized_bytes =
        u64::try_from(norn_ir::canonical::canonical_json_of(&materialized)?.len())?;
    let turn = main_turn("turn-default-overhead".to_owned(), 1_000);
    let too_tight = EnvelopeLimits {
        max_output_bytes: exact_materialized_bytes.saturating_sub(1),
        ..EnvelopeLimits::V1
    };
    let refusal =
        decision_cell_commit_with_host(&cell, &catalog, &slice, &turn, &omitted, &too_tight)
            .expect_err("omitted values default expansion must exceed tight cap");
    assert_eq!(refusal.code(), "decision.invalid_output");
    assert!(refusal.to_string().contains("envelope bytes"));

    let exact_cap = EnvelopeLimits {
        max_output_bytes: exact_materialized_bytes,
        ..EnvelopeLimits::V1
    };
    let admitted =
        decision_cell_commit_with_host(&cell, &catalog, &slice, &turn, &omitted, &exact_cap)?;
    assert_eq!(admitted.links.len(), 1);
    Ok(())
}

#[test]
fn r2_blocker7b_metered_host_commit_charges_turn_envelope() -> TestResult {
    let (types, cell, slice) = doc_node_fixture(Some("ok"))?;
    let catalog = TypeCatalog::new(&types);
    let turn = main_turn("turn-metered-host".to_owned(), 1_000);
    let mut meter = TurnEnvelopeMeter::new(TurnEnvelopeLimits {
        max_events: 2,
        max_commands: 4,
        max_timers: 4,
    });
    let two_links = linked_output(&[doc_link("rel", "N2", None), doc_link("rel", "N3", None)])?;
    let first = decision_cell_commit_with_host_and_meter(
        &cell, &catalog, &slice, &turn, &two_links, &mut meter,
    )?;
    assert_eq!(first.links.len(), 2);
    assert_eq!(meter.used().events, 2);

    let third_link = linked_output(&[doc_link("rel", "N4", None)])?;
    let refusal = decision_cell_commit_with_host_and_meter(
        &cell,
        &catalog,
        &slice,
        &turn,
        &third_link,
        &mut meter,
    )
    .expect_err("metered host commit past aggregate limit must refuse");
    assert!(matches!(
        refusal,
        DecisionRefusal::TurnEnvelopeExceeded {
            kind: EnvelopeKind::Events,
            limit: 2,
            actual: 3,
        }
    ));
    assert_eq!(meter.used().events, 2);
    Ok(())
}

fn r3_blocker4_actions() -> TestResult<[ActionRoot; 2]> {
    let base = |id: &str, extra: Value| -> TestResult<ActionRoot> {
        let mut obj = json!({
            "actionId": id,
            "scopeRequired": ["orgId", "environmentId"],
            "idempotent": true,
            "ledgered": true,
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "properties": {"item_id": {"type": "string"}, "grp": {"type": "string"}},
                "required": ["item_id", "grp"]
            },
            "outputSchema": {"type": "object", "additionalProperties": false, "properties": {}},
            "writes": [{"entityKind": "doc.Item", "change": "created"}],
            "effectProgram": {
                "kind": "upsert_input_object",
                "objectIdField": "item_id",
                "objectKind": "doc.Item",
                "entityArtifactId": "doc.Item.entity",
                "entityArtifactVersion": "1.0.0"
            }
        });
        if let (Some(dst), Some(src)) = (obj.as_object_mut(), extra.as_object()) {
            for (k, v) in src {
                dst.insert(k.clone(), v.clone());
            }
        }
        Ok(serde_json::from_value(obj)?)
    };
    let pred = base(
        "doc.item.pred_check",
        json!({"slice": [{"name": "rows", "objectType": "doc.Item", "key": {"predicate": {"filter": {"grp": "grp"}, "maxItems": 1}}}]}),
    )?;
    let agg = base(
        "doc.item.agg_check",
        json!({
            "aggregates": [{"name": "cnt", "objectType": "doc.Item", "filter": {"grp": "grp"}, "aggregate": {"kind": "count"}, "maxItems": 1}],
            "preconditions": ["aggregates.cnt <= 1"]
        }),
    )?;
    Ok([pred, agg])
}

#[test]
fn r3_blocker4_hidden_row_past_max_items_plus_one_conceals_as_target_not_found() -> TestResult {
    let authorizer = Authorizer {
        hidden_key: Some("R3"),
    };
    let types: Vec<ObjectTypeDef> = serde_json::from_value(json!([{
        "name": "doc.Item",
        "properties": [
            {"id": "item_id", "type": {"kind": "text"}},
            {"id": "grp", "type": {"kind": "text"}}
        ]
    }]))?;
    let catalog = TypeCatalog::new(&types);
    let mut cell = new_cell().with_types(types.clone());
    for id in ["R1", "R2", "R3"] {
        put_fact(
            &mut cell,
            "doc.Item",
            id,
            json!({"item_id": id, "grp": "g"}),
        )?;
    }
    let actions = r3_blocker4_actions()?;
    for (idx, action) in actions.iter().enumerate() {
        let request = ActionCall {
            action,
            action_artifact_id: if idx == 0 {
                "doc.item.pred_check.action"
            } else {
                "doc.item.agg_check.action"
            },
            action_version: "1.0.0",
            scope: demo_scope(),
            actor: "operator".to_owned(),
            approved_intent: None,
            input: serde_json::from_value(json!({"item_id": format!("W{idx}"), "grp": "g"}))?,
            idempotency_key: format!("r3-b4-mem-{idx}"),
            object_type: None,
            turn: main_turn(format!("t-b4-mem-{idx}"), 1_000),
            trace: None,
        };
        let refusal = commit_action(&mut cell, &catalog, &request, &authorizer)
            .expect_err("hidden row past maxItems + 1 must conceal");
        assert!(
            matches!(refusal, ActionRefusal::TargetNotFound),
            "case {idx}: expected TargetNotFound, got {refusal:?}"
        );
    }
    Ok(())
}

/// AUTH-INDEPENDENT-PERSON: an approval binds the predicate membership
/// its commit was decided on, which also decides the markings its writes
/// inherit. A new member in the window that overlaps nothing changes the
/// prepared commit, and the commit under the earlier approval is refused.
#[test]
fn approved_intent_binds_predicate_membership() -> TestResult {
    let types = schedule_types()?;
    let rule = make_batch_rule(1)?;
    let catalog = TypeCatalog::new(&types).with_action_rules(std::slice::from_ref(&rule));
    let action = schedule_action(50, false)?;
    let mut cell = seeded_cell()?;
    let request = plan_call(&action)?;
    let norn_kernel::Prepared::Commit(granted) =
        norn_kernel::prepare_action_intent(&cell, &catalog, &request, &ALLOW)
            .map_err(|refusal| format!("{refusal:?}"))?
    else {
        return Err("the call reaches its commit point".into());
    };
    put_fact(
        &mut cell,
        "schedule.Commitment",
        "C9",
        json!({
            "commitment_id": "C9",
            "agent_id": "A1",
            "starts_at": "2026-11-23T14:00:00Z",
            "ends_at": "2026-11-23T15:00:00Z",
            "start_min": 840,
            "end_min": 900,
            "hours": 1.00
        }),
    )?;
    let refused = commit_action(
        &mut cell,
        &catalog,
        &ActionCall {
            approved_intent: Some(granted.digest),
            ..request
        },
        &ALLOW,
    );
    assert!(
        matches!(&refused, Err(refusal) if refusal.code() == "action.approved_intent_changed"),
        "{refused:?}"
    );
    Ok(())
}
