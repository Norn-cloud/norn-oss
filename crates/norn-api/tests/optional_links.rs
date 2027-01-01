#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::indexing_slicing,
    missing_docs,
    reason = "property checks over synthetic definitions"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use norn_cell::engine::{NativeEngine, SqlEngine as _, SqlValue};
use norn_cell::{LinkChange, MAIN_WORLD, Model, SqliteCell, StoreOptions};
use norn_ir::{ActionRoot, ArtifactEnvelope, ObjectTypeName, RuntimeObject, RuntimeValue};
use norn_kernel::action_commit::{preflight_action, v2_exec::V2Policy};
use norn_kernel::{
    ACTION_CALL_TYPE, ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial,
    ActionReadAuthzRequest, ActionReadTypeAuthzRequest, CellHost as _, DecisionTurn, FactEvent,
    FactKey, LogicalTime, Refusable as _, SeenRecords, World, commit_action,
};
use serde_json::{Value, json};

use crate::action_cell::{admitted_install, admitted_store_on};
use crate::carried_markings::Failure;
use crate::cell_fixture::{demo_scope, put_row, writes};
use crate::query_support::governed::commit_owned;

#[path = "optional_created.rs"]
mod created;
#[path = "optional_decided.rs"]
mod decided;
#[path = "optional_effects.rs"]
mod effects;
#[path = "optional_fits.rs"]
mod fits;
#[path = "optional_moves.rs"]
mod moves;
#[path = "optional_presence.rs"]
mod presence;
#[path = "optional_sources.rs"]
mod sources;

type Cell = SqliteCell<FactEvent, RuntimeObject, RuntimeObject, moves::Moving>;

