use std::collections::BTreeSet;

use crate::hegel_support::{VecOf, assert_hegel, draw};
use norn_cell::{CellError, HostStore, InstalledDefinitionInput, MAIN_WORLD, Model};
use norn_ir::RuntimeValue;
use serde_json::{Map, Value, from_value, json};

use crate::builders::{delete_row, install_input, put_row, writes_batch};
use crate::governed::GovernedCommit as _;

type Outcome<T> = Result<T, Box<dyn std::error::Error>>;

const SCOPE: &str = "example/dev";
const OVER_THE_LIMIT: usize = 10_001;
const PARENT: &str = "yard.Thing";
const CHILD: &str = "yard.Crate";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Edit {
    OptionalOnChild,
    OptionalOnParent,
    RequiredOnChild,
    DefaultOnChild,
    InheritedNarrower,
    InheritedOtherType,
    ParentNarrower,
    ParentShorter,
    ParentWider,
    ChildNarrower,
    ChildRenamed,
    InterfaceReworded,
}

const EDITS: [Edit; 12] = [
    Edit::OptionalOnChild,
    Edit::OptionalOnParent,
    Edit::RequiredOnChild,
    Edit::DefaultOnChild,
    Edit::InheritedNarrower,
    Edit::InheritedOtherType,
    Edit::ParentNarrower,
    Edit::ParentShorter,
    Edit::ParentWider,
    Edit::ChildNarrower,
    Edit::ChildRenamed,
    Edit::InterfaceReworded,
];

#[derive(Debug, Clone)]
struct Declared {
    parent: Vec<Value>,
    child: Vec<Value>,
    interface: Value,
}

fn choices(values: &[&str]) -> Value {
    let values: Vec<_> = values.iter().map(|value| json!({"value": value})).collect();
    json!({"id": "status", "type": {"kind": "enum", "values": values}, "constraints": {"nullable": true}})
}

fn put_property(properties: &mut Vec<Value>, property: Value) {
    properties.retain(|held| held.get("id") != property.get("id"));
    properties.push(property);
}

impl Declared {
    fn first() -> Self {
        Self {
            parent: vec![
                choices(&["open", "closed", "lost"]),
                json!({"id": "label", "type": {"kind": "text"}, "constraints": {"maxLength": 16}}),
            ],
            child: vec![
                json!({"id": "place", "type": {"kind": "text"}, "constraints": {"maxLength": 16}}),
                json!({"id": "grade", "type": {"kind": "integer"}, "constraints": {"nullable": true}}),
            ],
            interface: json!({"name": "yard.Located", "properties": [{"id": "place", "type": {"kind": "text"}}]}),
        }
    }

    fn edited(edits: &BTreeSet<Edit>) -> Self {
        let mut next = Self::first();
        let optional = json!({"nullable": true});
        for edit in edits {
            match edit {
                Edit::OptionalOnChild => put_property(
                    &mut next.child,
                    json!({"id": "memo", "type": {"kind": "text"}, "constraints": optional}),
                ),
                Edit::OptionalOnParent => put_property(
                    &mut next.parent,
                    json!({"id": "remark", "type": {"kind": "text"}, "constraints": optional}),
                ),
                Edit::RequiredOnChild => put_property(
                    &mut next.child,
                    json!({"id": "owner", "type": {"kind": "text"}}),
                ),
                Edit::DefaultOnChild => put_property(
                    &mut next.child,
                    json!({"id": "origin", "type": {"kind": "text"}, "default": "yard", "constraints": optional}),
                ),
                Edit::InheritedNarrower => {
                    put_property(&mut next.child, choices(&["open", "closed"]));
                }
                Edit::InheritedOtherType => put_property(
                    &mut next.child,
                    json!({"id": "status", "type": {"kind": "integer"}, "constraints": optional}),
                ),
                Edit::ParentNarrower => {
                    put_property(&mut next.parent, choices(&["open", "closed"]));
                }
                Edit::ParentShorter => put_property(
                    &mut next.parent,
                    json!({"id": "label", "type": {"kind": "text"}, "constraints": {"maxLength": 2}}),
                ),
                Edit::ParentWider => put_property(
                    &mut next.parent,
                    choices(&["open", "closed", "lost", "held"]),
                ),
                Edit::ChildNarrower => put_property(
                    &mut next.child,
                    json!({"id": "place", "type": {"kind": "text"}, "constraints": {"maxLength": 2}}),
                ),
                Edit::ChildRenamed => {
                    next.child
                        .retain(|property| property.get("id") != Some(&json!("grade")));
                    next.child.push(
                        json!({"id": "level", "type": {"kind": "integer"}, "constraints": optional}),
                    );
                }
                Edit::InterfaceReworded => {
                    next.interface = json!({
                        "name": "yard.Located",
                        "properties": [{"id": "place", "type": {"kind": "text"}}],
                        "description": "Where a thing stands.",
                    });
                }
            }
        }
        next
    }

