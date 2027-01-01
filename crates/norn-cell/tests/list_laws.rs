use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;

use norn_cell::test_door::TestCommit as _;
use norn_cell::{CellError, HostStore, LinkChange, SqliteCell};
use norn_ir::quantity_ledger::QuantityRequest;
use norn_ir::v2::ingress::V2_EXTENSION_SLOT;
use norn_ir::{ActionRoot, ArtifactEnvelope, ObjectTypeName, RuntimeObject, RuntimeValue};
use norn_kernel::action_commit::v2_commit::V2Admitted;
use norn_kernel::action_commit::{ActionReferenceReads, v2_exec::V2Policy};
use norn_kernel::cell_host::{JsonObject, LinkMarkingsLookup};
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial, ActionReadAuthzRequest,
    ActionReadTypeAuthzRequest, BoundedFact, CellCommit, CellHost, CommitError, CommitReceipt,
    CreatorStampProof, DecisionTurn, DueTimer, FactEvent, FactKey, FactState, FactVersion, LinkKey,
    LinkMutation, LinkReadExpectation, LinkReadTarget, LinkState, LinkWrite, LogicalTime, Observed,
    Performed, QuantityFenceMode, TypeCatalog, World, commit_action,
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
const BOX: &str = "stock.Box";
const TRAY: &str = "stock.Tray";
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
    EqualsEven,
    OpenWithin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Total(i64),
    TotalAsPlace(i64),
    New(Held),
    NewPair(Held),
    Note(i64),
    Status(bool),
    Move,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stored {
    OnMember,
    Restated,
    OnTwoTypes,
    OnOwner,
}

