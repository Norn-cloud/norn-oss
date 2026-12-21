use std::collections::{BTreeMap, BTreeSet};

use norn_core::TurnFuel;
use norn_ir::v2::core::{BinOp, Literal, RulePayloadV3};
use norn_ir::v2::ty::{CoreType, IntRange};
use serde_json::{Value, json};

use super::super::super::super::{Graph, PROJECT_FUEL, ResolvedTypes, Subject, Writer};
use super::super::super::assess as assess_finite;
use super::super::{assess, shapes};
use crate::receipt::ArtifactSetRef;

const OBJECT: &str = "demo.Order";
const ALIAS: &str = "row";
const LAW: &str = "demo.min_qty";
const WRITER: &str = "demo.create_order";
const LIMIT: &str = "demo.limit";
const OTHER: &str = "demo.other";
const DAY: &str = "2026-01-01";

fn int_ty(lo: i64, hi: i64) -> CoreType {
    CoreType::Int(IntRange { lo, hi })
}

fn rule(id: &str, out: &CoreType, qty_param: bool, lets: &[Value]) -> Result<Value, String> {
    let ty = int_ty(0, 20);
    let (params, args) = if qty_param {
        (json!({"qty": ty}), json!([{"name": "qty", "ty": ty}]))
    } else {
        (json!({}), json!([]))
    };
    let slice = if id == LAW {
        json!([{"key": "triggerObject", "name": ALIAS, "objectType": OBJECT}])
    } else {
        json!([])
    };
    let raw = json!({
        "ruleId": id, "ruleVersion": "3", "params": params, "output": out, "slice": slice,
        "program": {"params": args, "body": {"lets": lets, "result": lets.len().saturating_sub(1)}}
    });
    serde_json::from_value::<RulePayloadV3>(raw.clone()).map_err(|why| why.to_string())?;
    Ok(raw)
}

fn setting_lets(key: &str, ty: &CoreType, as_of: Option<&str>) -> (Vec<Value>, u32) {
    if let Some(day) = as_of {
        let day_lit = Literal::Date(day.to_owned());
        (
            vec![
                json!({"id": 0, "ty": CoreType::Date, "op": {"kind": "const", "value": day_lit}}),
                json!({"id": 1, "ty": ty, "op": {"kind": "read-setting", "key": key, "asOf": 0}}),
            ],
            1,
        )
    } else {
        (
            vec![json!({"id": 0, "ty": ty, "op": {"kind": "read-setting", "key": key}})],
            0,
        )
    }
}

fn write_setting(key: &str, as_of: Option<&str>) -> Result<Value, String> {
    let ty = int_ty(0, 20);
    let (lets, _) = setting_lets(key, &ty, as_of);
    rule("demo.write_qty", &ty, false, &lets)
}

fn write_param() -> Result<Value, String> {
    let ty = int_ty(0, 20);
    let lets = [json!({"id": 0, "ty": ty, "op": {"kind": "param", "param": 0}})];
    rule("demo.write_qty", &ty, true, &lets)
}

