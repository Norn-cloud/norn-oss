use std::convert::Infallible;

use norn_ir::{InterfaceDef, InvariantOwner, ObjectTypeDef};
use norn_kernel::{
    CellCommit, CellHost as _, CommitError, FactKey, FactMutation, FactVersion, FactWrite,
};
use norn_testkit::cell_host::MemoryCell;
use serde_json::{Value, json};

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;

const ROOT: &str = "demo.Root";
const LEFT: &str = "demo.Left";
const RIGHT: &str = "demo.Right";
const DIRECT: &str = "demo.Direct";
const ASSET: &str = "demo.Asset";
const SUB_ASSET: &str = "demo.SubAsset";
const FIELDS: [&str; 4] = ["root", "left", "right", "direct"];

fn law(owner: &str, field: &str, class: &str, floor: i64) -> Value {
    let id = format!("{field}_{class}");
    let int = json!({"kind": "int", "lo": -1000, "hi": 1000});
    json!({"id": id, "classification": class, "message": format!("{id} failed"), "rule": {
        "ruleId": id, "ruleVersion": "3", "params": {}, "output": {"kind": "bool"},
        "slice": [{"name": "self", "objectType": owner, "key": "triggerObject"}],
        "program": {"params": [], "body": {"result": 2, "lets": [
            {"id": 0, "ty": int, "op": {"kind": "read", "path": {"alias": "self", "property": field}}},
            {"id": 1, "ty": {"kind": "int", "lo": floor, "hi": floor},
             "op": {"kind": "const", "value": {"kind": "int", "value": floor}}},
            {"id": 2, "ty": {"kind": "bool"}, "op": {"kind": "bin", "fun": "ge", "lhs": 0, "rhs": 1}}
        ]}}
    }})
}

fn interface(name: &str, extends: &[&str], field: &str) -> Res<InterfaceDef> {
    Ok(serde_json::from_value(json!({
        "name": name, "extends": extends,
        "properties": [{"id": field, "type": {"kind": "integer"}}],
        "invariants": [law(name, field, "quality", 50), law(name, field, "integrity", 0)]
    }))?)
}

fn object(name: &str, extends: Option<&str>, implements: &[&str]) -> Res<ObjectTypeDef> {
    let fields: &[&str] = if extends.is_some() { &[] } else { &FIELDS };
    let properties: Vec<Value> = fields
        .iter()
        .map(|id| json!({"id": id, "type": {"kind": "integer"}}))
        .collect();
    let mut def = json!({"name": name, "implements": implements, "properties": properties});
    if let (Some(parent), Some(members)) = (extends, def.as_object_mut()) {
        members.insert("extends".to_owned(), json!(parent));
    }
    Ok(serde_json::from_value(def)?)
}

fn commit(
    types: &[ObjectTypeDef],
    interfaces: &[InterfaceDef],
    object_type: &str,
    values: [i64; 4],
) -> Result<(), CommitError<Infallible>> {
    let mut cell = MemoryCell::<(), (), ()>::new(|_| ())
        .with_types(types.to_vec())
        .with_interfaces(interfaces.to_vec());
    cell.commit(CellCommit {
        writes: vec![FactWrite {
            key: FactKey::new(object_type, "k1"),
            expected: FactVersion::ABSENT,
            mutation: FactMutation::Put {
                values: FIELDS
                    .iter()
                    .zip(values)
                    .map(|(field, value)| ((*field).to_owned(), value.into()))
                    .collect(),
            },
        }],
        ..CellCommit::empty()
    })
    .map(|_| ())
}

#[test]
fn every_inherited_interface_law_governs_a_commit() -> Res {
    let interfaces = [
        interface(ROOT, &[], "root")?,
        interface(LEFT, &[ROOT], "left")?,
        interface(RIGHT, &[ROOT], "right")?,
        interface(DIRECT, &[LEFT, RIGHT], "direct")?,
    ];
    let types = [
        object(ASSET, None, &[DIRECT])?,
        object(SUB_ASSET, Some(ASSET), &[])?,
    ];
    for object_type in [ASSET, SUB_ASSET] {
        for valid in [[0; 4], [10; 4], [60; 4]] {
            commit(&types, &interfaces, object_type, valid)?;
        }
        for (values, owner, id) in [
            ([-1, 0, 0, 0], ROOT, "root_integrity"),
            ([0, -1, 0, 0], LEFT, "left_integrity"),
            ([0, 0, -1, 0], RIGHT, "right_integrity"),
            ([0, 0, 0, -1], DIRECT, "direct_integrity"),
        ] {
            let refused = commit(&types, &interfaces, object_type, values);
            assert!(
                matches!(
                    &refused,
                    Err(CommitError::InvariantViolation {
                        key, owner: InvariantOwner::Interface(by), id: law, ..
                    }) if key.object_type.as_str() == object_type
                        && by.as_str() == owner
                        && law.as_str() == id
                ),
                "{object_type} {values:?}: {refused:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn an_incomplete_interface_contract_keeps_its_known_laws() -> Res {
    let types = [object(ASSET, None, &[DIRECT])?];
    let refused = commit(&types, &[], ASSET, [60; 4]);
    assert!(
        matches!(
            &refused,
            Err(CommitError::InvariantModel { interface, .. }) if interface == DIRECT
        ),
        "{refused:?}"
    );
    for interfaces in [
        vec![interface(DIRECT, &[ROOT], "direct")?],
        vec![interface(DIRECT, &[DIRECT], "direct")?],
        vec![
            interface(DIRECT, &[LEFT], "direct")?,
            interface(LEFT, &[DIRECT], "left")?,
        ],
    ] {
        commit(&types, &interfaces, ASSET, [60; 4])?;
        let refused = commit(&types, &interfaces, ASSET, [60, 60, 60, -1]);
        assert!(
            matches!(
                &refused,
                Err(CommitError::InvariantViolation {
                    owner: InvariantOwner::Interface(by), ..
                }) if by.as_str() == DIRECT
            ),
            "{refused:?}"
        );
    }
    let circle = [
        interface(DIRECT, &[LEFT], "direct")?,
        interface(LEFT, &[DIRECT], "left")?,
    ];
    let refused = commit(&types, &circle, ASSET, [60, -1, 60, 60]);
    assert!(
        matches!(
            &refused,
            Err(CommitError::InvariantViolation {
                owner: InvariantOwner::Interface(by), ..
            }) if by.as_str() == LEFT
        ),
        "{refused:?}"
    );
    Ok(())
}
