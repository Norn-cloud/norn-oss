use std::collections::BTreeMap;

use norn_core::{TurnFuel, Value as Cell};
use norn_ir::v2::claims::{BindingMode, ResourceBinding};
use norn_ir::v2::core::RulePayloadV3;
use norn_ir::v2::ty::CoreType;
use norn_ir::{ObjectTypeName, PropertyId, SliceDeclaration, SliceKey};
use serde_json::{Value, json};

use super::{Program, Result, Row, Shape, peer_key};
use crate::v2_ext::decode;

fn slice_entry(name: &str, object_type: &str, key: SliceKey) -> SliceDeclaration {
    SliceDeclaration {
        name: name.to_owned(),
        object_type: ObjectTypeName(object_type.to_owned()),
        key,
        optional: false,
    }
}

fn pin_binding(name: &str, object_type: &str) -> ResourceBinding {
    ResourceBinding {
        name: name.to_owned(),
        object_type: ObjectTypeName(object_type.to_owned()),
        mode: BindingMode::Pin,
        object_id_field: None,
    }
}

fn opt(inner: CoreType) -> CoreType {
    CoreType::Option {
        inner: Box::new(inner),
    }
}

fn rule(
    slice: &[SliceDeclaration],
    params: &Shape,
    lets: &Value,
    result: u32,
) -> Result<RulePayloadV3> {
    let param_list: Vec<Value> = params
        .iter()
        .map(|(name, ty)| json!({"name": name, "ty": ty}))
        .collect();
    decode(&json!({
        "ruleId": "demo.peer_read",
        "ruleVersion": "3",
        "params": params,
        "output": CoreType::Bool,
        "slice": slice,
        "program": {
            "params": param_list,
            "body": {"lets": lets, "result": result}
        }
    }))
}

#[test]
fn peer_eval_handles_true_false_and_optional_presence() -> Result<()> {
    let slice = vec![
        slice_entry("self", "demo.Child", SliceKey::TriggerObject),
        slice_entry(
            "parent",
            "demo.Parent",
            SliceKey::Property {
                from: "self".to_owned(),
                property: PropertyId("parentId".to_owned()),
            },
        ),
    ];
    let members = vec![pin_binding("self", "demo.Child")];
    let parent_shape = Shape::from([
        ("active".to_owned(), CoreType::Bool),
        ("note".to_owned(), opt(CoreType::Bool)),
    ]);
    let peers = BTreeMap::from([("parent", &parent_shape)]);
    let inputs = Shape::new();
    let row = Shape::new();

    let active_rule = rule(
        &slice,
        &inputs,
        &json!([
            {"id": 0, "ty": CoreType::Bool, "op": {"kind": "read", "path": {"alias": "parent", "property": "active"}}}
        ]),
        0,
    )?;
    let active = Program::for_proposal(
        active_rule,
        &slice,
        &members,
        &peers,
        &inputs,
        &row,
        &CoreType::Bool,
    )?;
    let key = peer_key("parent", "active");
    let mut fuel = TurnFuel::new(100_000);
    assert!(
        active
            .test(
                &Row::new(),
                &Row::from([(key.clone(), Cell::Bool(true))]),
                &mut fuel,
            )
            .map_err(|why| why.reason)?
    );
    assert!(fuel.remaining() < 100_000);
    assert!(
        !active
            .test(
                &Row::new(),
                &Row::from([(key.clone(), Cell::Bool(false))]),
                &mut fuel,
            )
            .map_err(|why| why.reason)?
    );
    assert!(
        active
            .eval(&Row::new(), &Row::from([(key, Cell::None)]), &mut fuel)
            .is_err()
    );

    let note_rule = rule(
        &slice,
        &inputs,
        &json!([
            {"id": 0, "ty": opt(CoreType::Bool), "op": {"kind": "read", "path": {"alias": "parent", "property": "note"}}},
            {"id": 1, "ty": CoreType::Bool, "op": {"kind": "un", "fun": "is-some", "arg": 0}}
        ]),
        1,
    )?;
    let note = Program::for_proposal(
        note_rule,
        &slice,
        &members,
        &peers,
        &inputs,
        &row,
        &CoreType::Bool,
    )?;
    let note_key = peer_key("parent", "note");
    assert!(
        note.test(
            &Row::new(),
            &Row::from([(note_key.clone(), Cell::Some(Box::new(Cell::Bool(true))))]),
            &mut fuel,
        )
        .map_err(|why| why.reason)?
    );
    assert!(
        !note
            .test(&Row::new(), &Row::from([(note_key, Cell::None)]), &mut fuel,)
            .map_err(|why| why.reason)?
    );
    assert!(note.eval(&Row::new(), &Row::new(), &mut fuel).is_err());
    Ok(())
}

