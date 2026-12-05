#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::pedantic,
    missing_docs,
    reason = "integration-test crate"
)]
#![deny(
    clippy::match_wildcard_for_single_variants,
    clippy::format_collect,
    clippy::format_push_string,
    clippy::inefficient_to_string,
    clippy::large_types_passed_by_value,
    clippy::needless_pass_by_value,
    clippy::large_futures
)]

//! `norn-decisions` behaviour beyond the corpus: determinism and replay,
//! insertion-independent map order, exact numeric goldens,
//! typed strict-error and budget details, input binding and schema checks,
//! sub-decision closure admission, and the engine pin.

use super::support;

use std::collections::BTreeMap;

use super::support::{admit_fixture, binding, member, num, read_json, repo_root, rule, run, value};
use norn_decisions::{
    AdmissionError, AdmittedDecision, DecisionError, ENGINE_TAG, StrictSite, evaluate,
    evaluate_explained_with_fact_check,
};
#[cfg(not(target_arch = "wasm32"))]
use norn_expr::{EnvOptions, Type, ZenTypeEnv};
use norn_expr::{EvaluationBudget, Expression, Value};
use norn_ir::{PropertyAdditivity, PropertyType, Rounding, RuntimeValue, WholeNumber};
#[cfg(not(target_arch = "wasm32"))]
use norn_testkit::hegel::{Hegel, Settings, TestCase, generators as gs};
use serde_json::{Value as Json, json};
#[cfg(not(target_arch = "wasm32"))]
use zen_engine::scaled::Rounding as EngineRounding;

#[cfg(not(target_arch = "wasm32"))]
fn generated(property: impl FnMut(TestCase)) {
    Hegel::new(property)
        .settings(Settings::new().test_cases(256))
        .run();
}

#[cfg(not(target_arch = "wasm32"))]
fn integers<T: gs::Integer>(range: std::ops::RangeInclusive<T>) -> gs::IntegerGenerator<T> {
    gs::integers::<T>()
        .min_value(*range.start())
        .max_value(*range.end())
}

fn run_default(decision: &AdmittedDecision, slice: Value) -> Outcome {
    run(decision, slice, event(), EvaluationBudget::default())
}

fn corpus(name: &str) -> Json {
    read_json(
        &repo_root()
            .join("crates/norn-decisions/tests/zen_corpus")
            .join(name),
    )
}

fn closed(properties: &Json) -> Json {
    let required: Vec<Json> = properties
        .as_object()
        .unwrap()
        .keys()
        .map(|key| Json::String(key.clone()))
        .collect();
    json!({ "type": "object", "properties": properties, "required": required, "additionalProperties": false })
}

/// A decide rule whose single expression node emits `commands` (items
/// `{actionId: string, value?: number}`).
fn decision_node(id: &str, content: Json) -> Json {
    let mut node = json!({ "id": id, "name": id, "type": "decisionNode" });
    node["content"] = content;
    node
}

fn insert_call(root: &mut Json, id: &str, content: Json) {
    root["graph"]["nodes"]
        .as_array_mut()
        .unwrap()
        .insert(1, decision_node(id, content));
    root["graph"]["edges"][0]["targetId"] = json!(id);
    root["graph"]["edges"].as_array_mut().unwrap().push(json!({
        "id": format!("e_{id}"), "sourceId": id, "targetId": "x"
    }));
}

fn commands_rule(rule_id: &str, slice: &Json, commands: &str) -> Json {
    let command = json!({
        "type": "object",
        "properties": { "actionId": { "type": "string" }, "value": { "type": "number" } },
        "required": ["actionId"],
        "additionalProperties": false
    });
    let record = closed(&json!({ "id": { "type": "string" } }));
    json!({
        "ruleId": rule_id,
        "ruleVersion": "2.0",
        "contract": "decide",
        "inputSchema": closed(&json!({ "slice": slice, "event": closed(&json!({ "kind": { "type": "string" } })) })),
        "outputSchema": closed(&json!({
            "facts": { "type": "array", "items": record },
            "commands": { "type": "array", "items": command },
            "timers": { "type": "array", "items": record }
        })),
        "scopeRequired": [],
        "graph": {
            "nodes": [
                { "id": "in", "name": "in", "type": "inputNode" },
                { "id": "x", "name": "x", "type": "expressionNode", "content": { "expressions": [
                    { "id": "f", "key": "facts", "value": "[]" },
                    { "id": "c", "key": "commands", "value": commands },
                    { "id": "t", "key": "timers", "value": "[]" }
                ] } },
                { "id": "out", "name": "out", "type": "outputNode" }
            ],
            "edges": [
                { "id": "e1", "sourceId": "in", "targetId": "x" },
                { "id": "e2", "sourceId": "x", "targetId": "out" }
            ]
        }
    })
}

/// A record parsed exactly from JSON text.
fn exact_record(text: &str) -> norn_ir::RuntimeObject {
    match RuntimeValue::from_json_text(text).unwrap() {
        RuntimeValue::Object(record) => record,
        other @ (RuntimeValue::Null
        | RuntimeValue::Bool(_)
        | RuntimeValue::Number(_)
        | RuntimeValue::String(_)
        | RuntimeValue::Array(_)) => panic!("not a record: {other:?}"),
    }
}

fn admit_inline(rule_json: &Json) -> AdmittedDecision {
    AdmittedDecision::admit(&rule(rule_json), &BTreeMap::new(), binding()).unwrap()
}

fn event() -> Value {
    Value::object([("kind", Value::from("k"))])
}

#[test]
fn a_host_fact_refusal_happens_before_patch_lowering_and_returns_no_effects() {
    let mut source = commands_rule(
        "demo.checked_patch",
        &closed(&json!({})),
        "[{actionId: 'notify'}]",
    );
    source["outputSchema"]["properties"]["facts"]["items"] = closed(&json!({
        "op": {"type": "string", "enum": ["patch"]},
        "objectType": {"type": "string", "enum": ["demo.Order"]},
        "key": {"type": "string"},
        "patch": closed(&json!({"half": {"type": "number"}}))
    }));
    source["graph"]["nodes"][1]["content"]["expressions"][0]["value"] =
        json!("[{op: 'patch', objectType: 'demo.Order', key: 'o1', patch: {half: 1.25}}]");
    let decision = admit_inline(&source);
    let slice = decision
        .validate_slice(Value::object(std::iter::empty::<(&str, Value)>()))
        .unwrap();
    let event = decision.type_event(event()).unwrap();
    let mut checked = 0;
    let result = evaluate_explained_with_fact_check(
        &decision,
        &slice,
        &event,
        EvaluationBudget::default(),
        |record| {
            checked += 1;
            assert_eq!(
                record.get("op").and_then(RuntimeValue::as_str),
                Some("patch")
            );
            assert_eq!(
                record.get("patch").unwrap().get("half"),
                Some(&RuntimeValue::from_json_text("1.25").unwrap())
            );
            Err("effective property refused".to_owned())
        },
    );
    assert_eq!(checked, 1);
    assert_eq!(
        result,
        Err(DecisionError::FactContract {
            path: "output.facts[0]".to_owned(),
            reason: "effective property refused".to_owned(),
        })
    );
}

#[test]
fn reorder_replays_with_exact_fuel() {
    let fixture = corpus("reorder_decision.json");
    let decision = admit_fixture(&fixture).unwrap();
    let readmitted = admit_fixture(&fixture).unwrap();
    assert_eq!(readmitted.binding(), decision.binding());
    assert_eq!(readmitted.engine_tag(), ENGINE_TAG);
    let event = value(&json!({"quantity":100,"unitCost":50}));
    for on_hand in 0..=20 {
        for reorder_point in 0..=20 {
            let slice = value(
                &json!({"sku":{"skuId":"sku-1","onHand":on_hand,"reorderPoint":reorder_point,"status":"active"}}),
            );
            let evaluate = |decision, budget| run(decision, slice.clone(), event.clone(), budget);
            let first = evaluate(&decision, EvaluationBudget::default()).unwrap();
            let limit = first
                .units_used
                .checked_sub(1)
                .expect("positive fuel usage");
            for admission in [&decision, &readmitted] {
                assert_eq!(
                    evaluate(admission, EvaluationBudget::new(first.units_used)).as_ref(),
                    Ok(&first)
                );
                let refused = evaluate(admission, EvaluationBudget::new(limit));
                assert!(
                    matches!(refused, Err(DecisionError::BudgetExhausted { limit: bound, used: needed }) if bound == limit && needed > limit),
                    "{refused:?}"
                );
            }
        }
    }
}

#[test]
fn map_order_does_not_depend_on_hash_seeds_above_the_small_map_threshold() {
    // 40 keys: above zen's 32-key small-map threshold, where only the fork's
    // `deterministic-maps` keeps iteration in insertion (here: key) order.
    let keys: Vec<String> = (0..40).rev().map(|index| format!("k{index:02}")).collect();
    let properties: serde_json::Map<String, Json> = keys
        .iter()
        .map(|key| (key.clone(), json!({ "type": "integer" })))
        .collect();
    let slice_schema = closed(&json!({ "big": closed(&Json::Object(properties)) }));
    let decision = admit_inline(&commands_rule(
        "demo.rule.keys",
        &slice_schema,
        "map(keys(slice.big), {actionId: #})",
    ));
    let big = Value::Object(
        keys.iter()
            .enumerate()
            .map(|(index, key)| (key.clone(), Value::from(i64::try_from(index).unwrap())))
            .collect(),
    );
    let slice = Value::object([("big", big)]);
    let mut sorted = keys;
    sorted.sort();
    let expected: Vec<Value> = sorted
        .iter()
        .map(|key| Value::object([("actionId", Value::from(key.as_str()))]))
        .collect();
    for _ in 0..4 {
        let output = run_default(&decision, slice.clone()).unwrap();
        assert_eq!(member(&output, "commands"), expected);
    }
}

#[test]
fn numeric_goldens_are_exact() {
    let slice_schema = closed(&json!({ "a": { "type": "number" }, "b": { "type": "number" } }));
    let decision = admit_inline(&commands_rule(
        "demo.rule.numbers",
        &slice_schema,
        "[{actionId: 'sum', value: slice.a + slice.b}, {actionId: 'product', value: slice.a * slice.b}, {actionId: 'quotient', value: slice.a / slice.b}]",
    ));
    let cases = [
        // (a, b, sum, product, quotient)
        ("0.1", "0.2", "0.3", "0.02", "0.5"),
        ("12.50", "4", "16.5", "50", "3.125"),
        ("7", "2", "9", "14", "3.5"),
        // 2^53 is the largest integer every neighbour of which f64 keeps.
        (
            "9007199254740991",
            "1",
            "9007199254740992",
            "9007199254740991",
            "9007199254740991",
        ),
        ("-1.5", "0.5", "-1", "-0.75", "-3"),
    ];
    for (a, b, sum, product, quotient) in cases {
        let slice = Value::object([("a", num(a)), ("b", num(b))]);
        let output = run_default(&decision, slice).unwrap();
        let expected: Vec<Value> = [("sum", sum), ("product", product), ("quotient", quotient)]
            .into_iter()
            .map(|(id, number)| {
                Value::object([("actionId", Value::from(id)), ("value", num(number))])
            })
            .collect();
        assert_eq!(member(&output, "commands"), expected, "a = {a}, b = {b}");
    }
}