const MARKING: &str = "yard.private";
const FORM: &str = "/payload/extensions/norn.v2~11.0.0";
const CASE: &str = "yard.Case";
const BAY: &str = "yard.Bay";
const SLOT: &str = "yard.Slot";
const COLD: &str = "yard.Cold";
const FROST: &str = "yard.Frost";
const PIT: &str = "yard.Pit";
const PURSE: &str = "yard.Purse";
const CODES: [i64; 3] = [41, 43, 47];
const UNPROVEN: &str = "ifc.v2.lineage_unavailable";
const UNCLEARED: &str = "ifc.v2.uncleared";
const CLASSIFIED: &str = "commit.classified_link_mutation";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Use {
    Written,
    Guarded,
    Governed,
    Created,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    Filled,
    Cold,
    ColdEmpty,
    Own(&'static str),
    OwnEmpty(&'static str),
    EmptyAt(usize),
    GoneAt(usize),
    Apart,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    Nothing,
    Record(&'static str),
    Link,
}

fn found<'a>(documents: &'a mut [Value], id: &str, place: &str) -> Result<&'a mut Value, Failure> {
    documents
        .iter_mut()
        .find(|document| document["artifactId"] == json!(id))
        .and_then(|document| document.pointer_mut(place))
        .ok_or_else(|| format!("{id} has no {place}").into())
}

fn base() -> Result<Vec<Value>, Failure> {
    Ok(serde_json::from_str(include_str!(
        "fixtures/optional_links.json"
    ))?)
}

fn documents(hops: usize, used: Use, marks: [bool; 4], sink: bool) -> Result<Vec<Value>, Failure> {
    let mut documents = base()?;
    let path = json!({"alias": "case", "hops": ["bay"], "property": "code"});
    let mut longer = path.clone();
    let links = ["bay", "slot", "next"];
    longer["hops"] = json!(&links[..hops]);
    let action = found(&mut documents, "yard.look.action", FORM)?;
    *action = serde_json::from_str(
        &action
            .to_string()
            .replace(&path.to_string(), &longer.to_string()),
    )?;
    if used != Use::Guarded {
        action["action"]["preconditions"] = json!([]);
        action["action"]["refusals"] = json!([]);
        action["refusals"] = json!([]);
    }
    if used != Use::Written {
        let all = action["action"]["writes"]
            .as_array_mut()
            .ok_or("no writes")?;
        all.truncate(1);
        all[0]["rule"]["program"]["body"] = json!({"result": 0, "lets": [
            {"id": 0, "ty": {"kind": "bool"},
             "op": {"kind": "const", "value": {"kind": "bool", "value": true}}}
        ]});
    }
    if used == Use::Created {
        let action = found(&mut documents, "yard.look.action", "/payload")?;
        action["inputSchema"]["properties"]["ids"] = json!({
            "type": "object", "additionalProperties": false, "required": ["bay", "case"],
            "properties": {"bay": {"type": "string"}, "case": {"type": "string"}}
        });
        let action = found(
            &mut documents,
            "yard.look.action",
            &format!("{FORM}/action"),
        )?;
        let slice = json!([{"key": "triggerObject", "name": "bay", "objectType": BAY}]);
        action["contract"]["bindings"] = json!([
            {"mode": "pin", "name": "bay", "objectType": BAY},
            {"mode": "produce", "name": "case", "objectType": CASE}
        ]);
        action["slice"] = slice.clone();
        let mut named = action["writes"][0].clone();
        let text = json!({"kind": "text", "maxBytes": 32});
        named["property"] = json!("label");
        named["rule"]["ruleId"] = json!("yard.look.write.case.label");
        named["rule"]["output"] = text.clone();
        named["rule"]["program"]["body"]["lets"][0] = json!({"id": 0, "ty": text,
            "op": {"kind": "const", "value": {"kind": "text", "value": "held"}}});
        let all = action["writes"].as_array_mut().ok_or("no writes")?;
        all.push(named);
        for write in all {
            write["rule"]["slice"] = slice.clone();
        }
    }
    if matches!(used, Use::Governed | Use::Created) {
        let mut read = longer;
        read["alias"] = json!("self");
        let truth = json!({"kind": "bool"});
        found(&mut documents, "yard.Case.entity", FORM)?["laws"] = json!([{
            "ruleId": "yard.case.known", "ruleVersion": "3", "params": {}, "output": truth,
            "slice": [{"key": "triggerObject", "name": "self", "objectType": CASE}],
            "program": {"params": [], "body": {"result": 4, "lets": [
                {"id": 0, "ty": truth, "op": {"kind": "exists", "path": read}},
                {"id": 1, "ty": truth, "op": {"kind": "read", "path": {"alias": "self", "property": "seen"}}},
                {"id": 2, "ty": truth, "op": {"kind": "bin", "fun": "or", "lhs": 0, "rhs": 1}},
                {"id": 3, "ty": truth,
                 "op": {"kind": "const", "value": {"kind": "bool", "value": true}}},
                {"id": 4, "ty": truth, "op": {"kind": "bin", "fun": "or", "lhs": 2, "rhs": 3}}
            ]}}
        }]);
    }
    let mut marked = Vec::new();
    for (kind, stated) in [CASE, BAY, SLOT].into_iter().zip(marks) {
        if stated {
            marked.push((kind, "/payload/objectType".to_owned()));
        }
    }
    if marks[3] {
        let last = [BAY, SLOT, SLOT][hops.saturating_sub(1)];
        marked.push((last, "/payload/objectType/properties/0".to_owned()));
    }
    if sink {
        marked.extend([1, 2].map(|at| (CASE, format!("/payload/objectType/properties/{at}"))));
    }
    for (kind, place) in marked {
        found(&mut documents, &format!("{kind}.entity"), &place)?["markings"] = json!([MARKING]);
    }
    Ok(documents)
}

fn unmarked(mut documents: Vec<Value>) -> Result<Vec<Value>, Failure> {
    for place in ["/payload/objectType", &format!("{FORM}/object")] {
        found(&mut documents, "yard.Cold.entity", place)?["markings"] = json!([]);
    }
    Ok(documents)
}

struct Asked {
    action: ActionRoot,
    creates: bool,
    moves: bool,
    policy: V2Policy,
}

impl Asked {
    fn of(documents: &[Value]) -> Result<Self, Failure> {
        let artifacts: Vec<ArtifactEnvelope> = serde_json::from_value(json!(documents))?;
        let action = artifacts
            .iter()
            .find(|artifact| artifact.artifact_id == "yard.look.action")
            .ok_or("no action")?;
        let form = action.payload.to_json_value();
        let form: Value = form.decode()?;
        let bindings = form.pointer("/extensions/norn.v2~11.0.0/action/contract/bindings");
        Ok(Self {
            moves: bindings.is_some_and(|bindings| bindings[1]["name"] == json!("from")),
            creates: bindings.is_some_and(|bindings| bindings[0]["name"] == json!("bay")),
            action: action.payload.to_json_value().decode()?,
            policy: V2Policy::from_artifacts(&artifacts)?,
        })
    }
}

type Judged = Option<&'static [&'static str]>;

