use std::collections::{BTreeMap, BTreeSet};

use norn_core::TurnFuel;
use norn_ir::ObjectTypeName;
use norn_ir::v2::claims::{BindingMode, ResourceBinding};
use norn_ir::v2::ty::{CoreType, IntRange};
use serde_json::json;

use super::super::super::PROJECT_FUEL;
use super::super::{Action, Program, Result, Shape, condition::condition, induction};
use super::{Component, MAX_DECLARED_FIELDS, MAX_FIELDS, Projection, components, model};

const OBJECT: &str = "demo.Chain";
const ALIAS: &str = "row";
const CERT_STEPS: u64 = 16_384;

fn bounded_int() -> CoreType {
    CoreType::Int(IntRange { lo: 0, hi: 100 })
}

fn field_name(prefix: &str, idx: usize) -> String {
    format!("{prefix}{idx:02}")
}

fn param_name(prefix: &str, idx: usize) -> String {
    format!("p_{prefix}{idx:02}")
}

fn field_set(prefix: &str, len: usize) -> BTreeSet<String> {
    (0..len).map(|idx| field_name(prefix, idx)).collect()
}

fn le_law(id: &str, left: &str, right: &str, shape: &Shape) -> Result<Program> {
    let ty = bounded_int();
    let raw = json!({
        "ruleId": id,
        "ruleVersion": "3",
        "params": {},
        "output": CoreType::Bool,
        "slice": [{"key": "triggerObject", "name": ALIAS, "objectType": OBJECT}],
        "program": {
            "params": [],
            "body": {
                "lets": [
                    {"id": 0, "ty": ty, "op": {"kind": "read", "path": {"alias": ALIAS, "property": left}}},
                    {"id": 1, "ty": ty, "op": {"kind": "read", "path": {"alias": ALIAS, "property": right}}},
                    {"id": 2, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": "le", "lhs": 0, "rhs": 1}}
                ],
                "result": 2
            }
        }
    });
    Program::for_row(&raw, ALIAS, OBJECT, &Shape::new(), shape, &CoreType::Bool)
}

fn write_param(id: &str, param: &str, inputs: &Shape, shape: &Shape) -> Result<Program> {
    let ty = bounded_int();
    let params = BTreeMap::from([(param, &ty)]);
    let raw = json!({
        "ruleId": id,
        "ruleVersion": "3",
        "params": params,
        "output": ty,
        "slice": [],
        "program": {
            "params": [{"name": param, "ty": ty}],
            "body": {
                "lets": [{"id": 0, "ty": ty, "op": {"kind": "param", "param": 0}}],
                "result": 0
            }
        }
    });
    Program::for_write(&raw, ALIAS, OBJECT, inputs, shape, &ty)
}

fn write_from_row(id: &str, source: &str, shape: &Shape) -> Result<Program> {
    let ty = bounded_int();
    let raw = json!({
        "ruleId": id,
        "ruleVersion": "3",
        "params": {},
        "output": ty,
        "slice": [{"key": "triggerObject", "name": ALIAS, "objectType": OBJECT}],
        "program": {
            "params": [],
            "body": {
                "lets": [
                    {"id": 0, "ty": ty, "op": {"kind": "read", "path": {"alias": ALIAS, "property": source}}}
                ],
                "result": 0
            }
        }
    });
    Program::for_write(&raw, ALIAS, OBJECT, &Shape::new(), shape, &ty)
}

fn refuse_gt_params(
    id: &str,
    left: &str,
    right: &str,
    inputs: &Shape,
    shape: &Shape,
) -> Result<Program> {
    let ty = bounded_int();
    let params = BTreeMap::from([(left, &ty), (right, &ty)]);
    let raw = json!({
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
                    {"id": 2, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": "gt", "lhs": 0, "rhs": 1}}
                ],
                "result": 2
            }
        }
    });
    Program::for_row(&raw, ALIAS, OBJECT, inputs, shape, &CoreType::Bool)
}

fn add_chain(
    prefix: &str,
    len: usize,
    shape: &mut Shape,
    laws: &mut BTreeMap<String, Program>,
) -> Result<()> {
    for idx in 0..len {
        shape.insert(field_name(prefix, idx), bounded_int());
    }
    for idx in 0..len.saturating_sub(1) {
        let left = field_name(prefix, idx);
        let right = field_name(prefix, idx.saturating_add(1));
        let id = format!("{prefix}_{idx:02}");
        let law = le_law(&id, &left, &right, shape)?;
        laws.insert(id, law);
    }
    Ok(())
}

fn two_chains(left_len: usize, right_len: usize) -> Result<(Shape, BTreeMap<String, Program>)> {
    let mut shape = Shape::new();
    let mut laws = BTreeMap::new();
    add_chain("a", left_len, &mut shape, &mut laws)?;
    add_chain("b", right_len, &mut shape, &mut laws)?;
    Ok((shape, laws))
}

fn writer(
    mode: BindingMode,
    inputs: Shape,
    refusals: Vec<Program>,
    writes: BTreeMap<String, Program>,
) -> Action {
    Action {
        binding: ResourceBinding {
            name: ALIAS.to_owned(),
            object_type: ObjectTypeName(OBJECT.to_owned()),
            mode,
            object_id_field: None,
        },
        needs_peer: false,
        lifecycle: None,
        sampled_day: None,
        inputs,
        refusals,
        writes,
    }
}