#[test]
fn peer_eval_rejects_absent_and_ignores_same_named_prior() -> Result<()> {
    let slice = vec![
        slice_entry("self", "demo.Child", SliceKey::TriggerObject),
        slice_entry(
            "parent",
            "demo.Parent",
            SliceKey::Property {
                from: "self".to_owned(),
                property: PropertyId("parentId".to_owned()),
            },
        ),
    ];
    let members = vec![pin_binding("self", "demo.Child")];
    let parent_shape = Shape::from([("active".to_owned(), CoreType::Bool)]);
    let peers = BTreeMap::from([("parent", &parent_shape)]);
    let inputs = Shape::new();
    let row = Shape::from([("active".to_owned(), CoreType::Bool)]);

    let peer_only_rule = rule(
        &slice,
        &inputs,
        &json!([
            {"id": 0, "ty": CoreType::Bool, "op": {"kind": "read", "path": {"alias": "parent", "property": "active"}}}
        ]),
        0,
    )?;
    let peer_only = Program::for_proposal(
        peer_only_rule,
        &slice,
        &members,
        &peers,
        &inputs,
        &row,
        &CoreType::Bool,
    )?;
    let prior = Row::from([("active".to_owned(), Cell::Bool(true))]);
    let unqualified = Row::from([("active".to_owned(), Cell::Bool(true))]);
    let mut fuel = TurnFuel::new(100_000);
    assert!(peer_only.eval(&prior, &Row::new(), &mut fuel).is_err());
    assert!(peer_only.eval(&prior, &unqualified, &mut fuel).is_err());

    let peer_false = Row::from([(peer_key("parent", "active"), Cell::Bool(false))]);
    assert!(
        !peer_only
            .test(&prior, &peer_false, &mut fuel)
            .map_err(|why| why.reason)?
    );

    let both_rule = rule(
        &slice,
        &inputs,
        &json!([
            {"id": 0, "ty": CoreType::Bool, "op": {"kind": "read", "path": {"alias": "self", "property": "active"}}},
            {"id": 1, "ty": CoreType::Bool, "op": {"kind": "read", "path": {"alias": "parent", "property": "active"}}},
            {"id": 2, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": "and", "lhs": 0, "rhs": 1}}
        ]),
        2,
    )?;
    let both = Program::for_proposal(
        both_rule,
        &slice,
        &members,
        &peers,
        &inputs,
        &row,
        &CoreType::Bool,
    )?;
    assert!(
        !both
            .test(&prior, &peer_false, &mut fuel)
            .map_err(|why| why.reason)?
    );
    let peer_true = Row::from([(peer_key("parent", "active"), Cell::Bool(true))]);
    assert!(
        both.test(&prior, &peer_true, &mut fuel)
            .map_err(|why| why.reason)?
    );
    Ok(())
}

#[test]
fn peer_eval_separates_distinct_aliases() -> Result<()> {
    assert_ne!(peer_key("a", "bc"), peer_key("ab", "c"));
    let slice = vec![
        slice_entry("self", "demo.Child", SliceKey::TriggerObject),
        slice_entry(
            "left",
            "demo.Parent",
            SliceKey::Property {
                from: "self".to_owned(),
                property: PropertyId("leftId".to_owned()),
            },
        ),
        slice_entry(
            "right",
            "demo.Parent",
            SliceKey::Property {
                from: "self".to_owned(),
                property: PropertyId("rightId".to_owned()),
            },
        ),
    ];
    let members = vec![pin_binding("self", "demo.Child")];
    let peer_shape = Shape::from([("active".to_owned(), CoreType::Bool)]);
    let peers = BTreeMap::from([("left", &peer_shape), ("right", &peer_shape)]);
    let inputs = Shape::new();
    let row = Shape::new();

    let distinct_rule = rule(
        &slice,
        &inputs,
        &json!([
            {"id": 0, "ty": CoreType::Bool, "op": {"kind": "read", "path": {"alias": "left", "property": "active"}}},
            {"id": 1, "ty": CoreType::Bool, "op": {"kind": "read", "path": {"alias": "right", "property": "active"}}},
            {"id": 2, "ty": CoreType::Bool, "op": {"kind": "un", "fun": "not", "arg": 1}},
            {"id": 3, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": "and", "lhs": 0, "rhs": 2}}
        ]),
        3,
    )?;
    let distinct = Program::for_proposal(
        distinct_rule,
        &slice,
        &members,
        &peers,
        &inputs,
        &row,
        &CoreType::Bool,
    )?;
    let left_key = peer_key("left", "active");
    let right_key = peer_key("right", "active");
    assert_ne!(left_key, right_key);
    let mut fuel = TurnFuel::new(100_000);
    assert!(
        distinct
            .test(
                &Row::new(),
                &Row::from([
                    (left_key.clone(), Cell::Bool(true)),
                    (right_key.clone(), Cell::Bool(false)),
                ]),
                &mut fuel,
            )
            .map_err(|why| why.reason)?
    );
    assert!(
        !distinct
            .test(
                &Row::new(),
                &Row::from([
                    (left_key.clone(), Cell::Bool(false)),
                    (right_key, Cell::Bool(true)),
                ]),
                &mut fuel,
            )
            .map_err(|why| why.reason)?
    );
    assert!(
        distinct
            .eval(
                &Row::new(),
                &Row::from([(left_key, Cell::Bool(true))]),
                &mut fuel,
            )
            .is_err()
    );
    let remapped = distinct.identify_peers(&BTreeMap::from([("left", "right")]));
    let mut inputs = Shape::new();
    remapped.include_inputs(&mut inputs)?;
    assert_eq!(inputs.len(), 2);
    let role = peer_key("right", "active");
    let other = inputs
        .keys()
        .find(|key| **key != role)
        .ok_or("unrelated pin")?;
    let bindings = Row::from([(role, Cell::Bool(true)), (other.clone(), Cell::Bool(false))]);
    assert!(
        remapped
            .test(&Row::new(), &bindings, &mut fuel)
            .map_err(|why| why.reason)?
    );
    Ok(())
}

#[test]
fn peer_key_rejects_real_named_input_collision() -> Result<()> {
    let slice = vec![
        slice_entry("self", "demo.Child", SliceKey::TriggerObject),
        slice_entry(
            "parent",
            "demo.Parent",
            SliceKey::Property {
                from: "self".to_owned(),
                property: PropertyId("parentId".to_owned()),
            },
        ),
    ];
    let members = vec![pin_binding("self", "demo.Child")];
    let parent_shape = Shape::from([("active".to_owned(), CoreType::Bool)]);
    let peers = BTreeMap::from([("parent", &parent_shape)]);
    let row = Shape::new();
    let synthetic = peer_key("parent", "active");
    let colliding = Shape::from([(synthetic.clone(), CoreType::Bool)]);

    let read_rule = rule(
        &slice,
        &Shape::new(),
        &json!([
            {"id": 0, "ty": CoreType::Bool, "op": {"kind": "read", "path": {"alias": "parent", "property": "active"}}}
        ]),
        0,
    )?;
    assert!(
        Program::for_proposal(
            read_rule,
            &slice,
            &members,
            &peers,
            &colliding,
            &row,
            &CoreType::Bool,
        )
        .is_err()
    );

    let param_rule = rule(
        &slice,
        &colliding,
        &json!([
            {"id": 0, "ty": CoreType::Bool, "op": {"kind": "param", "param": 0}}
        ]),
        0,
    )?;
    assert!(
        Program::for_proposal(
            param_rule,
            &slice,
            &members,
            &peers,
            &colliding,
            &row,
            &CoreType::Bool,
        )
        .is_err()
    );

    let direct = json!({
        "ruleId": "direct.collision",
        "ruleVersion": "3",
        "params": &colliding,
        "output": CoreType::Bool,
        "slice": [],
        "program": {
            "params": [{"name": synthetic, "ty": CoreType::Bool}],
            "body": {
                "lets": [{"id": 0, "ty": CoreType::Bool, "op": {"kind": "param", "param": 0}}],
                "result": 0
            }
        }
    });
    assert!(Program::load(&direct, "self", "demo.Child", &colliding).is_err());
    Ok(())
}
