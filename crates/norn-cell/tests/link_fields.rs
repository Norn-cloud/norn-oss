use std::collections::BTreeMap;

use norn_cell::model::{ModelDefinitionSnapshot, StatedMarkings};
use norn_cell::test_door::TestCommit as _;
use norn_cell::{CellError, HostStore, LinkChange, MAIN_WORLD, Model, StoreOptions};
use norn_ir::{ArtifactEnvelope, ObjectTypeDef, RuntimeValue};
use serde_json::{Value as Json, json};

use super::builders::{install_input, put_row, writes_links_batch};
use crate::hegel_support::{TestCase, cases, draw};

type Outcome<T> = Result<T, Box<dyn std::error::Error>>;

const BOX: &str = "yard.Box";
const BAY: &str = "yard.Bay";
const SCOPE: &str = "example/a";
const FIELDS: [&str; 3] = ["note", "since", "until"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Text,
    Integer,
    Boolean,
}

impl Kind {
    fn stored_alike(self, other: Self) -> bool {
        (self == Self::Text) == (other == Self::Text)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Field {
    kind: Kind,
    required: bool,
}

type Fields = BTreeMap<&'static str, Field>;

fn fields(tc: &TestCase) -> Option<Fields> {
    (draw(tc, 0..6_u8) > 0).then(|| {
        FIELDS
            .into_iter()
            .filter(|_name| draw(tc, 0..3_u8) > 0)
            .map(|name| {
                let field = Field {
                    kind: match draw(tc, 0..6_u8) {
                        0 => Kind::Integer,
                        1 => Kind::Boolean,
                        _ => Kind::Text,
                    },
                    required: draw(tc, 0..3_u8) == 0,
                };
                (name, field)
            })
            .collect()
    })
}

fn objects(link: Option<&Fields>) -> [Json; 2] {
    let stated = |(name, field): (&&str, &Field)| {
        let (kind, value) = match field.kind {
            Kind::Integer => ("integer", json!("7")),
            Kind::Boolean => ("boolean", json!(true)),
            Kind::Text => ("text", json!("none")),
        };
        let mut stated = json!({"id": name, "type": {"kind": kind}});
        let (part, given) = if field.required {
            ("default", value)
        } else {
            ("constraints", json!({"nullable": true}))
        };
        if let Some(stated) = stated.as_object_mut() {
            let _absent = stated.insert(part.to_owned(), given);
        }
        stated
    };
    let links: Vec<Json> = link
        .into_iter()
        .map(|fields| {
            let fields: Vec<Json> = fields.iter().map(stated).collect();
            json!({"id": "bay", "target": BAY, "properties": fields,
                "cardinality": {"from": "many", "required": false, "to": "many"}})
        })
        .collect();
    let label = json!([{"id": "label", "type": {"kind": "text"}}]);
    [
        json!({"name": BOX, "properties": label, "links": links}),
        json!({"name": BAY, "properties": label}),
    ]
}

fn artifacts(link: Option<&Fields>) -> Json {
    let envelope = |(index, object): (usize, Json)| {
        json!({"irVersion": "0.1", "artifactId": format!("yard.part{index}.entity"),
            "kind": "entity", "namespace": "yard", "name": format!("part{index}"),
            "version": "1.0.0", "lifecycle": "active", "scope": {}, "dependencies": [],
            "provenance": {"source": "system"},
            "payload": {"entityVersion": "2.0", "objectType": object}})
    };
    objects(link)
        .into_iter()
        .enumerate()
        .map(envelope)
        .collect()
}

fn model(link: Option<&Fields>) -> Outcome<Model> {
    let snapshot = ModelDefinitionSnapshot {
        object_types: serde_json::from_value::<Vec<ObjectTypeDef>>(json!(objects(link)))?,
        property_types: Vec::new(),
        interfaces: Vec::new(),
        binding_indexes: Vec::new(),
        law_artifacts: Vec::new(),
        setting_artifacts: Vec::new(),
        membership: None,
        derived_aggregates: Vec::new(),
        reversals: Vec::new(),
    };
    let artifacts = serde_json::from_value::<Vec<ArtifactEnvelope>>(artifacts(link))?;
    let stated = StatedMarkings::of_artifacts(&artifacts)?;
    Ok(Model::from_snapshot(&snapshot, &stated)?)
}

fn install(store: &mut HostStore, link: Option<&Fields>, time: u64) -> Outcome<bool> {
    let set = RuntimeValue::from_json(artifacts(link))?.canonical_json()?;
    let receipt = format!("receipt-{time}");
    let input = install_input(String::from_utf8(set)?, receipt, json!({}), time);
    let live = store.read().active_definitions_version()?;
    match store.install_definitions(model(link)?, input, Some(live.unwrap_or_default()), SCOPE) {
        Ok(_installed) => Ok(true),
        Err(CellError::DefinitionMigrationRefused(_reason)) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn row(object_type: &str, id: &str) -> norn_cell::FactWriteRow {
    let label = BTreeMap::from([("label".to_owned(), RuntimeValue::from("one"))]);
    put_row(object_type, id.to_owned(), label)
}

fn a_link_can_be_made_after_every_accepted_change(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("cell.sqlite");
    let mut now = Some(fields(tc).unwrap_or_default());
    let mut store = HostStore::open(&path, model(now.as_ref())?, StoreOptions::default())?;
    assert!(install(&mut store, now.as_ref(), 2)?);
    let _saved = store.commit(&writes_links_batch(SCOPE, 3, vec![row(BOX, "b")], vec![]))?;
    let (mut held, mut made) = (now.clone().unwrap_or_default(), 0_usize);
    for step in 1..=draw(tc, 2..7_u64) {
        let time = step.saturating_mul(10);
        let next = fields(tc);
        let fits = match (&now, &next) {
            (None, _) => true,
            (Some(_), None) => made == 0,
            (Some(now), Some(next)) => {
                let kept = next.iter().all(|(name, field)| {
                    held.get(name).is_some_and(|held| {
                        held.required == field.required && held.kind.stored_alike(field.kind)
                    })
                });
                let read_alike = next
                    .iter()
                    .all(|(name, field)| now.get(name).is_some_and(|now| now.kind == field.kind));
                let filled = held
                    .iter()
                    .all(|(name, field)| !field.required || next.contains_key(name));
                now == next || kept && filled && (read_alike || made == 0)
            }
        };
        let accepted = install(&mut store, next.as_ref(), time)?;
        assert_eq!(accepted, fits, "{now:?} {next:?} {held:?} {made}");
        if accepted {
            if let (None, Some(next)) = (&now, &next) {
                held.clone_from(next);
            }
            now = next;
        }
        if now.is_none() || draw(tc, 0..3_u8) == 0 {
            continue;
        }
        let bay = format!("y{step}");
        let link = LinkChange::Add {
            object_type: BOX.to_owned(),
            link: "bay".to_owned(),
            source: "b".to_owned(),
            target: bay.clone(),
            values: BTreeMap::new(),
            target_type: None,
        };
        let time = time.saturating_add(1);
        let _saved = store.commit(&writes_links_batch(
            SCOPE,
            time,
            vec![row(BAY, &bay)],
            vec![link],
        ))?;
        made = made.saturating_add(1);
        let links = store.read().links(MAIN_WORLD, BOX, "bay", "b")?;
        assert_eq!(links.len(), made);
    }
    let _verified = store.read().verify_ledger()?;
    Ok(())
}

#[hegel::test(cases(200))]
fn a_change_of_link_fields_is_accepted_only_if_links_can_still_be_made(tc: TestCase) {
    let outcome = a_link_can_be_made_after_every_accepted_change(&tc);
    assert!(outcome.is_ok(), "{outcome:?}");
}
