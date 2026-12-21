use std::collections::{BTreeMap, BTreeSet};

use norn_core::TurnFuel;
use norn_ir::v2::core::{BinOp, Literal};
use norn_ir::v2::ty::{CoreType, IntRange};
use serde_json::{Value, json};

use super::super::super::super::{PROJECT_FUEL, ResolvedTypes, Subject, Writer};
use super::super::{assess, shapes};
use crate::receipt::ArtifactSetRef;

const OBJECT: &str = "demo.Order";
const ALIAS: &str = "row";
const LAW: &str = "demo.min_qty";
const WRITER: &str = "demo.create_order";

fn int_ty(lo: i64, hi: i64) -> CoreType {
    CoreType::Int(IntRange { lo, hi })
}

fn qty_ty() -> CoreType {
    int_ty(0, 20)
}

fn entity() -> Value {
    let ty = qty_ty();
    json!({
        "entityVersion": "2.0",
        "objectType": {
            "name": OBJECT,
            "properties": [
                {
                    "id": "qty",
                    "type": {"kind": "integer"},
                    "constraints": {"min": "0", "max": "20"}
                }
            ]
        },
        "extensions": {
            "norn.v2/1.0.0": {
                "object": {
                    "name": OBJECT,
                    "properties": {
                        "qty": {"type": ty}
                    }
                }
            }
        }
    })
}

