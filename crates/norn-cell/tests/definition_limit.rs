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
const RESTRICTED: &str = "yard.restricted";
const WORDS: &str = "yard.words";
const LONGEST_WORD: u64 = 16;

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
    ParentDefaultRedeclared,
    SharedTypeShorter,
    MarkedChild,
    MarkedChildField,
    MarkedParentField,
}

const EDITS: [Edit; 17] = [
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
    Edit::ParentDefaultRedeclared,
    Edit::SharedTypeShorter,
    Edit::MarkedChild,
    Edit::MarkedChildField,
    Edit::MarkedParentField,
];

#[derive(Debug, Clone)]
struct Declared {
    parent: Vec<Value>,
    child: Vec<Value>,
    child_markings: Vec<&'static str>,
    longest_word: u64,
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

fn mark_in_place(properties: &mut [Value], id: &str) {
    for property in properties {
        if property.get("id") == Some(&json!(id))
            && let Some(stated) = property.as_object_mut()
        {
            stated.insert("markings".to_owned(), json!([RESTRICTED]));
        }
    }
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
                json!({"id": "tone", "type": {"kind": "ref", "name": WORDS}, "constraints": {"nullable": true}}),
            ],
            child_markings: Vec::new(),
            longest_word: LONGEST_WORD,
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
                Edit::ParentDefaultRedeclared => {
                    put_property(
                        &mut next.parent,
                        json!({"id": "origin", "type": {"kind": "text"}, "default": "unknown"}),
                    );
                    put_property(
                        &mut next.child,
                        json!({"id": "origin", "type": {"kind": "text"}, "constraints": {"nullable": true, "maxLength": 2}}),
                    );
                }
                Edit::SharedTypeShorter => next.longest_word = 2,
                Edit::MarkedChild => next.child_markings.push(RESTRICTED),
                Edit::MarkedChildField => mark_in_place(&mut next.child, "grade"),
                Edit::MarkedParentField => mark_in_place(&mut next.parent, "status"),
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
            json!({"name": CHILD, "extends": PARENT, "implements": ["yard.Located"], "markings": self.child_markings, "properties": self.child}),
        ]
    }

    fn effective(&self) -> Vec<Value> {
        let mut effective = self.parent.clone();
        for property in &self.child {
            put_property(&mut effective, property.clone());
        }
        effective
    }

    fn reads(&self, record: &Map<String, Value>, id: &str) -> Option<Value> {
        record.get(id).cloned().or_else(|| {
            self.parent
                .iter()
                .chain(&self.child)
                .find(|property| property.get("id").and_then(Value::as_str) == Some(id))
                .and_then(|stored| stored.get("default").cloned())
        })
    }

    fn holds(&self, record: &Map<String, Value>) -> bool {
        let effective = self.effective();
        record.keys().all(|id| {
            effective
                .iter()
                .any(|property| property.get("id") == Some(&json!(id)))
        }) && effective.iter().all(|property| {
            property
                .get("id")
                .and_then(Value::as_str)
                .and_then(|id| self.reads(record, id))
                .map_or_else(
                    || property.pointer("/constraints/nullable") == Some(&json!(true)),
                    |value| value_fits(property, &value),
                )
        })
    }

    fn only_the_parent_narrows(&self, edits: &BTreeSet<Edit>) -> bool {
        self.child == Self::first().child
            && self.child_markings.is_empty()
            && (edits.contains(&Edit::ParentNarrower) || edits.contains(&Edit::ParentShorter))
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

fn bounded_form(def: &Value) -> Value {
    let properties = def.get("properties").and_then(Value::as_array);
    let named: Map<String, Value> = properties
        .into_iter()
        .flatten()
        .filter_map(|property| {
            let id = property.get("id")?.as_str()?;
            let name = property.pointer("/type/name")?;
            let bounded = json!({"kind": "option", "inner": {"kind": "text", "maxBytes": 64}});
            Some((id.to_owned(), json!({"named": name, "type": bounded})))
        })
        .collect();
    if named.is_empty() {
        return json!({"laws": []});
    }
    json!({"laws": [], "object": {
        "name": def.get("name"), "markings": def.get("markings"), "properties": named,
    }})
}

fn definitions(
    types: &[Value],
    interface: &Value,
    at: u64,
) -> Outcome<(Model, InstalledDefinitionInput)> {
    definitions_with(types, interface, LONGEST_WORD, at)
}

fn definitions_with(
    types: &[Value],
    interface: &Value,
    longest_word: u64,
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
            json!({"entityVersion": "2.0", "objectType": def, "extensions": {"norn.v2/1.0.0": bounded_form(def)}}),
        ));
    }
    set.push(envelope(
        interface,
        json!({"entityVersion": "2.0", "interface": interface}),
    ));
    set.push(envelope(
        &json!({"name": "yard.markings"}),
        json!({"entityVersion": "2.0", "markings": [{"id": RESTRICTED, "label": "Restricted",
            "severity": "high", "category": "restricted", "mask": {"kind": "redacted"}}]}),
    ));
    let words = json!({"name": WORDS, "type": {"kind": "text"}, "constraints": {"maxLength": longest_word}});
    set.push(envelope(
        &words,
        json!({"entityVersion": "2.0", "propertyTypes": [words]}),
    ));
    let words = [from_value(words)?];
    let model =
        Model::from_definitions_with_interfaces(&defs, &words, &[from_value(interface.clone())?])?;
    let canonical = String::from_utf8(RuntimeValue::from_json(json!(set))?.canonical_json()?)?;
    let input = install_input(canonical, format!("{at:064x}"), json!({}), at);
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
    fill(&mut store, CHILD, &shapes, (2, 0..OVER_THE_LIMIT))?;
    Ok((store, shapes))
}

