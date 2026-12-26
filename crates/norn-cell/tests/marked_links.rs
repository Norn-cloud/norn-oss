use crate::hegel_support::{TestCase, assert_hegel, draw};
use std::collections::{BTreeMap, BTreeSet};

use norn_cell::model::{ModelDefinitionSnapshot, StatedMarkings};
use norn_cell::system::MARKING_OCCURRENCE;
use norn_cell::test_door::TestCommit as _;
use norn_cell::{CommitOutcome, HostStore, LinkChange, MAIN_WORLD, Model, StoreOptions};
use norn_ir::v2::ingress::V2_EXTENSION_SLOT;
use norn_ir::{ArtifactEnvelope, InterfaceDef, ObjectTypeDef, RuntimeValue};
use serde_json::{Value as Json, json};

use super::builders::{install_input, put_row, writes_links_batch};

type Outcome<T> = Result<T, Box<dyn std::error::Error>>;
type Markings = BTreeMap<String, BTreeMap<String, Vec<String>>>;

const BOX: &str = "yard.Box";
const CRATE: &str = "yard.Crate";
const BAY: &str = "yard.Bay";
const COLD: &str = "yard.Cold";
const KEPT: &str = "yard.Kept";
const PLACE: &str = "yard.Place";
const TYPES: [&str; 4] = [BOX, CRATE, BAY, COLD];
const MARK: &str = "yard.private";
const SCOPE: &str = "example/a";
const RECORDS: usize = 4;

#[derive(Debug, Clone, Copy)]
struct Edition {
    marks: [bool; 4],
    kept: bool,
    in_form: [bool; 4],
}

impl Edition {
    const UNMARKED: Self = Self {
        marks: [false; 4],
        kept: false,
        in_form: [false; 4],
    };

