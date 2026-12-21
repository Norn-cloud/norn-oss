use std::collections::{BTreeMap, BTreeSet};

use norn_core::{Date, Value as Cell};
use norn_ir::ObjectTypeName;
use norn_ir::v2::claims::{BindingMode, ResourceBinding};
use norn_ir::v2::ingress::TODAY;
use norn_ir::v2::ty::{CoreType, IntRange};
use serde_json::json;

use super::super::{Analysis, reach::sample_inputs};
use super::{Action, Columns, Program, Result, Row, Shape};

fn day(y: u16, m: u8, d: u8) -> Result<Date> {
    Date::new(y, m, d).ok_or_else(|| "invalid date".to_owned())
}

fn cols<const N: usize>(names: [&str; N]) -> Columns {
    Columns {
        names: names.into_iter().map(str::to_owned).collect(),
        ..Columns::default()
    }
}

fn direct_text(id: &str, input: &str, max_bytes: u32) -> Result<Program> {
    let ty = CoreType::Text { max_bytes };
    let params = BTreeMap::from([(input, &ty)]);
    let inputs = Shape::from([(input.to_owned(), ty.clone())]);
    let raw = json!({"ruleId": id, "ruleVersion": "3", "params": params, "output": &ty, "slice": [], "program": {"params": [{"name": input, "ty": &ty}], "body": {"lets": [{"id": 0, "ty": &ty, "op": {"kind": "param", "param": 0}}], "result": 0}}});
    Program::for_row(&raw, "row", "demo.Vault", &inputs, &Shape::new(), &ty)
}

fn action(inputs: Shape, writes: BTreeMap<String, Program>, sampled_day: Option<Date>) -> Action {
    Action {
        binding: ResourceBinding {
            name: "row".to_owned(),
            object_type: ObjectTypeName("demo.Vault".to_owned()),
            mode: BindingMode::Pin,
            object_id_field: None,
        },
        needs_peer: false,
        lifecycle: None,
        sampled_day,
        inputs,
        refusals: Vec::new(),
        writes,
    }
}

fn has(rows: &[Row], key: &str, expected: &Cell) -> bool {
    rows.iter().any(|row| row.get(key) == Some(expected))
}

#[test]
fn private_inputs_preserve_public_slots_bounds_and_today() -> Analysis<()> {
    let (today, hint_date) = (day(2026, 1, 2)?, day(2025, 6, 15)?);
    let hints = [Cell::Text("vip".to_owned()), Cell::Date(hint_date)];
    let amt = CoreType::Int(IntRange { lo: -10, hi: 25 });
    let inner = Box::new(CoreType::Text { max_bytes: 16 });
    let public = Shape::from([
        ("amount".into(), amt),
        ("flag".into(), CoreType::Bool),
        ("tag".into(), CoreType::Option { inner }),
        (TODAY.into(), CoreType::Date),
    ]);
    let (mut full_inputs, mut writes, mut names, mut keys) =
        (public.clone(), BTreeMap::new(), BTreeSet::new(), Vec::new());
    for idx in 0..12_usize {
        let (col, input) = (format!("secret_{idx}"), format!("secret_in_{idx}"));
        writes.insert(col.clone(), direct_text(&format!("r.s{idx}"), &input, 32)?);
        full_inputs.insert(input.clone(), CoreType::Text { max_bytes: 32 });
        names.insert(col);
        keys.push(input);
    }
    let (empty, marked) = (
        cols([]),
        Columns {
            names,
            ..Columns::default()
        },
    );
    let base_act = action(public, BTreeMap::new(), Some(today));
    let full = action(full_inputs, writes, Some(today));
    let baseline = sample_inputs(&base_act, &empty, &hints)?;
    let rows = sample_inputs(&full, &marked, &hints)?;
    let crowded = sample_inputs(&full, &empty, &hints)?;
    assert!(!has(&crowded, "amount", &Cell::Int(25)));
    let mut projected = rows.clone();
    for row in &mut projected {
        for key in &keys {
            assert_eq!(row.remove(key), Some(Cell::Text("a".to_owned())));
        }
        assert_eq!(row.get(TODAY), Some(&Cell::Date(today)));
    }
    assert_eq!(projected, baseline);
    assert!(
        [0, -10, 25]
            .into_iter()
            .all(|n| has(&rows, "amount", &Cell::Int(n)))
    );
    assert!(has(&rows, "flag", &Cell::Bool(false)) && has(&rows, "flag", &Cell::Bool(true)));
    let vip = Cell::Some(Box::new(Cell::Text("vip".to_owned())));
    assert!(has(&rows, "tag", &Cell::None) && has(&rows, "tag", &vip));
    Ok(())
}

#[test]
fn bound_today_pins_separately_and_missing_private_input_errors() -> Analysis<()> {
    let (today, hint, jan_one) = (day(2026, 1, 2)?, day(2025, 6, 15)?, day(2026, 1, 1)?);
    let date = CoreType::Date;
    let inputs = Shape::from([("due".into(), date.clone()), (TODAY.into(), date)]);
    let act = action(inputs, BTreeMap::new(), Some(today));
    let rows = sample_inputs(&act, &cols([]), &[Cell::Date(hint)])?;
    assert!(
        rows.iter()
            .all(|r| r.get(TODAY) == Some(&Cell::Date(today)))
    );
    assert!(has(&rows, "due", &Cell::Date(hint)) && has(&rows, "due", &Cell::Date(jan_one)));

    let writes = BTreeMap::from([("secret".into(), direct_text("r.miss", "secret_in", 16)?)]);
    let missing = action(Shape::from([("flag".into(), CoreType::Bool)]), writes, None);
    let Err(err) = sample_inputs(&missing, &cols(["secret"]), &[]) else {
        return Err("expected missing dedicated input error".into());
    };
    assert_eq!(err.reason, "missing dedicated input");
    Ok(())
}