fn fill(
    store: &mut HostStore,
    object_type: &str,
    shapes: &[Map<String, Value>],
    (from, keys): (u64, std::ops::Range<usize>),
) -> Outcome<()> {
    let keys: Vec<usize> = keys.collect();
    for (at, chunk) in (from..).zip(keys.chunks(500)) {
        let rows = chunk
            .iter()
            .zip(shapes.iter().cycle())
            .map(|(key, shape)| {
                let values = from_value(Value::Object(shape.clone()))?;
                Ok(put_row(object_type, format!("c{key:06}"), values))
            })
            .collect::<Outcome<Vec<_>>>()?;
        store.commit(&writes_batch(SCOPE, at, rows))?;
    }
    Ok(())
}

#[cfg(feature = "native")]
fn rebuilt(store: &HostStore, dir: &std::path::Path) -> Outcome<HostStore> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let mut exporter = norn_cell::export::Exporter::local(&dir.join("export"))?;
        crate::common::export_all(store, &mut exporter).await;
        let target = dir.join("rebuilt.sqlite");
        let model = store.model().clone();
        crate::common::restore_with_source_identity(&mut exporter, &target, model.clone(), SCOPE)
            .await?;
        Ok(HostStore::open(
            &target,
            model,
            norn_cell::StoreOptions::default(),
        )?)
    })
}

fn assert_removed_value_stays_in_history(store: &HostStore) -> Outcome<()> {
    let listed =
        store
            .read()
            .list_after(MAIN_WORLD, PARENT, None, OVER_THE_LIMIT.saturating_add(1))?;
    assert_eq!(listed.len(), OVER_THE_LIMIT);
    for record in &listed {
        assert_eq!(
            record.values.get("f0"),
            Some(&RuntimeValue::from_json(json!("b"))?)
        );
        assert!(
            record.values.get("note").is_none_or(RuntimeValue::is_null),
            "{record:?}"
        );
    }
    let then = store
        .read()
        .object_at_version(MAIN_WORLD, PARENT, "t1", 1)?
        .ok_or("the first version stays in history")?;
    assert_eq!(
        then.values.get("note"),
        Some(&RuntimeValue::from_json(json!(5))?)
    );
    Ok(())
}