    fn whole(self) -> BTreeSet<&'static str> {
        let [on_box, on_crate, on_bay, on_cold] = self.marks;
        let boxes = on_box || self.kept;
        [
            (BOX, boxes),
            (CRATE, boxes || on_crate),
            (BAY, on_bay),
            (COLD, on_bay || on_cold),
        ]
        .into_iter()
        .filter_map(|(name, marked)| marked.then_some(name))
        .collect()
    }

    fn objects(self) -> [(Json, Json); 4] {
        let link = |id: &str, target: &str| {
            json!({"id": id, "target": target,
                "cardinality": {"from": "many", "required": false, "to": "many"}})
        };
        let mut parts = self.marks.into_iter().zip(self.in_form);
        TYPES.map(|name| {
            let (marked, in_form) = parts.next().unwrap_or_default();
            let marks = |here: bool| {
                if marked && here {
                    vec![MARK]
                } else {
                    Vec::new()
                }
            };
            let mut object = json!({"name": name, "properties": [], "markings": marks(!in_form)});
            let mut form = json!({"name": name, "properties": {}, "markings": marks(in_form)});
            let label = json!([{"id": "label", "type": {"kind": "text"}}]);
            let more = match name {
                BOX => {
                    form["implements"] = json!([KEPT, PLACE]);
                    json!({"implements": [KEPT, PLACE], "properties": label,
                        "links": [link("bay", BAY), link("place", PLACE)]})
                }
                BAY => {
                    form["implements"] = json!([PLACE]);
                    json!({"implements": [PLACE], "properties": label})
                }
                CRATE => json!({"extends": BOX}),
                _ => json!({"extends": BAY}),
            };
            if let (Some(object), Some(more)) = (object.as_object_mut(), more.as_object()) {
                object.extend(more.clone());
            }
            (object, form)
        })
    }

    fn interfaces(self) -> [Json; 2] {
        let marks = if self.kept { vec![MARK] } else { Vec::new() };
        [
            json!({"name": KEPT, "markings": marks}),
            json!({"name": PLACE}),
        ]
    }

    fn artifacts(self) -> Vec<Json> {
        let marking = json!({"id": MARK, "label": MARK, "severity": "high",
            "category": "restricted", "mask": {"kind": "redacted"}});
        let mut payloads = vec![json!({"entityVersion": "2.0", "markings": [marking]})];
        payloads.extend(
            self.interfaces()
                .map(|interface| json!({"entityVersion": "2.0", "interface": interface})),
        );
        payloads.extend(self.objects().map(|(object, form)| {
            json!({"entityVersion": "2.0", "objectType": object,
                "extensions": {V2_EXTENSION_SLOT: {"object": form}}})
        }));
        let envelope = |(index, payload): (usize, &Json)| {
            json!({"irVersion": "0.1", "artifactId": format!("yard.part{index}.entity"),
                "kind": "entity", "namespace": "yard", "name": format!("part{index}"),
                "version": "1.0.0", "lifecycle": "active", "scope": {}, "dependencies": [],
                "provenance": {"source": "system"}, "payload": payload})
        };
        payloads.iter().enumerate().map(envelope).collect()
    }

    fn snapshot(self) -> Outcome<ModelDefinitionSnapshot> {
        let objects = self.objects().map(|(object, _)| object);
        Ok(ModelDefinitionSnapshot {
            object_types: serde_json::from_value::<Vec<ObjectTypeDef>>(json!(objects))?,
            property_types: Vec::new(),
            interfaces: serde_json::from_value::<Vec<InterfaceDef>>(json!(self.interfaces()))?,
            binding_indexes: Vec::new(),
            law_artifacts: Vec::new(),
            setting_artifacts: Vec::new(),
        })
    }

    fn model(self) -> Outcome<Model> {
        let artifacts = serde_json::from_value::<Vec<ArtifactEnvelope>>(json!(self.artifacts()))?;
        let stated = StatedMarkings::of_artifacts(&artifacts)?;
        Ok(Model::from_snapshot(&self.snapshot()?, &stated)?)
    }

    fn install(self, store: &mut HostStore, time: u64) -> Outcome<()> {
        let canonical = RuntimeValue::from_json(json!(self.artifacts()))?.canonical_json()?;
        let input = install_input(
            String::from_utf8(canonical)?,
            format!("receipt-{time}"),
            json!({}),
            time,
        );
        let live = store.read().active_definitions_version()?;
        let _installed = store.install_definitions(
            self.model()?,
            input,
            Some(live.unwrap_or_default()),
            SCOPE,
        )?;
        Ok(())
    }
}

fn markings(model: &Model) -> Outcome<Markings> {
    TYPES
        .into_iter()
        .map(|name| Ok((name.to_owned(), model.definition_markings(name)?)))
        .collect()
}

fn kind(tc: &TestCase, base: &'static str, special: &'static str) -> &'static str {
    if draw(tc, 0..2_u8) == 0 {
        base
    } else {
        special
    }
}