impl Stored {
    fn kind(self, key: &str) -> &'static str {
        if self == Self::OnTwoTypes && key == "c1" {
            TRAY
        } else {
            CRATE
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Stock {
    totals: BTreeMap<&'static str, i64>,
    crates: BTreeMap<&'static str, (&'static str, Held)>,
}

const SUMS: [Sum; 3] = [Sum::EqualsAll, Sum::EqualsEven, Sum::OpenWithin];

const STARTS: [&[Held]; 5] = [
    &[],
    &[open(1)],
    &[open(2)],
    &[open(1), open(1)],
    &[open(1), gone(1)],
];

const STEPS: [Step; 13] = [
    Step::Total(1),
    Step::Total(2),
    Step::TotalAsPlace(1),
    Step::TotalAsPlace(2),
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
            .filter(|held| held.open || self != Self::OpenWithin);
        let sum: i64 = counted.map(|held| held.note).sum();
        match self {
            Self::EqualsAll => crates.is_empty() || sum == total,
            Self::EqualsEven => sum == total,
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
            Self::EqualsAll | Self::EqualsEven => (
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
        if self == Self::EqualsEven {
            let law = document["payload"].as_object_mut().ok_or("no law")?;
            law.remove("condition").ok_or("no condition")?;
        }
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
            (Step::Total(total) | Step::TotalAsPlace(total), _) => {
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

    fn stocked(&self, definitions: &[Value], stored: Stored) -> TestResult<Cell> {
        self.stocked_with(definitions, stored, (0, open(0)))
    }

    fn stocked_with(
        &self,
        definitions: &[Value],
        stored: Stored,
        (count, more): (usize, Held),
    ) -> TestResult<Cell> {
        let (model, install) = installing(definitions, 1)?;
        let mut store = HostStore::open_in_memory(model.clone())?;
        store.bind("scope", SCOPE)?;
        store.install_definitions(model, install, Some(0), SCOPE)?;
        let bins = self.totals.iter().map(|(key, total)| {
            let values = BTreeMap::from([("note".to_owned(), RuntimeValue::from(*total))]);
            put_row(BIN, *key, values)
        });
        let more = (0..count).map(|at| (format!("x{at}"), ("bin", more)));
        let crates = self
            .crates
            .iter()
            .map(|(key, held)| ((*key).to_owned(), *held));
        let crates: Vec<_> = crates.chain(more).collect();
        let links: Vec<LinkChange> = crates
            .iter()
            .map(|(key, (bin, _))| match stored {
                Stored::OnMember | Stored::Restated | Stored::OnTwoTypes => {
                    add_link(stored.kind(key), "bin", key, *bin)
                }
                Stored::OnOwner => add_link(PLACE, "crates", *bin, key),
            })
            .collect();
        let crates = crates.iter().map(|(key, (_, held))| {
            let values = BTreeMap::from([
                ("note".to_owned(), RuntimeValue::from(held.note)),
                ("held".to_owned(), status(held.open).into()),
            ]);
            put_row(stored.kind(key), key, values)
        });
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
            let mut found = None;
            for kind in [CRATE, TRAY] {
                let held = reader.object("main", kind, key)?;
                found = found.or_else(|| held.map(|held| (kind, held)));
            }
            let Some((kind, held)) = found else {
                continue;
            };
            let edges = reader.links_touching("main", kind, key)?;
            let bin = edges.iter().find_map(|edge| match edge.link.as_str() {
                "bin" => Some(edge.target.as_str()),
                "crates" => Some(edge.source.as_str()),
                _ => None,
            });
            let bin = ["bin", "other"].into_iter().find(|at| Some(*at) == bin);
            let open = held.values.get("held").and_then(RuntimeValue::as_str) == Some("open");
            let note = note(&held.values).ok_or("no note")?;
            crates.insert(key, (bin.ok_or("no link")?, Held { note, open }));
        }
        Ok(Self { totals, crates })
    }
}

fn definitions(hidden: bool, stored: Stored) -> Vec<Value> {
    let whole = json!({"kind": "integer"});
    let marks = if hidden {
        json!([RESTRICTED])
    } else {
        json!([])
    };
    let up = json!({"from": "many", "to": "one"});
    let plain = json!({"id": "bin", "target": BIN, "cardinality": up});
    let named = json!({"id": "bin", "target": BIN, "inverse": "crates", "cardinality": up});
    let down = json!({"id": "crates", "target": CRATE,
        "cardinality": {"from": "many", "to": "many"}});
    let trays = if stored == Stored::OnTwoTypes {
        json!([named])
    } else {
        json!([])
    };
    let (boxes, crates, places) = match stored {
        Stored::OnMember | Stored::OnTwoTypes => (json!([]), json!([named]), json!([])),
        Stored::Restated => (json!([plain]), json!([named]), json!([])),
        Stored::OnOwner => (json!([]), json!([]), json!([down])),
    };
    documents(vec![
        object(
            &json!({"name": PLACE, "properties": [{"id": "note", "type": whole}],
            "links": places}),
        ),
        object(&json!({"name": BIN, "extends": PLACE, "properties": []})),
        object(&json!({"name": BOX, "properties": [], "links": boxes})),
        object(&json!({"name": CRATE, "extends": BOX,
            "properties": [{"id": "note", "type": whole, "markings": marks},
                {"id": "held", "type": {"kind": "text"}}],
            "links": crates})),
        object(&json!({"name": TRAY,
            "properties": [{"id": "note", "type": whole}, {"id": "held", "type": {"kind": "text"}}],
            "links": trays})),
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
        Step::TotalAsPlace(_) => (json!([pin("bin", PLACE)]), json!({"bin": "bin"}), PLACE),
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
    let first = if slice == CRATE { "crate" } else { "bin" };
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
        Step::TotalAsPlace(total) => vec![write("bin", PLACE, "note", number(total))],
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
    let input = json!({"ids": ids, "input": {"qty": 1}});
    let model = cell.owner().model().clone();
    let given = (&model.action_catalog(), input);
    commit_given(cell, policy, ("pick", action), given)
}

pub(super) fn commit_given<H>(
    cell: &mut H,
    policy: &V2Policy,
    (key, action): (&str, Value),
    (catalog, input): (&TypeCatalog<'_>, Value),
) -> TestResult<Result<(), String>>
where
    H: CellHost<Event = FactEvent, Command = JsonObject, Input = JsonObject>,
{
    let action: ActionRoot = from_value(action)?;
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
        input: from_value(input)?,
        idempotency_key: key.to_owned(),
        object_type: None,
        trace: None,
        turn: DecisionTurn {
            id: format!("turn-{key}"),
            now: LogicalTime::from_millis(NOW_MS),
            world: World::Main,
            consumes: None,
        },
        seen: norn_kernel::SeenRecords::NotGiven,
    };
    let saved = commit_action(cell, catalog, &call, &Allow(policy));
    Ok(saved.map(|_| ()).map_err(|refused| format!("{refused:?}")))
}

fn cases() -> impl Iterator<Item = (Sum, &'static str, i64, &'static [Held], Step)> {
    let laws = SUMS.into_iter();
    let laws = laws.flat_map(|sum| [BIN, PLACE].map(|subject| (sum, subject)));
    laws.flat_map(|(sum, subject)| {
        [1, 2].into_iter().flat_map(move |total| {
            STARTS.into_iter().flat_map(move |crates| {
                let steps = STEPS.into_iter().filter(move |step| {
                    !crates.is_empty()
                        || !matches!(step, Step::Note(_) | Step::Status(_) | Step::Move)
                });
                steps.map(move |step| (sum, subject, total, crates, step))
            })
        })
    })
}

#[test]
fn a_save_keeps_the_law_over_every_list_it_changes() -> TestResult {
    let stored = [
        Stored::OnMember,
        Stored::Restated,
        Stored::OnTwoTypes,
        Stored::OnOwner,
    ];
    let every = stored.map(|stored| (stored, definitions(false, stored)));
    let domain = every.iter().flat_map(|(stored, definitions)| {
        let changes_lists =
            |step: Step| matches!(step, Step::New(_) | Step::NewPair(_) | Step::Move);
        cases()
            .filter(move |(.., step)| *stored != Stored::OnOwner || !changes_lists(*step))
            .map(move |case| (*stored, definitions, case))
    });
    check_oracle(domain, |(stored, definitions, case)| {
        let (sum, subject, total, crates, step) = case;
        let policy = policy_of(definitions, sum.law(subject)?)?;
        let before = Stock::of(total, crates);
        let after = before.after(step);
        let mut cell = before.stocked(definitions, stored)?;
        let saved = commit(&mut cell, &policy, step)?;
        let case = format!("{stored:?} {sum:?} {subject} {before:?} {step:?} {saved:?}");
        let named_exactly = !matches!(step, Step::TotalAsPlace(_));
        let listed = subject == BIN || stored == Stored::OnOwner;
        let keeps = named_exactly && listed && before.keeps(&after, sum);
        assert_eq!(saved.is_ok(), keeps, "{case}");
        let expected = if keeps { after } else { before };
        assert_eq!(Stock::read(&cell)?, expected, "{case}");
        Ok(())
    })
}

#[test]
fn a_hidden_field_in_a_list_does_not_change_the_answer() -> TestResult {
    let definitions = definitions(true, Stored::OnMember);
    let steps = STEPS
        .into_iter()
        .filter(|step| matches!(step, Step::Total(_) | Step::Status(_) | Step::Move));
    let domain = steps.flat_map(|step| SUMS.map(|sum| (step, sum)));
    check_oracle(domain, |(step, sum)| {
        let policy = policy_of(&definitions, sum.law(BIN)?)?;
        let mut answers = BTreeSet::new();
        let held = [0, 1, 2, 9].map(|note| vec![open(note)]);
        let empty = matches!(step, Step::Total(_)).then(Vec::new);
        for crates in held.into_iter().chain(empty) {
            let mut cell = Stock::of(1, &crates).stocked(&definitions, Stored::OnMember)?;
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

const fn keys_in(set: usize) -> usize {
    match set {
        0 => 0,
        1 | 2 => 1,
        _ => 2,
    }
}

#[test]
fn only_records_the_law_adds_up_count_towards_its_limit() -> TestResult {
    let definitions = definitions(false, Stored::OnMember);
    let domain = [98, 99, 100, 150]
        .into_iter()
        .flat_map(|count| [open(0), gone(9)].map(|more| (count, more)));
    check_oracle(domain, |(count, more)| {
        let policy = policy_of(&definitions, Sum::OpenWithin.law(BIN)?)?;
        let stock = Stock::of(2, &[open(1)]);
        let mut cell = stock.stocked_with(&definitions, Stored::OnMember, (count, more))?;
        let saved = commit(&mut cell, &policy, Step::Note(2))?;
        let fits = !more.open || count < 100;
        assert_eq!(saved.is_ok(), fits, "{count} {more:?} {saved:?}");
        Ok(())
    })
}

#[test]
fn a_list_that_changed_after_it_was_read_stops_the_save() -> TestResult {
    let domain = (0_usize..4).flat_map(|before| (0_usize..4).map(move |after| (before, after)));
    let definitions = definitions(false, Stored::OnMember);
    let keys = ["c0", "c1"];
    check_oracle(domain, |(before, after)| {
        let mut cell = Stock::of(1, &[open(1), open(1)]).stocked(&definitions, Stored::OnMember)?;
        let set = |cell: &mut Cell, wanted: usize| -> TestResult {
            let held = sources(cell)?;
            let wanted = [wanted % 2 == 1, wanted / 2 == 1];
            for (key, wanted) in keys.into_iter().zip(wanted) {
                let edge = held.iter().find(|held| held.key.source.key == key);
                let mutation = match (edge.is_some(), wanted) {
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
        assert_eq!(read.len(), keys_in(before), "{before}");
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

fn owning(definitions: &mut [Value]) -> TestResult {
    let link = |id: &str, target: &str, from: &str, to: &str| {
        json!({"id": id, "target": target,
            "cardinality": {"from": from, "to": to, "required": to == "one"}})
    };
    let bin = &mut definitions.get_mut(1).ok_or("no bin")?["payload"]["objectType"];
    bin["links"] = json!([link("crates", CRATE, "one", "many")]);
    bin["ownedCollections"] = json!([{"id": "crates", "childType": CRATE,
        "rowIdProperty": "row_id", "orderingKey": "position",
        "cascadeOnParentDelete": true, "maxRows": 3}]);
    let row = &mut definitions.get_mut(3).ok_or("no crate")?["payload"]["objectType"];
    row["links"] = json!([link("bin", BIN, "many", "one")]);
    row["properties"] = json!([
        {"id": "note", "type": {"kind": "integer"}},
        {"id": "row_id", "type": {"kind": "text"}},
        {"id": "position", "type": {"kind": "integer"}}
    ]);
    Ok(())
}

#[test]
fn rows_a_record_owns_are_added_up_after_they_are_replaced() -> TestResult {
    let mut definitions = definitions(false, Stored::OnMember);
    owning(&mut definitions)?;
    let lists: [&[i64]; 6] = [&[], &[1], &[2], &[1, 1], &[1, 2], &[0, 0, 2]];
    let sums = [Sum::EqualsAll, Sum::EqualsEven].into_iter();
    let domain = sums.flat_map(|sum| {
        [(false, 1), (false, 2), (true, 1), (true, 2)]
            .into_iter()
            .flat_map(move |(held, total)| lists.map(move |notes| (sum, held, total, notes)))
    });
    check_oracle(domain, |(sum, held, total, notes)| {
        let policy = policy_of(&definitions, sum.law(BIN)?)?;
        let mut cell = Stock::of(1, &[]).stocked(&definitions, Stored::OnMember)?;
        if held {
            let first = save_rows(&mut cell, &policy, ("first", 1), &[1])?;
            assert_eq!(first, Ok(()), "{sum:?} {total} {notes:?}");
        }
        let saved = save_rows(&mut cell, &policy, ("then", total), notes)?;
        let untouched = !held && total == 1 && notes.is_empty();
        let kept: Vec<Held> = notes.iter().copied().map(open).collect();
        let keeps = untouched || sum.holds(total, &kept);
        let case = format!("{sum:?} {held} {total} {notes:?} {saved:?}");
        assert_eq!(saved.is_ok(), keeps, "{case}");
        Ok(())
    })
}

fn save_rows(
    cell: &mut Cell,
    policy: &V2Policy,
    (key, total): (&str, i64),
    notes: &[i64],
) -> TestResult<Result<(), String>> {
    let (mut action, ids) = saving(Step::Total(total))?;
    let stated = &mut action["extensions"][V2_EXTENSION_SLOT]["action"];
    stated["inputSchema"]["crates"] = json!({"kind": "list", "maxLen": 3,
        "elem": {"kind": "record", "members": {"note": {"kind": "int", "lo": 0, "hi": 9}}}});
    stated["ownedRows"] = json!([{"binding": "bin", "collection": "crates",
        "parentLink": "bin", "childType": CRATE, "input": "crates"}]);
    let crates: Vec<Value> = notes.iter().map(|note| json!({"note": note})).collect();
    let input = json!({"ids": ids, "input": {"qty": 1, "crates": crates}});
    let model = cell.owner().model().clone();
    let given = (&model.action_catalog(), input);
    commit_given(cell, policy, (key, action), given)
}

pub(super) struct Raced {
    pub(super) cell: Cell,
    pub(super) before_commit: Vec<LinkWrite>,
    pub(super) marked: Option<(&'static str, &'static str)>,
}

type Commit = CellCommit<FactEvent, JsonObject, JsonObject>;
type Quantity<'a> = Option<(&'a QuantityRequest, &'a str, QuantityFenceMode)>;

impl Raced {
    fn others_save(&mut self) -> Result<(), CommitError<CellError>> {
        let links = std::mem::take(&mut self.before_commit);
        if links.is_empty() {
            return Ok(());
        }
        let commit = CellCommit {
            links,
            ..CellCommit::empty()
        };
        self.cell.commit(commit).map(|_| ())
    }
}

impl CellHost for Raced {
    type Event = FactEvent;
    type Command = JsonObject;
    type Input = JsonObject;
    type Error = CellError;

    fn load(&self, key: &FactKey) -> Result<FactState, CellError> {
        self.cell.load(key)
    }

    fn load_reference(&self, key: &FactKey, max: u64) -> Result<Option<BoundedFact>, CellError> {
        self.cell.load_reference(key, max)
    }

    fn load_link(&self, key: &LinkKey) -> Result<LinkState, CellError> {
        self.cell.load_link(key)
    }

    fn read_link_targets(
        &self,
        source: &FactKey,
        link: &str,
        max_targets: usize,
        max_key_bytes: u64,
    ) -> Result<Option<Vec<LinkReadTarget>>, CellError> {
        self.cell
            .read_link_targets(source, link, max_targets, max_key_bytes)
    }

    fn read_link_sources(
        &self,
        target: &FactKey,
        held: (&ObjectTypeName, &str),
        max_sources: usize,
        max_key_bytes: u64,
    ) -> Result<Option<Vec<LinkReadTarget>>, CellError> {
        self.cell
            .read_link_sources(target, held, max_sources, max_key_bytes)
    }

    fn fact_property_markings(
        &self,
        key: &FactKey,
        version: FactVersion,
        properties: Option<&[&str]>,
    ) -> Result<Option<BTreeSet<String>>, CellError> {
        let held = self.cell.fact_property_markings(key, version, properties)?;
        let marked = self.marked.is_some_and(|(record, field)| {
            let asked = properties.is_none_or(|asked| asked.contains(&field));
            record == key.key && (field.is_empty() || asked)
        });
        let added = marked.then(|| RESTRICTED.to_owned());
        Ok(held.map(|held| held.into_iter().chain(added).collect()))
    }

    fn link_markings(&self, key: &LinkKey) -> Result<LinkMarkingsLookup, CellError> {
        self.cell.link_markings(key)
    }

    fn stores_link_markings(&self, key: &LinkKey) -> Result<bool, CellError> {
        self.cell.stores_link_markings(key)
    }

    fn supports_v2_commit(&self) -> bool {
        self.cell.supports_v2_commit()
    }

    fn commit(&mut self, commit: Commit) -> Result<CommitReceipt, CommitError<CellError>> {
        self.others_save()?;
        self.cell.commit(commit)
    }

    fn commit_v2(
        &mut self,
        commit: Commit,
        admitted: &V2Admitted,
        stamp: Option<CreatorStampProof>,
        references: Option<ActionReferenceReads>,
        quantity: Quantity<'_>,
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        self.others_save()?;
        self.cell
            .commit_v2(commit, admitted, stamp, references, quantity)
    }

    fn perform(&mut self) -> Result<Option<Performed<JsonObject>>, CellError> {
        self.cell.perform()
    }

    fn observe(&mut self) -> Result<Option<Observed<JsonObject>>, CellError> {
        self.cell.observe()
    }

    fn clock(&mut self) -> Result<Option<DueTimer<JsonObject>>, CellError> {
        self.cell.clock()
    }

    fn publish(&mut self, receipt: &CommitReceipt) -> Result<(), CellError> {
        self.cell.publish(receipt)
    }
}

#[test]
fn a_crate_that_arrives_before_the_save_ends_stops_it() -> TestResult {
    let definitions = definitions(false, Stored::OnMember);
    let domain = [(false, false), (true, false), (true, true)];
    check_oracle(domain, |(leaves, arrives)| {
        let policy = policy_of(&definitions, Sum::EqualsAll.law(BIN)?)?;
        let mut stock = Stock::of(2, &[open(1), open(1)]);
        stock.crates.insert("c1", ("other", open(1)));
        let cell = stock.stocked(&definitions, Stored::OnMember)?;
        let link =
            |bin: &str| LinkKey::new(FactKey::new(CRATE, "c1"), "bin", FactKey::new(BIN, bin));
        let mut before_commit = Vec::new();
        if leaves {
            before_commit.push(LinkWrite {
                expected: cell.load_link(&link("other"))?.version,
                key: link("other"),
                mutation: LinkMutation::Remove,
            });
        }
        if arrives {
            before_commit.push(LinkWrite {
                expected: cell.load_link(&link("bin"))?.version,
                key: link("bin"),
                mutation: LinkMutation::Add {
                    values: JsonObject::new(),
                },
            });
        }
        let model = cell.owner().model().clone();
        let mut raced = Raced {
            cell,
            before_commit,
            marked: None,
        };
        let (action, ids) = saving(Step::Total(1))?;
        let input = json!({"ids": ids, "input": {"qty": 1}});
        let given = (&model.action_catalog(), input);
        let saved = commit_given(&mut raced, &policy, ("pick", action), given)?;
        assert_eq!(saved.is_ok(), !arrives, "{leaves} {arrives} {saved:?}");
        if let Err(refused) = saved {
            assert!(refused.contains("link_read_conflict"), "{refused}");
        }
        Ok(())
    })
}

#[test]
fn a_marking_on_one_record_counts_when_the_law_reads_it() -> TestResult {
    let definitions = definitions(false, Stored::OnMember);
    let marks = ["c0", "c1"].into_iter();
    let marks = marks.flat_map(|record| ["", "note", "held"].map(|field| (record, field)));
    let domain = marks.flat_map(|marked| SUMS.map(|sum| (marked, sum)));
    check_oracle(domain, |((record, field), sum)| {
        let policy = policy_of(&definitions, sum.law(BIN)?)?;
        let read = record == "c0" && (field != "held" || sum == Sum::OpenWithin);
        let mut answers = BTreeSet::new();
        for note in [1, 2] {
            let mut stock = Stock::of(2, &[open(note), open(1)]);
            stock.crates.insert("c1", ("other", open(1)));
            let cell = stock.stocked(&definitions, Stored::OnMember)?;
            let model = cell.owner().model().clone();
            let mut marked = Raced {
                cell,
                before_commit: Vec::new(),
                marked: Some((record, field)),
            };
            let (action, ids) = saving(Step::Total(1))?;
            let input = json!({"ids": ids, "input": {"qty": 1}});
            let given = (&model.action_catalog(), input);
            let saved = commit_given(&mut marked, &policy, ("pick", action), given)?;
            let keeps = !read && note == 1;
            let case = format!("{record} {field} {sum:?} {note} {saved:?}");
            assert_eq!(saved.is_ok(), keeps, "{case}");
            answers.insert(saved);
        }
        let told = if read { 1 } else { 2 };
        assert_eq!(answers.len(), told, "{record} {field} {sum:?} {answers:?}");
        Ok(())
    })
}

#[test]
fn a_hidden_value_that_a_save_writes_again_does_not_change_the_answer() -> TestResult {
    let definitions = definitions(false, Stored::OnMember);
    let steps = [
        (Step::Total(1), "bin", [(1, 1), (2, 1)]),
        (Step::Note(1), "c0", [(1, 1), (1, 2)]),
    ];
    let domain = steps
        .into_iter()
        .flat_map(|step| SUMS.map(|sum| (step, sum)));
    check_oracle(domain, |((step, record, stored), sum)| {
        let policy = policy_of(&definitions, sum.law(BIN)?)?;
        let mut answers = BTreeSet::new();
        for (total, note) in stored {
            let cell = Stock::of(total, &[open(note)]).stocked(&definitions, Stored::OnMember)?;
            let model = cell.owner().model().clone();
            let mut marked = Raced {
                cell,
                before_commit: Vec::new(),
                marked: Some((record, "note")),
            };
            let (action, ids) = saving(step)?;
            let input = json!({"ids": ids, "input": {"qty": 1}});
            let given = (&model.action_catalog(), input);
            answers.insert(commit_given(&mut marked, &policy, ("pick", action), given)?);
        }
        assert_eq!(answers.len(), 1, "{step:?} {sum:?} {answers:?}");
        let refused = answers.iter().all(Result::is_err);
        assert!(refused, "{step:?} {sum:?} {answers:?}");
        Ok(())
    })
}

#[test]
fn a_confidential_save_to_an_added_up_list_changes_nothing() -> TestResult {
    let mut definitions = definitions(true, Stored::OnMember);
    let place = definitions.first_mut().ok_or("no place")?;
    let total = place.pointer_mut("/payload/objectType/properties/0");
    total.ok_or("no total")?["markings"] = json!([RESTRICTED]);
    let lists: [&[Held]; 4] = [&[], &[open(1)], &[open(2)], &[gone(2)]];
    check_oracle(SUMS, |sum| {
        let policy = policy_of(&definitions, sum.law(BIN)?)?;
        let mut answers = BTreeSet::new();
        for crates in lists {
            let before = Stock::of(3, crates);
            let mut cell = before.stocked(&definitions, Stored::OnMember)?;
            let (mut action, ids) = saving(Step::Total(1))?;
            let stated = &mut action["extensions"][V2_EXTENSION_SLOT]["action"];
            stated["confidentialOutcome"] = json!([RESTRICTED]);
            let input = json!({"ids": ids, "input": {"qty": 1}});
            let model = cell.owner().model().clone();
            let given = (&model.action_catalog(), input);
            answers.insert(commit_given(&mut cell, &policy, ("pick", action), given)?);
            assert_eq!(Stock::read(&cell)?, before, "{sum:?} {crates:?}");
        }
        assert_eq!(answers.len(), 1, "{sum:?} {answers:?}");
        Ok(())
    })
}

#[test]
fn definitions_with_a_law_that_no_save_would_apply_are_not_installed() -> TestResult {
    let places = [BIN, PLACE, CRATE].into_iter();
    let domain = places.flat_map(|subject| SUMS.map(|sum| (subject, sum)));
    check_oracle(domain, |(subject, sum)| {
        let mut definitions = definitions(false, Stored::OnMember);
        definitions.push(sum.law(subject)?);
        let (model, install) = installing(&definitions, 1)?;
        let artifacts: Vec<ArtifactEnvelope> = from_value(json!(definitions))?;
        let model = model.with_governing_laws(&artifacts)?;
        let mut store = HostStore::open_in_memory(model.clone())?;
        store.bind("scope", SCOPE)?;
        let installed = store.install_definitions(model, install, Some(0), SCOPE);
        let refused = match installed {
            Ok(_) => false,
            Err(CellError::LawsNotApplied { laws }) => {
                assert_eq!(laws.len(), 1, "{subject} {sum:?} {laws:?}");
                true
            }
            Err(other) => return Err(format!("{subject} {sum:?} {other:?}").into()),
        };
        assert_eq!(refused, subject != BIN, "{subject} {sum:?}");
        Ok(())
    })
}
