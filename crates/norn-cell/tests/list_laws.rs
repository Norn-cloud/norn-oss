use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;

use norn_cell::test_door::TestCommit as _;
use norn_cell::{HostStore, LinkChange, SqliteCell};
use norn_ir::v2::ingress::V2_EXTENSION_SLOT;
use norn_ir::{ActionRoot, ArtifactEnvelope, ObjectTypeName, RuntimeObject, RuntimeValue};
use norn_kernel::action_commit::v2_exec::V2Policy;
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial, ActionReadAuthzRequest,
    ActionReadTypeAuthzRequest, CellCommit, CellHost as _, DecisionTurn, FactEvent, FactKey,
    FactVersion, LinkKey, LinkMutation, LinkReadExpectation, LinkReadTarget, LinkWrite,
    LogicalTime, World, commit_action,
};
use norn_testkit::finite::check_oracle;
use serde_json::{Value, from_value, json};

use super::builders::{add_link, put_row, writes_links_batch};
use super::saved_values::{documents, installing, object, stock_definition};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;
type Cell = SqliteCell<FactEvent, JsonObject, JsonObject>;

const PLACE: &str = "stock.Place";
const BIN: &str = "stock.Bin";
const CRATE: &str = "stock.Crate";
const RESTRICTED: &str = "stock.restricted";
const SCOPE: &str = "org_demo/dev";
const NOW_MS: u64 = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Held {
    note: i64,
    open: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sum {
    EqualsAll,
    OpenWithin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Total(i64),
    New(Held),
    NewPair(Held),
    Note(i64),
    Status(bool),
    Move,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Stock {
    totals: BTreeMap<&'static str, i64>,
    crates: BTreeMap<&'static str, (&'static str, Held)>,
}

const STARTS: [&[Held]; 5] = [
    &[],
    &[open(1)],
    &[open(2)],
    &[open(1), open(1)],
    &[open(1), gone(1)],
];

const STEPS: [Step; 11] = [
    Step::Total(1),
    Step::Total(2),
    Step::New(open(1)),
    Step::New(gone(1)),
    Step::NewPair(open(1)),
    Step::NewPair(gone(1)),
    Step::Note(1),
    Step::Note(2),
    Step::Status(true),
    Step::Status(false),
    Step::Move,
];

const fn open(note: i64) -> Held {
    Held { note, open: true }
}

const fn gone(note: i64) -> Held {
    Held { note, open: false }
}

const fn status(open: bool) -> &'static str {
    if open { "open" } else { "gone" }
}

impl Sum {
    fn holds(self, total: i64, crates: &[Held]) -> bool {
        let counted = crates
            .iter()
            .filter(|held| held.open || self == Self::EqualsAll);
        let sum: i64 = counted.map(|held| held.note).sum();
        match self {
            Self::EqualsAll => crates.is_empty() || sum == total,
            Self::OpenWithin => sum <= total,
        }
    }

    fn law(self, subject: &str) -> TestResult<Value> {
        let digit = json!({"kind": "int", "lo": 0, "hi": 9});
        let list = |members: Value| {
            json!({"kind": "list", "maxLen": 100,
                "elem": {"kind": "record", "members": members}})
        };
        let crates = json!({"kind": "read", "path": {"alias": "self", "property": "crates"}});
        let truth = json!({"kind": "bool"});
        let measure =
            |cmp: &str| json!({"kind": "sum-compare", "field": "note", "cmp": cmp, "rhs": 1});
        let (members, tally) = match self {
            Self::EqualsAll => (
                json!({"note": digit}),
                json!({"kind": "tally", "list": 0, "measure": measure("equal")}),
            ),
            Self::OpenWithin => (
                json!({"note": digit, "held": {"kind": "enum", "values": ["gone", "open"]}}),
                json!({"kind": "tally", "list": 0, "measure": measure("less-or-equal"),
                    "filter": {"field": "held", "cmp": "equal", "rhs": 2}}),
            ),
        };
        let expression = json!({"params": [], "body": {"result": 3, "lets": [
            {"id": 0, "ty": list(members), "op": crates},
            {"id": 1, "ty": digit,
                "op": {"kind": "read", "path": {"alias": "self", "property": "note"}}},
            {"id": 2, "ty": {"kind": "enum", "values": ["open"]},
                "op": {"kind": "const", "value": {"kind": "enum", "value": "open"}}},
            {"id": 3, "ty": truth, "op": tally}
        ]}});
        let condition = json!({"params": [], "body": {"result": 3, "lets": [
            {"id": 0, "ty": list(json!({})), "op": crates},
            {"id": 1, "ty": {"kind": "int", "lo": 0, "hi": 100},
                "op": {"kind": "un", "fun": "len", "arg": 0}},
            {"id": 2, "ty": {"kind": "int", "lo": 0, "hi": 0},
                "op": {"kind": "const", "value": {"kind": "int", "value": 0}}},
            {"id": 3, "ty": truth, "op": {"kind": "bin", "fun": "gt", "lhs": 1, "rhs": 2}}
        ]}});
        let mut document = stock_definition("stock.Bin.entity")?;
        document["artifactId"] = json!("stock.crates_add_up.law");
        document["kind"] = json!("law");
        document["payload"] = json!({
            "id": "stock.crates_add_up", "lawVersion": "0.1", "owner": "stock",
            "severity": "error", "subject": subject, "modality": {"kind": "always"},
            "condition": condition,
            "response": {"kind": "predicate", "expression": expression}
        });
        Ok(document)
    }
}

