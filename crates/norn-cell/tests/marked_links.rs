use crate::hegel_support::{TestCase, assert_hegel, draw};
use std::collections::{BTreeMap, BTreeSet};

use norn_cell::engine::{SqlEngine as _, SqlValue};
use norn_cell::export::ExportInitialModel;
use norn_cell::model::{ModelDefinitionSnapshot, StatedMarkings};
use norn_cell::system::MARKING_OCCURRENCE;
use norn_cell::test_door::TestCommit as _;
use norn_cell::{
    CellError, CommitOutcome, CopiedMarkings, DroppedMarking, HostStore, InstalledDefinitionInput,
    LinkChange, MAIN_WORLD, Model, StoreOptions,
};
use norn_ir::v2::ingress::V2_EXTENSION_SLOT;
use norn_ir::{ArtifactEnvelope, InterfaceDef, ObjectTypeDef, RuntimeValue};
use serde_json::{Value as Json, json};

use crate::store::{EarlierMarkings, SavesGoal};

use super::builders::{
    delete_row, install_input, put_row, world_writes_batch, writes_batch, writes_links_batch,
};

type Outcome<T> = Result<T, Box<dyn std::error::Error>>;
type Markings = BTreeMap<String, BTreeMap<String, Vec<String>>>;

const BOX: &str = "yard.Box";
const CRATE: &str = "yard.Crate";
const BAY: &str = "yard.Bay";
const COLD: &str = "yard.Cold";
const TIN: &str = "yard.Tin";
const ELSEWHERE: &str = "fork-1";
const KEPT: &str = "yard.Kept";
const PLACE: &str = "yard.Place";
const TYPES: [&str; 4] = [BOX, CRATE, BAY, COLD];
const MARK: &str = "yard.private";
const OTHER_MARK: &str = "yard.other";
const SCOPE: &str = "example/a";
const RECORDS: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Boxes {
    Labelled,
    Bare,
    Joined,
    Moved,
    Gone,
}

#[derive(Debug, Clone, Copy)]
struct Edition {
    marks: [bool; 4],
    kept: bool,
    in_form: [bool; 4],
    boxes: Boxes,
    declared: bool,
    marked_label: bool,
}