    fn types(&self) -> [Value; 2] {
        [
            json!({"name": PARENT, "properties": self.parent}),
            json!({"name": CHILD, "extends": PARENT, "implements": ["yard.Located"], "properties": self.child}),
        ]
    }

    fn holds(&self, record: &Map<String, Value>) -> bool {
        let mut effective = self.parent.clone();
        for property in &self.child {
            put_property(&mut effective, property.clone());
        }
        record.keys().all(|id| {
            effective
                .iter()
                .any(|property| property.get("id") == Some(&json!(id)))
        }) && effective.iter().all(|property| {
            let held = property
                .get("id")
                .and_then(Value::as_str)
                .and_then(|id| record.get(id));
            held.map_or_else(
                || {
                    property.pointer("/constraints/nullable") == Some(&json!(true))
                        || property.get("default").is_some()
                },
                |value| value_fits(property, value),
            )
        })
    }
}

fn value_fits(property: &Value, value: &Value) -> bool {
    match property.pointer("/type/kind").and_then(Value::as_str) {
        Some("integer") => value.is_i64(),
        Some("enum") => property
            .pointer("/type/values")
            .and_then(Value::as_array)
            .is_some_and(|known| {
                known
                    .iter()
                    .any(|choice| choice.get("value") == Some(value))
            }),
        Some("text") => value.as_str().is_some_and(|text| {
            property
                .pointer("/constraints/maxLength")
                .and_then(Value::as_u64)
                .is_none_or(|most| u64::try_from(text.chars().count()).is_ok_and(|n| n <= most))
        }),
        _ => false,
    }
}

fn definitions(
    types: &[Value],
    interface: &Value,
    at: u64,
) -> Outcome<(Model, InstalledDefinitionInput)> {
    let mut defs = norn_cell::kernel_record_types_recording_claim_deltas();
    let mut set = Vec::new();
    let envelope = |def: &Value, payload: Value| {
        let name = def.get("name").and_then(Value::as_str).unwrap_or_default();
        json!({
            "irVersion": "0.1", "artifactId": format!("{name}.entity"), "kind": "entity",
            "namespace": "yard", "name": name, "version": "1.0.0", "lifecycle": "draft",
            "scope": {}, "dependencies": [], "provenance": {"source": "system"}, "payload": payload,
        })
    };
    for def in types {
        defs.push(from_value(def.clone())?);
        set.push(envelope(
            def,
            json!({"entityVersion": "2.0", "objectType": def, "extensions": {"norn.v2/1.0.0": {"laws": []}}}),
        ));
    }
    set.push(envelope(
        interface,
        json!({"entityVersion": "2.0", "interface": interface}),
    ));
    let model =
        Model::from_definitions_with_interfaces(&defs, &[], &[from_value(interface.clone())?])?;
    let canonical = String::from_utf8(RuntimeValue::from_json(json!(set))?.canonical_json()?)?;
    let input = install_input(canonical, format!("definition-limit-{at}"), json!({}), at);
    Ok((model, input))
}

fn full_yard() -> Outcome<(HostStore, Vec<Map<String, Value>>)> {
    let first = Declared::first();
    let (model, input) = definitions(&first.types(), &first.interface, 1)?;
    let mut store = HostStore::open_in_memory(model.clone())?;
    store.install_definitions(model, input, Some(0), SCOPE)?;
    let shapes: Vec<Map<String, Value>> = from_value(json!([
        {"status": "lost", "label": "wooden", "place": "hall", "grade": 5},
        {"label": "ab", "place": "x"},
    ]))?;
    let keys: Vec<usize> = (0..OVER_THE_LIMIT).collect();
    for (at, chunk) in (2_u64..).zip(keys.chunks(500)) {
        let rows = chunk
            .iter()
            .zip(shapes.iter().cycle())
            .map(|(key, shape)| {
                let values = from_value(Value::Object(shape.clone()))?;
                Ok(put_row(CHILD, format!("c{key:06}"), values))
            })
            .collect::<Outcome<Vec<_>>>()?;
        store.commit(&writes_batch(SCOPE, at, rows))?;
    }
    Ok((store, shapes))
}

fn answer(store: &HostStore, declared: &Declared) -> Outcome<Result<(), CellError>> {
    let (model, input) = match definitions(&declared.types(), &declared.interface, 1_000) {
        Ok(built) => built,
        Err(error) => {
            return error.downcast::<CellError>().map(|error| Err(*error));
        }
    };
    Ok(store
        .check_definitions_in_scope(&model, &input, Some(1), SCOPE)
        .map(|_| ()))
}

fn judge(
    store: &HostStore,
    shapes: &[Map<String, Value>],
    edits: &BTreeSet<Edit>,
) -> Outcome<Result<(), CellError>> {
    let declared = Declared::edited(edits);
    let said = answer(store, &declared)?;
    let fits = shapes.iter().all(|shape| declared.holds(shape));
    let child_kept = declared.child == Declared::first().child;
    assert!(
        said.is_err() || fits || child_kept,
        "{edits:?} accepted: {declared:?}"
    );
    Ok(said)
}