fn component_field_sets(parts: &[Component<'_>]) -> BTreeSet<BTreeSet<String>> {
    parts
        .iter()
        .map(|part| part.fields.keys().cloned().collect())
        .collect()
}

#[test]
fn disjoint_law_chains_split_thirty_two_projected_fields_and_certify() -> Result<()> {
    let (shape, laws) = two_chains(MAX_FIELDS, MAX_FIELDS)?;
    let mut inputs = Shape::new();
    for prefix in ["a", "b"] {
        for idx in 0..MAX_FIELDS {
            inputs.insert(param_name(prefix, idx), bounded_int());
        }
    }
    let mut writes = BTreeMap::new();
    let mut refusals = Vec::new();
    for prefix in ["a", "b"] {
        for idx in 0..MAX_FIELDS {
            let field = field_name(prefix, idx);
            let param = param_name(prefix, idx);
            let id = format!("w.{field}");
            let rule = write_param(&id, &param, &inputs, &shape)?;
            writes.insert(field, rule);
        }
        for idx in 0..MAX_FIELDS.saturating_sub(1) {
            let left = param_name(prefix, idx);
            let right = param_name(prefix, idx.saturating_add(1));
            let id = format!("g.{prefix}_{idx:02}");
            refusals.push(refuse_gt_params(&id, &left, &right, &inputs, &shape)?);
        }
    }
    let seed = writer(BindingMode::Produce, inputs, refusals, writes);
    let actions = BTreeMap::from([("seed".to_owned(), seed)]);

    let row = model(&shape, &laws, &actions)?;
    assert_eq!(row.len(), MAX_DECLARED_FIELDS);
    assert_eq!(row, shape);

    let parts = components(&row, &laws, &actions)?;
    assert_eq!(parts.len(), 2);
    assert_eq!(
        component_field_sets(&parts),
        BTreeSet::from([field_set("a", MAX_FIELDS), field_set("b", MAX_FIELDS)])
    );

    let seed = actions.get("seed").ok_or("missing seed writer")?;
    let mut fuel = TurnFuel::new(PROJECT_FUEL);
    for part in &parts {
        assert_eq!(part.fields.len(), MAX_FIELDS);
        assert_eq!(part.laws.len(), MAX_FIELDS.saturating_sub(1));
        let proj = Projection::new(
            &part.fields,
            seed,
            part.laws.values().copied(),
            seed.refusals.iter().enumerate(),
            false,
        )?;
        assert!(proj.creates);
        assert_eq!(proj.writes.len(), MAX_FIELDS);
        assert_eq!(proj.inputs.len(), MAX_FIELDS);
        assert_eq!(proj.refusals.len(), MAX_FIELDS.saturating_sub(1));
        for (&law, &target) in &part.laws {
            let core = condition(&part.fields, part.laws.values().copied(), target, &proj)?;
            let proof =
                induction::certify(law, core, [0_u8; 32], proj.scale, CERT_STEPS, &mut fuel)?;
            assert!(proof.get("certificate").is_some());
        }
    }
    Ok(())
}

#[test]
fn bridge_law_connecting_seventeen_law_fields_is_rejected() -> Result<()> {
    let (shape, mut laws) = two_chains(9, 8)?;
    let actions = BTreeMap::new();

    let row = model(&shape, &laws, &actions)?;
    assert_eq!(row.len(), 17);
    let parts = components(&row, &laws, &actions)?;
    assert_eq!(parts.len(), 2);
    assert_eq!(
        component_field_sets(&parts),
        BTreeSet::from([field_set("a", 9), field_set("b", 8)])
    );

    let bridge = le_law("bridge", "a08", "b00", &shape)?;
    laws.insert("bridge".to_owned(), bridge);
    let bridged = model(&shape, &laws, &actions)?;
    assert_eq!(bridged.len(), 17);
    let err = components(&bridged, &laws, &actions)
        .err()
        .ok_or("expected bridged component rejection")?;
    assert_eq!(err, "more than 16 fields in a writer condition");
    Ok(())
}

#[test]
fn writer_dependency_bridge_merges_law_read_components_and_enforces_cap() -> Result<()> {
    for (length, last) in [(8, "a07"), (9, "a08")] {
        let (shape, laws) = two_chains(length, 8)?;
        let empty = BTreeMap::new();
        let split = components(&model(&shape, &laws, &empty)?, &laws, &empty)?;
        assert_eq!(split.len(), 2);

        let writes =
            BTreeMap::from([("b00".to_owned(), write_from_row("w.bridge", last, &shape)?)]);
        let sync = writer(BindingMode::Pin, Shape::new(), Vec::new(), writes);
        let actions = BTreeMap::from([("sync".to_owned(), sync)]);
        let row = model(&shape, &laws, &actions)?;
        assert_eq!(row.len(), shape.len());
        let merged = components(&row, &laws, &actions);
        if length == 8 {
            let parts = merged?;
            let [only] = parts.as_slice() else {
                return Err("expected one merged component".to_owned());
            };
            assert_eq!(only.fields.len(), MAX_FIELDS);
            assert_eq!(only.laws.len(), 14);
        } else {
            assert_eq!(
                merged.err().as_deref(),
                Some("more than 16 fields in a writer condition")
            );
        }
    }
    Ok(())
}