struct Caller<'a> {
    policy: &'a V2Policy,
    holds: &'a [&'a str],
    cleared: bool,
    releases: bool,
    judged: Judged,
}

impl ActionAuthorizer for Caller<'_> {
    fn v2_policy(&self) -> Option<&V2Policy> {
        Some(self.policy)
    }
    fn authorize(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
    fn authorize_read(&self, _: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
    fn authorize_read_type(&self, _: &ActionReadTypeAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
    fn reveals_marking(&self, _: &str, marking: &str) -> bool {
        self.cleared && self.holds.contains(&marking)
    }
    fn opens_outcome(&self) -> bool {
        true
    }
    fn judged_fields(
        &self,
        _: Option<&ActionRoot>,
        _: &ObjectTypeName,
    ) -> Option<BTreeSet<String>> {
        self.judged.map(|named| {
            let named = named.iter().map(|field| (*field).to_owned());
            named.collect()
        })
    }
    fn declassifies_marking(&self, _: &str, marking: &str) -> bool {
        self.releases && self.holds.contains(&marking)
    }
}

type Shown = Vec<Option<BTreeSet<String>>>;

struct Yard {
    cell: Cell,
    last: Vec<FactKey>,
    asked: u64,
    ends: Vec<(End, usize)>,
    next: moves::Next,
    untouched: bool,
    stored: PathBuf,
    holds: &'static [&'static str],
    judged: Judged,
    shown_before: SeenRecords,
}

const ROUNDS: usize = 360;
const FEW: usize = 8;

fn linked(kind: &str, link: &str, source: &str, target: (&str, String)) -> LinkChange {
    LinkChange::Add {
        object_type: kind.to_owned(),
        link: link.to_owned(),
        source: source.to_owned(),
        target: target.1,
        values: BTreeMap::new(),
        target_type: Some(target.0.to_owned()),
    }
}

fn lose_targets(engine: &NativeEngine, gone: Vec<(&str, String)>) -> Result<(), Failure> {
    engine.execute_batch("PRAGMA foreign_keys = OFF")?;
    for (link, from) in gone {
        let tables = "SELECT DISTINCT link_table FROM _norn_link_version WHERE link=?1";
        for row in engine.query(tables, &[link.into()])? {
            let [SqlValue::Text(table)] = row.as_slice() else {
                return Err("no link table".into());
            };
            for (place, source, target) in [
                ("_norn_link_version", "source", "target"),
                (table.as_str(), "_source", "_target"),
            ] {
                let moved =
                    format!("UPDATE \"{place}\" SET {target}='gone' WHERE {source} LIKE ?1");
                engine.execute(&moved, &[from.clone().into()])?;
            }
        }
    }
    Ok(())
}

const fn cold(end: &End) -> bool {
    matches!(end, End::Cold | End::ColdEmpty)
}

impl Yard {
    fn on(stored: &Path, ends: &[End], held: Held) -> Result<Self, Failure> {
        let marked = base()?;
        let marked = ends.iter().any(cold).then_some(marked.as_slice());
        Self::with(stored, ends, held, (&unmarked(base()?)?, marked))
    }

    fn with(
        stored: &Path,
        ends: &[End],
        held: Held,
        (plain, marked): (&[Value], Option<&[Value]>),
    ) -> Result<Self, Failure> {
        let open = || NativeEngine::open_unsynced(stored, StoreOptions::default());
        let artifacts: Vec<ArtifactEnvelope> = serde_json::from_value(json!(plain))?;
        let next = moves::Next::default();
        let engine = moves::Moving::new(open()?, &next);
        let store = admitted_store_on(engine, plain, |model| {
            norn_api::kernel_set::prepare_action_model_for(model, &artifacts)
        });
        let mut batch = writes(demo_scope().key(), 2, Vec::new());
        let mut gone = Vec::new();
        let code = |at: usize| [("code", RuntimeValue::from(CODES[at]))];
        for purse in ["from", "to"] {
            let held = [("held", RuntimeValue::from(50_000_i64))];
            batch.writes.push(put_row(PURSE, purse, held));
        }
        for (kind, end) in ends.iter().enumerate() {
            let own = if let End::Own(shelf) | End::OwnEmpty(shelf) = end {
                Some(*shelf)
            } else {
                None
            };
            let [bay, slot, last] = ["bay", "slot", "last"].map(|name| format!("{name}{kind}"));
            let otherwise = if cold(end) { COLD } else { BAY };
            let shelf = own.unwrap_or(otherwise);
            batch.writes.push(put_row(shelf, &bay, code(0)));
            batch.writes.push(put_row(SLOT, &slot, code(1)));
            batch.writes.push(put_row(SLOT, &last, code(2)));
            if own.is_some() {
                let pit = format!("pit{kind}");
                batch.writes.push(put_row(PIT, &pit, code(2)));
                if matches!(end, End::Own(_)) {
                    batch.links.push(linked(shelf, "slot", &bay, (PIT, pit)));
                }
            } else if !matches!(end, End::EmptyAt(1) | End::ColdEmpty) {
                let to = (SLOT, slot.clone());
                batch.links.push(linked(shelf, "slot", &bay, to));
            }
            if *end != End::EmptyAt(2) {
                batch.links.push(linked(SLOT, "next", &slot, (SLOT, last)));
            }
            if let End::GoneAt(at) = end {
                let from = [format!("case{kind}-%"), bay.clone()][*at].clone();
                gone.push((["bay", "slot"][*at], from));
            }
            let apart = *end == End::Apart;
            let rounds = if apart { FEW } else { ROUNDS };
            for round in 0..rounds {
                let case = format!("case{kind}-{round}");
                batch.writes.push(put_row(
                    CASE,
                    &case,
                    [("label", "held".into()), ("seen", apart.into())],
                ));
                if !matches!(end, End::EmptyAt(0) | End::Apart) {
                    let to = (shelf, bay.clone());
                    batch.links.push(linked(CASE, "bay", &case, to));
                }
            }
        }
        let (mut store, _) = commit_owned(store, &batch)?;
        let engine = open()?;
        lose_targets(&engine, gone)?;
        if let Some(marked) = marked {
            let artifacts: Vec<ArtifactEnvelope> = serde_json::from_value(json!(marked))?;
            let prepare =
                |model: &Model| norn_api::kernel_set::prepare_action_model_for(model, &artifacts);
            let (model, input) = admitted_install(marked, prepare, 4);
            store.install_definitions(model, input, Some(1), &demo_scope().key())?;
        }
        let marks = json!([MARKING]).to_string();
        match held {
            Held::Nothing => {}
            Held::Record(kind) => {
                let ids = format!("{}%", kind.trim_start_matches("yard.").to_lowercase());
                let values = [kind.into(), ids.into(), marks.into()];
                for (sql, count) in [
                    ("INSERT OR IGNORE INTO _norn_marking_subject (world, object_type, id) SELECT world, object_type, id FROM _norn_marking_snapshot WHERE object_type=?1 AND is_current=1", 1),
                    ("INSERT INTO _norn_marking_current (world, object_type, subject, property, version, markings) SELECT s.world, s.object_type, m.subject, '', s.version, ?3 FROM _norn_marking_snapshot AS s JOIN _norn_marking_subject AS m ON m.world=s.world AND m.object_type=s.object_type AND m.id=s.id WHERE s.object_type=?1 AND s.is_current=1 AND s.id LIKE ?2", 3),
                    ("INSERT INTO _norn_marking_version (world, object_type, subject, property, version, markings) SELECT s.world, s.object_type, m.subject, '', s.version, ?3 FROM _norn_marking_snapshot AS s JOIN _norn_marking_subject AS m ON m.world=s.world AND m.object_type=s.object_type AND m.id=s.id WHERE s.object_type=?1 AND s.is_current=0 AND s.id LIKE ?2", 3),
                    ("UPDATE _norn_marking_snapshot SET nonempty_slots=nonempty_slots+1 WHERE object_type=?1 AND id LIKE ?2", 2),
                ] {
                    engine.execute(sql, &values[..count])?;
                }
            }
            Held::Link => engine.execute(
                "INSERT INTO _norn_link_markings (world, link_table, source, target, markings) SELECT world, link_table, source, target, ?1 FROM _norn_link_version WHERE link='bay'",
                &[marks.into()],
            )?,
        }
        Ok(Self {
            cell: SqliteCell::new(store, demo_scope().key(), |_| RuntimeObject::new())?,
            last: Vec::new(),
            asked: 0,
            ends: ends.iter().map(|end| (*end, 0)).collect(),
            next,
            untouched: true,
            stored: stored.to_owned(),
            holds: &effects::BOTH,
            judged: Some(&[]),
            shown_before: SeenRecords::NotGiven,
        })
    }

    fn shown(&self) -> Result<Shown, Failure> {
        let mut found = Vec::new();
        for key in &self.last {
            let version = self.cell.load(key)?.version;
            for read in [Some(&[][..]), None] {
                found.push(self.cell.fact_property_markings(key, version, read)?);
            }
        }
        Ok(found)
    }

    fn answer(&mut self, asked: &Asked, cleared: bool, end: End) -> Result<String, Failure> {
        self.told(asked, (cleared, false), end)
    }

    fn told(
        &mut self,
        asked: &Asked,
        (cleared, releases): (bool, bool),
        end: End,
    ) -> Result<String, Failure> {
        let kind = self.ends.iter().position(|(known, _)| *known == end);
        let kind = kind.ok_or("no such case")?;
        let used = &mut self.ends[kind].1;
        let mut ids = BTreeMap::from([("case", format!("case{kind}-{used}"))]);
        if asked.creates {
            ids.insert("case", format!("new{kind}-{used}"));
            ids.insert("bay", format!("bay{kind}"));
        }
        if asked.moves {
            ids.extend(["from", "to"].map(|purse| (purse, purse.to_owned())));
        }
        *used = used.saturating_add(1);
        let case = FactKey::new(CASE, ids["case"].clone());
        if let Some(code) = self.ask(asked, (cleared, releases), (&case, &ids))? {
            return Ok(code);
        }
        let values = self.cell.load(&case)?.values;
        let values = values.ok_or("the record is gone")?;
        let copied = values.get("copied");
        let copied = copied.filter(|value| !matches!(value, RuntimeValue::Null));
        Ok(format!("{:?} {copied:?}", values.get("seen")))
    }

    fn ask(
        &mut self,
        asked: &Asked,
        (cleared, releases): (bool, bool),
        (about, ids): (&FactKey, &BTreeMap<&str, String>),
    ) -> Result<Option<String>, Failure> {
        let key = format!("look-{}", self.asked);
        let recorded = FactKey::new(ACTION_CALL_TYPE, format!("yard.look/{key}"));
        self.last = vec![about.clone(), recorded];
        self.asked = self.asked.saturating_add(1);
        let RuntimeValue::Object(input) = serde_json::from_value(json!({"ids": ids, "input": {}}))?
        else {
            return Err("no input".into());
        };
        let now = LogicalTime::from_millis(self.asked.saturating_add(10_000));
        let call = ActionCall {
            action: &asked.action,
            action_artifact_id: "yard.look.action",
            action_version: "1.0.0",
            scope: BTreeMap::from([
                ("orgId".into(), "org_demo".into()),
                ("environmentId".into(), "dev".into()),
            ]),
            actor: "casey".into(),
            approved_intent: None,
            input,
            idempotency_key: key.clone(),
            object_type: None,
            turn: DecisionTurn {
                id: format!("turn-{key}"),
                now,
                world: World::Main,
                consumes: None,
            },
            trace: None,
            seen: self.shown_before.clone(),
        };
        self.cell.advance_to(now);
        let model = self.cell.owner().model().clone();
        let catalog = model.action_catalog();
        let caller = Caller {
            policy: &asked.policy,
            holds: self.holds,
            cleared,
            releases,
            judged: self.judged,
        };
        let before = self.cell.owner().read().head_commit_seq()?;
        let changes = self.next.ready();
        let prepared = preflight_action(&mut self.cell, &catalog, &call, &caller);
        let prepared = prepared.err().map(|refusal| refusal.refusal().code);
        assert_eq!(self.next.ready(), changes, "changed before the save");
        let mut saved = commit_action(&mut self.cell, &catalog, &call, &caller);
        self.untouched = self.cell.owner().read().head_commit_seq()? == before
            && self.cell.load(&self.last[1])?.values.is_none();
        if changes {
            let refusal = saved.err().ok_or("the change was not noticed")?.refusal();
            assert!(self.untouched, "a refused action was saved");
            moves::conflicted(&refusal, about);
            saved = commit_action(&mut self.cell, &catalog, &call, &caller);
        }
        let refused = saved.err().map(|refusal| refusal.refusal().code);
        if prepared != refused.clone().filter(|code| code != CLASSIFIED) {
            return Ok(Some(format!("prepared {prepared:?}, saved {refused:?}")));
        }
        Ok(refused)
    }
}

fn saved(used: Use, hops: usize, end: End) -> String {
    let filled = matches!(end, End::Filled | End::Cold);
    let code = (used == Use::Written && filled).then(|| CODES[hops.saturating_sub(1)]);
    let seen = RuntimeValue::from(used != Use::Written || filled);
    let copied = code.map(RuntimeValue::from);
    format!("{:?} {copied:?}", Some(seen))
}

fn stores<T>(
    ends: &[End],
    held: Held,
    ask: impl FnOnce(&mut Yard) -> Result<T, Failure>,
) -> Result<T, Failure> {
    let directory = tempfile::tempdir()?;
    ask(&mut Yard::on(
        &directory.path().join("yard.sqlite"),
        ends,
        held,
    )?)
}

fn every_answer_is_the_same(held: Held) -> Result<BTreeSet<String>, Failure> {
    let ends = [0, 1, 2].map(End::EmptyAt);
    let ends = [&[End::Filled], &ends[..]].concat();
    let marked = [CASE, BAY, SLOT]
        .iter()
        .position(|kind| held == Held::Record(kind));
    let marked = marked.unwrap_or(0);
    let mut told = BTreeSet::new();
    stores(&ends, held, |yard| {
        for bits in 0_u8..64 {
            let [case, bay, slot, code, sink, cleared] =
                [1, 2, 4, 8, 16, 32].map(|bit| bits & bit != 0);
            let marks = [case, bay, slot, code];
            for (used, lengths) in [
                (Use::Written, 1..3),
                (Use::Guarded, 1..3),
                (Use::Governed, 1..3),
                (Use::Created, 3..4),
            ] {
                for hops in lengths {
                    if hops == 1 && marks[2] {
                        continue;
                    }
                    let asked = Asked::of(&documents(hops, used, marks, sink)?)?;
                    let label = format!("{held:?} {used:?} {hops} {marks:?} {sink} {cleared}");
                    let filled = yard.answer(&asked, cleared, End::Filled)?;
                    let first = marked.max(usize::from(used == Use::Created));
                    let types = [bay, slot, slot];
                    let through = filled == saved(used, hops, End::Filled);
                    for at in first..hops {
                        let named = code && used != Use::Written;
                        if through && (named || types[at..hops].contains(&true)) {
                            continue;
                        }
                        let empty = yard.answer(&asked, cleared, End::EmptyAt(at))?;
                        if through {
                            assert_eq!(empty, saved(used, hops, End::EmptyAt(at)), "{label}");
                        } else {
                            assert_eq!(empty, filled, "{label}");
                        }
                    }
                    if held == Held::Nothing && marks == [false; 4] {
                        assert_eq!(filled, saved(used, hops, End::Filled), "{label}");
                    }
                    told.insert(filled);
                }
            }
        }
        Ok(())
    })?;
    Ok(told)
}

#[test]
fn an_empty_link_is_answered_like_a_filled_one() -> Result<(), Failure> {
    for held in [
        Held::Nothing,
        Held::Record(CASE),
        Held::Record(BAY),
        Held::Record(SLOT),
    ] {
        let told = every_answer_is_the_same(held)?;
        assert!(told.contains(UNCLEARED), "{told:?}");
        assert!(!told.contains(UNPROVEN), "{told:?}");
        assert!(told.iter().any(|code| code.contains(' ')), "{told:?}");
    }
    Ok(())
}

#[test]
fn only_an_optional_link_without_an_entry_counts_as_empty() -> Result<(), Failure> {
    let ends = [
        End::Filled,
        End::EmptyAt(0),
        End::EmptyAt(1),
        End::GoneAt(0),
        End::GoneAt(1),
    ];
    stores(&ends, Held::Nothing, |yard| {
        for used in [Use::Written, Use::Guarded] {
            for hops in [1, 2] {
                let plain = documents(hops, used, [false; 4], false)?;
                for at in 0..hops {
                    let kind = [CASE, BAY][at];
                    let id = format!("{kind}.entity");
                    let link = "/payload/objectType/links/0/cardinality";
                    for (member, value) in [
                        ("required", json!(true)),
                        ("to", json!("many")),
                        ("noted", json!(true)),
                    ] {
                        let mut stated = plain.clone();
                        found(&mut stated, &id, link)?[member] = value;
                        let asked = Asked::of(&stated)?;
                        let filled = yard.answer(&asked, true, End::Filled)?;
                        assert_eq!(filled, saved(used, hops, End::Filled), "{member}");
                        let empty = yard.answer(&asked, true, End::EmptyAt(at))?;
                        assert_eq!(empty, UNPROVEN, "{used:?} {hops} {at} {member}");
                    }
                    let mut unnamed = plain.clone();
                    found(&mut unnamed, &id, "/payload/objectType")?["links"] = json!([]);
                    let asked = Asked::of(&unnamed)?;
                    let filled = yard.answer(&asked, false, End::Filled)?;
                    assert_eq!(
                        filled,
                        saved(used, hops, End::Filled),
                        "{used:?} {hops} {at}"
                    );
                    let empty = yard.answer(&asked, true, End::EmptyAt(at))?;
                    assert!(empty.starts_with("ifc.v2."), "{used:?} {hops} {at} {empty}");
                    let gone = yard.answer(&Asked::of(&plain)?, true, End::GoneAt(at))?;
                    assert_eq!(gone, UNPROVEN, "{used:?} {hops} {at}");
                }
                if hops == 1 {
                    let before = yard.answer(&Asked::of(&plain)?, true, End::GoneAt(1))?;
                    assert_eq!(before, saved(used, hops, End::Filled), "{used:?}");
                }
            }
        }
        Ok(())
    })
}

#[test]
fn a_link_is_optional_only_if_every_statement_says_so() -> Result<(), Failure> {
    let ends = [End::EmptyAt(0), End::Cold, End::ColdEmpty];
    let links = "/payload/objectType/links";
    let required = "/payload/objectType/links/0/cardinality/required";
    stores(&ends, Held::Nothing, |yard| {
        for (first, second) in [(false, false), (false, true), (true, false), (true, true)] {
            let wanted = |used, hops, end| {
                if first || second {
                    UNPROVEN.to_owned()
                } else {
                    saved(used, hops, end)
                }
            };
            let mut stated = documents(1, Use::Written, [false; 4], false)?;
            let mut again = stated
                .iter()
                .find(|document| document["artifactId"] == json!("yard.Case.entity"))
                .ok_or("no type")?
                .clone();
            again["artifactId"] = json!("yard.CaseAgain.entity");
            found(&mut stated, "yard.Case.entity", links)?[0]["cardinality"]["required"] =
                json!(first);
            again["payload"]["objectType"]["links"][0]["cardinality"]["required"] = json!(second);
            stated.push(again);
            let told = yard.answer(&Asked::of(&stated)?, true, End::EmptyAt(0))?;
            let expected = wanted(Use::Written, 1, End::EmptyAt(0));
            assert_eq!(told, expected, "{first} {second}");

            let mut stated = documents(2, Use::Written, [false; 4], true)?;
            let mut own = found(&mut stated, "yard.Bay.entity", links)?.clone();
            *found(&mut stated, "yard.Bay.entity", required)? = json!(first);
            own[0]["cardinality"]["required"] = json!(second);
            found(&mut stated, "yard.Cold.entity", "/payload/objectType")?["links"] = own;
            let asked = Asked::of(&stated)?;
            let filled = yard.answer(&asked, true, End::Cold)?;
            assert_eq!(filled, saved(Use::Written, 2, End::Cold));
            let told = yard.answer(&asked, true, End::ColdEmpty)?;
            let expected = wanted(Use::Written, 2, End::ColdEmpty);
            assert_eq!(told, expected, "{first} {second}");
        }
        Ok(())
    })
}

#[test]
fn a_held_marking_follows_the_record_and_the_link() -> Result<(), Failure> {
    for (held, filled) in [
        (Held::Record(BAY), End::Filled),
        (Held::Link, End::Filled),
        (Held::Nothing, End::Cold),
    ] {
        stores(&[filled], held, |yard| {
            let asked = Asked::of(&documents(1, Use::Written, [false; 4], false)?)?;
            assert_eq!(yard.answer(&asked, false, filled)?, UNCLEARED, "{held:?}");
            Ok(())
        })?;
    }
    for (held, follows) in [(Held::Record(BAY), true), (Held::Nothing, false)] {
        stores(&[End::Filled], held, |yard| {
            let asked = Asked::of(&documents(1, Use::Governed, [false; 4], true)?)?;
            let told = yard.answer(&asked, true, End::Filled)?;
            assert_eq!(told, saved(Use::Governed, 1, End::Filled), "{held:?}");
            let call = &yard.last[1];
            let version = yard.cell.load(call)?.version;
            let read = yard.cell.owner().read();
            let marks = read
                .fact_occurrence_markings(MAIN_WORLD, ACTION_CALL_TYPE, &call.key, Some(version.0))?
                .ok_or("the call is not saved")?;
            assert_eq!(marks.contains(MARKING), follows, "{held:?}");
            assert!(follows || marks.is_empty(), "{marks:?}");
            Ok(())
        })?;
    }
    Ok(())
}