#[test]
fn outputs_beyond_f64_are_exact() {
    let decision = admit_inline(&commands_rule(
        "demo.rule.exact",
        &closed(&json!({ "a": { "type": "number" } })),
        "[{actionId: 'sum', value: slice.a + 1}, {actionId: 'money', value: slice.a / 4 + 0.01}]",
    ));
    let slice = Value::object([("a", num("9007199254740992"))]);
    let output = run_default(&decision, slice).unwrap();
    assert_eq!(
        member(&output, "commands"),
        vec![
            Value::object([
                ("actionId", Value::from("sum")),
                ("value", num("9007199254740993")),
            ]),
            Value::object([
                ("actionId", Value::from("money")),
                ("value", num("2251799813685248.01")),
            ]),
        ]
    );
    assert_eq!(
        output.output.commands[0]["value"],
        RuntimeValue::Number("9007199254740993".parse().unwrap())
    );
}

#[test]
fn strict_refusal_identifies_its_decision_site() {
    for (fixture, expected) in [
        (
            "strict_table_deny_row.json",
            (StrictSite::DecisionTableInput, "gate", "c_over"),
        ),
        (
            "strict_switch.json",
            (StrictSite::SwitchCondition, "route", "big"),
        ),
    ] {
        let decision = admit_fixture(&corpus(fixture)).unwrap();
        let slice = Value::object([("amount", num("5")), ("limit", num("0"))]);
        let err = run_default(&decision, slice).unwrap_err();
        let DecisionError::Strict {
            site, node_id, id, ..
        } = err
        else {
            panic!("{fixture}: expected strict refusal, got {err:?}");
        };
        assert_eq!((site, node_id.as_str(), id.as_str()), expected, "{fixture}");
    }
}

#[test]
fn inputs_are_bound_to_their_decision_and_schema() {
    let numbers = admit_fixture(&corpus("expression_node.json")).unwrap();
    let defaults = admit_fixture(&corpus("defaults.json")).unwrap();
    let slice = numbers
        .validate_slice(Value::object([("amount", num("1"))]))
        .unwrap();
    let event = numbers
        .type_event(Value::object([("kind", Value::from("k"))]))
        .unwrap();
    assert!(matches!(
        evaluate(&defaults, &slice, &event, EvaluationBudget::default()),
        Err(DecisionError::InputBinding { .. })
    ));
    for bad in [
        Value::object([("amount", Value::from("1"))]),
        Value::object([("amount", num("1")), ("extra", Value::Null)]),
        Value::object::<&str>([]),
    ] {
        assert!(
            matches!(
                numbers.validate_slice(bad.clone()),
                Err(DecisionError::InputSchema {
                    member: "slice",
                    ..
                })
            ),
            "{bad:?}"
        );
    }
}

fn sub_decision(rule_id: &str, calls: Option<&str>) -> Json {
    let record = closed(&json!({ "n": { "type": "number" } }));
    let mut nodes = vec![json!({ "id": "in", "name": "in", "type": "inputNode" })];
    let mut edges = Vec::new();
    let mut last = "in";
    if let Some(key) = calls {
        nodes.push(json!({ "id": "call", "name": "call", "type": "decisionNode", "content": { "key": key } }));
        edges.push(json!({ "id": "e_call", "sourceId": "in", "targetId": "call" }));
        last = "call";
    }
    nodes.push(json!({ "id": "out", "name": "out", "type": "outputNode" }));
    edges.push(json!({ "id": "e_out", "sourceId": last, "targetId": "out" }));
    json!({
        "ruleId": rule_id,
        "ruleVersion": "2.0",
        "contract": "sub_decision",
        "inputSchema": record,
        "outputSchema": record,
        "scopeRequired": [],
        "graph": { "nodes": nodes, "edges": edges }
    })
}

type Outcome = Result<norn_decisions::Evaluated, DecisionError>;
type Built<T> = Result<T, Box<dyn std::error::Error>>;

/// A decide graph over `slice` that calls the ordinary helper `demo.helper`
/// on `input_field`, binds its result to `called`, and emits `commands`.
fn caller(slice: &Json, input_field: &str, commands: &str) -> Built<Json> {
    let mut root = commands_rule("demo.rule.caller", slice, commands);
    insert_call(
        &mut root,
        "call",
        json!({
            "key": "demo.helper", "inputField": input_field, "outputPath": "called", "passThrough": true
        }),
    );
    Ok(root)
}

/// The helper `demo.helper`: one expression node computing `expressions`
/// (passing its input through when `pass_through`) between closed `input`
/// and `output` records.
fn helper(input: &Json, output: &Json, expressions: &Json, pass_through: bool) -> Built<Json> {
    let mut helper = sub_decision("demo.rule.helper", None);
    helper["inputSchema"] = closed(input);
    helper["outputSchema"] = closed(output);
    helper["graph"]["nodes"]
        .as_array_mut()
        .ok_or("helper nodes")?
        .insert(
            1,
            json!({ "id": "body", "name": "body", "type": "expressionNode", "content": {
                "expressions": expressions, "passThrough": pass_through
            } }),
        );
    helper["graph"]["edges"] = json!([
        { "id": "e_in", "sourceId": "in", "targetId": "body" },
        { "id": "e_out", "sourceId": "body", "targetId": "out" }
    ]);
    Ok(helper)
}

/// Admits `root` with `helper` as `demo.helper` and evaluates it on `slice`.
fn call_outcome(root: &Json, helper: &Json, slice: &Json) -> Built<Outcome> {
    let subs = BTreeMap::from([("demo.helper".to_owned(), rule(helper))]);
    let decision = AdmittedDecision::admit(&rule(root), &subs, binding())?;
    Ok(run_default(&decision, value(slice)))
}

/// `{n: 2}` passed on `input_field` to a helper declaring
/// `{n: number} -> {approved: boolean}` that computes `approved` as
/// `approved`.
fn approval_outcome(input_field: &str, approved: &str, pass_through: bool) -> Built<Outcome> {
    let n = json!({ "n": { "type": "number" } });
    call_outcome(
        &caller(&closed(&n), input_field, "[]")?,
        &helper(
            &n,
            &json!({ "approved": { "type": "boolean" } }),
            &json!([{ "id": "a", "key": "approved", "value": approved }]),
            pass_through,
        )?,
        &json!({ "n": 2 }),
    )
}

/// The `actionId` of the single command an evaluation emitted.
fn action_id(outcome: &Outcome) -> Option<String> {
    match outcome
        .as_ref()
        .ok()?
        .output
        .commands
        .first()?
        .get("actionId")?
    {
        RuntimeValue::String(id) => Some(id.clone()),
        RuntimeValue::Null
        | RuntimeValue::Bool(_)
        | RuntimeValue::Number(_)
        | RuntimeValue::Array(_)
        | RuntimeValue::Object(_) => None,
    }
}

/// Whether the evaluation was refused at the root's `call` node.
fn refused_at_call(outcome: &Outcome) -> bool {
    let Err(DecisionError::Engine { node_id, .. }) = outcome else {
        return false;
    };
    node_id == "call"
}

/// an ordinary (non-fold) sub-decision is held to its declared
/// input and output records at every invocation, not only fold steps.
#[test]
fn ordinary_sub_decisions_are_held_to_their_declared_schemas() -> Built<()> {
    for (input, expression, pass_through, accepts) in [
        ("slice", "n > 0", false, true),
        ("", "true", false, false),
        ("{n: 'two'}", "true", false, false),
        ("slice", "'yes'", false, false),
        ("slice", "n > 0", true, false),
    ] {
        let outcome = approval_outcome(input, expression, pass_through)?;
        if accepts {
            assert!(outcome.is_ok(), "{outcome:?}");
        } else {
            assert!(
                refused_at_call(&outcome),
                "{input} -> {expression}, {pass_through}: {outcome:?}"
            );
        }
    }

    Ok(())
}

/// a helper runs on its declared members only. An undeclared caller
/// member is absent inside the helper, so no value of it can change the
/// helper's result; declared members still flow through.
#[test]
fn an_undeclared_caller_member_cannot_reach_a_helper() -> Built<()> {
    let root = caller(
        &closed(&json!({ "n": { "type": "number" }, "extra": { "type": "string" } })),
        "slice",
        "[{actionId: called.seen}]",
    )?;
    let helper = helper(
        &json!({ "n": { "type": "number" } }),
        &json!({ "seen": { "type": "string" } }),
        &json!([{
            "id": "s",
            "key": "seen",
            "value": "extra == null and n == 2 ? 'declared only' : 'leaked'"
        }]),
        false,
    )?;
    for extra in ["a", "b"] {
        let outcome = call_outcome(&root, &helper, &json!({ "n": 2, "extra": extra }))?;
        assert_eq!(
            action_id(&outcome).as_deref(),
            Some("declared only"),
            "{extra}"
        );
    }
    Ok(())
}

/// a temporal value crosses a helper boundary in the canonical string
/// form its `string` schema checked, in both directions: the helper and its
/// caller apply string operations to it.
#[test]
fn temporal_values_cross_helper_boundaries_as_checked_strings() -> Built<()> {
    let day = json!({ "day": { "type": "string" } });
    let root = caller(
        &closed(&json!({})),
        "{day: date('2026-01-02')}",
        "[{actionId: called.day + '|' + called.tag}]",
    )?;
    let helper = helper(
        &day,
        &json!({ "day": { "type": "string" }, "tag": { "type": "string" } }),
        &json!([
            { "id": "d", "key": "day", "value": "date(day)" },
            { "id": "t", "key": "tag", "value": "day + '!'" }
        ]),
        false,
    )?;
    let outcome = call_outcome(&root, &helper, &json!({}))?;
    assert_eq!(
        action_id(&outcome).as_deref(),
        Some("2026-01-02|2026-01-02!")
    );
    Ok(())
}

#[test]
fn malformed_fold_is_refused_instead_of_an_ordinary_sub_decision() {
    let fixture = corpus("reorder_decision.json");
    let mut root = rule(&fixture);
    let node = root
        .graph
        .as_mut()
        .unwrap()
        .nodes
        .iter_mut()
        .find_map(|node| {
            if let norn_ir::JdmNode::DecisionNode { content, .. } = node {
                Some(content)
            } else {
                None
            }
        })
        .unwrap();
    node.ordered_fold = Some(norn_ir::jdm::OrderedFold {
        semantics_version: "1.0".to_owned(),
        order: vec![],
        identity: "id".to_owned(),
        item_schema: BTreeMap::new(),
        accumulator_schema: BTreeMap::new(),
        initial: norn_ir::ZenExpression("{}".to_owned()),
        max_items: 1,
        max_accumulator_bytes: 100,
        arithmetic: norn_ir::jdm::FoldArithmetic {
            scale: 0,
            rounding: norn_ir::Rounding::Refuse,
        },
    });
    let subs = BTreeMap::from([(
        "retail.reorder_priority.rule".to_owned(),
        rule(&fixture["subDecisions"]["retail.reorder_priority.rule"]),
    )]);
    assert!(matches!(
        AdmittedDecision::admit(&root, &subs, binding()),
        Err(AdmissionError::InvalidSchema { .. })
    ));
}