#[test]
fn each_change_to_a_large_type_is_accepted_only_if_every_stored_record_fits() -> Outcome<()> {
    let (store, shapes) = full_yard()?;
    for edit in EDITS {
        let on_the_parent = matches!(
            edit,
            Edit::ParentNarrower
                | Edit::ParentShorter
                | Edit::ParentWider
                | Edit::InterfaceReworded
        );
        let mut edits = BTreeSet::from([edit]);
        edits.extend(on_the_parent.then_some(Edit::OptionalOnChild));
        let said = judge(&store, &shapes, &edits)?;
        let expected = match edit {
            Edit::OptionalOnChild | Edit::OptionalOnParent => said.is_ok(),
            Edit::DefaultOnChild
            | Edit::InheritedNarrower
            | Edit::InheritedOtherType
            | Edit::ParentNarrower
            | Edit::ParentShorter
            | Edit::ParentWider
            | Edit::InterfaceReworded
            | Edit::ChildNarrower => {
                matches!(
                    said,
                    Err(CellError::DefinitionLawUnbounded { limit: 10_000, .. })
                )
            }
            Edit::RequiredOnChild | Edit::ChildRenamed => {
                matches!(said, Err(CellError::DefinitionMigrationRefused(_)))
            }
        };
        assert!(expected, "{edit:?}: {said:?}");
    }
    let both = BTreeSet::from([Edit::OptionalOnChild, Edit::OptionalOnParent]);
    let said = judge(&store, &shapes, &both)?;
    assert!(said.is_ok(), "{said:?}");
    Ok(())
}

#[test]
fn combined_changes_to_a_large_type_are_accepted_only_if_every_stored_record_fits() -> Outcome<()> {
    let (store, shapes) = full_yard()?;
    assert_hegel(8, |tc| {
        let edits: BTreeSet<Edit> = draw(&tc, VecOf(0..EDITS.len(), 2_usize..=4))
            .into_iter()
            .filter_map(|at| EDITS.get(at).copied())
            .collect();
        let said = judge(&store, &shapes, &edits);
        assert!(said.is_ok(), "{edits:?}: {said:?}");
    });
    Ok(())
}

#[test]
fn a_field_named_like_a_removed_one_never_shows_the_removed_values() -> Outcome<()> {
    for crowded in [false, true] {
        let interface = json!({"name": "yard.Located"});
        let fields = |last: Option<Value>| {
            let filler = if crowded { 120 } else { 1 };
            let optional = json!({"nullable": true});
            let mut properties: Vec<Value> = (0..filler)
                .map(|at| json!({"id": format!("f{at}"), "type": {"kind": "text"}, "constraints": optional}))
                .collect();
            properties.extend(last);
            [json!({"name": PARENT, "properties": properties})]
        };
        let note = |kind: &str| json!({"id": "note", "type": {"kind": kind}, "constraints": {"nullable": true}});
        let (model, input) = definitions(&fields(Some(note("integer"))), &interface, 1)?;
        let mut store = HostStore::open_in_memory(model.clone())?;
        store.install_definitions(model, input, Some(0), SCOPE)?;
        let row = |id: &str, values: Value| -> Outcome<_> {
            Ok(put_row(PARENT, id, from_value(values)?))
        };
        store.commit(&writes_batch(
            SCOPE,
            2,
            vec![row("t1", json!({"f0": "a", "note": 5}))?],
        ))?;
        store.commit(&writes_batch(SCOPE, 3, vec![delete_row(PARENT, "t1")]))?;
        let (model, input) = definitions(&fields(None), &interface, 4)?;
        store.install_definitions(model, input, Some(1), SCOPE)?;
        store.commit(&writes_batch(
            SCOPE,
            5,
            vec![row("t2", json!({"f0": "b"}))?],
        ))?;

        let (model, input) = definitions(&fields(Some(note("text"))), &interface, 6)?;
        let again = store.install_definitions(model, input, Some(2), SCOPE);
        assert_eq!(again.is_ok(), crowded, "{again:?}");

        let now = store
            .read()
            .object(MAIN_WORLD, PARENT, "t2")?
            .ok_or("the record is live")?;
        assert_eq!(
            now.values.get("f0"),
            Some(&RuntimeValue::from_json(json!("b"))?)
        );
        assert!(
            now.values.get("note").is_none_or(RuntimeValue::is_null),
            "{now:?}"
        );
        let then = store
            .read()
            .object_at_version(MAIN_WORLD, PARENT, "t1", 1)?
            .ok_or("the first version stays in history")?;
        assert_eq!(
            then.values.get("note"),
            Some(&RuntimeValue::from_json(json!(5))?)
        );
    }
    Ok(())
}