fn guard_setting_lt(key: &str, bound: i64, as_of: Option<&str>) -> Result<Value, String> {
    let ty = int_ty(0, 20);
    let (mut lets, lhs) = setting_lets(key, &ty, as_of);
    let (rhs, res) = (lhs.saturating_add(1), lhs.saturating_add(2));
    lets.push(json!({"id": rhs, "ty": int_ty(bound, bound), "op": {"kind": "const", "value": Literal::Int(bound)}}));
    lets.push(json!({"id": res, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": BinOp::Lt, "lhs": lhs, "rhs": rhs}}));
    Ok(
        json!({"refusal": "min_limit", "rule": rule("demo.guard_limit", &CoreType::Bool, false, &lets)?}),
    )
}

fn guard_param_lt(id: &str, rhs_ty: &CoreType, rhs_op: &Value) -> Result<Value, String> {
    let lets = [
        json!({"id": 0, "ty": int_ty(0, 20), "op": {"kind": "param", "param": 0}}),
        json!({"id": 1, "ty": rhs_ty, "op": rhs_op}),
        json!({"id": 2, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": BinOp::Lt, "lhs": 0, "rhs": 1}}),
    ];
    Ok(json!({"refusal": "min_qty", "rule": rule(id, &CoreType::Bool, true, &lets)?}))
}

fn check(law_min: i64, write: &Value, preconditions: &[Value], proved: bool) -> Result<(), String> {
    let ty = int_ty(0, 20);
    let payload = json!({
        "entityVersion": "2.0",
        "objectType": {"name": OBJECT, "properties": [{"id": "qty", "type": {"kind": "integer"}, "constraints": {"min": "0", "max": "20"}}]},
        "extensions": {"norn.v2/1.0.0": {"object": {"name": OBJECT, "properties": {"qty": {"type": ty}}}}}
    });
    let law = rule(
        LAW,
        &CoreType::Bool,
        false,
        &[
            json!({"id": 0, "ty": ty, "op": {"kind": "read", "path": {"alias": ALIAS, "property": "qty"}}}),
            json!({"id": 1, "ty": int_ty(law_min, law_min), "op": {"kind": "const", "value": Literal::Int(law_min)}}),
            json!({"id": 2, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": BinOp::Ge, "lhs": 0, "rhs": 1}}),
        ],
    )?;
    let extension = json!({
        "action": {
            "contract": {"bindings": [{"name": ALIAS, "objectType": OBJECT, "mode": "produce"}]},
            "inputSchema": {"qty": ty},
            "slice": [],
            "preconditions": preconditions,
            "writes": [{"binding": ALIAS, "objectType": OBJECT, "property": "qty", "rule": write}]
        }
    });
    let mut graph = Graph::default();
    let writer = Writer {
        artifact: WRITER,
        extension: &extension,
        creates: true,
        updates: false,
    };
    graph.subjects.insert(
        OBJECT,
        Subject {
            name: OBJECT,
            artifact: "demo.Order.entity",
            payload: &payload,
            ancestors: Vec::new(),
            candidate: true,
            laws: BTreeMap::from([(LAW.to_owned(), law)]),
            inherited: BTreeMap::new(),
            writers: BTreeMap::from([(WRITER, writer)]),
            reads: BTreeSet::new(),
            boundaries: BTreeSet::new(),
        },
    );
    let subject = graph.subjects.get(OBJECT).ok_or("missing subject")?;
    let named = ResolvedTypes::new();
    let mut finite_fuel = TurnFuel::new(PROJECT_FUEL);
    let grades = assess_finite(vec![subject], &graph, &named, &mut finite_fuel);
    let grade = grades.get(OBJECT).ok_or("missing finite assessment")?;
    assert_eq!(grade.status, "unknown");
    assert!(grade.local_proof().is_none());
    let row_shapes = shapes(graph.subjects.values(), &named);
    let pins = ArtifactSetRef {
        artifacts: Vec::new(),
        base: Vec::new(),
        sha256: "0".repeat(64),
    };
    let mut fuel = TurnFuel::new(PROJECT_FUEL);
    let entry = assess(subject, &pins, &row_shapes, &mut fuel)
        .remove(LAW)
        .ok_or_else(|| format!("missing preservation entry for {LAW}"))?;
    assert_eq!(entry.get("reachability"), Some(&json!("unknown")));
    assert_eq!(entry.get("scope"), Some(&json!("typed_row_proposals")));
    assert_eq!(entry.get("writers"), Some(&json!([WRITER])));
    if proved {
        assert_eq!(entry.get("status"), Some(&json!("checked-implication")));
        let digest = entry.get("digest").and_then(Value::as_str);
        assert!(digest.is_some_and(|d| !d.is_empty()));
        let cert = entry
            .get("writerCertificates")
            .and_then(|map| map.get(WRITER))
            .ok_or("missing writer certificate")?;
        assert_eq!(cert.get("omittedRefusals"), Some(&json!(0)));
        assert_eq!(cert.get("weakenedRefusals"), Some(&json!(0)));
    } else {
        assert_eq!(entry.get("status"), Some(&json!("unknown")));
        assert!(entry.get("writerCertificates").is_none() && entry.get("digest").is_none());
    }
    Ok(())
}

#[test]
fn proves_guarded_setting_write_conditionally_never_non_vacuous() -> Result<(), String> {
    let write = write_setting(LIMIT, None)?;
    check(10, &write, &[guard_setting_lt(LIMIT, 10, None)?], true)
}

#[test]
fn rejects_changed_bound_key_mismatch_missing_guard_and_as_of_override() -> Result<(), String> {
    let write = write_setting(LIMIT, None)?;
    let bound_nine = guard_setting_lt(LIMIT, 9, None)?;
    let other_key = guard_setting_lt(OTHER, 10, None)?;
    let as_of_guard = guard_setting_lt(LIMIT, 10, Some(DAY))?;
    let plain_guard = guard_setting_lt(LIMIT, 10, None)?;
    let as_of_write = write_setting(LIMIT, Some(DAY))?;
    check(10, &write, &[bound_nine], false)?;
    check(10, &write, &[other_key], false)?;
    check(10, &write, &[], false)?;
    check(10, &write, std::slice::from_ref(&as_of_guard), false)?;
    check(10, &as_of_write, &[plain_guard], false)?;
    check(10, &as_of_write, &[as_of_guard], false)
}

#[test]
fn enforces_nine_versus_ten_limits_and_swapped_roles() -> Result<(), String> {
    let setting_write = write_setting(LIMIT, None)?;
    let setting_lt_ten = guard_setting_lt(LIMIT, 10, None)?;
    check(
        9,
        &setting_write,
        std::slice::from_ref(&setting_lt_ten),
        true,
    )?;
    let param_write = write_param()?;
    let setting_op = json!({"kind": "read-setting", "key": LIMIT});
    let forced = guard_param_lt("demo.guard_qty_limit", &int_ty(10, 20), &setting_op)?;
    check(10, &param_write, &[forced], true)?;
    let loose = guard_param_lt("demo.guard_qty_limit", &int_ty(9, 20), &setting_op)?;
    check(10, &param_write, &[loose], false)?;
    check(10, &param_write, &[setting_lt_ten], false)?;
    let const_ten = json!({"kind": "const", "value": Literal::Int(10)});
    let param_lt_ten = guard_param_lt("demo.guard_qty", &int_ty(10, 10), &const_ten)?;
    check(10, &setting_write, &[param_lt_ten], false)
}

#[test]
fn settings_and_action_inputs_have_disjoint_names_and_consistent_types() -> Result<(), String> {
    let bad = json!({"inputSchema": {"~setting:demo.limit": int_ty(0,20)}});
    assert!(super::super::proposal_inputs(&bad).is_err());
    let ordinary = json!({"inputSchema": {"qty": int_ty(0,20)}});
    assert!(super::super::proposal_inputs(&ordinary).is_ok());
    let write = write_setting(LIMIT, None)?;
    let mut guard = guard_setting_lt(LIMIT, 10, None)?;
    let ty = guard
        .pointer_mut("/rule/program/body/lets/0/ty")
        .ok_or("setting type")?;
    *ty = json!(int_ty(0, 15));
    check(10, &write, &[guard], false)
}

#[test]
fn inserted_setting_respects_existing_input_positions() -> Result<(), String> {
    let ty = int_ty(0, 20);
    let params = BTreeMap::from([("é".to_owned(), ty.clone())]);
    let raw = json!({
        "ruleId":"demo.ordered_guard", "ruleVersion":"3", "params":params,
        "output": CoreType::Bool, "slice":[],
        "program":{"params":[{"name":"é","ty":ty}], "body":{"lets":[
            {"id":0, "ty":ty, "op":{"kind":"param", "param":0}},
            {"id":1, "ty":ty, "op":{"kind":"read-setting", "key":LIMIT}},
            {"id":2, "ty":CoreType::Bool, "op":{"kind":"bin", "fun":BinOp::Lt, "lhs":0,"rhs":1}}
        ],"result":2}}
    });
    let mut rule = RulePayloadV3::decode(raw).map_err(|why| why.to_string())?;
    let extended = super::super::settings::Mode::EffectiveDay.bind(&mut rule, &params)?;
    rule.check_params().map_err(|why| why.to_string())?;
    assert_eq!(extended.as_ref(), &rule.params);
    let mut names = rule.program.body.lets.iter().filter_map(|term| {
        if let norn_ir::v2::core::Op::Param { param } = &term.op {
            Some(rule.program.params.get(*param)?.name.as_str())
        } else {
            None
        }
    });
    assert_eq!(names.next(), Some("é"));
    assert_eq!(names.next(), Some("~setting:demo.limit"));
    assert_eq!(names.next(), None);
    Ok(())
}