impl Stock {
    fn of(total: i64, crates: &[Held]) -> Self {
        let crates = ["c0", "c1"].into_iter().zip(crates.iter().copied());
        Self {
            totals: BTreeMap::from([("bin", total), ("other", 1)]),
            crates: crates.map(|(key, held)| (key, ("bin", held))).collect(),
        }
    }

    fn after(&self, step: Step) -> Self {
        let mut after = self.clone();
        let first = after.crates.get_mut("c0");
        match (step, first) {
            (Step::Total(total), _) => {
                after.totals.insert("bin", total);
            }
            (Step::New(held), _) => {
                after.crates.insert("n0", ("bin", held));
            }
            (Step::NewPair(held), _) => {
                after.crates.insert("n0", ("bin", held));
                after.crates.insert("n1", ("bin", held));
            }
            (Step::Note(note), Some((_, held))) => held.note = note,
            (Step::Status(open), Some((_, held))) => held.open = open,
            (Step::Move, Some((bin, _))) => *bin = "other",
            (Step::Note(_) | Step::Status(_) | Step::Move, None) => {}
        }
        after
    }

    fn list(&self, bin: &str, sum: Sum) -> BTreeMap<&'static str, (i64, Option<bool>)> {
        let held = self.crates.iter().filter(|(_, (at, _))| *at == bin);
        held.map(|(key, (_, held))| {
            let open = (sum == Sum::OpenWithin).then_some(held.open);
            (*key, (held.note, open))
        })
        .collect()
    }

    fn keeps(&self, after: &Self, sum: Sum) -> bool {
        after.totals.iter().all(|(bin, total)| {
            let same =
                self.totals.get(bin) == Some(total) && self.list(bin, sum) == after.list(bin, sum);
            let crates: Vec<Held> = after
                .crates
                .values()
                .filter(|(at, _)| at == bin)
                .map(|(_, held)| *held)
                .collect();
            same || sum.holds(*total, &crates)
        })
    }

    fn stocked(&self, definitions: &[Value]) -> TestResult<Cell> {
        let (model, install) = installing(definitions, 1)?;
        let mut store = HostStore::open_in_memory(model.clone())?;
        store.bind("scope", SCOPE)?;
        store.install_definitions(model, install, Some(0), SCOPE)?;
        let bins = self.totals.iter().map(|(key, total)| {
            let values = BTreeMap::from([("note".to_owned(), RuntimeValue::from(*total))]);
            put_row(BIN, *key, values)
        });
        let crates = self.crates.iter().map(|(key, (_, held))| {
            let values = BTreeMap::from([
                ("note".to_owned(), RuntimeValue::from(held.note)),
                ("held".to_owned(), status(held.open).into()),
            ]);
            put_row(CRATE, *key, values)
        });
        let links: Vec<LinkChange> = self
            .crates
            .iter()
            .map(|(key, (bin, _))| add_link(CRATE, "bin", *key, *bin))
            .collect();
        store.commit(&writes_links_batch(
            SCOPE,
            2,
            bins.chain(crates).collect(),
            links,
        ))?;
        let mut cell = SqliteCell::new(store, SCOPE, |_| JsonObject::new())?;
        cell.advance_to(LogicalTime::from_millis(NOW_MS));
        Ok(cell)
    }

    fn read(cell: &Cell) -> TestResult<Self> {
        let reader = cell.owner().read();
        let note = |values: &RuntimeObject| values.get("note").and_then(RuntimeValue::as_i64);
        let (mut totals, mut crates) = (BTreeMap::new(), BTreeMap::new());
        for bin in ["bin", "other"] {
            let held = reader.object("main", BIN, bin)?.ok_or("no bin")?;
            totals.insert(bin, note(&held.values).ok_or("no total")?);
        }
        for key in ["c0", "c1", "n0", "n1"] {
            let Some(held) = reader.object("main", CRATE, key)? else {
                continue;
            };
            let edges = reader.links_touching("main", CRATE, key)?;
            let edge = edges.iter().find(|edge| edge.link == "bin");
            let bin = edge.map(|edge| edge.target.as_str());
            let bin = ["bin", "other"].into_iter().find(|at| Some(*at) == bin);
            let open = held.values.get("held").and_then(RuntimeValue::as_str) == Some("open");
            let note = note(&held.values).ok_or("no note")?;
            crates.insert(key, (bin.ok_or("no link")?, Held { note, open }));
        }
        Ok(Self { totals, crates })
    }
}