fn save(store: &mut HostStore, tc: &TestCase) -> Outcome<BTreeMap<&'static str, u64>> {
    let mut rows = Vec::new();
    let mut kinds = Vec::new();
    for record in 0..RECORDS {
        let pair = (kind(tc, BOX, CRATE), kind(tc, BAY, COLD));
        for name in [pair.0, pair.1] {
            let label = BTreeMap::from([("label".to_owned(), RuntimeValue::from("one"))]);
            rows.push(put_row(name, format!("r{record}"), label));
        }
        kinds.push(pair);
    }
    let (mut added, mut removed) = (Vec::new(), Vec::new());
    let mut counted = BTreeMap::new();
    for (from, (source_kind, _)) in kinds.iter().enumerate() {
        let ends = kinds
            .iter()
            .enumerate()
            .flat_map(|(to, pair)| ["bay", "place"].map(|link| (to, pair, link)));
        for (to, (box_kind, bay_kind), link) in ends {
            let state = draw(tc, 0..4_u8);
            if state > 1 {
                continue;
            }
            let to_box = link == "place" && draw(tc, 0..2_u8) == 0;
            let (base, target_kind) = if to_box {
                (BOX, *box_kind)
            } else {
                (BAY, *bay_kind)
            };
            let (object_type, link) = (kind(tc, BOX, source_kind), link.to_owned());
            let (source, target) = (format!("r{from}"), format!("r{to}"));
            let named = kind(tc, base, target_kind);
            let unnamed = link == "bay" && draw(tc, 0..2_u8) == 0;
            let target_type = (!unnamed).then(|| named.to_owned());
            added.push(LinkChange::Add {
                object_type: object_type.to_owned(),
                link: link.clone(),
                source: source.clone(),
                target: target.clone(),
                values: BTreeMap::new(),
                target_type: target_type.clone(),
            });
            if state == 1 {
                removed.push(LinkChange::Remove {
                    object_type: object_type.to_owned(),
                    link,
                    source,
                    target,
                    target_type,
                });
                continue;
            }
            for name in BTreeSet::from([*source_kind, target_kind]) {
                let links: &mut u64 = counted.entry(name).or_default();
                *links = links.saturating_add(1);
            }
        }
    }
    for (time, rows, links) in [(10, rows, added), (11, Vec::new(), removed)] {
        if rows.is_empty() && links.is_empty() {
            continue;
        }
        let written = store.commit(&writes_links_batch(SCOPE, time, rows, links))?;
        assert!(matches!(written, CommitOutcome::Committed(_)));
    }
    Ok(counted)
}

fn linked_types_are_named(tc: &TestCase) -> Outcome<()> {
    let flag = || draw(tc, 0..2_u8) == 0;
    let in_form = std::array::from_fn(|_| flag());
    let before = Edition {
        marks: std::array::from_fn(|_| flag() && flag()),
        kept: flag() && flag(),
        in_form,
    };
    let after = Edition {
        marks: before.marks.map(|marked| marked || flag()),
        kept: before.kept || flag(),
        in_form,
    };
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("cell.sqlite");
    let unmarked = Edition::UNMARKED;
    let mut store = HostStore::open(&path, unmarked.model()?, StoreOptions::default())?;
    unmarked.install(&mut store, 2)?;
    let counted = save(&mut store, tc)?;
    before.install(&mut store, 15)?;

    let candidate = after.model()?;
    let named: BTreeSet<String> = after
        .whole()
        .difference(&before.whole())
        .filter(|name| counted.contains_key(*name))
        .map(|name| (*name).to_owned())
        .collect();
    let told = store.marking_changes(&candidate)?.marked_after_linking;
    assert_eq!(told, named, "{before:?} {after:?} {counted:?}");

    after.install(&mut store, 20)?;
    let served = markings(&candidate)?;
    let earlier = markings(candidate.as_saved()?)?;
    drop(store);
    let whole = |of: &Markings, name: &str| {
        let types = of
            .get(name)
            .and_then(|places| places.get(MARKING_OCCURRENCE));
        types.is_some_and(|markings| !markings.is_empty())
    };
    let gained: BTreeMap<String, u64> = counted
        .iter()
        .filter(|(name, _)| whole(&served, name) && !whole(&earlier, name))
        .map(|(name, links)| ((*name).to_owned(), *links))
        .collect();
    let told = HostStore::diagnose_store(&path, None)?
        .marked_links
        .ok_or("the history isn't proven")??;
    assert_eq!(told, gained, "{after:?} {counted:?}");

    let bare = Model::from_snapshot(&after.snapshot()?, &StatedMarkings::default())?;
    let reopened = HostStore::open(&path, bare, StoreOptions::default())?;
    assert_eq!(markings(reopened.model())?, served, "{after:?}");
    assert!(reopened.read().version(MAIN_WORLD, BOX, "r0")? > 0);
    Ok(())
}

#[test]
fn a_type_marked_as_a_whole_is_named_exactly_when_its_records_have_links() {
    assert_hegel(48, |tc| {
        assert_eq!(
            linked_types_are_named(&tc).map_err(|error| error.to_string()),
            Ok(())
        );
    });
}