#[test]
fn the_sub_decision_closure_is_exact_and_bounded() {
    let fixture = corpus("reorder_decision.json");
    let root = rule(&fixture);
    let priority = rule(&fixture["subDecisions"]["retail.reorder_priority.rule"]);
    let admit = |subs: &[(&str, &Json)]| {
        let subs: BTreeMap<String, norn_ir::RuleRoot> = subs
            .iter()
            .map(|(key, sub)| ((*key).to_owned(), rule(sub)))
            .collect();
        AdmittedDecision::admit(&root, &subs, binding())
    };

    assert!(matches!(
        admit(&[]),
        Err(AdmissionError::UnresolvedSubDecision { .. })
    ));
    let unused = sub_decision("demo.rule.unused", None);
    let mut subs = BTreeMap::new();
    subs.insert("retail.reorder_priority.rule".to_owned(), priority.clone());
    subs.insert("demo.unused".to_owned(), rule(&unused));
    assert!(matches!(
        AdmittedDecision::admit(&root, &subs, binding()),
        Err(AdmissionError::UnusedSubDecision { key }) if key == "demo.unused"
    ));

    // The root must be a decide graph and every sub-decision a sub_decision.
    assert!(matches!(
        AdmittedDecision::admit(&priority, &BTreeMap::new(), binding()),
        Err(AdmissionError::WrongContract {
            expected: "decide",
            ..
        })
    ));
    let mut wrong = BTreeMap::new();
    wrong.insert("retail.reorder_priority.rule".to_owned(), root.clone());
    assert!(matches!(
        AdmittedDecision::admit(&root, &wrong, binding()),
        Err(AdmissionError::WrongContract {
            expected: "sub_decision",
            ..
        })
    ));

    // A self-recursive sub-decision exceeds the depth bound at load time.
    let mut looped = root.clone();
    let graph = looped.graph.as_mut().unwrap();
    for node in &mut graph.nodes {
        if let norn_ir::jdm::JdmNode::DecisionNode { content, .. } = node {
            content.key = "demo.loop".to_owned();
        }
    }
    let looping = sub_decision("demo.rule.loop", Some("demo.loop"));
    let mut subs = BTreeMap::new();
    subs.insert("demo.loop".to_owned(), rule(&looping));
    assert!(matches!(
        AdmittedDecision::admit(&looped, &subs, binding()),
        Err(AdmissionError::SubDecisionBound { .. })
    ));
}

#[test]
fn engine_tag_is_the_qualified_pin() {
    let pin = read_json(&repo_root().join("crates/norn-skeleton-guard/zen-pin.json"));
    assert_eq!(pin["fork"]["tag"].as_str(), Some(ENGINE_TAG));
}

#[test]
fn admission_rechecks_bounded_string_literals_at_syntax_only_sites() {
    let baseline = |source| commands_rule("demo.rule.string_budget", &closed(&json!({})), source);
    let valid = "[{actionId: 'x', value: len(tokens(input.s, 'alnum', 8, 16))}]";
    assert!(AdmittedDecision::admit(&rule(&baseline(valid)), &BTreeMap::new(), binding()).is_ok());

    let dynamic = "take(input.s, input.limit)";
    let invalid_table = |field: Option<&str>, input_field: Option<&str>| {
        let mut table = json!({
            "id": "x", "name": "x", "type": "decisionTableNode",
            "content": {
                "hitPolicy": "first",
                "inputs": [{ "id": "i", "name": "Input" }],
                "outputs": [{ "id": "o", "name": "Output", "field": "commands" }],
                "rules": [{ "_id": "r", "i": "true", "o": "[]" }]
            }
        });
        if let Some(field) = field {
            table["content"]["inputs"][0]["field"] = json!(field);
        }
        if let Some(field) = input_field {
            table["content"]["inputField"] = json!(field);
        }
        table
    };
    let mut expression = baseline("[]")["graph"]["nodes"][1].clone();
    expression["content"]["inputField"] = json!(dynamic);
    let mut child = baseline("[]");
    child["ruleId"] = json!("demo.rule.bounded_child");
    child["contract"] = json!("sub_decision");
    let helper = BTreeMap::from([("demo.rule.bounded_child".to_owned(), rule(&child))]);
    for (site, node, subs) in [
        ("expression input", expression, BTreeMap::new()),
        (
            "table column",
            invalid_table(Some("tokens(input.s, 'alnum', input.limit, 16)"), None),
            BTreeMap::new(),
        ),
        (
            "table input",
            invalid_table(None, Some(dynamic)),
            BTreeMap::new(),
        ),
        (
            "helper input",
            decision_node(
                "x",
                json!({"key": "demo.rule.bounded_child", "inputField": dynamic}),
            ),
            helper,
        ),
    ] {
        let mut root = baseline("[]");
        root["graph"]["nodes"][1] = node;
        let verdict = AdmittedDecision::admit(&rule(&root), &subs, binding());
        assert!(
            matches!(verdict, Err(AdmissionError::InvalidExpression { .. })),
            "{site}: {verdict:?}"
        );
    }
    for source in [
        "[{actionId: 'x', value: len(tokens(input.s, 'alnum', input.limit, 16))}]",
        "[{actionId: 'x', value: len(tokens(input.s, 'alnum', 257, 16))}]",
        "[{actionId: 'x', value: take(input.s, 16385)}]",
    ] {
        let verdict =
            AdmittedDecision::admit(&rule(&baseline(source)), &BTreeMap::new(), binding());
        assert!(
            matches!(verdict, Err(AdmissionError::InvalidExpression { .. })),
            "{source}: {verdict:?}"
        );
    }
}

#[test]
fn inputs_validated_under_another_version_of_the_rule_are_refused() {
    let v1 = commands_rule(
        "demo.rule.versioned",
        &closed(&json!({ "a": { "type": "number" } })),
        "[]",
    );
    let mut v2 = v1.clone();
    v2["inputSchema"]["properties"]["slice"] = closed(&json!({ "a": { "type": "integer" } }));
    let (v1, v2) = (admit_inline(&v1), admit_inline(&v2));
    let slice = v1
        .validate_slice(Value::object([("a", num("1.5"))]))
        .unwrap();
    let event = v1.type_event(event()).unwrap();
    assert!(evaluate(&v1, &slice, &event, EvaluationBudget::default()).is_ok());
    assert!(matches!(
        evaluate(&v2, &slice, &event, EvaluationBudget::default()),
        Err(DecisionError::InputBinding { .. })
    ));
    // An independent admission of the identical rule accepts it.
    let same = admit_inline(&commands_rule(
        "demo.rule.versioned",
        &closed(&json!({ "a": { "type": "number" } })),
        "[]",
    ));
    assert!(evaluate(&same, &slice, &event, EvaluationBudget::default()).is_ok());
}

#[test]
fn decide_members_must_be_required_and_sub_decision_schemas_closed() {
    let mut optional = commands_rule("demo.rule.optional", &closed(&json!({})), "[]");
    optional["outputSchema"]["required"] = json!(["facts", "commands"]);
    assert!(matches!(
        AdmittedDecision::admit(&rule(&optional), &BTreeMap::new(), binding()),
        Err(AdmissionError::InvalidSchema { .. })
    ));

    let fixture = corpus("reorder_decision.json");
    let root = rule(&fixture);
    let mut priority = fixture["subDecisions"]["retail.reorder_priority.rule"].clone();
    let path = repo_root().join(priority["ruleFile"].as_str().unwrap());
    priority = read_json(&path)["payload"].clone();
    priority["inputSchema"]["additionalProperties"] = json!(true);
    let mut subs = BTreeMap::new();
    subs.insert("retail.reorder_priority.rule".to_owned(), rule(&priority));
    assert!(matches!(
        AdmittedDecision::admit(&root, &subs, binding()),
        Err(AdmissionError::InvalidSchema { .. })
    ));
}