fn answer(store: &HostStore, declared: &Declared) -> Outcome<Result<(), CellError>> {
    let built = definitions_with(
        &declared.types(),
        &declared.interface,
        declared.longest_word,
        1_000,
    );
    let (model, input) = match built {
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
    assert!(
        said.is_err() || fits || declared.only_the_parent_narrows(edits),
        "{edits:?} accepted: {declared:?}"
    );
    Ok(said)
}

#[test]
fn each_change_to_a_large_type_is_accepted_only_if_every_stored_record_fits() -> Outcome<()> {
    let (store, shapes) = full_yard()?;
    for edit in EDITS {
        let beside_the_type = matches!(
            edit,
            Edit::ParentNarrower
                | Edit::ParentShorter
                | Edit::ParentWider
                | Edit::InterfaceReworded
                | Edit::SharedTypeShorter
        );
        let mut edits = BTreeSet::from([edit]);
        edits.extend(beside_the_type.then_some(Edit::OptionalOnChild));
        let said = judge(&store, &shapes, &edits)?;
        let expected = match edit {
            Edit::OptionalOnChild
            | Edit::OptionalOnParent
            | Edit::MarkedChild
            | Edit::MarkedChildField
            | Edit::MarkedParentField => said.is_ok(),
            Edit::DefaultOnChild
            | Edit::InheritedNarrower
            | Edit::InheritedOtherType
            | Edit::ParentNarrower
            | Edit::ParentShorter
            | Edit::ParentWider
            | Edit::InterfaceReworded
            | Edit::ParentDefaultRedeclared
            | Edit::SharedTypeShorter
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
    for beside in [
        Edit::ParentNarrower,
        Edit::ParentWider,
        Edit::InterfaceReworded,
        Edit::SharedTypeShorter,
    ] {
        let said = judge(
            &store,
            &shapes,
            &BTreeSet::from([Edit::MarkedChild, beside]),
        )?;
        assert!(
            matches!(
                said,
                Err(CellError::DefinitionLawUnbounded { limit: 10_000, .. })
            ),
            "{beside:?}: {said:?}"
        );
    }

    let first = Declared::first();
    let [parent, child] = first.types();
    let (without_child, _) = definitions(std::slice::from_ref(&parent), &first.interface, 1_000)?;
    let (_, with_child) = definitions(&[parent, child], &first.interface, 1_000)?;
    let missing = store.check_definitions_in_scope(&without_child, &with_child, Some(1), SCOPE);
    assert!(
        matches!(missing, Err(CellError::DefinitionReceiptInvalid(_))),
        "{missing:?}"
    );
    Ok(())
}

fn assert_counted_together(crates: usize) -> Outcome<()> {
    let first = Declared::first();
    let (model, input) = definitions(&first.types(), &first.interface, 1)?;
    let mut store = HostStore::open_in_memory(model.clone())?;
    store.install_definitions(model, input, Some(0), SCOPE)?;
    let thing: Map<String, Value> = from_value(json!({"label": "ab"}))?;
    let boxed: Map<String, Value> = from_value(json!({"label": "ab", "place": "x"}))?;
    let most = OVER_THE_LIMIT.saturating_sub(1);
    fill(&mut store, CHILD, &[boxed], (2, 0..crates))?;
    fill(
        &mut store,
        PARENT,
        std::slice::from_ref(&thing),
        (100, crates..most),
    )?;
    let both = Declared::edited(&BTreeSet::from([Edit::ParentShorter, Edit::ChildNarrower]));
    let said = answer(&store, &both)?;
    assert!(said.is_ok(), "{said:?}");
    assert_eq!(store.live_law_checked(), u64::try_from(most)?);

    fill(&mut store, PARENT, &[thing], (200, most..OVER_THE_LIMIT))?;
    let said = answer(&store, &both)?;
    assert!(
        matches!(
            said,
            Err(CellError::DefinitionLawUnbounded { ref object_type, limit: 10_000 })
                if object_type == PARENT
        ),
        "{said:?}"
    );
    let said = answer(
        &store,
        &Declared::edited(&BTreeSet::from([Edit::ParentShorter])),
    )?;
    assert!(said.is_ok(), "{said:?}");
    let things = OVER_THE_LIMIT.saturating_sub(crates);
    assert_eq!(store.live_law_checked(), u64::try_from(things)?);
    Ok(())
}

#[test]
fn the_records_of_every_type_a_change_reads_count_together() {
    norn_testkit::finite::check_property([1, 5_000, 9_999], |crates| {
        let counted = assert_counted_together(crates);
        assert!(counted.is_ok(), "{crates}: {counted:?}");
    });
}

#[cfg(feature = "native")]
fn assert_counted_first(damaged: usize) -> Outcome<()> {
    use norn_cell::StoreOptions;
    use norn_cell::engine::{NativeEngine, SqlEngine as _};

    let last = OVER_THE_LIMIT.saturating_sub(1);
    let removed = if damaged == last { 0 } else { last };
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("yard.sqlite");
    let first = Declared::first();
    let (model, input) = definitions(&first.types(), &first.interface, 1)?;
    let mut store = HostStore::open(&path, model.clone(), StoreOptions::default())?;
    store.install_definitions(model.clone(), input, Some(0), SCOPE)?;
    let shape: Map<String, Value> = from_value(json!({"label": "ab", "place": "x"}))?;
    fill(&mut store, CHILD, &[shape], (2, 0..OVER_THE_LIMIT))?;
    drop(store);
    NativeEngine::open(&path, StoreOptions::default())?.execute_batch(&format!(
        r#"DELETE FROM "o:yard.Crate" WHERE "_id" = 'c{damaged:06}'"#
    ))?;
    let mut store = HostStore::open(&path, model, StoreOptions::default())?;
    let marked = Declared::edited(&BTreeSet::from([Edit::MarkedChild]));
    let narrower = Declared::edited(&BTreeSet::from([Edit::ChildNarrower]));

    let said = answer(&store, &narrower)?;
    assert!(
        matches!(
            said,
            Err(CellError::DefinitionLawUnbounded { limit: 10_000, .. })
        ),
        "{said:?}"
    );
    store.commit(&writes_batch(
        SCOPE,
        500,
        vec![delete_row(CHILD, format!("c{removed:06}"))],
    ))?;
    let said = answer(&store, &narrower)?;
    assert!(
        matches!(said, Err(CellError::CorruptValue { .. })),
        "{said:?}"
    );
    let said = answer(&store, &marked)?;
    assert!(said.is_ok(), "{said:?}");
    Ok(())
}

#[cfg(feature = "native")]
#[test]
fn a_large_type_is_counted_before_its_first_record_is_read() {
    norn_testkit::finite::check_property([0, 5_000, 10_000], |damaged| {
        let counted = assert_counted_first(damaged);
        assert!(counted.is_ok(), "{damaged}: {counted:?}");
    });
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

#[cfg(feature = "native")]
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
        store.commit(&writes_batch(
            SCOPE,
            2,
            vec![put_row(
                PARENT,
                "t1",
                from_value(json!({"f0": "a", "note": 5}))?,
            )],
        ))?;
        store.commit(&writes_batch(SCOPE, 3, vec![delete_row(PARENT, "t1")]))?;
        let (model, input) = definitions(&fields(None), &interface, 4)?;
        store.install_definitions(model, input, Some(1), SCOPE)?;
        let shape: Map<String, Value> = from_value(json!({"f0": "b"}))?;
        fill(&mut store, PARENT, &[shape], (5, 0..OVER_THE_LIMIT))?;
        let dir = tempfile::tempdir()?;
        let mut copy = rebuilt(&store, dir.path())?;

        for kept in [&mut store, &mut copy] {
            let (model, input) = definitions(&fields(Some(note("text"))), &interface, 1_000)?;
            let again = kept.install_definitions(model, input, Some(2), SCOPE);
            assert_eq!(again.is_ok(), crowded, "{again:?}");
            assert_removed_value_stays_in_history(kept)?;
        }
        let dir = tempfile::tempdir()?;
        assert_removed_value_stays_in_history(&rebuilt(&store, dir.path())?)?;
    }
    Ok(())
}