impl Edition {
    const UNMARKED: Self = Self {
        marks: [false; 4],
        kept: false,
        in_form: [false; 4],
        boxes: Boxes::Labelled,
        declared: true,
        marked_label: false,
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
                    let bare = self.boxes == Boxes::Bare;
                    let held = if bare {
                        json!([])
                    } else if self.marked_label {
                        json!([{"id": "label", "type": {"kind": "text"}, "markings": [MARK]}])
                    } else {
                        label
                    };
                    json!({"implements": [KEPT, PLACE], "properties": held,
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

    fn installed(self) -> impl Iterator<Item = (Json, Json)> {
        let kept = move |(object, _): &(Json, Json)| {
            self.boxes != Boxes::Gone || (object["name"] != BOX && object["name"] != CRATE)
        };
        let base = match self.boxes {
            Boxes::Joined => Some(BOX),
            Boxes::Moved => Some(BAY),
            Boxes::Labelled | Boxes::Bare | Boxes::Gone => None,
        };
        let joined = base.map(|base| {
            let object = json!({"name": TIN, "extends": base, "properties": [], "markings": []});
            let form = json!({"name": TIN, "properties": {}, "markings": []});
            (object, form)
        });
        self.objects().into_iter().filter(kept).chain(joined)
    }

    fn interfaces(self) -> [Json; 2] {
        let marks = if self.kept { vec![MARK] } else { Vec::new() };
        [
            json!({"name": KEPT, "markings": marks}),
            json!({"name": PLACE}),
        ]
    }

    fn artifacts(self) -> Vec<Json> {
        let id = if self.declared { MARK } else { OTHER_MARK };
        let marking = json!({"id": id, "label": id, "severity": "high",
            "category": "restricted", "mask": {"kind": "redacted"}});
        let mut payloads = vec![json!({"entityVersion": "2.0", "markings": [marking]})];
        payloads.extend(
            self.interfaces()
                .map(|interface| json!({"entityVersion": "2.0", "interface": interface})),
        );
        payloads.extend(self.installed().map(|(object, form)| {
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
        let objects: Vec<Json> = self.installed().map(|(object, _)| object).collect();
        Ok(ModelDefinitionSnapshot {
            object_types: serde_json::from_value::<Vec<ObjectTypeDef>>(json!(objects))?,
            property_types: Vec::new(),
            interfaces: serde_json::from_value::<Vec<InterfaceDef>>(json!(self.interfaces()))?,
            binding_indexes: Vec::new(),
            law_artifacts: Vec::new(),
            setting_artifacts: Vec::new(),
            membership: None,
            derived_aggregates: Vec::new(),
            reversals: Vec::new(),
        })
    }

    fn model(self) -> Outcome<Model> {
        let artifacts = serde_json::from_value::<Vec<ArtifactEnvelope>>(json!(self.artifacts()))?;
        let stated = StatedMarkings::of_artifacts(&artifacts)?;
        Ok(Model::from_snapshot(&self.snapshot()?, &stated)?)
    }

    fn input(self, time: u64) -> Outcome<InstalledDefinitionInput> {
        let canonical = RuntimeValue::from_json(json!(self.artifacts()))?.canonical_json()?;
        Ok(install_input(
            String::from_utf8(canonical)?,
            format!("receipt-{time}"),
            json!({}),
            time,
        ))
    }

    fn install(self, store: &mut HostStore, time: u64) -> Outcome<()> {
        let input = self.input(time)?;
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
        ..Edition::UNMARKED
    };
    let after = Edition {
        marks: before.marks.map(|marked| marked || flag()),
        kept: before.kept || flag(),
        in_form,
        ..Edition::UNMARKED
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ahead {
    Nothing,
    Everything,
    Full,
}

const AHEAD: [Ahead; 3] = [Ahead::Nothing, Ahead::Everything, Ahead::Full];

impl Ahead {
    fn read(self, store: &HostStore, candidate: &Model) -> Outcome<usize> {
        let unread = store.unread_definitions(candidate)?;
        if self == Self::Full {
            store.earlier_markings.borrow_mut().most = 2;
        }
        if self != Self::Nothing {
            let mut more = true;
            for version in &unread {
                more = store.read_definitions_ahead(*version)?;
            }
            assert_eq!(more, unread.is_empty() || self == Self::Everything);
            let left = store.unread_definitions(candidate)?;
            assert_eq!(left, Vec::<u64>::new(), "{self:?}");
        }
        Ok(unread.len())
    }
}

fn marked_in_between(place: usize, saved: bool) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("cell.sqlite");
    let unmarked = Edition::UNMARKED;
    let marked = Edition {
        marks: [true, false, false, false],
        in_form: [true; 4],
        ..unmarked
    };
    let gone = |edition: Edition| Edition {
        boxes: Boxes::Gone,
        ..edition
    };
    let mut store = HostStore::open(&path, unmarked.model()?, StoreOptions::default())?;
    let save_and_remove = |store: &mut HostStore, time: u64| -> Outcome<()> {
        let label = BTreeMap::from([("label".to_owned(), RuntimeValue::from("one"))]);
        for (row, time) in [put_row(BOX, BOX, label), delete_row(BOX, BOX)]
            .into_iter()
            .zip(time..)
        {
            let written = store.commit(&writes_batch(SCOPE, time, vec![row]))?;
            assert!(matches!(written, CommitOutcome::Committed(_)));
        }
        Ok(())
    };
    let between = |store: &mut HostStore, at: usize| -> Outcome<()> {
        if at == place {
            marked.install(store, 20)?;
            if !saved {
                save_and_remove(store, 21)?;
            }
            gone(marked).install(store, 23)?;
        }
        Ok(())
    };
    unmarked.install(&mut store, 2)?;
    if saved {
        save_and_remove(&mut store, 3)?;
    }
    gone(unmarked).install(&mut store, 5)?;
    let candidate = unmarked.model()?;
    let unread = Ahead::Everything.read(&store, &candidate)?;
    assert_eq!(unread > 0, saved, "{place}");
    between(&mut store, 0)?;
    let live = store.read().active_definitions_version()?;
    let planned = store.check_definitions(&candidate, &unmarked.input(30)?, live);
    assert_eq!(planned.is_err(), place == 0, "{place} {saved}: {planned:?}");
    between(&mut store, 1)?;
    let installed = unmarked.install(&mut store, 30);
    assert_eq!(
        installed.is_err(),
        place < 2,
        "{place} {saved}: {installed:?}"
    );
    if let Err(refused) = installed {
        let named = format!("`{MARK}` on `{BOX}`");
        assert!(refused.to_string().contains(&named), "{refused}");
    }
    Ok(())
}

#[test]
fn a_version_installed_in_between_is_compared_too() {
    for place in 0..3 {
        for saved in [true, false] {
            assert_eq!(
                marked_in_between(place, saved).map_err(|error| error.to_string()),
                Ok(()),
                "{place} {saved}"
            );
        }
    }
}

fn returning_types_keep_markings(tc: &TestCase) -> Outcome<()> {
    let flag = || draw(tc, 0..2_u8) == 0;
    let (declared, saved_later, marked_label) = (flag(), flag(), flag());
    let by_interface = declared && flag();
    let marked = Edition {
        marks: [!by_interface, false, false, false],
        kept: by_interface,
        in_form: [true; 4],
        boxes: Boxes::Labelled,
        declared,
        marked_label,
    };
    let saved: Vec<&str> = [BOX, CRATE].into_iter().filter(|_| flag()).collect();
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("cell.sqlite");
    let unmarked = Edition::UNMARKED;
    let mut store = HostStore::open(&path, unmarked.model()?, StoreOptions::default())?;
    let label = BTreeMap::from([("label".to_owned(), RuntimeValue::from("one"))]);
    let put = |name: &&str| put_row(*name, *name, label.clone());
    let delete = |name: &&str| delete_row(*name, *name);
    unmarked.install(&mut store, 2)?;
    if !saved.is_empty() {
        let rows = saved.iter().map(put).collect();
        let written = store.commit(&writes_batch(SCOPE, 3, rows))?;
        assert!(matches!(written, CommitOutcome::Committed(_)));
    }
    marked.install(&mut store, 4)?;
    if !saved.is_empty() {
        let rows = saved.iter().map(delete).collect();
        let written = store.commit(&writes_batch(SCOPE, 5, rows))?;
        assert!(matches!(written, CommitOutcome::Committed(_)));
    }
    Edition {
        boxes: Boxes::Gone,
        ..marked
    }
    .install(&mut store, 6)?;

    let ahead = AHEAD
        .into_iter()
        .nth(usize::from(draw(tc, 0..3_u8)))
        .ok_or("no such state")?;
    let unread = ahead.read(&store, &unmarked.model()?)?;
    assert_eq!(unread > 0, !saved.is_empty(), "{ahead:?} {saved:?}");

    let named_by_the_plan: BTreeSet<DroppedMarking> = saved
        .iter()
        .filter(|_| !declared)
        .map(|name| DroppedMarking {
            object_type: (*name).to_owned(),
            property: None,
            marking: MARK.to_owned(),
        })
        .collect();
    assert_eq!(
        store.marking_changes(&unmarked.model()?)?.dropped,
        named_by_the_plan,
        "{marked:?} {saved:?}"
    );
    let refused = unmarked.install(&mut store, 7);
    if saved.is_empty() || !(declared || marked_label) {
        refused?;
        if saved_later {
            let rows = [BOX, CRATE].iter().map(put).collect();
            let written = store.commit(&writes_batch(SCOPE, 8, rows))?;
            assert!(matches!(written, CommitOutcome::Committed(_)));
        }
    } else {
        let refused = refused
            .err()
            .ok_or("came back without its marking")?
            .to_string();
        for name in [BOX, CRATE] {
            let whole = refused.contains(&format!("`{MARK}` on `{name}`"));
            let field = refused.contains(&format!("`{MARK}` on `{name}.label`"));
            let named = saved.contains(&name);
            assert_eq!(whole, named && declared, "{refused}");
            assert_eq!(field, named && !declared, "{refused}");
        }
        if declared && !by_interface {
            let undeclared = Edition {
                declared: false,
                marked_label: false,
                ..marked
            };
            let refused = undeclared.install(&mut store, 7).err();
            let refused = refused.ok_or("came back with an undeclared marking")?;
            assert!(refused.to_string().contains(MARK), "{refused}");
        }
        let bare = declared && flag();
        let returned = Edition {
            boxes: if bare { Boxes::Bare } else { Boxes::Labelled },
            ..marked
        };
        returned.install(&mut store, 7)?;
        assert_eq!(markings(store.model())?, markings(&returned.model()?)?);
    }
    drop(store);
    let told = HostStore::diagnose_store(&path, None)?
        .markings_to_state_again
        .ok_or("the history isn't proven")??;
    assert_eq!(told, BTreeSet::new(), "{marked:?} {saved:?}");
    Ok(())
}

#[test]
fn a_returning_type_is_refused_exactly_when_it_lacks_a_marking_its_records_had() {
    assert_hegel(48, |tc| {
        assert_eq!(
            returning_types_keep_markings(&tc).map_err(|error| error.to_string()),
            Ok(())
        );
    });
}

fn returned_under(root: Boxes, saved: bool, ahead: Ahead) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("cell.sqlite");
    let unmarked = Edition::UNMARKED;
    let joined = Edition {
        boxes: Boxes::Joined,
        ..unmarked
    };
    let back = Edition {
        boxes: root,
        ..unmarked
    };
    let mut store = HostStore::open(&path, unmarked.model()?, StoreOptions::default())?;
    unmarked.install(&mut store, 2)?;
    joined.install(&mut store, 3)?;
    let first = if saved { BOX } else { BAY };
    saved_in(&mut store, MAIN_WORLD, 4, &[first])?;
    unmarked.install(&mut store, 5)?;
    let layouts = store.read().installed_definition_versions()?;
    let layouts: BTreeSet<String> = layouts.into_iter().map(|found| found.ddl_hash).collect();
    assert_eq!(layouts.len(), 2);
    let last = store.read().active_definitions_version()?;
    let last = last.ok_or("no definitions")?;
    if ahead == Ahead::Full {
        store.earlier_markings.borrow_mut().most = 2;
    }
    if ahead != Ahead::Nothing {
        for version in 1..=last {
            let more = store.read_definitions_ahead(version)?;
            assert_eq!(more, ahead == Ahead::Everything);
        }
    }
    let planned = store.check_definitions(&back.model()?, &back.input(6)?, Some(last));
    let installed = back.install(&mut store, 6);
    let (planned, installed) = (
        planned.err().map(|error| error.to_string()),
        installed.err().map(|error| error.to_string()),
    );
    let refused = root == Boxes::Moved && saved;
    let text = format!(
        "cannot reintroduce object type `{TIN}` under root `{BAY}` \
         because retained versions exist under prior root `{BOX}`"
    );
    for found in [planned, installed] {
        let named = found.as_ref().is_some_and(|found| found.contains(&text));
        assert_eq!(
            found.is_some(),
            refused,
            "{root:?} {saved} {ahead:?}: {found:?}"
        );
        assert_eq!(named, refused, "{root:?} {saved} {ahead:?}: {found:?}");
    }
    Ok(())
}

#[test]
fn a_type_returns_under_another_root_only_without_records_under_the_first() {
    for root in [Boxes::Joined, Boxes::Moved] {
        for saved in [true, false] {
            for ahead in AHEAD {
                let returned = returned_under(root, saved, ahead);
                let returned = returned.map_err(|error| error.to_string());
                assert_eq!(returned, Ok(()), "{root:?} {saved} {ahead:?}");
            }
        }
    }
}

#[test]
fn held_storage_chains_are_the_ones_of_each_version() {
    assert_hegel(100, |tc| {
        let chains = [
            None,
            Some(None),
            Some(Some(vec![BOX.to_owned()])),
            Some(Some(vec![BAY.to_owned(), BOX.to_owned()])),
        ];
        let mut held = EarlierMarkings::default();
        let mut given = BTreeMap::new();
        for _ in 0..12 {
            let version = u64::from(draw(&tc, 1..9_u8));
            if given.contains_key(&version) {
                continue;
            }
            let chain = usize::from(draw(&tc, 0..4_u8));
            let chain = chains.get(chain).cloned().flatten();
            if let Some(chain) = &chain {
                held.hold_chain(version, BOX.to_owned(), chain.clone());
            }
            given.insert(version, chain);
        }
        for version in 0..10 {
            let expected = given.get(&version).cloned().flatten();
            assert_eq!(
                held.chain_in(version, BOX),
                expected.as_ref(),
                "{version} {given:?}"
            );
        }
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Damage {
    Nothing,
    NoKind,
    NumberAsKind,
    UnknownKind,
    NoVersion,
    TextAsPayload,
    UnreadableForm,
    Twice,
    CutShort,
}

const DAMAGE: [Damage; 9] = [
    Damage::Nothing,
    Damage::NoKind,
    Damage::NumberAsKind,
    Damage::UnknownKind,
    Damage::NoVersion,
    Damage::TextAsPayload,
    Damage::UnreadableForm,
    Damage::Twice,
    Damage::CutShort,
];

impl Damage {
    fn done_to(self, artifacts: &mut Vec<Json>, at: usize) -> Outcome<String> {
        let part = artifacts.get_mut(at).ok_or("no such part")?;
        let fields = part.as_object_mut().ok_or("not an object")?;
        match self {
            Self::Nothing | Self::CutShort => {}
            Self::NoKind => {
                let _kind = fields.remove("kind");
            }
            Self::NumberAsKind => fields["kind"] = json!(7),
            Self::UnknownKind => fields["kind"] = json!("other"),
            Self::NoVersion => {
                let _version = fields.remove("version");
            }
            Self::TextAsPayload => fields["payload"] = json!("text"),
            Self::UnreadableForm => fields["payload"] = json!({"objectType": 7}),
            Self::Twice => {
                let again = part.clone();
                artifacts.push(again);
            }
        }
        let mut set = serde_json::to_string(artifacts)?;
        if self == Self::CutShort {
            let _end = set.pop();
        }
        Ok(set)
    }
}

fn entities_state_the_same(tc: &TestCase) -> Outcome<()> {
    let flag = || draw(tc, 0..2_u8) == 0;
    let edition = Edition {
        marks: std::array::from_fn(|_| flag()),
        kept: flag(),
        in_form: std::array::from_fn(|_| flag()),
        boxes: if flag() {
            Boxes::Labelled
        } else {
            Boxes::Joined
        },
        declared: flag(),
        marked_label: flag(),
    };
    let mut artifacts = edition.artifacts();
    let first = artifacts.first().ok_or("no parts")?.clone();
    let markings = first.get("payload").ok_or("no payload")?.clone();
    for kind in ["action", "policy", "setting", "law"] {
        let mut other = first.clone();
        other["kind"] = json!(kind);
        other["artifactId"] = json!(format!("yard.part.{kind}"));
        other["payload"] = json!({"markings": markings["markings"], "objectType": {"name": BOX,
            "markings": [OTHER_MARK], "properties": []}});
        let at = usize::from(draw(tc, 0..5_u8)).min(artifacts.len());
        artifacts.insert(at, other);
    }
    let damage = DAMAGE
        .into_iter()
        .nth(usize::from(draw(tc, 0..9_u8)))
        .ok_or("no such damage")?;
    let at = usize::from(draw(tc, 0..9_u8));
    let entity = artifacts.get(at).ok_or("no such part")?["kind"] == "entity";
    let set = damage.done_to(&mut artifacts, at)?;
    let all = serde_json::from_str::<Vec<ArtifactEnvelope>>(&set)
        .map_err(CellError::from)
        .and_then(|artifacts| StatedMarkings::of_artifacts(&artifacts));
    let entities = StatedMarkings::of_entities(&set);
    let skipped = !entity && matches!(damage, Damage::NoVersion | Damage::TextAsPayload);
    match (all, entities) {
        (Ok(all), Ok(entities)) => assert_eq!(all, entities, "{damage:?} {set}"),
        (Err(_), Err(_)) => {}
        (Err(_), Ok(_)) => assert!(skipped, "{damage:?} {set}"),
        (Ok(_), Err(error)) => return Err(format!("{damage:?} {error} {set}").into()),
    }
    Ok(())
}

#[test]
fn entities_alone_state_the_same_markings() {
    assert_hegel(200, |tc| {
        assert_eq!(
            entities_state_the_same(&tc).map_err(|error| error.to_string()),
            Ok(())
        );
    });
}

fn returned_after(change: Option<&str>, ahead: Ahead) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("cell.sqlite");
    let unmarked = Edition::UNMARKED;
    let marked = Edition {
        marks: [true, false, false, false],
        in_form: [true; 4],
        ..unmarked
    };
    let gone = Edition {
        boxes: Boxes::Gone,
        ..marked
    };
    let mut store = HostStore::open(&path, unmarked.model()?, StoreOptions::default())?;
    unmarked.install(&mut store, 2)?;
    marked.install(&mut store, 3)?;
    let label = BTreeMap::from([("label".to_owned(), RuntimeValue::from("one"))]);
    for (row, time) in [put_row(BOX, BOX, label), delete_row(BOX, BOX)]
        .into_iter()
        .zip(4..)
    {
        let written = store.commit(&writes_batch(SCOPE, time, vec![row]))?;
        assert!(matches!(written, CommitOutcome::Committed(_)));
    }
    gone.install(&mut store, 6)?;
    let versions = store.read().installed_definition_versions()?;
    let damaged = versions.iter().rev().nth(1).ok_or("no earlier version")?;
    let candidate = marked.model()?;
    let _unread = ahead.read(&store, &candidate)?;
    if let Some(change) = change {
        let raw = rusqlite::Connection::open(&path)?;
        let changed = raw.execute(change, [i64::try_from(damaged.version)?])?;
        assert_eq!(changed, 1, "{change}");
    }
    let unread = store.unread_definitions(&candidate)?;
    assert_eq!(
        unread.contains(&damaged.version),
        change.is_some() || ahead == Ahead::Nothing,
        "{unread:?}"
    );
    let live = store.read().active_definitions_version()?;
    let found = store.marking_changes(&candidate);
    let planned = store.check_definitions(&candidate, &marked.input(7)?, live);
    if change.is_none() {
        let _found = found?;
        let _planned = planned?;
        return Ok(());
    }
    for refused in [found.err(), planned.err()] {
        assert!(
            matches!(&refused, Some(CellError::LedgerCorrupt { seq, reason })
                if *seq == damaged.commit_seq && (reason == "export journal record does not verify"
                    || reason == "the commit's text does not verify")),
            "{refused:?}"
        );
    }
    Ok(())
}

#[test]
fn a_type_returns_only_when_every_earlier_version_verifies() {
    for change in [
        None,
        Some(
            r#"UPDATE "_norn_definition_version" SET "canonical_set" =
                (SELECT "canonical_set" FROM "_norn_definition_version" WHERE "version" = ?1 - 1)
                WHERE "version" = ?1"#,
        ),
        Some(
            r#"UPDATE "_norn_commit_log" SET "body" = 'other' WHERE "commit_seq" =
                (SELECT "commit_seq" FROM "_norn_definition_version" WHERE "version" = ?1)"#,
        ),
    ] {
        for ahead in [Ahead::Nothing, Ahead::Everything] {
            let returned = returned_after(change, ahead).map_err(|error| error.to_string());
            assert_eq!(returned, Ok(()), "{change:?} {ahead:?}");
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum First {
    Whole,
    WithoutModel,
    Missing,
}

fn returned_after_the_first(first: First, ahead: Ahead) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("cell.sqlite");
    let unmarked = Edition::UNMARKED;
    let gone = Edition {
        boxes: Boxes::Gone,
        ..unmarked
    };
    let mut store = HostStore::open(&path, unmarked.model()?, StoreOptions::default())?;
    let label = BTreeMap::from([("label".to_owned(), RuntimeValue::from("one"))]);
    for (row, time) in [put_row(BOX, BOX, label), delete_row(BOX, BOX)]
        .into_iter()
        .zip(1..)
    {
        let written = store.commit(&writes_batch(SCOPE, time, vec![row]))?;
        assert!(matches!(written, CommitOutcome::Committed(_)));
    }
    gone.install(&mut store, 3)?;
    let candidate = unmarked.model()?;
    let _unread = ahead.read(&store, &candidate)?;
    let raw = rusqlite::Connection::open(&path)?;
    let changed = match first {
        First::Whole => 1,
        First::WithoutModel => {
            let mut record = store.export_record(1)?.ok_or("no first record")?;
            assert!(!record.initial_model.is_none());
            record.initial_model = ExportInitialModel::None;
            crate::commit_log::kept_entries::replace_record(&store.conn, &record)?;
            1
        }
        First::Missing => raw.execute(
            r#"DELETE FROM "_norn_commit_log" WHERE "commit_seq" = 1"#,
            [],
        )?,
    };
    assert_eq!(changed, 1);
    let live = store.read().active_definitions_version()?;
    let found = store.marking_changes(&candidate);
    let planned = store.check_definitions(&candidate, &unmarked.input(4)?, live);
    let installed = unmarked.install(&mut store, 4);
    if first == First::Whole {
        let _found = found?;
        let _planned = planned?;
        return installed;
    }
    let installed = installed.err().ok_or("installed without the first model")?;
    let installed = installed.downcast::<CellError>()?;
    let expected = if first == First::Missing {
        (0, "the commit after this one is missing")
    } else {
        (1, "first export record has no typed initial model")
    };
    for refused in [found.err(), planned.err(), Some(*installed)] {
        assert!(
            matches!(&refused, Some(CellError::LedgerCorrupt { seq, reason })
                if (*seq, reason.as_str()) == expected),
            "{refused:?}"
        );
    }
    Ok(())
}

#[test]
fn a_type_returns_only_with_the_model_of_the_first_record() {
    for first in [First::Whole, First::WithoutModel, First::Missing] {
        for ahead in [Ahead::Nothing, Ahead::Everything] {
            let returned = returned_after_the_first(first, ahead);
            let returned = returned.map_err(|error| error.to_string());
            assert_eq!(returned, Ok(()), "{first:?} {ahead:?}");
        }
    }
}

type FirstCommits = BTreeMap<String, u64>;

fn saved_in(store: &mut HostStore, world: &str, time: u64, names: &[&str]) -> Outcome<()> {
    let label = BTreeMap::from([("label".to_owned(), RuntimeValue::from("one"))]);
    let rows = names
        .iter()
        .zip(0..)
        .map(|(name, row)| put_row(*name, format!("t{time}-{row}"), label.clone()))
        .collect();
    let written = store.commit(&world_writes_batch(world, SCOPE, time, rows))?;
    assert!(matches!(written, CommitOutcome::Committed(_)));
    Ok(())
}

const SAME_KIND: &str = r#"INSERT OR IGNORE INTO "_norn_saved_kind"
        ("object_type", "lineage", "model", "scope", "fields")
    SELECT ?1, k."lineage", k."model", k."scope", k."fields" FROM "_norn_saved_row" AS r
    JOIN "_norn_saved_kind" AS k ON k."id" = r."kind" WHERE r."commit_seq" = ?2"#;
const AS_KIND: &str = r#"UPDATE "_norn_saved_row" SET "kind" = (
        SELECT n."id" FROM "_norn_saved_kind" AS k JOIN "_norn_saved_kind" AS n
            ON n."object_type" = ?1 AND n."lineage" = k."lineage" AND n."model" = k."model"
                AND n."scope" = k."scope" AND n."fields" = k."fields"
        WHERE k."id" = "_norn_saved_row"."kind")
    WHERE "commit_seq" = ?2"#;

fn searched(store: &HostStore) -> Outcome<FirstCommits> {
    let rows = store.conn.query(
        r#"SELECT k."object_type", MIN(r."commit_seq") FROM "_norn_saved_row" AS r
            JOIN "_norn_saved_kind" AS k ON k."id" = r."kind"
            JOIN "_norn_saved_root" AS o ON o."id" = r."root"
            WHERE o."name" = ?1 GROUP BY k."object_type""#,
        &[SqlValue::from(BOX)],
    )?;
    rows.into_iter()
        .map(|row| match row.as_slice() {
            [SqlValue::Text(name), SqlValue::Integer(first)] => {
                Ok((name.clone(), u64::try_from(*first)?))
            }
            other => Err(format!("{other:?}").into()),
        })
        .collect()
}

fn remembered(store: &HostStore) -> FirstCommits {
    let earlier = store.earlier_markings.borrow();
    let saved = earlier.saved.get(BOX);
    saved.map_or_else(FirstCommits::new, |saved| saved.first.clone())
}

fn looked_at_in_steps(step: usize, pause: usize) -> Outcome<usize> {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("cell.sqlite");
    let unmarked = Edition::UNMARKED;
    let joined = Edition {
        boxes: Boxes::Joined,
        ..unmarked
    };
    let mut store = HostStore::open(&path, unmarked.model()?, StoreOptions::default())?;
    unmarked.install(&mut store, 2)?;
    saved_in(&mut store, MAIN_WORLD, 3, &[BOX, BOX, BOX])?;
    saved_in(&mut store, MAIN_WORLD, 4, &[BOX, BOX])?;
    store.earlier_markings.borrow_mut().step = step;

    let candidate = joined.model()?;
    let look = |store: &HostStore, goal: Option<SavesGoal>, still: bool| -> Outcome<_> {
        let more = store.read_saves_ahead(&candidate, goal)?;
        let (known, all) = (remembered(store), searched(store)?);
        for (name, first) in &known {
            assert!(
                all.get(name).is_some_and(|all| all <= first),
                "{step} {pause}: {known:?} {all:?}"
            );
        }
        assert!(
            more.is_some() || !still || known == all,
            "{step} {pause}: {known:?} {all:?}"
        );
        Ok(more)
    };
    let mut steps = 0_usize;
    let mut goal = None;
    let mut still = true;
    while steps == 0 || goal.is_some() {
        if steps == pause {
            still = steps == 0;
            saved_in(&mut store, ELSEWHERE, 5, &[CRATE, BOX])?;
            saved_in(&mut store, MAIN_WORLD, 6, &[CRATE])?;
        }
        goal = look(&store, goal, still)?;
        steps = steps.saturating_add(1);
    }
    let _unread = store.unread_definitions(&candidate)?;
    assert_eq!(remembered(&store), searched(&store)?, "{step} {pause}");

    let stop = r#"CREATE TRIGGER stop BEFORE INSERT ON "_norn_definition_version"
        BEGIN SELECT RAISE(ABORT, 'stopped'); END"#;
    store.conn.execute(stop, &[])?;
    let stopped = joined.install(&mut store, 7).err();
    let stopped = stopped.ok_or("installed past the trigger")?.to_string();
    assert!(stopped.contains("stopped"), "{stopped}");
    store.conn.execute("DROP TRIGGER stop", &[])?;
    saved_in(&mut store, MAIN_WORLD, 8, &[CRATE, BOX])?;
    let _unread = store.unread_definitions(&candidate)?;
    assert_eq!(remembered(&store), searched(&store)?, "{step} {pause}");

    let last = store.read().head_commit_seq()?;
    crate::commit_log::kept_entries::replace(&store.conn, last, |kept| {
        kept.export = "f".repeat(64);
    })?;
    let last = i64::try_from(last)?;
    for change in [SAME_KIND, AS_KIND] {
        store
            .conn
            .execute(change, &[SqlValue::from(TIN), SqlValue::from(last)])?;
    }
    let mut goal = look(&store, None, true)?;
    while goal.is_some() {
        goal = look(&store, goal, true)?;
    }
    let first = remembered(&store).get(TIN).copied();
    assert_eq!(first, Some(u64::try_from(last)?), "{step} {pause}");
    Ok(steps)
}

#[test]
fn saved_types_read_in_steps_match_one_complete_search() {
    for step in 1..=9 {
        for pause in 0..=9 {
            let steps = looked_at_in_steps(step, pause).map_err(|error| error.to_string());
            assert!(steps.is_ok(), "{step} {pause}: {steps:?}");
        }
    }
}

fn read_while_saving(step: usize) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("cell.sqlite");
    let unmarked = Edition::UNMARKED;
    let joined = Edition {
        boxes: Boxes::Joined,
        ..unmarked
    };
    let mut store = HostStore::open(&path, unmarked.model()?, StoreOptions::default())?;
    unmarked.install(&mut store, 2)?;
    saved_in(&mut store, MAIN_WORLD, 3, &[BOX, BOX, BOX])?;
    saved_in(&mut store, ELSEWHERE, 4, &[BOX, BOX])?;
    store.earlier_markings.borrow_mut().step = step;

    let candidate = joined.model()?;
    let mut goal = store.read_saves_ahead(&candidate, None)?;
    for time in 5..15_u64 {
        let world = if time.is_multiple_of(2) {
            ELSEWHERE
        } else {
            MAIN_WORLD
        };
        saved_in(&mut store, world, time, &[CRATE, BOX, BOX])?;
        if goal.is_some() {
            goal = store.read_saves_ahead(&candidate, goal)?;
        }
    }
    assert_eq!(goal, None, "{step}");
    let _unread = store.unread_definitions(&candidate)?;
    assert_eq!(remembered(&store), searched(&store)?, "{step}");

    let last = i64::try_from(store.read().head_commit_seq()?)?;
    let raw = rusqlite::Connection::open(&path)?;
    raw.execute(SAME_KIND, rusqlite::params![TIN, last])?;
    assert_eq!(raw.execute(AS_KIND, rusqlite::params![TIN, last])?, 3);
    let _unread = store.unread_definitions(&candidate)?;
    let known = remembered(&store);
    assert_eq!(known, searched(&store)?, "{step}");
    assert_eq!(known.get(TIN).copied(), Some(u64::try_from(last)?));

    store.earlier_markings.borrow_mut().step = 1;
    saved_in(&mut store, MAIN_WORLD, 15, &[BOX, BOX])?;
    let goal = store.read_saves_ahead(&candidate, None)?;
    assert!(goal.is_some(), "{step}");
    raw.execute(SAME_KIND, rusqlite::params![BOX, last])?;
    assert_eq!(raw.execute(AS_KIND, rusqlite::params![BOX, last])?, 3);
    assert_eq!(store.read_saves_ahead(&candidate, goal)?, None, "{step}");
    let _unread = store.unread_definitions(&candidate)?;
    assert_eq!(remembered(&store), searched(&store)?, "{step}");
    Ok(())
}

#[test]
fn reading_saved_types_ahead_ends_while_saves_go_on() {
    for step in 1..=9 {
        let read = read_while_saving(step).map_err(|error| error.to_string());
        assert_eq!(read, Ok(()), "{step}");
    }
}

fn walked(store: &HostStore) -> Outcome<(usize, CopiedMarkings)> {
    let marked = Edition {
        marks: [true, false, false, false],
        ..Edition::UNMARKED
    };
    let marked = marked.model()?;
    let added = store.newly_marked(&marked, &BTreeSet::from([BOX.to_owned()]))?;
    let added = added.ok_or("nothing is newly marked")?;
    let active = store.read().active_definitions_version()?;
    let mut walk = store.flow_walk(active.ok_or("no definitions")?)?;
    let mut read = Vec::new();
    while let Some(version) = walk.next_version() {
        walk.add(version, store.earlier_set(version, false));
        read.push(version);
    }
    let answer = walk.answer(&marked, &added)?;
    store.keep_flows(walk)?;
    Ok((read.len(), answer))
}

fn flows_kept(most: Option<usize>, expected: [usize; 5]) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("cell.sqlite");
    let unmarked = Edition::UNMARKED;
    let joined = Edition {
        boxes: Boxes::Joined,
        ..unmarked
    };
    let mut store = HostStore::open(&path, unmarked.model()?, StoreOptions::default())?;
    for (edition, time) in [(unmarked, 2), (joined, 3), (unmarked, 4)] {
        edition.install(&mut store, time)?;
    }
    if let Some(most) = most {
        store.earlier_markings.borrow_mut().most_flows = most;
    }
    let (first, answer) = walked(&store)?;
    let (second, again) = walked(&store)?;
    joined.install(&mut store, 5)?;
    let (third, later) = walked(&store)?;
    let mut outside = HostStore::open(&path, joined.model()?, StoreOptions::default())?;
    let before = store.conn.external_data_version()?;
    unmarked.install(&mut outside, 6)?;
    let after = store.conn.external_data_version()?;
    assert_ne!(before, after, "{most:?}");
    let (fourth, installed) = walked(&store)?;
    let kept = || store.earlier_markings.borrow().flows.versions().len();
    assert_eq!(kept(), if most.is_some() { 0 } else { 5 });
    let raw = rusqlite::Connection::open(&path)?;
    let change = r#"UPDATE "_norn_definition_version" SET "installed_at" = "installed_at" + 1"#;
    assert_eq!(raw.execute(change, [])?, 5);
    assert_ne!(store.conn.external_data_version()?, after, "{most:?}");
    let (fifth, changed) = walked(&store)?;
    let read = [first, second, third, fourth, fifth];
    assert_eq!(read, expected, "{most:?}");
    assert_eq!(answer.unread_versions, BTreeSet::new(), "{most:?}");
    for other in [again, later, installed] {
        assert_eq!(other, answer, "{most:?}");
    }
    let unread = CopiedMarkings {
        unread_versions: (1..=5).collect(),
        ..CopiedMarkings::default()
    };
    assert_eq!(changed, unread, "{most:?}");
    assert_eq!(kept(), 0, "{most:?}");
    Ok(())
}

#[test]
fn earlier_flows_are_kept_up_to_a_limit_and_answered_in_full() -> Outcome<()> {
    flows_kept(None, [3, 0, 1, 5, 5])?;
    flows_kept(Some(1), [3, 3, 4, 5, 5])
}

#[test]
fn a_changed_commit_or_version_is_no_longer_active() -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("cell.sqlite");
    let unmarked = Edition::UNMARKED;
    let mut store = HostStore::open(&path, unmarked.model()?, StoreOptions::default())?;
    unmarked.install(&mut store, 2)?;
    let versions = store.read().installed_definition_versions()?;
    let active = versions.last().ok_or("no definitions")?;
    let (version, commit) = (active.version, active.commit_seq);
    for (at, seq) in [
        (version, commit),
        (version, commit.saturating_add(1)),
        (version.saturating_add(1), commit),
    ] {
        let told = store.check_active(at, seq);
        let same = (at, seq) == (version, commit);
        let changed = matches!(told, Err(CellError::DefinitionVersionConflict { .. }));
        assert_eq!((told.is_ok(), changed), (same, !same), "{at} {seq}");
    }
    Ok(())
}