fn min_qty_law() -> Value {
    let ty = qty_ty();
    let ten = int_ty(10, 10);
    json!({
        "ruleId": LAW,
        "ruleVersion": "3",
        "params": {},
        "output": CoreType::Bool,
        "slice": [{"key": "triggerObject", "name": ALIAS, "objectType": OBJECT}],
        "program": {
            "params": [],
            "body": {
                "lets": [
                    {"id": 0, "ty": ty, "op": {"kind": "read", "path": {"alias": ALIAS, "property": "qty"}}},
                    {"id": 1, "ty": ten, "op": {"kind": "const", "value": Literal::Int(10)}},
                    {"id": 2, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": BinOp::Ge, "lhs": 0, "rhs": 1}}
                ],
                "result": 2
            }
        }
    })
}

fn write_qty_rule() -> Value {
    let ty = qty_ty();
    json!({
        "ruleId": "demo.write_qty",
        "ruleVersion": "3",
        "params": {"qty": ty},
        "output": ty,
        "slice": [],
        "program": {
            "params": [{"name": "qty", "ty": ty}],
            "body": {
                "lets": [{"id": 0, "ty": ty, "op": {"kind": "param", "param": 0}}],
                "result": 0
            }
        }
    })
}

fn qty_lt_ten_rule() -> Value {
    let ty = qty_ty();
    let ten = int_ty(10, 10);
    json!({
        "ruleId": "demo.guard_qty",
        "ruleVersion": "3",
        "params": {"qty": ty},
        "output": CoreType::Bool,
        "slice": [],
        "program": {
            "params": [{"name": "qty", "ty": ty}],
            "body": {
                "lets": [
                    {"id": 0, "ty": ty, "op": {"kind": "param", "param": 0}},
                    {"id": 1, "ty": ten, "op": {"kind": "const", "value": Literal::Int(10)}},
                    {"id": 2, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": BinOp::Lt, "lhs": 0, "rhs": 1}}
                ],
                "result": 2
            }
        }
    })
}

fn product_gt_hundred_rule(id: &str, left: &str, right: &str) -> Value {
    let ty = qty_ty();
    let prod = int_ty(0, 400);
    let hundred = int_ty(100, 100);
    let params = BTreeMap::from([(left, &ty), (right, &ty)]);
    json!({
        "ruleId": id,
        "ruleVersion": "3",
        "params": params,
        "output": CoreType::Bool,
        "slice": [],
        "program": {
            "params": [
                {"name": left, "ty": ty},
                {"name": right, "ty": ty}
            ],
            "body": {
                "lets": [
                    {"id": 0, "ty": ty, "op": {"kind": "param", "param": 0}},
                    {"id": 1, "ty": ty, "op": {"kind": "param", "param": 1}},
                    {"id": 2, "ty": prod, "op": {"kind": "bin", "fun": BinOp::Mul, "lhs": 0, "rhs": 1}},
                    {"id": 3, "ty": hundred, "op": {"kind": "const", "value": Literal::Int(100)}},
                    {"id": 4, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": BinOp::Gt, "lhs": 2, "rhs": 3}}
                ],
                "result": 4
            }
        }
    })
}

fn qty_lt_ten_or_product_gt_hundred_rule() -> Value {
    let ty = qty_ty();
    let ten = int_ty(10, 10);
    let prod = int_ty(0, 400);
    let hundred = int_ty(100, 100);
    json!({
        "ruleId": "demo.guard_or_product",
        "ruleVersion": "3",
        "params": {"qty": ty, "x": ty, "y": ty},
        "output": CoreType::Bool,
        "slice": [],
        "program": {
            "params": [
                {"name": "qty", "ty": ty},
                {"name": "x", "ty": ty},
                {"name": "y", "ty": ty}
            ],
            "body": {
                "lets": [
                    {"id": 0, "ty": ty, "op": {"kind": "param", "param": 0}},
                    {"id": 1, "ty": ten, "op": {"kind": "const", "value": Literal::Int(10)}},
                    {"id": 2, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": BinOp::Lt, "lhs": 0, "rhs": 1}},
                    {"id": 3, "ty": ty, "op": {"kind": "param", "param": 1}},
                    {"id": 4, "ty": ty, "op": {"kind": "param", "param": 2}},
                    {"id": 5, "ty": prod, "op": {"kind": "bin", "fun": BinOp::Mul, "lhs": 3, "rhs": 4}},
                    {"id": 6, "ty": hundred, "op": {"kind": "const", "value": Literal::Int(100)}},
                    {"id": 7, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": BinOp::Gt, "lhs": 5, "rhs": 6}},
                    {"id": 8, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": BinOp::Or, "lhs": 2, "rhs": 7}}
                ],
                "result": 8
            }
        }
    })
}

fn guard(refusal: &str, rule: &Value) -> Value {
    json!({"refusal": refusal, "rule": rule})
}

fn writer_extension(preconditions: &[Value]) -> Value {
    let ty = qty_ty();
    json!({
        "action": {
            "contract": {
                "bindings": [{"name": ALIAS, "objectType": OBJECT, "mode": "produce"}]
            },
            "inputSchema": {"qty": ty, "x": ty, "y": ty},
            "slice": [],
            "preconditions": preconditions,
            "writes": [
                {
                    "binding": ALIAS,
                    "objectType": OBJECT,
                    "property": "qty",
                    "rule": write_qty_rule()
                }
            ]
        }
    })
}

fn assess_min_qty(preconditions: &[Value]) -> Result<Value, String> {
    let payload = entity();
    let extension = writer_extension(preconditions);
    let subject = Subject {
        name: OBJECT,
        artifact: "demo.Order.entity",
        payload: &payload,
        ancestors: Vec::new(),
        candidate: true,
        laws: BTreeMap::from([(LAW.to_owned(), min_qty_law())]),
        inherited: BTreeMap::new(),
        writers: BTreeMap::from([(
            WRITER,
            Writer {
                artifact: WRITER,
                extension: &extension,
                creates: true,
                updates: false,
            },
        )]),
        reads: BTreeSet::new(),
        boundaries: BTreeSet::new(),
    };
    let named = ResolvedTypes::new();
    let row_shapes = shapes(std::iter::once(&subject), &named);
    let pins = ArtifactSetRef {
        artifacts: Vec::new(),
        base: Vec::new(),
        sha256: "0".repeat(64),
    };
    let mut fuel = TurnFuel::new(PROJECT_FUEL);
    let mut report = assess(&subject, &pins, &row_shapes, &mut fuel);
    report
        .remove(LAW)
        .ok_or_else(|| format!("missing preservation entry for {LAW}"))
}

#[test]
fn omits_secondary_variable_product_guard_and_requires_linear_refusal() -> Result<(), String> {
    let linear = guard("min_qty", &qty_lt_ten_rule());
    let product = guard(
        "max_product",
        &product_gt_hundred_rule("demo.guard_product", "qty", "y"),
    );

    let proved = assess_min_qty(&[linear, product.clone()])?;
    assert_eq!(proved.get("status"), Some(&json!("checked-implication")));
    let cert = proved
        .get("writerCertificates")
        .and_then(|map| map.get(WRITER))
        .ok_or("missing writer certificate")?;
    assert_eq!(cert.get("omittedRefusals"), Some(&json!(1)));
    assert_eq!(cert.get("weakenedRefusals"), Some(&json!(0)));

    let unproved = assess_min_qty(&[product])?;
    assert_eq!(unproved.get("status"), Some(&json!("unknown")));
    assert!(unproved.get("writerCertificates").is_none());
    Ok(())
}

#[test]
fn weakens_or_guard_with_variable_product_and_requires_linear_branch() -> Result<(), String> {
    let combined = guard(
        "min_qty_or_product",
        &qty_lt_ten_or_product_gt_hundred_rule(),
    );

    let proved = assess_min_qty(&[combined])?;
    assert_eq!(proved.get("status"), Some(&json!("checked-implication")));
    let cert = proved
        .get("writerCertificates")
        .and_then(|map| map.get(WRITER))
        .ok_or("missing writer certificate")?;
    assert_eq!(cert.get("omittedRefusals"), Some(&json!(0)));
    assert_eq!(cert.get("weakenedRefusals"), Some(&json!(1)));

    let nonlinear_only = guard(
        "max_product",
        &product_gt_hundred_rule("demo.guard_product", "x", "y"),
    );
    let unproved = assess_min_qty(&[nonlinear_only])?;
    assert_eq!(unproved.get("status"), Some(&json!("unknown")));
    assert!(unproved.get("writerCertificates").is_none());
    Ok(())
}