fn definitions(hidden: bool) -> Vec<Value> {
    let whole = json!({"kind": "integer"});
    let marks = if hidden {
        json!([RESTRICTED])
    } else {
        json!([])
    };
    documents(vec![
        object(&json!({"name": PLACE, "properties": [{"id": "note", "type": whole}]})),
        object(&json!({"name": BIN, "extends": PLACE, "properties": []})),
        object(&json!({"name": CRATE,
            "properties": [{"id": "note", "type": whole, "markings": marks},
                {"id": "held", "type": {"kind": "text"}}],
            "links": [{"id": "bin", "target": BIN, "inverse": "crates",
                "cardinality": {"from": "many", "to": "one"}}]})),
        json!({"entityVersion": "2.0", "markings": [{"id": RESTRICTED, "label": "Restricted",
            "severity": "high", "category": "restricted", "mask": {"kind": "redacted"}}]}),
    ])
}

fn policy_of(definitions: &[Value], law: Value) -> TestResult<V2Policy> {
    let mut artifacts = definitions.to_vec();
    artifacts.push(stock_definition("stock.floor.policy")?);
    artifacts.push(law);
    let artifacts: Vec<ArtifactEnvelope> = from_value(json!(artifacts))?;
    Ok(V2Policy::from_artifacts(&artifacts)?)
}