#[test]
fn numeric_defaults_come_from_source_text() {
    let mut root = commands_rule("demo.rule.big_default", &closed(&json!({})), "[]");
    root["graph"]["nodes"][1]["content"]["expressions"]
        .as_array_mut()
        .unwrap()
        .remove(1);
    let no_helpers = BTreeMap::new();
    for number in [
        json!(10000000000000001_u64),
        serde_json::from_str::<Json>("1.00000000000000001").unwrap(),
        json!(12.5),
    ] {
        root["defaults"] = json!({"commands": [{"actionId": "x", "value": number}]});
        let refusal = AdmittedDecision::admit(&rule(&root), &no_helpers, binding());
        assert!(
            matches!(refusal, Err(AdmissionError::InvalidDefault { .. })),
            "{number}"
        );
    }

    for number in ["10000000000000001", "0.9999999999999999"] {
        let authored = format!(r#"{{"commands":[{{"actionId":"x","value":{number}}}]}}"#);
        root["defaults"] = serde_json::from_str(&authored).unwrap();
        let admit = |text| {
            AdmittedDecision::admit_with_defaults(
                &rule(&root),
                &no_helpers,
                binding(),
                Some(&exact_record(text)),
            )
        };
        let decision = admit(&authored).unwrap();
        let output = run_default(&decision, Value::object::<&str>([])).unwrap();
        assert_eq!(
            output.output.commands[0]["value"],
            RuntimeValue::from_json_text(number).unwrap()
        );
        assert!(matches!(
            admit(r#"{"commands":[{"actionId":"x","value":2}]}"#),
            Err(AdmissionError::InvalidDefault { .. })
        ));
    }

    root["defaults"] = json!({"commands": [{"actionId": "x"}]});
    let output = run_default(&admit_inline(&root), Value::object::<&str>([])).unwrap();
    assert_eq!(
        member(&output, "commands"),
        vec![Value::object([("actionId", Value::from("x"))])]
    );
}

fn fold_rules(item: &Json, state: &Json, stages: &[Vec<(&str, &str)>]) -> FoldRules {
    let mut root = commands_rule(
        "example.fold",
        &closed(&json!({"items":{"type":"array","items":item},"initial":state})),
        "[{actionId: 'result', state: result}]",
    );
    root["outputSchema"]["properties"]["commands"]["items"] =
        closed(&json!({"actionId":{"type":"string"},"state":state}));
    insert_call(
        &mut root,
        "fold",
        json!({
            "key": "example.step", "inputField": "slice.items", "outputPath": "result", "passThrough": true
        }),
    );
    let mut root = rule(&root);
    if let norn_ir::JdmNode::DecisionNode { content, .. } =
        &mut root.graph.as_mut().unwrap().nodes[1]
    {
        content.ordered_fold = Some(norn_ir::jdm::OrderedFold {
            semantics_version: "1.0".into(),
            identity: "id".into(),
            order: vec![norn_ir::jdm::FoldOrderKey {
                property: "id".into(),
                kind: norn_ir::jdm::FoldOrderKind::String,
            }],
            item_schema: serde_json::from_value(item.clone()).unwrap(),
            accumulator_schema: serde_json::from_value(state.clone()).unwrap(),
            initial: norn_ir::ZenExpression("slice.initial".into()),
            max_items: 4096,
            max_accumulator_bytes: 1048576,
            arithmetic: norn_ir::jdm::FoldArithmetic {
                scale: 0,
                rounding: norn_ir::Rounding::HalfAwayFromZero,
            },
        });
    }
    let mut helper = sub_decision("example.step", None);
    helper["inputSchema"] =
        closed(&json!({"accumulator":state,"item":item,"index":{"type":"integer"}}));
    helper["outputSchema"] = state.clone();
    let mut nodes = vec![json!({"id":"in","name":"in","type":"inputNode"})];
    let mut edges = Vec::new();
    let mut previous = "in".to_owned();
    for (i, assignments) in stages.iter().enumerate() {
        let id = format!("s{i}");
        let expressions: Vec<Json> = assignments
            .iter()
            .map(|(key, expression)| json!({"id":key,"key":key,"value":expression}))
            .collect();
        nodes.push(json!({"id":id,"name":id,"type":"expressionNode","content":{"expressions":expressions,"passThrough":i+1<stages.len()}}));
        edges.push(json!({"id":format!("e{i}"),"sourceId":previous,"targetId":id}));
        previous = id;
    }
    nodes.push(json!({"id":"out","name":"out","type":"outputNode"}));
    edges.push(json!({"id":"eo","sourceId":previous,"targetId":"out"}));
    helper["graph"] = json!({"nodes":nodes,"edges":edges});
    (
        root,
        BTreeMap::from([("example.step".into(), rule(&helper))]),
    )
}

type FoldRules = (norn_ir::RuleRoot, BTreeMap<String, norn_ir::RuleRoot>);

fn folded(rules: &FoldRules, initial: Json, items: Json) -> Built<RuntimeValue> {
    let admitted = AdmittedDecision::admit(&rules.0, &rules.1, binding())?;
    fold_result(&admitted, initial, items)
}

fn fold_output(decision: &AdmittedDecision, initial: Json, items: Json) -> Outcome {
    let fields = [("items".into(), items), ("initial".into(), initial)];
    let slice = value(&Json::Object(fields.into_iter().collect()));
    run(decision, slice, event(), EvaluationBudget::new(2_000_000))
}

fn fold_result(decision: &AdmittedDecision, initial: Json, items: Json) -> Built<RuntimeValue> {
    Ok(fold_output(decision, initial, items)?.output.commands[0]["state"].clone())
}

/// a fold carries its accumulator in the exact spelling its schema
/// checked: a decomposed string survives the initial value (an empty fold
/// returns it) and every step (each step returns it as a literal; fold
/// arithmetic is numeric, so a step cannot concatenate).
#[test]
fn folds_keep_a_decomposed_accumulator_string_as_spelled() -> Built<()> {
    let decomposed = "e\u{301}";
    let mut rules = fold_rules(
        &closed(&json!({ "id": { "type": "string" } })),
        &closed(&json!({ "label": { "type": "string" } })),
        &[vec![("label", "'e\u{301}'")]],
    );
    let Some(norn_ir::JdmNode::DecisionNode { content, .. }) = rules
        .0
        .graph
        .as_mut()
        .and_then(|graph| graph.nodes.get_mut(1))
    else {
        return Err("the fold node".into());
    };
    content.ordered_fold.as_mut().ok_or("the fold")?.initial =
        norn_ir::ZenExpression("{label: 'e\u{301}'}".into());
    for items in [json!([]), json!([{ "id": "a" }, { "id": "b" }])] {
        let state = folded(&rules, json!({ "label": "unused" }), items)?;
        let label = RuntimeValue::String(decomposed.to_owned());
        let expected = BTreeMap::from([("label".to_owned(), label)]);
        assert_eq!(state, RuntimeValue::Object(expected));
    }
    Ok(())
}

fn capacity_fold() -> FoldRules {
    let item = closed(&json!({"id":{"type":"string"},"capacity":{"type":"integer"}}));
    let state = closed(
        &json!({"demand":{"type":"integer"},"residual":{"type":"integer"},"allocated":{"type":"array","items":{"type":"integer"}}}),
    );
    fold_rules(
        &item,
        &state,
        &[
            vec![(
                "taken",
                "item.capacity > 0 ? (accumulator.demand < item.capacity ? accumulator.demand : item.capacity) : null",
            )],
            vec![
                ("demand", "accumulator.demand - taken"),
                ("residual", "accumulator.residual + item.capacity - taken"),
                ("allocated", "flatten([accumulator.allocated, [taken]])"),
            ],
        ],
    )
}

fn assert_capacity(decision: &AdmittedDecision, demand: i64, capacities: [i64; 2]) {
    let [a, b] = capacities;
    let first = demand.min(a);
    let second = (demand - first).min(b);
    let initial = json!({"demand":demand,"residual":0,"allocated":[]});
    let expected = exact_record(
        &json!({
            "demand":demand-first-second, "residual":a+b-first-second, "allocated":[first,second]
        })
        .to_string(),
    );
    let mut items = [
        json!({"id":"a","capacity":a}),
        json!({"id":"b","capacity":b}),
    ];
    for _ in 0..2 {
        assert_eq!(
            fold_result(decision, initial.clone(), json!(items)).unwrap(),
            RuntimeValue::Object(expected.clone()),
        );
        items.reverse();
    }
}

#[test]
fn allocation_uses_sorted_capacity_and_preserves_residuals() {
    let rules = capacity_fold();
    let decision = AdmittedDecision::admit(&rules.0, &rules.1, binding()).unwrap();
    assert_capacity(&decision, 7, [5, 5]);
    assert_capacity(&decision, 4, [2, 3]);
    #[cfg(not(target_arch = "wasm32"))]
    generated(|tc| {
        let demand = tc.draw(integers(0_i64..=30));
        let capacity = || integers(1_i64..=20);
        assert_capacity(
            &decision,
            demand,
            [tc.draw(capacity()), tc.draw(capacity())],
        );
    });
}

#[test]
fn capacity_refuses_nonpositive_grants_after_a_successful_step() {
    let rules = capacity_fold();
    for capacity in [0, -1] {
        assert!(folded(
            &rules,
            json!({"demand":4,"residual":0,"allocated":[]}),
            json!([{"id":"a","capacity":2},{"id":"b","capacity":capacity},{"id":"c","capacity":8}]),
        ).is_err());
    }
}

fn fifo_fold() -> FoldRules {
    let layer = closed(
        &json!({"id":{"type":"string"},"quantity":{"type":"integer"},"value":{"type":"integer"}}),
    );
    let state = closed(
        &json!({"demand":{"type":"integer"},"value":{"type":"integer"},"layers":{"type":"array","items":layer},"allocations":{"type":"array","items":layer}}),
    );
    let mut rules = fold_rules(
        &layer,
        &state,
        &[
            vec![(
                "taken",
                "accumulator.demand < item.quantity ? accumulator.demand : item.quantity",
            )],
            vec![(
                "cost",
                "taken == item.quantity ? item.value : taken * item.value / item.quantity",
            )],
            vec![
                (
                    "demand",
                    "item.quantity > 0 and item.value >= 0 and accumulator.demand >= 0 ? accumulator.demand - taken : null",
                ),
                ("value", "accumulator.value + cost"),
                (
                    "layers",
                    "flatten([accumulator.layers, taken == item.quantity ? [] : [{id:item.id,quantity:item.quantity-taken,value:item.value-cost}]])",
                ),
                (
                    "allocations",
                    "flatten([accumulator.allocations, taken == 0 ? [] : [{id:item.id,quantity:taken,value:cost}]])",
                ),
            ],
        ],
    );
    let expected: norn_ir::JsonValue =
        serde_json::from_value(json!({"type":"array","items":layer})).unwrap();
    if let Some(norn_ir::JsonValue::Object(properties)) = rules.0.input_schema.get_mut("properties")
        && let Some(norn_ir::JsonValue::Object(slice)) = properties.get_mut("slice")
        && let Some(norn_ir::JsonValue::Object(fields)) = slice.get_mut("properties")
    {
        fields.insert("expected".into(), expected);
    }
    if let norn_ir::JdmNode::ExpressionNode { content, .. } =
        &mut rules.0.graph.as_mut().unwrap().nodes[2]
    {
        content.expressions[1].value=norn_ir::ZenExpression("slice.initial.demand > 0 and result.demand == 0 and (slice.expected == null or result.allocations == slice.expected) ? [{actionId:'result',state:result}] : null".into());
    }
    rules
}

#[test]
fn declared_fifo_matches_all_retained_reference_histories_and_cp1() {
    let (root, helpers) = fifo_fold();
    let admitted = AdmittedDecision::admit(&root, &helpers, binding()).unwrap();
    let cases: Vec<Json> =
        serde_json::from_str(include_str!("fixtures/fold-fifo-oracle.json")).unwrap();
    assert_eq!(cases.len(), 1008);
    for case in cases {
        let mut layers = json!([]);
        let mut last = None;
        for event in case["history"].as_array().unwrap() {
            let quantity = event["quantity"].as_str().unwrap().parse::<i64>().unwrap();
            if event["kind"] == "receipt" {
                layers.as_array_mut().unwrap().push(json!({"id":event["id"],"quantity":quantity,"value":event["value"].as_str().unwrap().parse::<i64>().unwrap()}));
            } else {
                let result = fold_result(
                    &admitted,
                    json!({"demand":quantity,"value":0,"layers":[],"allocations":[]}),
                    layers,
                )
                .unwrap();
                let result: Json =
                    serde_json::from_slice(&result.canonical_json().unwrap()).unwrap();
                assert_eq!(result["demand"], 0);
                layers = result["layers"].clone();
                last = Some(result);
            }
        }
        for (actual, field) in [
            (layers, "layers"),
            (last.unwrap()["allocations"].clone(), "allocations"),
        ] {
            let expected:Vec<Json>=case[field].as_array().unwrap().iter().map(|l|json!({"id":l["receipt"],"quantity":l["quantity"].as_str().unwrap().parse::<i64>().unwrap(),"value":l["value"].as_str().unwrap().parse::<i64>().unwrap()})).collect();
            assert_eq!(actual, json!(expected));
        }
    }
    let result = fold_result(
        &admitted,
        json!({"demand":4,"value":0,"layers":[],"allocations":[]}),
        json!([{"id":"a","quantity":2,"value":20},{"id":"b","quantity":3,"value":60}]),
    )
    .unwrap();
    assert_eq!(result, norn_decisions::value_to_runtime(&value(&json!({"demand":0,"value":60,"layers":[{"id":"b","quantity":1,"value":20}],"allocations":[{"id":"a","quantity":2,"value":20},{"id":"b","quantity":2,"value":40}]}))).unwrap());
}

fn average_fold() -> FoldRules {
    let number = json!({"type":"integer"});
    let issue = closed(
        &json!({"id":{"type":"string"},"quantity":number,"value":number,"rq":number,"rv":number}),
    );
    let item = closed(
        &json!({"id":{"type":"string"},"eventId":{"type":"string"},"kind":{"type":"string","enum":["receipt","delivery","return","transfer"]},"reference":{"type":"string"},"expected":{"type":["integer","null"]},"quantity":number,"value":number}),
    );
    let state = closed(
        &json!({"quantity":number,"value":number,"allocation":number,"issues":{"type":"array","items":issue}}),
    );
    fold_rules(
        &item,
        &state,
        &[
            vec![(
                "prior",
                "item.kind == 'return' ? filter(accumulator.issues, #.id == item.reference)[0] : {id:'',quantity:0,value:0,rq:0,rv:0}",
            )],
            vec![(
                "share",
                "item.kind == 'receipt' ? item.value : item.kind == 'return' ? (item.quantity == prior.quantity-prior.rq ? prior.value-prior.rv : item.quantity*prior.value/prior.quantity) : (item.quantity == accumulator.quantity ? accumulator.value : item.quantity*accumulator.value/accumulator.quantity)",
            )],
            vec![
                (
                    "cost",
                    "item.kind == 'return' and share > prior.value-prior.rv ? prior.value-prior.rv : share",
                ),
                (
                    "valid",
                    "item.quantity > 0 and (item.kind == 'receipt' ? item.value >= 0 : item.kind == 'return' ? item.quantity <= prior.quantity-prior.rq : item.quantity <= accumulator.quantity and len(filter(accumulator.issues, #.id == item.eventId)) == 0)",
                ),
            ],
            vec![
                (
                    "quantity",
                    "valid and (item.expected == null or cost == item.expected) ? accumulator.quantity + (item.kind == 'delivery' or item.kind == 'transfer' ? -item.quantity : item.quantity) : null",
                ),
                (
                    "value",
                    "accumulator.value + (item.kind == 'delivery' or item.kind == 'transfer' ? -cost : cost)",
                ),
                ("allocation", "cost"),
                (
                    "issues",
                    "item.kind == 'delivery' or item.kind == 'transfer' ? flatten([accumulator.issues,[{id:item.eventId,quantity:item.kind == 'transfer' ? 0 : item.quantity,value:cost,rq:0,rv:0}]]) : item.kind == 'return' ? map(accumulator.issues, #.id == item.reference ? {id:#.id,quantity:#.quantity,value:#.value,rq:#.rq+item.quantity,rv:#.rv+cost} : #) : accumulator.issues",
                ),
            ],
        ],
    )
}

#[test]
fn declared_average_matches_every_retained_prefix_with_original_cost_returns() {
    let (root, helpers) = average_fold();
    let admitted = AdmittedDecision::admit(&root, &helpers, binding()).unwrap();
    let cases: Vec<Vec<Json>> =
        serde_json::from_str(include_str!("fixtures/fold-average-oracle.json")).unwrap();
    assert_eq!(cases.len(), 648);
    for history in cases {
        let mut items = Vec::new();
        for (i, step) in history.iter().enumerate() {
            let event = &step["event"];
            items.push(json!({"id":format!("{i:03}"),"eventId":event["id"],"expected":null,"reference":event.get("delivery").and_then(Json::as_str).unwrap_or(""),"kind":event["kind"],"quantity":event["quantity"].as_str().unwrap().parse::<i64>().unwrap(),"value":event.get("value").and_then(Json::as_str).unwrap_or("0").parse::<i64>().unwrap()}));
            let result = fold_result(
                &admitted,
                json!({"quantity":0,"value":0,"allocation":0,"issues":[]}),
                json!(items),
            )
            .unwrap();
            let result: Json = serde_json::from_slice(&result.canonical_json().unwrap()).unwrap();
            for (field, expected) in [
                ("quantity", &step["balance"]["quantity"]),
                ("value", &step["balance"]["value"]),
                ("allocation", &step["allocation"]["value"]),
            ] {
                assert_eq!(
                    result[field],
                    expected.as_str().unwrap().parse::<i64>().unwrap(),
                    "{i}: {items:?}"
                );
            }
        }
    }
}

fn movement(
    index: usize,
    id: &str,
    kind: &str,
    quantity: i64,
    amount: i64,
    reference: &str,
) -> Json {
    json!({"id":format!("{index:03}"),"eventId":id,"expected":null,"kind":kind,"quantity":quantity,"value":amount,"reference":reference})
}
fn average_result(items: Vec<Json>) -> Result<Json, Box<dyn std::error::Error>> {
    let result = folded(
        &average_fold(),
        json!({"quantity":0,"value":0,"allocation":0,"issues":[]}),
        Json::Array(items),
    )?;
    Ok(serde_json::from_slice(&result.canonical_json()?)?)
}

#[test]
fn declared_transfer_return_and_cancellation_vectors_preserve_original_allocations() {
    for quantity in 1..=6 {
        for amount in 0..=6 {
            for moved in 1..=quantity {
                let receipt = movement(0, "r", "receipt", quantity, amount, "");
                let transfer = movement(1, "t", "transfer", moved, 0, "");
                let source = average_result(vec![receipt.clone(), transfer.clone()]).unwrap();
                let carried = source["allocation"].as_i64().unwrap();
                let destination =
                    average_result(vec![movement(0, "t", "receipt", moved, carried, "")]).unwrap();
                assert_eq!(
                    source["quantity"].as_i64().unwrap()
                        + destination["quantity"].as_i64().unwrap(),
                    quantity
                );
                assert_eq!(
                    source["value"].as_i64().unwrap() + destination["value"].as_i64().unwrap(),
                    amount
                );
                assert!(
                    average_result(vec![
                        receipt.clone(),
                        transfer.clone(),
                        movement(2, "ret", "return", moved, 0, "t")
                    ])
                    .is_err()
                );
                assert!(
                    average_result(vec![
                        receipt.clone(),
                        transfer,
                        movement(2, "more", "receipt", quantity, amount, ""),
                        movement(3, "t", "delivery", 1, 0, "")
                    ])
                    .is_err()
                );
                let restored = average_result(vec![receipt]).unwrap();
                assert_eq!(restored["quantity"], quantity);
                assert_eq!(restored["value"], amount);
            }
        }
    }
    let receipt = movement(0, "r", "receipt", 5, 3, "");
    let delivery = movement(1, "d", "delivery", 3, 0, "");
    let returned = movement(2, "ret", "return", 1, 0, "d");
    let before = average_result(vec![receipt.clone(), delivery.clone(), returned.clone()]).unwrap();
    assert_eq!(before["allocation"], 1);
    assert!(average_result(vec![receipt.clone(), returned]).is_err());
    let after_return_cancel = average_result(vec![receipt.clone(), delivery]).unwrap();
    assert_eq!(after_return_cancel["quantity"], 2);
    assert_eq!(after_return_cancel["value"], 1);
    let restored = average_result(vec![receipt]).unwrap();
    assert_eq!(restored["quantity"], 5);
    assert_eq!(restored["value"], 3);
}

#[test]
fn declared_live_allocation_guards_refuse_changed_cost_or_receipt_identity() {
    let receipt = movement(0, "r", "receipt", 5, 3, "");
    let later = movement(1, "r2", "receipt", 1, 100, "");
    let mut delivery = movement(2, "d", "delivery", 1, 0, "");
    delivery["expected"] = json!(17);
    assert!(average_result(vec![receipt.clone(), later, delivery.clone()]).is_ok());
    assert!(average_result(vec![receipt, delivery]).is_err());
    let rules = fifo_fold();
    let admitted = AdmittedDecision::admit(&rules.0, &rules.1, binding()).unwrap();
    let input = value(
        &json!({"items":[{"id":"b","quantity":1,"value":10}],"initial":{"demand":1,"value":0,"layers":[],"allocations":[]},"expected":[{"id":"a","quantity":1,"value":10}]}),
    );
    assert!(run(&admitted, input, event(), EvaluationBudget::new(100_000)).is_err());
    for a in 0..=6 {
        for b in 0..=6 {
            for moved in 1..=5 {
                let source = folded(
                    &rules,
                    json!({"demand":moved,"value":0,"layers":[],"allocations":[]}),
                    json!([{"id":"a","quantity":2,"value":a},{"id":"b","quantity":3,"value":b}]),
                )
                .unwrap();
                let source: Json =
                    serde_json::from_slice(&source.canonical_json().unwrap()).unwrap();
                let carried = source["value"].as_i64().unwrap();
                let residual: i64 = source["layers"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|layer| layer["value"].as_i64().unwrap())
                    .sum();
                assert_eq!(carried + residual, a + b);
                let destination = movement(0, "t", "receipt", moved, carried, "");
                let issued = movement(1, "d", "delivery", moved, 0, "");
                assert_eq!(
                    average_result(vec![destination, issued.clone()]).unwrap()["allocation"],
                    carried
                );
                assert!(average_result(vec![issued]).is_err());
            }
        }
    }
}

#[test]
fn fold_boundaries_refuse_without_a_partial_decision() {
    let item = closed(&json!({"id":{"type":"string"},"n":{"type":"integer"}}));
    let state = closed(&json!({"total":{"type":"integer"}}));
    let rules = fold_rules(
        &item,
        &state,
        &[vec![("total", "accumulator.total + item.n")]],
    );
    let initial = json!({"total":0});
    assert_eq!(
        folded(&rules, initial.clone(), json!([])).unwrap(),
        norn_decisions::value_to_runtime(&value(&initial)).unwrap()
    );
    for items in [
        json!([{"id":"a","n":1},{"id":"a","n":2}]),
        json!([{"id":"é","n":1},{"id":"e\u{301}","n":2}]),
        json!([{"id":null,"n":1}]),
        json!([{"n":1}]),
    ] {
        assert!(folded(&rules, initial.clone(), items).is_err());
    }
    let items = json!([{"id":"a","n":8},{"id":"b","n":8}]);
    for (max_items, max_bytes) in [(1, 100), (2, 11)] {
        let mut bad = rules.clone();
        if let norn_ir::JdmNode::DecisionNode { content, .. } =
            &mut bad.0.graph.as_mut().unwrap().nodes[1]
        {
            let fold = content.ordered_fold.as_mut().unwrap();
            fold.max_items = max_items;
            fold.max_accumulator_bytes = max_bytes;
        }
        assert!(folded(&bad, initial.clone(), items.clone()).is_err());
    }
    for expression in [
        "index == 0 ? accumulator.total + item.n : null",
        "index == 0 ? 1 : 1 / 0",
        "sum([item.n, accumulator.total])",
    ] {
        let bad = fold_rules(&item, &state, &[vec![("total", expression)]]);
        assert!(folded(&bad, initial.clone(), items.clone()).is_err());
    }
    let admitted = AdmittedDecision::admit(&rules.0, &rules.1, binding()).unwrap();
    let slice = value(&json!({"initial":initial,"items":items}));
    let used = run(
        &admitted,
        slice.clone(),
        event(),
        EvaluationBudget::new(100_000),
    )
    .unwrap()
    .units_used;
    assert!(matches!(
        run(&admitted, slice, event(), EvaluationBudget::new(used - 1)),
        Err(DecisionError::BudgetExhausted { .. })
    ));
    let mut bad = rules;
    bad.1.get_mut("example.step").unwrap().output_schema =
        serde_json::from_value(closed(&json!({"other":{"type":"integer"}}))).unwrap();
    assert!(matches!(
        AdmittedDecision::admit(&bad.0, &bad.1, binding()),
        Err(AdmissionError::InvalidSchema { .. })
    ));
}

#[test]
fn fold_order_is_numeric_with_identity_ties_and_independent_of_enumeration() {
    let item =
        closed(&json!({"id":{"type":"string"},"rank":{"type":"integer"},"n":{"type":"integer"}}));
    let state = closed(&json!({"total":{"type":"integer"}}));
    let mut rules = fold_rules(
        &item,
        &state,
        &[vec![("total", "accumulator.total*10 + item.n")]],
    );
    if let norn_ir::JdmNode::DecisionNode { content, .. } =
        &mut rules.0.graph.as_mut().unwrap().nodes[1]
    {
        content.ordered_fold.as_mut().unwrap().order.insert(
            0,
            norn_ir::jdm::FoldOrderKey {
                property: "rank".into(),
                kind: norn_ir::jdm::FoldOrderKind::Integer,
            },
        );
    }
    for (rank_a, rank_b, expected) in [(10, 2, 21), (2, 2, 12)] {
        let mut items = [
            json!({"id":"a","rank":rank_a,"n":1}),
            json!({"id":"b","rank":rank_b,"n":2}),
        ];
        for _ in 0..2 {
            assert_eq!(
                folded(&rules, json!({"total":0}), json!(items)).unwrap(),
                RuntimeValue::Object(exact_record(&format!(r#"{{"total":{expected}}}"#))),
            );
            items.reverse();
        }
    }
}

fn two_calls(left: &str, right: &str) -> norn_ir::RuleRoot {
    let mut root = commands_rule("example.root", &closed(&json!({})), "[]");
    let graph = &mut root["graph"];
    graph["nodes"] = json!([
        {"id":"in","name":"in","type":"inputNode"},
        decision_node("x", json!({"key":left})),
        decision_node("y", json!({"key":right})),
        {"id":"out","name":"out","type":"outputNode"},
    ]);
    graph["edges"] = json!([
        {"id":"e1","sourceId":"in","targetId":"x"},
        {"id":"e2","sourceId":"x","targetId":"y"},
        {"id":"ey","sourceId":"y","targetId":"out"},
    ]);
    rule(&root)
}

#[test]
fn ambiguous_fold_namespaces_and_nested_loops_refuse_at_admission() {
    let mut nested = fifo_fold();
    if let norn_ir::JdmNode::ExpressionNode { content, .. } = &mut nested
        .1
        .get_mut("example.step")
        .unwrap()
        .graph
        .as_mut()
        .unwrap()
        .nodes[1]
    {
        content.execution_mode = Some(norn_ir::jdm::JdmExecutionMode::Loop);
    }
    assert!(matches!(
        AdmittedDecision::admit(&nested.0, &nested.1, binding()),
        Err(AdmissionError::InvalidSchema { .. })
    ));
    let (mut parent, mut subs) = fifo_fold();
    parent.contract = Some(norn_ir::RuleContractV2::SubDecision);
    let mut other = parent.clone();
    other.rule_id = "example.shared".into();
    parent.rule_id = "example.shared".into();
    subs.insert("example.parentA".into(), parent);
    subs.insert("example.parentB".into(), other);
    let root = two_calls("example.parentA", "example.parentB");
    let refusal = AdmittedDecision::admit(&root, &subs, binding());
    assert!(
        matches!(refusal, Err(AdmissionError::InvalidSchema { reason, .. }) if reason.contains("ambiguous fold"))
    );
}

#[test]
fn declared_average_cp1_and_delivery_to_transfer_identity_collision() {
    let result = average_result(vec![
        movement(0, "a", "receipt", 2, 20, ""),
        movement(1, "b", "receipt", 3, 60, ""),
        movement(2, "d", "delivery", 4, 0, ""),
    ])
    .unwrap();
    assert_eq!(
        (
            result["quantity"].as_i64(),
            result["value"].as_i64(),
            result["allocation"].as_i64()
        ),
        (Some(1), Some(16), Some(64))
    );
    assert!(
        average_result(vec![
            movement(0, "r", "receipt", 5, 3, ""),
            movement(1, "d", "delivery", 1, 0, ""),
            movement(2, "d", "transfer", 1, 0, "")
        ])
        .is_err()
    );
}

#[test]
fn allocation_declarations_refuse_oversell_nonpositive_and_invalid_source_amounts() {
    let rules = fifo_fold();
    for (demand, quantity, amount) in [(2, 1, 10), (0, 1, 10), (-1, 1, 10), (1, 0, 10), (1, 1, -1)]
    {
        assert!(
            folded(
                &rules,
                json!({"demand":demand,"value":0,"layers":[],"allocations":[]}),
                json!([{"id":"a","quantity":quantity,"value":amount}])
            )
            .is_err()
        );
    }
    assert!(
        "340282366920938463463374607431768211455"
            .parse::<norn_expr::Number>()
            .is_err()
    );
}

#[test]
fn helper_validation_memo_uses_artifact_identity_instead_of_payload_rule_id() {
    let (mut left, mut base) = fifo_fold();
    left.contract = Some(norn_ir::RuleContractV2::SubDecision);
    left.rule_id = "example.leftParent".into();
    let mut right = left.clone();
    right.rule_id = "example.rightParent".into();
    if let norn_ir::JdmNode::DecisionNode { content, .. } =
        &mut left.graph.as_mut().unwrap().nodes[1]
    {
        content.key = "example.leftStep".into();
    }
    if let norn_ir::JdmNode::DecisionNode { content, .. } =
        &mut right.graph.as_mut().unwrap().nodes[1]
    {
        content.key = "example.rightStep".into();
    }
    let valid = base.remove("example.step").unwrap();
    let mut invalid = valid.clone();
    if let norn_ir::JdmNode::ExpressionNode { content, .. } =
        &mut invalid.graph.as_mut().unwrap().nodes[1]
    {
        content.execution_mode = Some(norn_ir::jdm::JdmExecutionMode::Loop);
    }
    let subs = BTreeMap::from([
        ("example.leftParent".into(), left),
        ("example.rightParent".into(), right),
        ("example.leftStep".into(), valid),
        ("example.rightStep".into(), invalid),
    ]);
    let root = two_calls("example.leftParent", "example.rightParent");
    let refusal = AdmittedDecision::admit(&root, &subs, binding());
    assert!(
        matches!(refusal, Err(AdmissionError::InvalidSchema { reason, .. }) if reason.contains("unsupported nested step graph"))
    );
}

#[test]
fn numeric_result_boundary_refuses_an_invalid_profile_without_numeric_inputs() {
    use zen_engine::{
        Isolate, Variable,
        meter::Meter,
        scaled::{Rounding, ScaledArithmetic},
    };
    let mut isolate = Isolate::with_environment(Variable::from_object(
        [(Variable::key("x"), Variable::empty_array())]
            .into_iter()
            .collect(),
    ));
    assert_eq!(
        isolate.run_standard("len(x)").unwrap(),
        Variable::Number(0.into())
    );
    isolate.set_meter(Some(Meter::new(1000).with_arithmetic(ScaledArithmetic {
        scale: 19,
        rounding: Rounding::Refuse,
    })));
    assert!(isolate.run_standard("len(x)").is_err());
}

/// FOLD-SCALED: aligned and derived operations agree with signed integer arithmetic.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn scaled_and_derived_arithmetic_matches_integer_reference() {
    use zen_engine::scaled::{Rounding as Mode, ScaledArithmetic};

    generated(|tc| {
        let scale = tc.draw(integers(0_u32..=18));
        let a = tc.draw(integers(-1_000_000_i64..=1_000_000));
        let b = tc.draw(integers(-1_000_000_i64..=1_000_000));
        let profile = ScaledArithmetic {
            scale,
            rounding: Mode::Refuse,
        };
        for (op, exact) in [("Add", a + b), ("Subtract", a - b)] {
            let actual = profile.binary(op, a.into(), b.into()).unwrap();
            assert_eq!(
                profile.coefficient(actual).unwrap(),
                i128::from(exact) * 10_i128.pow(scale)
            );
        }

        let a = i128::from(tc.draw(gs::integers::<i32>()));
        let b = i128::from(tc.draw(gs::integers::<i32>()));
        let sa = tc.draw(integers(0_u32..=9));
        let sb = tc.draw(integers(0_u32..=9));
        let (left, right) = (
            decimal_text(a, sa).parse().unwrap(),
            decimal_text(b, sb).parse().unwrap(),
        );
        let scale = sa.max(sb);
        let (x, y) = (a * 10_i128.pow(scale - sa), b * 10_i128.pow(scale - sb));
        assert_eq!(
            ScaledArithmetic::exact_compare(left, right).unwrap(),
            x.cmp(&y)
        );
        for (op, expected, scale) in [
            ("Add", x + y, scale),
            ("Subtract", x - y, scale),
            ("Multiply", a * b, sa + sb),
        ] {
            let result = ScaledArithmetic::exact_binary(op, left, right).unwrap();
            assert_eq!((result.mantissa(), result.scale()), (expected, scale));
        }
    });
}

/// FOLD-BOUNDS / FOLD-METER-EXACT: arithmetic policy shares sticky fuel exhaustion.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn shared_meter_matches_budget() {
    use zen_engine::{
        meter::Meter,
        scaled::{Rounding as Mode, ScaledArithmetic},
    };

    let check = |limit, first, second, numeric| {
        let meter = Meter::new(limit);
        let profile = ScaledArithmetic {
            scale: 2,
            rounding: Mode::Refuse,
        };
        let local = if numeric {
            meter.with_arithmetic(profile)
        } else {
            meter.clone()
        };
        let result = local.charge(first);
        assert_eq!(result.is_ok(), first <= limit);
        if let Err(error) = result {
            assert_eq!(meter.charge(second), Err(error));
            assert_eq!(meter.charge(0), Err(error));
            assert_eq!(local.charge(1), Err(error));
        } else {
            assert_eq!(meter.used(), first);
            let sum = u128::from(first) + u128::from(second);
            let result = meter.charge(second);
            assert_eq!(result.is_ok(), sum <= u128::from(limit));
            if let Err(error) = result {
                assert_eq!(meter.charge(0), Err(error));
                assert_eq!(meter.used(), first);
            } else {
                assert_eq!(u128::from(meter.used()), sum);
            }
        }
        assert!(meter.arithmetic().is_none());
    };
    check(u64::MAX, u64::MAX, 1, false);
    generated(|tc| {
        let limit = tc.draw(gs::integers::<u64>().max_value(9_999));
        let charge = tc.draw(gs::integers::<u64>().max_value(19_999));
        check(limit, charge, 0, true);
        let full_width = || tc.draw(gs::integers::<u64>());
        check(full_width(), full_width(), full_width(), false);
    });
}

#[cfg(not(target_arch = "wasm32"))]
fn decimal_text(coefficient: i128, scale: u32) -> String {
    if scale == 0 {
        return coefficient.to_string();
    }
    let factor = 10_u128.pow(scale);
    let (whole, fraction) = (
        coefficient.unsigned_abs() / factor,
        coefficient.unsigned_abs() % factor,
    );
    let sign = if coefficient < 0 { "-" } else { "" };
    let width = usize::try_from(scale).unwrap();
    format!("{sign}{whole}.{fraction:0width$}")
}

#[cfg(not(target_arch = "wasm32"))]
fn rounded_ratio(n: i128, d: i128, mode: Rounding) -> Option<i128> {
    let q = n / d;
    let r = (n % d).abs();
    let adjust = match mode {
        Rounding::Refuse if r != 0 => return None,
        Rounding::Refuse | Rounding::TowardZero => false,
        Rounding::HalfEven => 2 * r > d || (2 * r == d && q % 2 != 0),
        Rounding::HalfAwayFromZero => 2 * r >= d,
        Rounding::Floor => r != 0 && n < 0,
    };
    Some(q + if adjust { n.signum() } else { 0 })
}

fn scale_two_site(rounding: Option<Rounding>) -> PropertyType {
    PropertyType::Decimal {
        additivity: PropertyAdditivity::Undeclared {},
        scale: WholeNumber(2),
        rounding,
        unit: None,
        currency_source: None,
        per_unit: None,
        unit_source: Vec::new(),
    }
}

#[cfg(not(target_arch = "wasm32"))]
const ROUNDING_MODES: &[(Rounding, EngineRounding)] = &[
    (Rounding::Refuse, EngineRounding::Refuse),
    (Rounding::TowardZero, EngineRounding::TowardZero),
    (Rounding::HalfEven, EngineRounding::HalfEven),
    (Rounding::HalfAwayFromZero, EngineRounding::HalfAwayFromZero),
    (Rounding::Floor, EngineRounding::Floor),
];

fn eval_exact(source: &str, site: Option<&PropertyType>) -> Result<Value, norn_expr::ExprError> {
    let Ok(expression) = Expression::compile(source) else {
        panic!("compile {source}")
    };
    expression
        .evaluate_exact_metered(&Value::Null, EvaluationBudget::default(), site)
        .result
        .map(|value| value.into_value())
}

#[test]
fn val_exact_runtime_preserves_predicates_intermediates_and_explicit_stores() {
    for source in [
        "1.25 * 0.1 > 0",
        "1.25 == 1.20 + 0.05",
        "'a' + 'b' == 'ab' and 1.25 * 0.1 > 0",
    ] {
        let result = eval_exact(source, None).unwrap();
        assert_eq!(result, Value::Bool(true), "{source}");
    }
    for (source, mode, expected) in [
        ("(1.25 * 0.1) * 100", Some(Rounding::HalfEven), "12.5"),
        ("1.005 / 1", Some(Rounding::HalfAwayFromZero), "1.01"),
        ("-1.005 / 1", Some(Rounding::HalfAwayFromZero), "-1.01"),
        ("1 / 2", None, "0.5"),
    ] {
        let result = eval_exact(source, Some(&scale_two_site(mode))).unwrap();
        assert_eq!(result, num(expected), "{source}");
    }
    let exact = scale_two_site(None);
    let half_even = scale_two_site(Some(Rounding::HalfEven));
    for (source, site) in [
        ("1 / 3", None),
        ("1 / 0", None),
        ("round(1.005, 2)", None),
        ("1e-18 * 0.1", None),
        ("79228162514264337593543950335 + 1", None),
        ("1 / 3", Some(&exact)),
        ("1.005", Some(&exact)),
        ("(1 / 3) * 3", Some(&half_even)),
    ] {
        assert!(eval_exact(source, site).is_err(), "{source}");
    }
    let input = Value::Null;
    let budget = EvaluationBudget::default();
    let expression = Expression::compile("1 / 3").unwrap();
    assert!(expression.evaluate(&input, budget).is_ok());
    let failed = expression.evaluate_exact_metered(&input, budget, None);
    assert!(failed.result.is_err() && failed.units_used > 0);
    let probe = Expression::compile("1.25 * 0.1 > 0").unwrap();
    let legacy = probe.evaluate(&input, budget).unwrap();
    let replay =
        probe.evaluate_exact_metered(&input, EvaluationBudget::new(legacy.units_used()), None);
    assert!(replay.result.is_ok());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn division_and_rescale_match_integer_reference() {
    use zen_engine::scaled::ScaledArithmetic;
    generated(|tc| {
        let n = i128::from(tc.draw(integers(-1_000_000_i64..=1_000_000)));
        let source = tc.draw(integers(0_u32..=18));
        let scale = tc.draw(integers(0_u32..=18));
        let (mode, rounding) = tc.draw(gs::sampled_from(ROUNDING_MODES));
        let profile = ScaledArithmetic { scale, rounding };
        let actual = profile
            .rescale(decimal_text(n, source).parse().unwrap())
            .ok()
            .map(|value| profile.coefficient(value).unwrap());
        assert_eq!(
            actual,
            rounded_ratio(n * 10_i128.pow(scale), 10_i128.pow(source), mode)
        );
        let a = i128::from(tc.draw(integers(-10_000_i32..=9_999)));
        let b = i128::from(tc.draw(integers(1_i32..=99)));
        let actual = eval_exact(&format!("{a} / {b}"), Some(&scale_two_site(Some(mode)))).ok();
        let expected = rounded_ratio(a * 100, b, mode).map(|n| num(&decimal_text(n, 2)));
        assert_eq!(actual, expected);
    });
}

#[cfg(not(target_arch = "wasm32"))]
fn eval_typed(source: &str, input: &Value, env: &ZenTypeEnv, ty: &Type) -> Option<Value> {
    Expression::compile(source)
        .unwrap()
        .evaluate_typed_metered(input, EvaluationBudget::default(), env, ty)
        .result
        .ok()
        .map(|value| value.into_value())
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn typed_exact_arithmetic_preserves_products_and_explicit_rounding() {
    let x = Type::Decimal {
        scale: 2,
        unit: None,
        rounding: Rounding::Refuse,
        currency_source: None,
        per_unit: None,
    };
    let fields = BTreeMap::from([("x".to_owned(), x)]);
    let number_env = ZenTypeEnv::input_only(fields, EnvOptions::default()).unwrap();
    let constant_env = ZenTypeEnv::input_only(BTreeMap::new(), EnvOptions::default()).unwrap();
    generated(|tc| {
        let operand = || tc.draw(integers(-1_000_i32..=999));
        let (a, b) = (operand(), operand());
        let x = num(&decimal_text(i128::from(a), 2));
        let input = Value::object([("input", Value::object([("x", x)]))]);
        let result = eval_typed(
            &format!("input.x * {b} > 0"),
            &input,
            &number_env,
            &Type::Bool,
        );
        assert_eq!(result, Some(Value::Bool(a * b > 0)));

        let a = tc.draw(integers(-10_000_i32..=9_999));
        let (mode, _) = tc.draw(gs::sampled_from(ROUNDING_MODES));
        let scale = tc.draw(gs::integers::<u32>().max_value(28));
        let spelling = mode.canonical_field().unwrap_or("refuse");
        let number = decimal_text(i128::from(a), scale).parse().unwrap();
        let expected = norn_expr::rescale_decimal(&scale_two_site(Some(mode)), &number)
            .ok()
            .map(Value::Number);
        let source = format!("round({}, 2, '{spelling}')", number.as_str());
        let actual = eval_typed(&source, &Value::Null, &constant_env, &Type::Number);
        assert_eq!(actual, expected);
    });
}

fn bounded_rate_rule(denominator: &str, output_currency: &str) -> Json {
    use norn_ir::{
        PropertyId, PropertyType, Rounding, UnitRef, UnitSystem, WholeNumber, metric::DimensionPath,
    };
    let unit = |code: &str| UnitRef {
        system: UnitSystem::Ucum,
        code: code.into(),
    };
    let currency = Some(DimensionPath {
        links: Vec::new(),
        property: PropertyId("currency".into()),
    });
    let site = |scale, unit, currency_source, per_unit| {
        json!({"type":"number","nornType":serde_json::to_value(PropertyType::Decimal {
        additivity: norn_ir::PropertyAdditivity::Undeclared {},
scale:WholeNumber(scale),unit,currency_source,per_unit,rounding:Some(Rounding::Refuse),
unit_source: Vec::new(),
}).unwrap()})
    };
    let slice = closed(
        &json!({"currency":{"type":"string","enum":["USD"]},"rate":site(6,None,currency.clone(),Some(unit(denominator))),"grams":site(3,Some(unit("g")),None,None)}),
    );
    let mut root = commands_rule(
        "demo.rate_pricing",
        &slice,
        "[{actionId:'quote',currency:'USD',value:slice.rate * slice.grams}]",
    );
    root["outputSchema"]["properties"]["commands"]["items"] = closed(
        &json!({"actionId":{"type":"string"},"currency":{"type":"string","enum":[output_currency]},"value":site(2,None,currency,None)}),
    );
    root
}

#[test]
fn val_rate_graph_uses_shared_exact_vm_and_refuses_mixed_currency_or_unit() {
    let decision = admit_inline(&bounded_rate_rule("g", "USD"));
    assert_ne!(decision.assignment_fuel(), []);
    for assignment in decision.assignment_fuel() {
        assert!(assignment.fuel.units > 0);
        assert_eq!(assignment.fuel.semantics.len(), 64);
        assert_ne!(assignment.source.len(), 0);
    }
    let evaluate = |rate, grams| {
        run_default(
            &decision,
            Value::object([
                ("currency", Value::from("USD")),
                ("rate", rate),
                ("grams", grams),
            ]),
        )
    };
    let assert_quote = |rate: i32, grams: i32| {
        let result = evaluate(Value::from(i64::from(rate)), Value::from(i64::from(grams))).unwrap();
        let expected = RuntimeValue::from_json_text((rate * grams).to_string()).unwrap();
        assert_eq!(result.output.commands[0].get("value"), Some(&expected));
    };
    assert_quote(15, 20);
    for (unit, currency) in [("mg", "USD"), ("g", "EUR")] {
        let result = AdmittedDecision::admit(
            &rule(&bounded_rate_rule(unit, currency)),
            &BTreeMap::new(),
            binding(),
        );
        assert!(result.is_err());
    }
    assert!(evaluate(num("1.005"), num("1")).is_err());
    #[cfg(not(target_arch = "wasm32"))]
    generated(|tc| {
        let rate = tc.draw(integers(-1_000_i32..=999));
        let grams = tc.draw(integers(0_i32..=999));
        assert_quote(rate, grams);
    });
}

fn admit_generated_fold(fixture: &str, root: &str) -> AdmittedDecision {
    let path = format!("crates/norn-decisions/tests/fixtures/{fixture}.json");
    let rules = support::generated_rules(&path);
    let helpers = rules
        .iter()
        .filter(|(_, rule)| rule.contract == Some(norn_ir::RuleContractV2::SubDecision))
        .map(|(id, rule)| (id.clone(), rule.clone()))
        .collect();
    AdmittedDecision::admit(&rules[root], &helpers, binding()).unwrap()
}

/// FOLD-AUTHORING-LINEAGE: generated typed folds preserve nested array elements.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn typed_authoring_ordered_fold_executes_the_declared_helper() {
    let admitted = admit_generated_fold("typed-ordered-fold", "example.fold.total.rule");
    generated(|tc| {
        let amounts = tc.draw(gs::vecs(integers(-1000_i64..=1000)).max_size(32));
        let ids: Vec<_> = (0..amounts.len()).map(|n| format!("id{n:02}")).collect();
        let items: Vec<_> = ids
            .iter()
            .zip(&amounts)
            .rev()
            .map(|(id, n)| json!({"id":id,"amount":n}))
            .collect();
        let initial = json!({"total":0,"count":0,"ids":[],"segments":[]});
        let result = fold_output(&admitted, initial, json!(items)).unwrap();
        let segments: Vec<_> = amounts.iter().map(|n| [n]).collect();
        let expected = json!({"actionId":"total","state":{"total":amounts.iter().sum::<i64>(), "count":amounts.len(), "ids":ids, "segments":segments}});
        assert_eq!(
            result.output.commands[0],
            exact_record(&expected.to_string())
        );
    });
}

#[test]
fn cp3_typed_declarations_preserve_sale_scrap_and_melt_allocations() {
    let admitted = admit_generated_fold("jewelry-folds", "jewelry.fold.plan.rule");
    let input = json!({
        "opening":{"resource_code":"a","quantity":100,"unit":"g","currency":null,"valuation_method":"fifo","gross_quantity":100,"purity":1000,"valuation_currency":"USD","book_value":1000},
        "scrap":{"resource_code":"b","gross":25,"purity":800,"value":180,"unit":"g","currency":"USD"},
        "sell_quantity":20,"sale_price":300,"threshold":0.005,
        "products":[
            {"resource_code":"a-output","gross":99.2,"purity":1000,"kind":"output","unit":"g","currency":"USD"},
            {"resource_code":"b-loss","gross":0.8,"purity":1000,"kind":"loss","unit":"g","currency":"USD"},
            {"resource_code":"c-byproduct","gross":5,"purity":0,"kind":"byproduct","unit":"g","currency":"USD"}
        ]
    });
    let evaluate = |input: &Json| {
        run(
            &admitted,
            value(input),
            event(),
            EvaluationBudget::new(2_000_000),
        )
    };
    let result = evaluate(&input).unwrap();
    assert!(result.output.facts.is_empty() && result.output.timers.is_empty());
    let plan = RuntimeValue::Object(result.output.commands[0].clone());
    for (path, expected) in [
        ("/complete", "true"),
        ("/needs_approval", "true"),
        ("/sale_price", "300"),
        ("/sale/fine", "20"),
        ("/sale/value", "200"),
        ("/sale/residual", "80"),
        ("/sale/residual_value", "800"),
        ("/receipt/fine", "20"),
        ("/receipt/gross", "25"),
        ("/receipt/value", "180"),
        ("/funding/fine", "100"),
        ("/funding/gross", "105"),
        ("/funding/value", "980"),
        ("/funding/residual", "0"),
        ("/funding/residual_value", "0"),
        ("/melt/remaining_fine", "0"),
        ("/melt/remaining_gross", "0"),
        ("/melt/remaining_value", "0"),
        ("/melt/allocations/0/value", "972.16"),
        ("/melt/allocations/1/value", "7.84"),
        ("/melt/allocations/2/value", "0"),
        ("/melt/loss", "0.8"),
    ] {
        assert_eq!(
            plan.pointer(path),
            Some(&RuntimeValue::from_json_text(expected).unwrap()),
            "{path}"
        );
    }
    let mut reordered = input.clone();
    reordered["products"].as_array_mut().unwrap().reverse();
    assert_eq!(evaluate(&reordered).unwrap().output, result.output);
    let mut boundary = input.clone();
    boundary["products"][0]["gross"] = json!(99.5);
    boundary["products"][1]["gross"] = json!(0.5);
    let command = &evaluate(&boundary).unwrap().output.commands[0];
    assert_eq!(command["needs_approval"].as_bool(), Some(false));
    assert_eq!(command["complete"].as_bool(), Some(true));
    let changed = |path, value| {
        let mut sample = input.clone();
        *sample.pointer_mut(path).unwrap() = value;
        sample
    };
    let mut missing_loss = input.clone();
    missing_loss["products"].as_array_mut().unwrap().remove(1);
    for sample in [missing_loss, changed("/opening/purity", json!(1100))] {
        let result = evaluate(&sample).unwrap();
        assert_eq!(result.output.commands[0]["complete"].as_bool(), Some(false));
    }
    assert!(evaluate(&changed("/opening/unit", json!("kg"))).is_err());
    let mut inexact_ratio = input.clone();
    inexact_ratio["opening"]["quantity"] = json!(2);
    inexact_ratio["opening"]["gross_quantity"] = json!(2);
    inexact_ratio["opening"]["book_value"] = json!(2);
    inexact_ratio["sell_quantity"] = json!(1);
    inexact_ratio["scrap"]["gross"] = json!(2);
    inexact_ratio["scrap"]["purity"] = json!(1000);
    inexact_ratio["scrap"]["value"] = json!(2);
    inexact_ratio["products"] = json!([
        {"resource_code":"a-output","gross":2,"purity":1000,"kind":"output","unit":"g","currency":"USD"},
        {"resource_code":"b-loss","gross":1,"purity":1000,"kind":"loss","unit":"g","currency":"USD"}
    ]);
    assert!(evaluate(&inexact_ratio).is_err());
    if let Ok(result) = evaluate(&changed("/scrap/purity", json!(1100))) {
        assert_eq!(result.output.commands[0]["complete"].as_bool(), Some(false));
    }
}

#[test]
fn val_exact_decision_assignment_admits_and_evaluates_temporal_and_decimal_expressions()
-> Result<(), Box<dyn std::error::Error>> {
    let decimal_site = |mode| json!({"type":"number", "nornType":scale_two_site(Some(mode))});
    let slice = closed(&json!({
        "flag": { "type": "boolean" },
        "hours": decimal_site(Rounding::Refuse),
        "start_date": { "type": "string" },
        "end_date": { "type": "string" },
        "start_ts": { "type": "string" },
        "end_ts": { "type": "string" },
        "divisor": { "type": "integer" }
    }));
    let mut root = commands_rule(
        "demo.temporal_decimal_assignment",
        &slice,
        "[{actionId:'allocate',valid:(slice.hours >= 0.00) and (date(slice.start_date) < date(slice.end_date)),value:slice.flag ? seconds_between(timestamp(slice.start_ts), timestamp(slice.end_ts)) / slice.divisor : slice.hours}]",
    );
    root["outputSchema"]["properties"]["commands"]["items"] = closed(&json!({
        "actionId": { "type": "string" },
        "valid": { "type": "boolean" },
        "value": decimal_site(Rounding::HalfEven)
    }));

    let parsed_rule: norn_ir::RuleRoot = serde_json::from_value(root)?;
    let decision = AdmittedDecision::admit(&parsed_rule, &BTreeMap::new(), binding())
        .map_err(|err| format!("admit temporal/decimal decision: {err:?}"))?;

    for (flag, start_date, end_date, divisor, expected) in [
        (true, "2026-01-01", "2026-01-05", 3, Some((true, "0.33"))),
        (false, "2026-01-05", "2026-01-01", 3, Some((false, "8.5"))),
        (true, "2026-01-01", "2026-01-05", 0, None),
    ] {
        let slice = Value::object([
            ("flag", Value::Bool(flag)),
            ("hours", num("8.50")),
            ("start_date", Value::from(start_date)),
            ("end_date", Value::from(end_date)),
            ("start_ts", Value::from("2026-03-09T14:00:00Z")),
            ("end_ts", Value::from("2026-03-09T14:00:01Z")),
            ("divisor", Value::from(i64::from(divisor))),
        ]);
        let outcome = run_default(&decision, slice);
        if let Some((valid, amount)) = expected {
            let evaluated = outcome?;
            let command = evaluated
                .output
                .commands
                .first()
                .ok_or("expected one command")?;
            assert_eq!(
                command.get("valid").and_then(RuntimeValue::as_bool),
                Some(valid)
            );
            assert_eq!(
                command.get("value"),
                Some(&RuntimeValue::from_json_text(amount)?)
            );
        } else {
            assert!(outcome.is_err(), "zero divisor");
        }
    }

    Ok(())
}

#[test]
fn ordered_fold_two_arg_round_preserves_fold_policy_in_conditions_and_call_args()
-> Result<(), Box<dyn std::error::Error>> {
    use zen_engine::{
        Isolate, Variable,
        meter::Meter,
        scaled::{Rounding, ScaledArithmetic},
    };

    let mut isolate = Isolate::with_environment(Variable::Null);
    let profile = ScaledArithmetic {
        scale: 2,
        rounding: Rounding::HalfAwayFromZero,
    };
    isolate.set_meter(Some(Meter::new(1_000).with_arithmetic(profile)));

    for (source, expected) in [
        ("round((1 / 2 > 0) ? 1 : 2, 2)", "1"),
        ("round((1 / 3 > 0) ? 1 : 2, 2)", "1"),
        ("round(len([1 / 2]), 2)", "1"),
        ("round(len([1 / 3]), 2)", "1"),
        ("round(1 / 3, 2)", "0.33"),
        ("round(1.005, 2)", "1.01"),
        ("round(-1.005, 2)", "-1.01"),
        ("round((1 / 3 > 0) ? -1.005 : 1.005, 2)", "-1.01"),
        ("round((round(1.25, 1) > 1) ? 1 : 2, 2)", "1"),
    ] {
        let actual = isolate
            .run_standard(source)
            .map_err(|error| format!("{source}: {error:?}"))?;
        assert_eq!(actual, Variable::Number(expected.parse()?), "{source}");
    }

    // Over-scale literals outside `round` or inside conditions/call args still refuse.
    for overscale_refusal in [
        "1.005",
        "-1.005",
        "round((1.005 > 0) ? 1 : 2, 2)",
        "round(len([1.005]), 2)",
    ] {
        assert!(
            isolate.run_standard(overscale_refusal).is_err(),
            "fold meter must refuse non-rescale over-scale literal `{overscale_refusal}`"
        );
    }

    // Explicit 3-argument `round(..., scale, mode)` enters an isolated exact
    // site, so bare division and undeclared 2-arg `round` inside its condition
    // or non-`round` call arguments still fail closed.
    for isolated_refusal in [
        "round((1 / 2 > 0) ? 1 : 2, 2, 'half_even')",
        "round((1 / 3 > 0) ? 1 : 2, 2, 'half_even')",
        "round((round(1.25, 1) > 1) ? 1 : 2, 2, 'half_even')",
        "round(len([1 / 2]), 2, 'half_even')",
        "round(len([1 / 3]), 2, 'half_even')",
    ] {
        assert!(
            isolate.run_standard(isolated_refusal).is_err(),
            "explicit 3-arg round must isolate `{isolated_refusal}` even under fold meter"
        );
    }

    Ok(())
}

fn window_rules() -> (norn_ir::RuleRoot, BTreeMap<String, norn_ir::RuleRoot>) {
    const KEY: &str = "time.window.materialize.rule";
    let sub = rule(
        &json!({"ruleFile": "registry/packs/time/artifacts/time.window.materialize.rule.json"}),
    );
    let string = json!({"type": "string"});
    let mut root = commands_rule(
        "time.window.materialize_harness",
        &closed(&json!({
            "start_local_at": string, "end_local_at": string, "iana_timezone": string,
            "dst_policy": {"type": "string", "enum": ["reject", "earlier", "later"]}
        })),
        "[{actionId: 'time.window.materialize_interval', starts_at: window.starts_at, ends_at: window.ends_at, duration_seconds: window.duration_seconds, proper_interval: window.proper_interval}]",
    );
    root["outputSchema"]["properties"]["commands"]["items"] = closed(&json!({
        "actionId": string, "starts_at": string, "ends_at": string,
        "duration_seconds": {"type": "number"}, "proper_interval": {"type": "boolean"}
    }));
    insert_call(
        &mut root,
        "call",
        json!({
            "key": KEY, "inputField": "slice", "outputPath": "window", "passThrough": true
        }),
    );
    (rule(&root), BTreeMap::from([(KEY.to_owned(), sub)]))
}

#[test]
fn time_window_decision_truth_table() {
    let (root, subs) = window_rules();
    let decision = AdmittedDecision::admit(&root, &subs, binding()).unwrap();
    let eval = |start, end, policy| {
        run(
            &decision,
            value(&json!({
                "start_local_at": start, "end_local_at": end, "iana_timezone": "America/New_York", "dst_policy": policy
            })),
            event(),
            EvaluationBudget::default(),
        )
    };

    let workday = ("2026-06-15T09:00:00", "2026-06-15T17:00:00");
    let fold = ("2026-11-01T01:30:00", "2026-11-01T09:30:00");
    for ((start, end), policy, starts, ends, seconds, proper) in [
        (
            workday,
            "reject",
            "2026-06-15T13:00:00Z",
            "2026-06-15T21:00:00Z",
            "28800",
            true,
        ),
        (
            (workday.1, workday.0),
            "reject",
            "2026-06-15T21:00:00Z",
            "2026-06-15T13:00:00Z",
            "-28800",
            false,
        ),
        (
            fold,
            "earlier",
            "2026-11-01T05:30:00Z",
            "2026-11-01T14:30:00Z",
            "32400",
            true,
        ),
        (
            fold,
            "later",
            "2026-11-01T06:30:00Z",
            "2026-11-01T14:30:00Z",
            "28800",
            true,
        ),
    ] {
        let output = eval(start, end, policy).unwrap();
        let command = &output.output.commands[0];
        assert_eq!(command["starts_at"].as_str(), Some(starts));
        assert_eq!(command["ends_at"].as_str(), Some(ends));
        assert_eq!(
            command["duration_seconds"],
            RuntimeValue::from_json_text(seconds).unwrap()
        );
        assert_eq!(command["proper_interval"].as_bool(), Some(proper));
    }

    let gap = ("2026-03-08T02:30:00", "2026-03-08T10:30:00");
    for ((start, end), policy, text) in [
        (gap, "reject", "gap"),
        (gap, "earlier", "gap"),
        (gap, "later", "gap"),
        (fold, "reject", "ambiguous"),
    ] {
        let refusal = eval(start, end, policy).unwrap_err();
        assert!(
            matches!(&refusal, DecisionError::Strict { site: StrictSite::DecisionTableOutput, message, .. }
                if message.to_lowercase().contains(text)),
            "{start}, {policy}: {refusal:?}"
        );
    }
}

#[test]
fn edmonton_2025b_and_2026c_decision_evaluation_and_mismatch_refusal() -> Built<()> {
    use norn_decisions::evaluate_in;
    use norn_expr::temporal::TzdbBundle;

    let (root, subs) = window_rules();
    let older = TzdbBundle::v2025b();
    let newer = TzdbBundle::v2026c();
    let input = value(&json!({
        "start_local_at": "2026-12-31T23:30:00", "end_local_at": "2027-01-01T00:30:00",
        "iana_timezone": "America/Edmonton", "dst_policy": "reject"
    }));
    let budget = EvaluationBudget::default();
    for (bundle, wrong_bundle, expected) in [
        (older, newer, "2027-01-01T06:30:00Z"),
        (newer, older, "2027-01-01T05:30:00Z"),
    ] {
        let decision = AdmittedDecision::admit_in(&root, &subs, binding(), bundle)?;
        assert_eq!(decision.tzdb_sha256(), bundle.sha256());
        let slice = decision.validate_slice(input.clone())?;
        let event = decision.type_event(event())?;
        let output = evaluate_in(&decision, &slice, &event, budget, bundle)?;
        let command = output.output.commands.first().ok_or("missing command")?;
        assert_eq!(
            command.get("starts_at").and_then(RuntimeValue::as_str),
            Some(expected)
        );
        assert!(matches!(
            evaluate_in(&decision, &slice, &event, budget, wrong_bundle),
            Err(DecisionError::TzdbMismatch { .. })
        ));
        if bundle.sha256() == newer.sha256() {
            assert!(matches!(
                evaluate(&decision, &slice, &event, budget),
                Err(DecisionError::TzdbMismatch { .. })
            ));
        }
    }
    Ok(())
}
