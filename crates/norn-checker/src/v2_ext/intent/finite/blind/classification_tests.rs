use std::collections::{BTreeMap, BTreeSet};

use norn_core::{Dec, TurnFuel, Value as Cell};
use norn_ir::v2::claims::{BindingMode, ResourceBinding};
use norn_ir::v2::core::{BinOp, Literal};
use norn_ir::v2::ty::CoreType;
use norn_ir::{DecimalLiteral, ObjectTypeName};
use serde_json::{Value, json};

use super::super::super::program::{Analysis, FUEL_ERROR};
use super::super::reach::{guarded_samples, sample_inputs};
use super::dependency::Scope;
use super::metadata::{PII, TestResult, VAULT, dec, doc, resolve, subject, text};
use super::{Action, Columns, Program, Result, Row, Shape};

const ALIAS: &str = "row";
const FIN: &[&str] = &["demo.fin"];
const OTHER: &[&str] = &["demo.other"];
const BOTH: &[&str] = &["demo.fin", "demo.pii"];

fn amount_ty() -> CoreType {
    dec(2, "0.00", "100.00", None)
}

fn tier_ty() -> CoreType {
    CoreType::Enum {
        values: ["low", "high"].into_iter().map(str::to_owned).collect(),
    }
}

fn shape() -> Shape {
    Shape::from([
        ("note".into(), text(16)),
        ("amount".into(), amount_ty()),
        ("public_amount".into(), amount_ty()),
        ("tier".into(), tier_ty()),
        ("public_tier".into(), tier_ty()),
    ])
}

fn labels(items: &[&str]) -> BTreeSet<String> {
    items.iter().copied().map(str::to_owned).collect()
}

fn cols(amounts: &[(&str, &[&str])], classifications: &[(&str, &[&str])]) -> Columns {
    let mut columns = Columns::default();
    for (name, marks) in amounts {
        columns.names.insert((*name).to_owned());
        columns.amounts.insert((*name).to_owned(), labels(marks));
    }
    for (name, marks) in classifications {
        columns.names.insert((*name).to_owned());
        columns
            .classifications
            .insert((*name).to_owned(), labels(marks));
    }
    columns
}

fn rule(
    id: &str,
    params: &[(&str, CoreType)],
    uses_row: bool,
    out: &CoreType,
    body: &Value,
) -> Result<Program> {
    let mut inputs = Shape::new();
    let mut slots = Vec::with_capacity(params.len());
    for (name, ty) in params {
        inputs.insert((*name).to_owned(), ty.clone());
        slots.push(json!({"name": name, "ty": ty}));
    }
    let slice = if uses_row {
        json!([{"key": "triggerObject", "name": ALIAS, "objectType": VAULT}])
    } else {
        json!([])
    };
    let raw = json!({
        "ruleId": id,
        "ruleVersion": "3",
        "params": inputs,
        "output": out,
        "slice": slice,
        "program": {"params": slots, "body": body}
    });
    Program::for_row(&raw, ALIAS, VAULT, &inputs, &shape(), out)
}

fn direct_param(id: &str, name: &str, ty: &CoreType) -> Result<Program> {
    let body = json!({
        "lets": [{"id": 0, "ty": &ty, "op": {"kind": "param", "param": 0}}],
        "result": 0
    });
    rule(id, &[(name, ty.clone())], false, ty, &body)
}

fn dec_param(name: &str) -> Result<Program> {
    direct_param("r.amount", name, &amount_ty())
}

fn text_param(name: &str) -> Result<Program> {
    direct_param("r.note", name, &text(16))
}

fn read_op(property: &str) -> Value {
    json!({"kind": "read", "path": {"alias": ALIAS, "property": property}})
}

fn threshold_op(value: &str) -> Value {
    json!({"kind": "const", "value": Literal::Decimal(DecimalLiteral(value.to_owned()))})
}