fn saving(step: Step) -> TestResult<(Value, Value)> {
    let mut action = stock_definition("stock.pick.action")?["payload"].take();
    let form = &mut action["extensions"][V2_EXTENSION_SLOT];
    form["refusals"] = json!([]);
    form["quantityEffects"] = json!([]);
    let stated = &mut form["action"];
    stated["preconditions"] = json!([]);
    stated["refusals"] = json!([]);
    let pin = |name: &str, kind: &str| json!({"mode": "pin", "name": name, "objectType": kind});
    let make = |name: &str| json!({"mode": "produce", "name": name, "objectType": CRATE});
    let (bindings, ids, slice) = match step {
        Step::Total(_) => (json!([pin("bin", BIN)]), json!({"bin": "bin"}), BIN),
        Step::New(_) => (
            json!([pin("bin", BIN), make("n0")]),
            json!({"bin": "bin", "n0": "n0"}),
            BIN,
        ),
        Step::NewPair(_) => (
            json!([pin("bin", BIN), make("n0"), make("n1")]),
            json!({"bin": "bin", "n0": "n0", "n1": "n1"}),
            BIN,
        ),
        Step::Note(_) | Step::Status(_) => {
            (json!([pin("crate", CRATE)]), json!({"crate": "c0"}), CRATE)
        }
        Step::Move => (
            json!([pin("crate", CRATE), pin("bin", BIN)]),
            json!({"crate": "c0", "bin": "other"}),
            CRATE,
        ),
    };
    let first = if slice == BIN { "bin" } else { "crate" };
    let slice = json!([{"key": "triggerObject", "name": first, "objectType": slice}]);
    let any = stated["writes"][0].take();
    let write = |binding: &str, kind: &str, field: &str, (ty, value): (Value, Value)| {
        let mut write = any.clone();
        write["binding"] = json!(binding);
        write["objectType"] = json!(kind);
        write["property"] = json!(field);
        write["rule"]["ruleId"] = json!(format!("stock.pick.write.{binding}.{field}"));
        write["rule"]["slice"] = slice.clone();
        write["rule"]["output"] = ty.clone();
        write["rule"]["program"]["body"] = json!({"result": 0,
            "lets": [{"id": 0, "ty": ty, "op": {"kind": "const", "value": value}}]});
        write
    };
    let number = |note: i64| {
        (
            json!({"kind": "int", "lo": note, "hi": note}),
            json!({"kind": "int", "value": note}),
        )
    };
    let text = |open: bool| {
        (
            json!({"kind": "text", "maxBytes": 64}),
            json!({"kind": "text", "value": status(open)}),
        )
    };
    let both = |name: &str, held: Held| {
        [
            write(name, CRATE, "note", number(held.note)),
            write(name, CRATE, "held", text(held.open)),
        ]
    };
    let writes = match step {
        Step::Total(total) => vec![write("bin", BIN, "note", number(total))],
        Step::New(held) => both("n0", held).to_vec(),
        Step::NewPair(held) => [both("n0", held), both("n1", held)].concat(),
        Step::Note(note) => vec![write("crate", CRATE, "note", number(note))],
        Step::Status(open) => vec![write("crate", CRATE, "held", text(open))],
        Step::Move => Vec::new(),
    };
    stated["contract"]["bindings"] = bindings;
    stated["slice"] = slice;
    stated["writes"] = json!(writes);
    if step == Step::Move {
        stated["linkWrites"] = json!([{"alias": "crate", "link": "bin", "objectType": CRATE,
            "targetType": BIN, "targetBinding": "bin"}]);
    }
    let named: BTreeMap<String, Value> = from_value(ids.clone())?;
    let kinds: BTreeMap<&String, Value> = named
        .keys()
        .map(|name| (name, json!({"type": "string"})))
        .collect();
    action["inputSchema"]["properties"]["ids"] = json!({"type": "object",
        "additionalProperties": false, "properties": kinds,
        "required": named.keys().collect::<Vec<_>>()});
    Ok((action, ids))
}

struct Allow<'a>(&'a V2Policy);

impl ActionAuthorizer for Allow<'_> {
    fn v2_policy(&self) -> Option<&V2Policy> {
        Some(self.0)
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
}

fn commit(cell: &mut Cell, policy: &V2Policy, step: Step) -> TestResult<Result<(), String>> {
    let (action, ids) = saving(step)?;
    let action: ActionRoot = from_value(action)?;
    let model = cell.owner().model().clone();
    let call = ActionCall {
        action: &action,
        action_artifact_id: "stock.pick.action",
        action_version: "1.0.0",
        scope: BTreeMap::from([
            ("orgId".to_owned(), "org_demo".to_owned()),
            ("environmentId".to_owned(), "dev".to_owned()),
        ]),
        actor: "user:picker".to_owned(),
        approved_intent: None,
        input: from_value(json!({"ids": ids, "input": {"qty": 1}}))?,
        idempotency_key: "pick".to_owned(),
        object_type: None,
        trace: None,
        turn: DecisionTurn {
            id: "turn".to_owned(),
            now: LogicalTime::from_millis(NOW_MS),
            world: World::Main,
            consumes: None,
        },
        seen: norn_kernel::SeenRecords::NotGiven,
    };
    let saved = commit_action(cell, &model.action_catalog(), &call, &Allow(policy));
    Ok(saved.map(|_| ()).map_err(|refused| format!("{refused:?}")))
}

fn cases() -> impl Iterator<Item = (Sum, &'static str, i64, &'static [Held], Step)> {
    let laws = [Sum::EqualsAll, Sum::OpenWithin].into_iter();
    let laws = laws.flat_map(|sum| [BIN, PLACE].map(|subject| (sum, subject)));
    laws.flat_map(|(sum, subject)| {
        [1, 2].into_iter().flat_map(move |total| {
            STARTS.into_iter().flat_map(move |crates| {
                let steps = STEPS.into_iter().filter(move |step| {
                    !crates.is_empty()
                        || matches!(step, Step::Total(_) | Step::New(_) | Step::NewPair(_))
                });
                steps.map(move |step| (sum, subject, total, crates, step))
            })
        })
    })
}

