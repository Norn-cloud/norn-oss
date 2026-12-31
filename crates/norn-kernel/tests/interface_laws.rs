use std::convert::Infallible;

use norn_ir::{InterfaceDef, InvariantOwner, ObjectTypeDef};
use norn_kernel::{
    CellCommit, CellHost as _, CommitError, FactKey, FactMutation, FactVersion, FactWrite,
    TypeCatalog,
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

type Cell = MemoryCell<(), (), ()>;

const STATES: [Option<i64>; 3] = [None, Some(-1), Some(0)];

fn governed_type() -> Res<Vec<ObjectTypeDef>> {
    let mut asset = serde_json::to_value(object(ASSET, None, &[DIRECT])?)?;
    let properties = asset.get_mut("properties").and_then(Value::as_array_mut);
    for property in properties.ok_or("properties")? {
        let property = property.as_object_mut().ok_or("property")?;
        property.insert("constraints".to_owned(), json!({"nullable": true}));
    }
    Ok(vec![serde_json::from_value(asset)?])
}

fn direct_law(edit: impl Fn(&mut Value)) -> Res<Vec<InterfaceDef>> {
    let mut law = law(DIRECT, "direct", "integrity", 0);
    let lets = law.pointer_mut("/rule/program/body/lets");
    edit(lets.ok_or("lets")?);
    Ok(vec![serde_json::from_value(json!({
        "name": DIRECT,
        "properties": [{"id": "direct", "type": {"kind": "integer"}}],
        "invariants": [law]
    }))?])
}

fn save(
    cell: &mut Cell,
    expected: u64,
    direct: Option<i64>,
    left: i64,
) -> Result<(), CommitError<Infallible>> {
    let mut values = norn_ir::RuntimeObject::from([("left".to_owned(), left.into())]);
    values.extend(direct.map(|value| ("direct".to_owned(), value.into())));
    write(cell, expected, FactMutation::Put { values })
}

fn write(
    cell: &mut Cell,
    expected: u64,
    mutation: FactMutation,
) -> Result<(), CommitError<Infallible>> {
    cell.commit(CellCommit {
        writes: vec![FactWrite {
            key: FactKey::new(ASSET, "k1"),
            expected: FactVersion(expected),
            mutation,
        }],
        ..CellCommit::empty()
    })
    .map(|_| ())
}

fn refused_by_law(saved: &Result<(), CommitError<Infallible>>) -> bool {
    matches!(
        saved,
        Err(CommitError::InvariantViolation { .. } | CommitError::EffectiveValues { .. })
    )
}

const BASE: &str = "demo.Base";

type Definitions = (Vec<ObjectTypeDef>, Vec<InterfaceDef>);

fn declared_on(owner: Option<&str>) -> Res<Definitions> {
    let mut interfaces = direct_law(|_| ())?;
    if owner != Some(DIRECT) {
        for def in &mut interfaces {
            def.invariants.clear();
        }
    }
    let mut base = serde_json::to_value(governed_type()?.remove(0))?;
    let members = base.as_object_mut().ok_or("base")?;
    members.insert("name".to_owned(), json!(BASE));
    members.insert("implements".to_owned(), json!([]));
    let mut asset = json!({"name": ASSET, "extends": BASE, "implements": [DIRECT],
        "properties": []});
    for (name, def) in [(BASE, &mut base), (ASSET, &mut asset)] {
        if owner == Some(name) {
            def["invariants"] = json!([law(name, "direct", "integrity", 0)]);
        }
    }
    let types = [base, asset].map(serde_json::from_value);
    Ok((types.into_iter().collect::<Result<_, _>>()?, interfaces))
}

#[test]
fn a_law_decides_only_the_saves_that_change_what_it_reads() -> Res {
    for owner in [DIRECT, ASSET, BASE] {
        only_changes_are_decided(declared_on(None)?, declared_on(Some(owner))?)?;
    }
    Ok(())
}

fn only_changes_are_decided((plain, lawless): Definitions, (types, lawful): Definitions) -> Res {
    let holds = |state: Option<i64>| state.is_some_and(|value| value >= 0);
    for before in STATES {
        for after in STATES {
            for left in [0, 1] {
                let stored = || -> Res<Cell> {
                    let mut cell = Cell::new(|_| ())
                        .with_types(plain.clone())
                        .with_interfaces(lawless.clone());
                    save(&mut cell, 0, before, 0)?;
                    Ok(cell)
                };
                let saved = save(
                    &mut stored()?
                        .with_types(types.clone())
                        .with_interfaces(lawful.clone()),
                    1,
                    after,
                    left,
                );
                assert_eq!(saved.is_ok(), before == after || holds(after), "{saved:?}");
                assert_eq!(refused_by_law(&saved), saved.is_err(), "{saved:?}");
                let mut empty = Cell::new(|_| ())
                    .with_types(types.clone())
                    .with_interfaces(lawful.clone());
                let new = save(&mut empty, 0, after, left);
                assert_eq!(new.is_ok(), holds(after), "{new:?}");
                assert_eq!(refused_by_law(&new), new.is_err(), "{new:?}");
                let mut deleted = stored()?;
                write(&mut deleted, 1, FactMutation::Delete)?;
                let version = deleted.load(&FactKey::new(ASSET, "k1"))?.version.0;
                let again = save(&mut deleted, version, after, left);
                assert!(
                    matches!(again, Err(CommitError::IdentityReuse)),
                    "{again:?}"
                );
            }
        }
    }
    Ok(())
}

#[test]
fn a_law_that_needs_more_than_the_record_is_left_to_the_action() -> Res {
    let types = governed_type()?;
    let setting = direct_law(|lets| {
        lets[1]["op"] = json!({"kind": "read-setting", "key": "demo.floor"});
    })?;
    let linked = direct_law(|lets| lets[0]["op"]["path"]["hops"] = json!(["held"]))?;
    let mut refused = Vec::new();
    for (needs, interfaces) in [("setting", setting), ("link", linked)] {
        for direct in STATES {
            let mut cell = Cell::new(|_| ())
                .with_types(types.clone())
                .with_interfaces(interfaces.clone());
            if let Err(error) = save(&mut cell, 0, direct, 0) {
                refused.push((needs, direct, error));
            }
        }
    }
    assert!(refused.is_empty(), "{refused:#?}");
    Ok(())
}

#[test]
fn a_law_on_a_computed_field_follows_the_fields_it_is_computed_from() -> Res {
    let mut asset = serde_json::to_value(governed_type()?.remove(0))?;
    let int = json!({"kind": "int", "lo": -1000, "hi": 1000});
    asset["properties"]
        .as_array_mut()
        .ok_or("properties")?
        .push(
            json!({"id": "twin", "type": {"kind": "integer"}, "computed": {"params": [], "body": {
                "result": 0, "lets": [{"id": 0, "ty": int, "op": {"kind": "read",
                    "path": {"alias": "self", "property": "direct"}}}]
            }}}),
        );
    let types: Vec<ObjectTypeDef> = vec![serde_json::from_value(asset)?];
    let mut lawful = serde_json::to_value(direct_law(|lets| {
        lets[0]["op"]["path"]["property"] = json!("twin");
    })?)?;
    lawful[0]["properties"][0]["id"] = json!("twin");
    let lawful: Vec<InterfaceDef> = serde_json::from_value(lawful)?;
    let mut lawless = lawful.clone();
    for def in &mut lawless {
        def.invariants.clear();
    }
    for before in [0, 1] {
        for after in [0, 1] {
            for left in [0, 1] {
                let mut cell = Cell::new(|_| ())
                    .with_types(types.clone())
                    .with_interfaces(lawless.clone());
                save(&mut cell, 0, Some(before), 0)?;
                let saved = save(
                    &mut cell.with_interfaces(lawful.clone()),
                    1,
                    Some(after),
                    left,
                );
                assert_eq!(saved.is_ok(), before == after, "{saved:?}");
                assert_eq!(refused_by_law(&saved), saved.is_err(), "{saved:?}");
            }
        }
    }
    let new = save(
        &mut Cell::new(|_| ()).with_types(types).with_interfaces(lawful),
        0,
        Some(0),
        0,
    );
    assert!(refused_by_law(&new), "{new:?}");
    Ok(())
}

#[test]
fn a_text_over_its_limit_is_kept_only_when_it_stays_the_same() -> Res {
    let limited = |limits: Value| -> Res<Vec<ObjectTypeDef>> {
        Ok(vec![serde_json::from_value(
            json!({"name": ASSET, "properties": [
                {"id": "note", "type": {"kind": "text"}, "constraints": limits}
            ]}),
        )?])
    };
    let values = |text: &str| norn_ir::RuntimeObject::from([("note".to_owned(), text.into())]);
    let note = |text: &str| FactMutation::Put {
        values: values(text),
    };
    let saved = "abcdefgh";
    for given in ["abcd", saved, "abcdefgi"] {
        for new in [false, true] {
            let mut cell = Cell::new(|_| ()).with_types(limited(json!({}))?);
            if !new {
                write(&mut cell, 0, note(saved))?;
            }
            let mut cell = cell.with_types(limited(json!({"maxLength": 5}))?);
            let answer = write(&mut cell, u64::from(!new), note(given));
            let kept = given == "abcd" || (given == saved && !new);
            assert_eq!(answer.is_ok(), kept, "{given} {new} {answer:?}");
            let refused = matches!(answer, Err(CommitError::EffectiveValues { .. }));
            assert_eq!(refused, !kept, "{given} {new} {answer:?}");
        }
    }
    let types = limited(json!({"maxLength": 5}))?;
    let catalog = TypeCatalog::new(&types);
    let asset = norn_ir::ObjectTypeName(ASSET.to_owned());
    let (_, over) = catalog.normalized_object_values(&asset, &values(saved))?;
    assert!(over.contains_key("note"));
    let limits = norn_ir::ResourceLimitProfile::norn_limits_v1().value_limits();
    let longest = usize::try_from(limits.hard_string_max_chars)?;
    let longer = "a".repeat(longest.saturating_add(1));
    let general = catalog.normalized_object_values(&asset, &values(&longer));
    assert!(general.is_err());
    Ok(())
}