fn note_law() -> Result<Program> {
    let txt = text(16);
    let body = json!({
        "lets": [
            {"id": 0, "ty": &txt, "op": read_op("note")},
            {"id": 1, "ty": &txt, "op": {"kind": "const", "value": Literal::Text("ok".to_owned())}},
            {"id": 2, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": BinOp::Eq, "lhs": 0, "rhs": 1}}
        ],
        "result": 2
    });
    rule("r.note_law", &[], true, &CoreType::Bool, &body)
}

fn tier_const(value: &str) -> Result<Program> {
    let ty = tier_ty();
    let body = json!({
        "lets": [{"id": 0, "ty": &ty, "op": {"kind": "const", "value": Literal::Enum(value.to_owned())}}],
        "result": 0
    });
    rule("r.tier_const", &[], false, &ty, &body)
}

fn tier_branch(
    id: &str,
    params: &[(&str, CoreType)],
    uses_row: bool,
    lhs: &Value,
    rhs: &Value,
) -> Result<Program> {
    let amt = amount_ty();
    let tier = tier_ty();
    let body = json!({
        "lets": [
            {"id": 0, "ty": &amt, "op": lhs},
            {"id": 1, "ty": &amt, "op": rhs},
            {"id": 2, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": BinOp::Ge, "lhs": 0, "rhs": 1}},
            {
                "id": 5,
                "ty": &tier,
                "op": {
                    "kind": "if",
                    "cond": 2,
                    "then": {
                        "lets": [{"id": 3, "ty": &tier, "op": {"kind": "const", "value": Literal::Enum("high".to_owned())}}],
                        "result": 3
                    },
                    "otherwise": {
                        "lets": [{"id": 4, "ty": &tier, "op": {"kind": "const", "value": Literal::Enum("low".to_owned())}}],
                        "result": 4
                    }
                }
            }
        ],
        "result": 5
    });
    rule(id, params, uses_row, &tier, &body)
}

fn tier_from_read(field: &str) -> Result<Program> {
    tier_branch(
        "r.tier_read",
        &[],
        true,
        &read_op(field),
        &threshold_op("50.00"),
    )
}

fn tier_from_input(input: &str) -> Result<Program> {
    tier_branch(
        "r.tier_in",
        &[(input, amount_ty())],
        false,
        &json!({"kind": "param", "param": 0}),
        &threshold_op("50.00"),
    )
}

fn tier_from_read_and_input(field: &str, input: &str) -> Result<Program> {
    tier_branch(
        "r.tier_both",
        &[(input, amount_ty())],
        true,
        &read_op(field),
        &json!({"kind": "param", "param": 0}),
    )
}

fn mixed_guard(
    id: &str,
    params: &[(&str, CoreType)],
    uses_row: bool,
    public_op: &Value,
    private: &(&CoreType, Value, Value, BinOp),
) -> Result<Program> {
    let txt = text(16);
    let (private_ty, private_op, private_rhs, private_cmp) = private;
    let body = json!({
        "lets": [
            {"id": 0, "ty": &txt, "op": public_op},
            {"id": 1, "ty": &txt, "op": {"kind": "const", "value": Literal::Text("ok".to_owned())}},
            {"id": 2, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": BinOp::Eq, "lhs": 0, "rhs": 1}},
            {"id": 3, "ty": private_ty, "op": private_op},
            {"id": 4, "ty": private_ty, "op": private_rhs},
            {"id": 5, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": private_cmp, "lhs": 3, "rhs": 4}},
            {"id": 6, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": BinOp::And, "lhs": 2, "rhs": 5}}
        ],
        "result": 6
    });
    rule(id, params, uses_row, &CoreType::Bool, &body)
}

fn check(
    columns: &Columns,
    law: Option<Program>,
    guards: Vec<Program>,
    writes: Vec<(&str, Program)>,
) -> Result<()> {
    let laws = law.into_iter().map(|p| ("l".to_owned(), p)).collect();
    let binding = ResourceBinding {
        name: ALIAS.to_owned(),
        object_type: ObjectTypeName(VAULT.to_owned()),
        mode: BindingMode::Pin,
        object_id_field: None,
    };
    let act = Action {
        binding,
        needs_peer: false,
        lifecycle: None,
        sampled_day: None,
        inputs: Shape::new(),
        refusals: guards,
        writes: writes.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(),
    };
    columns.check(Scope::Direct, &laws, &BTreeMap::from([("w".into(), act)]))
}

#[test]
fn accepts_constant_and_same_label_decimal_classifications() -> Result<()> {
    let only_tier = cols(&[], &[("tier", FIN)]);
    check(&only_tier, None, vec![], vec![("tier", tier_const("low")?)])?;

    for marks in [FIN, BOTH] {
        let same = cols(&[("amount", marks)], &[("tier", marks)]);
        check(
            &same,
            Some(note_law()?),
            vec![],
            vec![
                ("note", text_param("note_in")?),
                ("amount", dec_param("amount_in")?),
                ("tier", tier_from_read_and_input("amount", "amount_in")?),
            ],
        )?;
    }

    let same = cols(&[("amount", FIN)], &[("tier", FIN)]);
    check(
        &same,
        None,
        vec![],
        vec![("tier", tier_from_read("amount")?)],
    )?;
    check(
        &same,
        None,
        vec![],
        vec![
            ("amount", dec_param("amount_in")?),
            ("tier", tier_from_input("amount_in")?),
        ],
    )
}

#[test]
fn rejects_differing_and_superset_labels_for_read_and_input() -> Result<()> {
    for (amount_labels, tier_labels) in [(FIN, OTHER), (BOTH, FIN), (FIN, BOTH)] {
        let mismatched = cols(&[("amount", amount_labels)], &[("tier", tier_labels)]);
        assert!(
            check(
                &mismatched,
                None,
                vec![],
                vec![("tier", tier_from_read("amount")?)],
            )
            .is_err()
        );
        assert!(
            check(
                &mismatched,
                None,
                vec![],
                vec![
                    ("amount", dec_param("amount_in")?),
                    ("tier", tier_from_input("amount_in")?),
                ],
            )
            .is_err()
        );
        assert!(
            check(
                &mismatched,
                None,
                vec![],
                vec![
                    ("amount", dec_param("amount_in")?),
                    ("tier", tier_from_read_and_input("amount", "amount_in")?),
                ],
            )
            .is_err()
        );
    }
    Ok(())
}

#[test]
fn rejects_non_assigned_input_in_classification() -> Result<()> {
    let same = cols(&[("amount", FIN)], &[("tier", FIN)]);
    assert!(
        check(
            &same,
            None,
            vec![],
            vec![("tier", tier_from_input("amount_in")?)],
        )
        .is_err()
    );
    assert!(
        check(
            &same,
            None,
            vec![],
            vec![
                ("amount", dec_param("amount_in")?),
                ("tier", tier_from_input("other_in")?),
            ],
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn rejects_mixed_public_private_guard_and_public_copy_of_private_input() -> Result<()> {
    let same = cols(&[("amount", FIN)], &[("tier", FIN)]);
    let amt = amount_ty();
    let tier = tier_ty();

    let read_amount_guard = mixed_guard(
        "r.g_amt_read",
        &[],
        true,
        &read_op("note"),
        &(&amt, read_op("amount"), threshold_op("50.00"), BinOp::Ge),
    )?;
    assert!(check(&same, None, vec![read_amount_guard], vec![]).is_err());

    let read_tier_guard = mixed_guard(
        "r.g_tier_read",
        &[],
        true,
        &read_op("note"),
        &(
            &tier,
            read_op("tier"),
            json!({"kind": "const", "value": Literal::Enum("high".to_owned())}),
            BinOp::Eq,
        ),
    )?;
    assert!(check(&same, None, vec![read_tier_guard], vec![]).is_err());

    let input_guard = mixed_guard(
        "r.g_amt_in",
        &[("amount_in", amt.clone()), ("note_in", text(16))],
        false,
        &json!({"kind": "param", "param": 1}),
        &(
            &amt,
            json!({"kind": "param", "param": 0}),
            threshold_op("50.00"),
            BinOp::Ge,
        ),
    )?;
    assert!(
        check(
            &same,
            None,
            vec![input_guard],
            vec![("amount", dec_param("amount_in")?)],
        )
        .is_err()
    );

    assert!(
        check(
            &same,
            None,
            vec![],
            vec![
                ("amount", dec_param("amount_in")?),
                ("public_amount", dec_param("amount_in")?),
            ],
        )
        .is_err()
    );
    assert!(
        check(
            &same,
            None,
            vec![],
            vec![
                ("amount", dec_param("amount_in")?),
                ("public_tier", tier_from_input("amount_in")?),
            ],
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn rejects_marked_status_with_lifecycle() -> TestResult {
    let status_ty = CoreType::Enum {
        values: ["draft", "closed"].into_iter().map(str::to_owned).collect(),
    };
    let stored = json!([{
        "id": "status",
        "type": { "kind": "enum", "values": [{ "value": "draft" }, { "value": "closed" }] },
        "markings": PII,
    }]);
    let typed = json!({ "status": { "type": &status_ty, "markings": PII } });
    let plain = doc(VAULT, None, stored, typed);
    let shape = Shape::from([("status".into(), status_ty)]);
    let plain_eff = resolve(&[&plain], &[])?;
    let loaded = Columns::load(&subject(&plain, &[]), &shape, Some(&plain_eff))?;
    assert_eq!(loaded.classifications.get("status"), Some(&labels(PII)));

    let mut with_lifecycle = plain;
    with_lifecycle["objectType"]["lifecycles"] = json!([{
        "property": "status",
        "initial": ["draft"],
        "terminal": ["closed"],
        "transitions": [{ "id": "close", "from": ["draft"], "to": "closed" }],
    }]);
    with_lifecycle["extensions"]["norn.v2/1.0.0"]["object"]["lifecycle"] = json!({
        "states": ["draft", "closed"],
        "initial": "draft",
    });
    let lc_eff = resolve(&[&with_lifecycle], &[])?;
    assert!(Columns::load(&subject(&with_lifecycle, &[]), &shape, Some(&lc_eff)).is_err());
    Ok(())
}

fn amount_refusal(id: &str, input: &str, op: BinOp, threshold: &str) -> Result<Program> {
    let amt = amount_ty();
    let body = json!({
        "lets": [
            {"id": 0, "ty": &amt, "op": {"kind": "param", "param": 0}},
            {"id": 1, "ty": &amt, "op": threshold_op(threshold)},
            {"id": 2, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": op, "lhs": 0, "rhs": 1}}
        ],
        "result": 2
    });
    rule(id, &[(input, amt)], false, &CoreType::Bool, &body)
}

fn guarded_action(inputs: Shape, refusals: Vec<Program>, writes: Vec<(&str, Program)>) -> Action {
    Action {
        binding: ResourceBinding {
            name: ALIAS.to_owned(),
            object_type: ObjectTypeName(VAULT.to_owned()),
            mode: BindingMode::Pin,
            object_id_field: None,
        },
        needs_peer: false,
        lifecycle: None,
        sampled_day: None,
        inputs,
        refusals,
        writes: writes.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(),
    }
}

fn dec_cell(literal: &str) -> Result<Cell> {
    Dec::parse(literal)
        .map(Cell::Dec)
        .ok_or_else(|| "invalid amount".to_owned())
}

fn allows_all(guards: &[Program], row: &Row, fuel: &mut TurnFuel) -> Analysis<bool> {
    let before = Row::new();
    for guard in guards {
        if guard.test(&before, row, fuel)? {
            return Ok(false);
        }
    }
    Ok(true)
}

#[test]
fn private_amount_guards_select_interior_neighbor_and_preserve_public_rows() -> Analysis<()> {
    let columns = cols(&[("amount", FIN)], &[]);
    let hints = [Cell::Text("vip".to_owned())];
    let inputs = Shape::from([
        ("note_in".into(), text(16)),
        ("flag_in".into(), CoreType::Bool),
        ("amount_in".into(), amount_ty()),
    ]);
    let action = guarded_action(
        inputs,
        vec![
            amount_refusal("r.lo", "amount_in", BinOp::Le, "37.41")?,
            amount_refusal("r.hi", "amount_in", BinOp::Ge, "37.43")?,
        ],
        vec![
            ("note", text_param("note_in")?),
            ("amount", dec_param("amount_in")?),
        ],
    );

    let expected = dec_cell("37.42")?;
    let mut baseline = sample_inputs(&action, &columns, &hints)?;
    assert_ne!(
        baseline.first().and_then(|row| row.get("amount_in")),
        Some(&expected)
    );

    let mut fuel = TurnFuel::new(100_000);
    let rows = guarded_samples(&action, &columns, &hints, &mut fuel)?;
    assert!(rows.len() > 1);
    for row in &rows {
        assert_eq!(row.get("amount_in"), Some(&expected));
        assert!(allows_all(&action.refusals, row, &mut fuel)?);
    }
    assert!(
        rows.iter()
            .any(|row| row.get("flag_in") == Some(&Cell::Bool(false)))
            && rows
                .iter()
                .any(|row| row.get("flag_in") == Some(&Cell::Bool(true)))
    );
    assert!(
        rows.iter()
            .any(|row| row.get("note_in") == Some(&Cell::Text("vip".to_owned())))
            && rows
                .iter()
                .any(|row| row.get("note_in") == Some(&Cell::Text("a".to_owned())))
    );
    for row in &mut baseline {
        row.insert("amount_in".to_owned(), expected.clone());
    }
    assert_eq!(rows, baseline);
    Ok(())
}

#[test]
fn inconsistent_private_amount_guards_cannot_both_be_witnessed() -> Analysis<()> {
    let columns = cols(&[("amount", FIN)], &[]);
    let inputs = Shape::from([
        ("note_in".into(), text(16)),
        ("amount_in".into(), amount_ty()),
    ]);
    let action = guarded_action(
        inputs,
        vec![
            amount_refusal("r.lo", "amount_in", BinOp::Le, "37.42")?,
            amount_refusal("r.hi", "amount_in", BinOp::Ge, "37.42")?,
        ],
        vec![
            ("note", text_param("note_in")?),
            ("amount", dec_param("amount_in")?),
        ],
    );

    let mut fuel = TurnFuel::new(100_000);
    let rows = guarded_samples(&action, &columns, &[], &mut fuel)?;
    assert_ne!(rows, [] as [Row; 0]);
    for row in &rows {
        assert!(!allows_all(&action.refusals, row, &mut fuel)?);
    }
    Ok(())
}

#[test]
fn private_amount_guard_selection_errors_on_low_fuel() -> Analysis<()> {
    let columns = cols(&[("amount", FIN)], &[]);
    let inputs = Shape::from([("amount_in".into(), amount_ty())]);
    let action = guarded_action(
        inputs,
        vec![
            amount_refusal("r.lo", "amount_in", BinOp::Le, "37.41")?,
            amount_refusal("r.hi", "amount_in", BinOp::Ge, "37.43")?,
        ],
        vec![("amount", dec_param("amount_in")?)],
    );

    let mut full = TurnFuel::new(100_000);
    let expected = guarded_samples(&action, &columns, &[], &mut full)?;
    let cost = full.spent();
    assert!(cost > 1);

    for budget in 0..cost {
        let err = guarded_samples(&action, &columns, &[], &mut TurnFuel::new(budget))
            .err()
            .ok_or("low fuel unexpectedly succeeded")?;
        assert_eq!(err.reason, FUEL_ERROR);
    }

    let mut exact = TurnFuel::new(cost);
    let rows = guarded_samples(&action, &columns, &[], &mut exact)?;
    assert_eq!(rows, expected);
    assert_eq!(exact.remaining(), 0);
    Ok(())
}