#[test]
fn a_save_keeps_the_law_over_every_list_it_changes() -> TestResult {
    let definitions = definitions(false);
    check_oracle(cases(), |(sum, subject, total, crates, step)| {
        let policy = policy_of(&definitions, sum.law(subject)?)?;
        let before = Stock::of(total, crates);
        let after = before.after(step);
        let mut cell = before.stocked(&definitions)?;
        let saved = commit(&mut cell, &policy, step)?;
        let case = format!("{sum:?} {subject} {before:?} {step:?} {saved:?}");
        let keeps = before.keeps(&after, sum);
        assert_eq!(saved.is_ok(), keeps, "{case}");
        let expected = if keeps { after } else { before };
        assert_eq!(Stock::read(&cell)?, expected, "{case}");
        Ok(())
    })
}

#[test]
fn a_hidden_field_in_a_list_does_not_change_the_answer() -> TestResult {
    let definitions = definitions(true);
    let steps = STEPS
        .into_iter()
        .filter(|step| matches!(step, Step::Total(_) | Step::Status(_) | Step::Move));
    let sums = [Sum::EqualsAll, Sum::OpenWithin];
    let domain = steps.flat_map(|step| sums.map(|sum| (step, sum)));
    check_oracle(domain, |(step, sum)| {
        let policy = policy_of(&definitions, sum.law(BIN)?)?;
        let mut answers = BTreeSet::new();
        for note in [0, 1, 2, 9] {
            let mut cell = Stock::of(1, &[open(note)]).stocked(&definitions)?;
            answers.insert(commit(&mut cell, &policy, step)?);
        }
        assert_eq!(answers.len(), 1, "{step:?} {sum:?} {answers:?}");
        assert!(
            answers.iter().all(Result::is_err),
            "{step:?} {sum:?} {answers:?}"
        );
        Ok(())
    })
}

fn sources(cell: &Cell) -> TestResult<Vec<LinkReadTarget>> {
    let holder = ObjectTypeName(CRATE.to_owned());
    let bin = FactKey::new(BIN, "bin");
    let found = cell.read_link_sources(&bin, (&holder, "bin"), 8, 1_024)?;
    Ok(found.ok_or("the records can't be read")?)
}

#[test]
fn a_list_that_changed_after_it_was_read_stops_the_save() -> TestResult {
    let domain = (0_usize..4).flat_map(|before| (0_usize..4).map(move |after| (before, after)));
    let definitions = definitions(false);
    let keys = ["c0", "c1"];
    check_oracle(domain, |(before, after)| {
        let mut cell = Stock::of(1, &[open(1), open(1)]).stocked(&definitions)?;
        let mut set = |cell: &mut Cell, wanted: usize| -> TestResult {
            let held = sources(cell)?;
            for (at, key) in keys.into_iter().enumerate() {
                let edge = held.iter().find(|held| held.key.source.key == key);
                let mutation = match (edge.is_some(), wanted & (1 << at) != 0) {
                    (true, false) => LinkMutation::Remove,
                    (false, true) => LinkMutation::Add {
                        values: JsonObject::new(),
                    },
                    (true, true) | (false, false) => continue,
                };
                let link = LinkKey::new(FactKey::new(CRATE, key), "bin", FactKey::new(BIN, "bin"));
                let expected = match edge {
                    Some(edge) => edge.version,
                    None => cell.load_link(&link)?.version,
                };
                cell.commit(CellCommit {
                    links: vec![LinkWrite {
                        key: link,
                        expected,
                        mutation,
                    }],
                    ..CellCommit::empty()
                })
                .map_err(|refused| format!("{refused:?}"))?;
            }
            Ok(())
        };
        set(&mut cell, before)?;
        let read = sources(&cell)?;
        assert_eq!(read.len(), before.count_ones() as usize, "{before}");
        assert!(read.iter().all(|edge| edge.version != FactVersion::ABSENT));
        set(&mut cell, after)?;
        let checked = cell.commit(CellCommit {
            link_reads: vec![LinkReadExpectation {
                source: FactKey::new(BIN, "bin"),
                link: "bin".to_owned(),
                held_by: Some(ObjectTypeName(CRATE.to_owned())),
                targets: read,
            }],
            ..CellCommit::empty()
        });
        let told = checked.map(|_| ()).map_err(|refused| refused.code());
        let expected = if before == after {
            Ok(())
        } else {
            Err("commit.link_read_conflict")
        };
        assert_eq!(told, expected, "{before} {after}");
        Ok(())
    })
}
