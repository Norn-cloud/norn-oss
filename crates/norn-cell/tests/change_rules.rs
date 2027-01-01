use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;

use norn_cell::engine::NativeEngine;
use norn_cell::test_door::TestCommit as _;
use norn_cell::{
    HostStore, LinkChange, Model, RestoreSights, SqliteCell, StoreOptions, WithoutSights,
};
use norn_ir::v2::ingress::V2_EXTENSION_SLOT;
use norn_ir::{ActionRoot, ArtifactEnvelope, RuntimeObject, RuntimeValue};
use norn_kernel::action_commit::{preflight_action, v2_exec::V2Policy};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial, ActionReadAuthzRequest,
    ActionReadTypeAuthzRequest, CellCommit, CellHost as _, DecisionTurn, FactEvent, FactKey,
    FactMutation, FactVersion, FactWrite, LinkKey, LinkMutation, LinkWrite, LogicalTime,
    Refusable as _, World, commit_action,
};
use norn_testkit::finite::check_oracle;
use serde_json::{Value, from_value, json};

use super::builders::{add_link, put_row, writes_links_batch};
use super::saved_values::{documents, installing, object, stock_definition};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;
type Cell = SqliteCell<FactEvent, JsonObject, JsonObject>;

const BIN: &str = "stock.Bin";
const CRATE: &str = "stock.Crate";
const PARENT: &str = "stock.Ruled";
const STATED: &str = "stock.HasPhase";
const PHASE: &str = "stock.phase";
const RESTRICTED: &str = "stock.restricted";
const SCOPE: &str = "org_demo/dev";
const NOW_MS: u64 = 10_000;
const PHASES: [&str; 3] = ["open", "closed", "voided"];
const MOVES: [(&str, &str, &str); 2] = [("close", "open", "closed"), ("void", "closed", "voided")];
const HELD: [&str; 2] = ["first", "second"];

const APPEND_ONLY: &str = "commit.immutable_object";
const FROZEN: &str = "lifecycle.validation.immutable_state_write";
const CREATE_ONLY: &str = "commit.create_only_field";
const TRANSITION: &str = "lifecycle.transition";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rule {
    Open,
    AppendOnly,
    CreateOnly,
    Frozen,
}

const RULES: [Rule; 4] = [Rule::Open, Rule::AppendOnly, Rule::CreateOnly, Rule::Frozen];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Declared {
    Own,
    SharedStates,
    Inherited,
    Redeclared,
    Interface,
}

const DECLARED: [Declared; 5] = [
    Declared::Own,
    Declared::SharedStates,
    Declared::Inherited,
    Declared::Redeclared,
    Declared::Interface,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Row {
    note: i64,
    held: &'static str,
    phase: &'static str,
}

#[derive(Clone, Copy, Debug)]
struct Named {
    note: Option<i64>,
    held: Option<&'static str>,
    phase: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, Default)]
struct Marked {
    note: bool,
    held: bool,
    phase: bool,
}

struct Allow<'a> {
    policy: &'a V2Policy,
    cleared: bool,
}

impl ActionAuthorizer for Allow<'_> {
    fn v2_policy(&self) -> Option<&V2Policy> {
        Some(self.policy)
    }

    fn reveals_marking(&self, _: &str, _: &str) -> bool {
        self.cleared
    }

    fn opens_outcome(&self) -> bool {
        self.cleared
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

impl Row {
    fn all() -> impl Iterator<Item = Self> {
        PHASES.into_iter().flat_map(|phase| {
            HELD.into_iter()
                .flat_map(move |held| [1, 2].map(|note| Self { note, held, phase }))
        })
    }

    fn values(self) -> RuntimeObject {
        BTreeMap::from([
            ("note".to_owned(), RuntimeValue::from(self.note)),
            ("held".to_owned(), self.held.into()),
            ("phase".to_owned(), self.phase.into()),
        ])
    }

    fn with(self, named: Named) -> Self {
        Self {
            note: named.note.unwrap_or(self.note),
            held: named.held.unwrap_or(self.held),
            phase: named.phase.unwrap_or(self.phase),
        }
    }
}

impl Named {
    fn all() -> impl Iterator<Item = Self> {
        let notes = [None, Some(1), Some(2)];
        let phases = [None, Some("open"), Some("closed"), Some("voided")];
        let each = notes.into_iter().flat_map(move |note| {
            [None, Some("first")].into_iter().flat_map(move |held| {
                phases
                    .into_iter()
                    .map(move |phase| Self { note, held, phase })
            })
        });
        each.filter(|named| named.note.is_some() || named.held.is_some() || named.phase.is_some())
    }

    const fn only_note(note: i64) -> Self {
        Self {
            note: Some(note),
            held: None,
            phase: None,
        }
    }
}

fn declares(from: &str, to: &str) -> bool {
    MOVES.iter().any(|(_, a, b)| *a == from && *b == to)
}

fn broken_by_change(rule: Rule, before: Row, after: Option<Row>) -> BTreeSet<&'static str> {
    let mut broken = BTreeSet::new();
    let plain = after.is_none_or(|after| (after.note, after.held) != (before.note, before.held));
    let moved = after.is_some_and(|after| after.phase != before.phase);
    let illegal = after.is_some_and(|after| !declares(before.phase, after.phase));
    match rule {
        Rule::AppendOnly if plain || moved => {
            broken.insert(APPEND_ONLY);
        }
        Rule::CreateOnly if after.is_some_and(|after| after.held != before.held) => {
            broken.insert(CREATE_ONLY);
        }
        Rule::Frozen if before.phase == "closed" && (plain || moved && illegal) => {
            broken.insert(FROZEN);
        }
        Rule::Open | Rule::AppendOnly | Rule::CreateOnly | Rule::Frozen => {}
    }
    broken
}

fn broken_by_naming(rule: Rule, before: Row, named: Named) -> BTreeSet<&'static str> {
    let mut broken = BTreeSet::new();
    let plain = named.note.is_some() || named.held.is_some();
    if rule == Rule::AppendOnly {
        broken.insert(APPEND_ONLY);
    }
    if rule == Rule::CreateOnly && named.held.is_some() {
        broken.insert(CREATE_ONLY);
    }
    if rule == Rule::Frozen && before.phase == "closed" && plain {
        broken.insert(FROZEN);
    }
    if let Some(to) = named.phase
        && to != before.phase
        && !declares(before.phase, to)
    {
        broken.insert(TRANSITION);
    }
    broken
}

fn ruled(
    name: &str,
    (rule, declared): (Rule, Declared),
    marked: Marked,
    extra: &[Value],
) -> Vec<Value> {
    let states = json!({"kind": "enum",
        "values": PHASES.map(|phase| json!({"value": phase}))});
    let shared = declared == Declared::SharedStates;
    let phase_type = if shared {
        json!({"kind": "ref", "name": PHASE})
    } else {
        states.clone()
    };
    let labels = |on: bool| if on { json!([RESTRICTED]) } else { json!([]) };
    let mut held = json!({"id": "held", "type": {"kind": "text"}, "markings": labels(marked.held)});
    let narrower = held.clone();
    if rule == Rule::CreateOnly {
        held["immutableAfterCreate"] = json!(true);
    }
    let mut fields = vec![
        json!({"id": "note", "type": {"kind": "integer"}, "markings": labels(marked.note)}),
        held,
        json!({"id": "phase", "type": phase_type, "markings": labels(marked.phase)}),
    ];
    fields.extend(extra.iter().cloned());
    let mut lifecycle = json!({"property": "phase", "initial": ["open"], "terminal": ["voided"],
        "transitions": MOVES.map(|(id, from, to)| json!({"id": id, "from": [from], "to": to}))});
    if rule == Rule::Frozen {
        lifecycle["immutable"] = json!(["closed"]);
    }
    let declaring = |name: &str| {
        let mut declaring = json!({"name": name, "properties": fields, "lifecycles": [lifecycle]});
        if rule == Rule::AppendOnly {
            declaring["immutable"] = json!(true);
        }
        object(&declaring)
    };
    let inheriting = |own: &Value| {
        vec![
            declaring(PARENT),
            object(&json!({"name": name, "extends": PARENT, "properties": own})),
        ]
    };
    let implementing = || {
        let mut own = declaring(name);
        own["objectType"]["lifecycles"] = json!([]);
        own["objectType"]["implements"] = json!([STATED]);
        let stated = json!({"entityVersion": "2.0", "interface": {"name": STATED,
            "properties": [{"id": "phase", "type": states}], "lifecycles": [lifecycle]}});
        vec![own, stated]
    };
    let mut entities = match declared {
        Declared::Own | Declared::SharedStates => vec![declaring(name)],
        Declared::Interface => implementing(),
        Declared::Inherited => inheriting(&json!([])),
        Declared::Redeclared => inheriting(&json!([narrower])),
    };
    if shared {
        entities.push(json!({"entityVersion": "2.0",
            "propertyTypes": [{"name": PHASE, "type": states}]}));
    }
    entities
}

fn with_markings(mut entities: Vec<Value>) -> Vec<Value> {
    entities.push(
        json!({"entityVersion": "2.0", "markings": [{"id": RESTRICTED, "label": "Restricted",
        "severity": "high", "category": "restricted", "mask": {"kind": "redacted"}}]}),
    );
    documents(entities)
}

fn stocked(
    definitions: &[Value],
    rows: &[(String, String, RuntimeObject)],
    links: Vec<LinkChange>,
) -> TestResult<Cell> {
    let (model, install) = installing(definitions, 1)?;
    let mut store = HostStore::open_in_memory(model.clone())?;
    store.bind("scope", SCOPE)?;
    store.install_definitions(model, install, Some(0), SCOPE)?;
    let writes = rows
        .iter()
        .map(|(object_type, key, values)| put_row(object_type, key, values.clone()))
        .collect();
    store.commit(&writes_links_batch(SCOPE, 2, writes, links))?;
    let mut cell = SqliteCell::new(store, SCOPE, |_| JsonObject::new())?;
    cell.advance_to(LogicalTime::from_millis(NOW_MS));
    Ok(cell)
}

fn kept(
    cell: &Cell,
    object_type: &str,
    key: &str,
    fields: &[&str],
) -> TestResult<Option<RuntimeObject>> {
    let record = cell.owner().read().object("main", object_type, key)?;
    Ok(record.map(|record| {
        let values = record.values.into_iter();
        values
            .filter(|(field, value)| fields.contains(&field.as_str()) && !value.is_null())
            .collect()
    }))
}

const FIELDS: [&str; 3] = ["note", "held", "phase"];

fn change(
    cell: &mut Cell,
    (object_type, key): (&str, &str),
    after: Option<RuntimeObject>,
) -> TestResult<Result<(), &'static str>> {
    let key = FactKey::new(object_type, key);
    let expected = cell.load(&key)?.version;
    let mutation = after.map_or(FactMutation::Delete, |values| FactMutation::Put { values });
    let saved = cell.commit(CellCommit {
        writes: vec![FactWrite {
            key,
            expected,
            mutation,
        }],
        ..CellCommit::empty()
    });
    Ok(saved.map(|_| ()).map_err(|error| error.code()))
}

fn rules_and_places() -> impl Iterator<Item = (Rule, Declared)> {
    RULES
        .into_iter()
        .flat_map(|rule| DECLARED.map(|declared| (rule, declared)))
}

#[test]
fn a_saved_record_changes_only_as_its_type_allows() -> TestResult {
    check_oracle(rules_and_places(), |(rule, declared)| {
        let definitions = with_markings(ruled(BIN, (rule, declared), Marked::default(), &[]));
        let before = Row::all().filter(|row| row.note == 1 && row.held == "first");
        let cases: Vec<(String, Row, Option<Row>)> = before
            .flat_map(|before| {
                Row::all()
                    .map(Some)
                    .chain([None])
                    .map(move |after| (before, after))
            })
            .enumerate()
            .map(|(at, (before, after))| (format!("bin-{at}"), before, after))
            .collect();
        let rows: Vec<_> = cases
            .iter()
            .map(|(key, before, _)| (BIN.to_owned(), key.clone(), before.values()))
            .collect();
        let mut cell = stocked(&definitions, &rows, Vec::new())?;
        for (key, before, after) in cases {
            let case = format!("{rule:?} {declared:?} {before:?} {after:?}");
            let broken = broken_by_change(rule, before, after);
            let told = change(&mut cell, (BIN, &key), after.map(Row::values))?;
            match told {
                Ok(()) => assert!(broken.is_empty(), "{case}"),
                Err(code) => assert!(broken.contains(code), "{case} {code}"),
            }
            let expected = if told.is_ok() { after } else { Some(before) };
            assert_eq!(
                kept(&cell, BIN, &key, &FIELDS)?,
                expected.map(Row::values),
                "{case}"
            );
        }
        Ok(())
    })
}

fn saving(named: Named, confidential: bool) -> TestResult<Value> {
    let mut action = stock_definition("stock.pick.action")?["payload"].take();
    let form = &mut action["extensions"][V2_EXTENSION_SLOT];
    form["refusals"] = json!([]);
    form["quantityEffects"] = json!([]);
    let stated = &mut form["action"];
    stated["preconditions"] = json!([]);
    stated["refusals"] = json!([]);
    let any = stated["writes"][0].take();
    let constant = |field: &str, kind: Value, value: Value| {
        let mut write = any.clone();
        write["property"] = json!(field);
        write["rule"]["ruleId"] = json!(format!("stock.pick.write.bin.{field}"));
        write["rule"]["output"] = kind.clone();
        write["rule"]["program"]["body"] = json!({"result": 0,
            "lets": [{"id": 0, "ty": kind, "op": {"kind": "const", "value": value}}]});
        write
    };
    let mut writes = Vec::new();
    if let Some(note) = named.note {
        writes.push(constant(
            "note",
            json!({"kind": "int", "lo": note, "hi": note}),
            json!({"kind": "int", "value": note}),
        ));
    }
    if let Some(held) = named.held {
        writes.push(constant(
            "held",
            json!({"kind": "text", "maxBytes": 64}),
            json!({"kind": "text", "value": held}),
        ));
    }
    if let Some(phase) = named.phase {
        writes.push(constant(
            "phase",
            json!({"kind": "enum", "values": PHASES}),
            json!({"kind": "enum", "value": phase}),
        ));
    }
    stated["writes"] = json!(writes);
    if confidential {
        stated["confidentialOutcome"] = json!([RESTRICTED]);
    }
    Ok(action)
}

type Told = Result<(), (String, String)>;

struct Asked {
    first: [Told; 2],
    again: Told,
}

fn ask(
    cell: &mut Cell,
    policy: &V2Policy,
    (action, cleared): (&Value, bool),
    (bin, given): (&str, &Value),
) -> TestResult<Asked> {
    let action: ActionRoot = from_value(action.clone())?;
    let caller = Allow { policy, cleared };
    let model = cell.owner().model().clone();
    let catalog = model.action_catalog();
    let short: String = bin.chars().take(32).collect();
    let mut ids = json!({"bin": bin});
    if action
        .extensions
        .iter()
        .flat_map(BTreeMap::values)
        .any(|form| json!(form).pointer("/action/linkWrites/0").is_some())
    {
        ids["shelf"] = json!("new");
    }
    let request = |turn: &str| -> TestResult<ActionCall<'_>> {
        Ok(ActionCall {
            action: &action,
            action_artifact_id: "stock.pick.action",
            action_version: "1.0.0",
            scope: BTreeMap::from([
                ("orgId".to_owned(), "org_demo".to_owned()),
                ("environmentId".to_owned(), "dev".to_owned()),
            ]),
            actor: "user:picker".to_owned(),
            approved_intent: None,
            input: from_value(json!({"ids": ids, "input": given}))?,
            idempotency_key: format!("pick-{short}"),
            object_type: None,
            trace: None,
            turn: DecisionTurn {
                id: format!("turn-{short}-{turn}"),
                now: LogicalTime::from_millis(NOW_MS),
                world: World::Main,
                consumes: None,
            },
            seen: norn_kernel::SeenRecords::NotGiven,
        })
    };
    let told = |refused: norn_kernel::ActionRefusal<norn_cell::CellError>| {
        let refusal = refused.refusal();
        (refusal.code, refusal.message)
    };
    let asked = preflight_action(cell, &catalog, &request("first")?, &caller).map_err(told);
    let saved = commit_action(cell, &catalog, &request("first")?, &caller);
    let again = commit_action(cell, &catalog, &request("again")?, &caller);
    Ok(Asked {
        first: [asked, saved.map(|_| ()).map_err(told)],
        again: again.map(|_| ()).map_err(told),
    })
}

fn policy_of(definitions: &[Value]) -> TestResult<V2Policy> {
    let mut definitions = definitions.to_vec();
    definitions.push(stock_definition("stock.floor.policy")?);
    let artifacts: Vec<ArtifactEnvelope> = from_value(json!(definitions))?;
    Ok(V2Policy::from_artifacts(&artifacts)?)
}

#[test]
fn an_action_is_refused_by_what_it_names_and_changes_nothing() -> TestResult {
    check_oracle(rules_and_places(), |(rule, declared)| {
        let definitions = with_markings(ruled(BIN, (rule, declared), Marked::default(), &[]));
        let policy = policy_of(&definitions)?;
        let before = Row::all().filter(|row| row.note == 1 && row.held == "first");
        let cases: Vec<(String, Row, Named)> = before
            .flat_map(|before| Named::all().map(move |named| (before, named)))
            .enumerate()
            .map(|(at, (before, named))| (format!("bin-{at}"), before, named))
            .collect();
        let rows: Vec<_> = cases
            .iter()
            .map(|(key, before, _)| (BIN.to_owned(), key.clone(), before.values()))
            .collect();
        let mut cell = stocked(&definitions, &rows, Vec::new())?;
        for (key, before, named) in cases {
            let case = format!("{rule:?} {declared:?} {before:?} {named:?}");
            let broken = broken_by_naming(rule, before, named);
            let action = saving(named, false)?;
            let asked = ask(
                &mut cell,
                &policy,
                (&action, false),
                (&key, &json!({"qty": 1})),
            )?;
            let [checked, saved] = asked.first;
            assert_eq!(checked, saved, "{case}");
            assert_eq!(saved, asked.again, "{case}");
            match &saved {
                Ok(()) => assert!(broken.is_empty(), "{case}"),
                Err((code, _)) => {
                    assert!(broken.contains(code.as_str()), "{case} {code}");
                }
            }
            let expected = if saved.is_ok() {
                before.with(named)
            } else {
                before
            };
            assert_eq!(
                kept(&cell, BIN, &key, &FIELDS)?,
                Some(expected.values()),
                "{case}"
            );
        }
        Ok(())
    })
}

#[test]
fn a_caller_without_access_cannot_tell_the_state_that_refused() -> TestResult {
    let domain = [false, true]
        .into_iter()
        .flat_map(|confidential| [false, true].map(|cleared| (confidential, cleared)));
    check_oracle(domain, |(confidential, cleared)| {
        let marked = Marked {
            note: confidential,
            held: false,
            phase: true,
        };
        let definitions = with_markings(ruled(BIN, (Rule::Frozen, Declared::Own), marked, &[]));
        let policy = policy_of(&definitions)?;
        let action = saving(Named::only_note(2), confidential)?;
        let answer = |phase: &'static str| -> TestResult<([Told; 2], Told)> {
            let row = Row {
                note: 1,
                held: "first",
                phase,
            };
            let rows = [(BIN.to_owned(), "bin".to_owned(), row.values())];
            let mut cell = stocked(&definitions, &rows, Vec::new())?;
            let given = json!({"qty": 1});
            let asked = ask(&mut cell, &policy, (&action, cleared), ("bin", &given))?;
            Ok((asked.first, asked.again))
        };
        let (open, closed) = (answer("open")?, answer("closed")?);
        let case = format!("{confidential} {cleared} {open:?} {closed:?}");
        if cleared && confidential {
            let ([_, open], _) = &open;
            let ([_, closed], _) = &closed;
            assert!(open.is_ok(), "{case}");
            let code = closed.as_ref().err().map(|(code, _)| code.as_str());
            assert_eq!(code, Some(FROZEN), "{case}");
        } else if !cleared {
            assert_eq!(open, closed, "{case}");
        }
        Ok(())
    })
}

fn owning(rule: Rule, marked: Marked) -> Vec<Value> {
    let extra = [
        json!({"id": "row_id", "type": {"kind": "text"}}),
        json!({"id": "position", "type": {"kind": "integer"}}),
    ];
    let mut entities = ruled(CRATE, (rule, Declared::Own), marked, &extra);
    entities.push(object(&json!({"name": BIN,
        "properties": [{"id": "note", "type": {"kind": "integer"}}],
        "links": [{"id": "crates", "target": CRATE, "cardinality": {"from": "one", "to": "many"}}],
        "ownedCollections": [{"id": "crates", "childType": CRATE, "rowIdProperty": "row_id",
            "orderingKey": "position", "cascadeOnParentDelete": true, "maxRows": 3}]
    })));
    with_markings(entities)
}

#[test]
fn a_new_record_starts_in_the_state_its_type_gives_it() -> TestResult {
    let starts = [
        (vec!["open"], None, Some("open")),
        (vec!["open"], Some("open"), Some("open")),
        (vec!["open", "closed"], None, None),
        (vec!["open", "closed"], Some("open"), Some("open")),
        (vec!["open", "closed"], Some("closed"), Some("closed")),
    ];
    let domain = starts
        .into_iter()
        .flat_map(|start| [Declared::Own, Declared::Interface].map(|at| (start.clone(), at)));
    check_oracle(domain, |((initial, default, expected), declared)| {
        let mut entities = ruled(BIN, (Rule::Open, declared), Marked::default(), &[]);
        for entity in &mut entities {
            for stated in ["/objectType", "/interface"] {
                let place = format!("{stated}/lifecycles/0");
                if let Some(lifecycle) = entity.pointer_mut(&place) {
                    lifecycle["initial"] = json!(initial);
                }
            }
            let phase = entity.pointer_mut("/objectType/properties/2");
            if let (Some(phase), Some(default)) = (phase, default) {
                phase["default"] = json!(default);
            }
        }
        let definitions = with_markings(entities);
        let mut action = saving(
            Named {
                note: Some(1),
                held: Some("first"),
                phase: None,
            },
            false,
        )?;
        action["extensions"][V2_EXTENSION_SLOT]["action"]["contract"]["bindings"][0]["mode"] =
            json!("produce");
        let mut cell = stocked(&definitions, &[], Vec::new())?;
        let policy = policy_of(&definitions)?;
        let given = json!({"qty": 1});
        let asked = ask(&mut cell, &policy, (&action, false), ("bin", &given))?;
        let [checked, saved] = asked.first;
        let case = format!("{declared:?} {initial:?} {default:?} {saved:?}");
        assert_eq!(checked, saved, "{case}");
        let code = saved.as_ref().err().map(|(code, _)| code.as_str());
        assert_eq!(code, expected.is_none().then_some(TRANSITION), "{case}");
        let phase = kept(&cell, BIN, "bin", &["phase"])?;
        let expected = expected.map(|state| BTreeMap::from([("phase".to_owned(), state.into())]));
        assert_eq!(phase, expected, "{case}");
        Ok(())
    })
}

#[test]
fn starting_one_lifecycle_tells_nothing_about_a_hidden_one() -> TestResult {
    let domain = [false, true].map(|hidden| [false, true].map(|covered| (hidden, covered)));
    check_oracle(domain.into_iter().flatten(), |(hidden, covered)| {
        let marked = Marked {
            note: false,
            held: false,
            phase: hidden,
        };
        let labels = if covered {
            json!([RESTRICTED])
        } else {
            json!([])
        };
        let approval = json!({"id": "approval", "markings": labels, "constraints": {"nullable": true},
            "type": {"kind": "enum", "values": PHASES.map(|phase| json!({"value": phase}))}});
        let mut entities = ruled(BIN, (Rule::Frozen, Declared::Own), marked, &[approval]);
        entities
            .first_mut()
            .and_then(|own| own.pointer_mut("/objectType/lifecycles"))
            .and_then(Value::as_array_mut)
            .ok_or("no lifecycles")?
            .push(json!({"property": "approval", "initial": ["open"],
                "terminal": ["closed"],
                "transitions": [{"id": "approve", "from": ["open"], "to": "closed"}]}));
        let definitions = with_markings(entities);
        let policy = policy_of(&definitions)?;
        let mut action = saving(
            Named {
                note: None,
                held: None,
                phase: Some("open"),
            },
            false,
        )?;
        action["extensions"][V2_EXTENSION_SLOT]["action"]["writes"][0]["property"] =
            json!("approval");
        let answer = |phase: &'static str, held: Option<&str>| -> TestResult<([Told; 2], Told)> {
            let row = Row {
                note: 1,
                held: "first",
                phase,
            };
            let mut values = row.values();
            if let Some(held) = held {
                values.insert("approval".to_owned(), held.into());
            }
            let rows = [(BIN.to_owned(), "bin".to_owned(), values)];
            let mut cell = stocked(&definitions, &rows, Vec::new())?;
            let given = json!({"qty": 1});
            let asked = ask(&mut cell, &policy, (&action, false), ("bin", &given))?;
            Ok((asked.first, asked.again))
        };
        let (open, closed) = (answer("open", None)?, answer("closed", None)?);
        let started = [
            answer("open", Some("open"))?,
            answer("closed", Some("open"))?,
        ];
        let case = format!("{hidden} {covered} {open:?} {closed:?} {started:?}");
        let [started_open, started_closed] = &started;
        if hidden {
            assert_eq!(open, closed, "{case}");
            assert_eq!(started_open, started_closed, "{case}");
        }
        if covered {
            assert_eq!(&open, started_open, "{case}");
            assert_eq!(&closed, started_closed, "{case}");
        }
        if !hidden && !covered {
            let ([_, open], _) = &open;
            let ([_, closed], _) = &closed;
            assert!(open.is_ok(), "{case}");
            let code = closed.as_ref().err().map(|(code, _)| code.as_str());
            assert_eq!(code, Some(TRANSITION), "{case}");
        }
        Ok(())
    })
}

#[test]
fn a_changed_state_rule_gives_the_model_another_hash() -> TestResult {
    check_oracle(DECLARED, |declared| {
        let hash = |rule: Rule| -> TestResult<String> {
            let definitions = with_markings(ruled(BIN, (rule, declared), Marked::default(), &[]));
            let (model, _) = installing(&definitions, 1)?;
            Ok(model.model_hash().to_owned())
        };
        assert_eq!(hash(Rule::Open)?, hash(Rule::Open)?, "{declared:?}");
        assert_ne!(hash(Rule::Open)?, hash(Rule::Frozen)?, "{declared:?}");
        Ok(())
    })
}

#[test]
fn a_cell_recorded_without_interface_states_opens_and_restores() -> TestResult {
    check_oracle(rules_and_places(), |(rule, declared)| {
        let case = format!("{rule:?} {declared:?}");
        let definitions = with_markings(ruled(BIN, (rule, declared), Marked::default(), &[]));
        let (model, install) = installing(&definitions, 1)?;
        let earlier = model.hash_without_interface_lifecycles().map(str::to_owned);
        assert_eq!(earlier.is_some(), declared == Declared::Interface, "{case}");
        let Some(earlier) = earlier else {
            return Ok(());
        };
        let recorded = model.clone().recorded_as(&earlier)?;
        assert_eq!(recorded.model_hash(), earlier, "{case}");
        let directory = tempfile::tempdir()?;
        let at = |name: &str| directory.path().join(name);
        let mut store = HostStore::open(&at("cell"), recorded.clone(), StoreOptions::default())?;
        store.bind("scope", SCOPE)?;
        store.install_definitions(recorded, install, Some(0), SCOPE)?;
        let row = |phase| Row {
            note: 1,
            held: "first",
            phase,
        };
        let write = |key: &str, phase| put_row(BIN, key, row(phase).values());
        store.commit(&writes_links_batch(
            SCOPE,
            2,
            vec![write("before", "closed")],
            Vec::new(),
        ))?;
        drop(store);
        let mut store = HostStore::open(&at("cell"), model.clone(), StoreOptions::default())?;
        assert_eq!(store.model().model_hash(), earlier, "{case}");
        store.commit(&writes_links_batch(
            SCOPE,
            3,
            vec![write("after", "open")],
            Vec::new(),
        ))?;
        drop(store);
        HostStore::backup_proven_prefix_sync(&at("cell"), &at("export"), None, |_| Ok(()), None)?;
        let without = RestoreSights::Without(WithoutSights { restored_at: None });
        HostStore::restore_export_sync(
            &at("export"),
            &at("restored"),
            None,
            StoreOptions::default(),
            Some(without),
        )?;
        for file in ["cell", "restored"] {
            let store = HostStore::open(&at(file), model.clone(), StoreOptions::default())?;
            assert_eq!(store.model().model_hash(), earlier, "{case} {file}");
            let mut cell = SqliteCell::new(store, SCOPE, |_| JsonObject::new())?;
            for (key, phase) in [("before", "closed"), ("after", "open")] {
                assert_eq!(
                    kept(&cell, BIN, key, &FIELDS)?,
                    Some(row(phase).values()),
                    "{case} {file}"
                );
            }
            let mut moved = row("closed");
            moved.note = 2;
            let told = change(&mut cell, (BIN, "before"), Some(moved.values()))?;
            let broken = broken_by_change(rule, row("closed"), Some(moved));
            assert_eq!(told.err(), broken.first().copied(), "{case} {file}");
        }
        Ok(())
    })
}

#[test]
fn a_repeated_provisioning_answers_under_the_earlier_hash() -> TestResult {
    check_oracle(RULES, |rule| {
        let defined = |extra: &[Value], at| {
            let declared = (rule, Declared::Interface);
            let entities = ruled(BIN, declared, Marked::default(), extra);
            installing(&with_markings(entities), at)
        };
        let (model, input) = defined(&[], 1)?;
        let earlier = model
            .hash_without_interface_lifecycles()
            .ok_or("no earlier hash")?
            .to_owned();
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("cell");
        let provision = |model: Model| -> TestResult<HostStore> {
            let engine = NativeEngine::open(&path, StoreOptions::default())?;
            Ok(HostStore::provision_definitions(
                engine, model, &input, SCOPE,
            )?)
        };
        let first = provision(model.clone().recorded_as(&earlier)?)?;
        assert_eq!(first.model().model_hash(), earlier, "{rule:?}");
        drop(first);
        let mut again = provision(model.clone())?;
        assert_eq!(again.model().model_hash(), earlier, "{rule:?}");
        let more = json!({"id": "more", "type": {"kind": "text"},
            "constraints": {"nullable": true}});
        let (next, next_input) = defined(&[more], 2)?;
        let changed = next.model_hash().to_owned();
        again.install_definitions(next, next_input, Some(1), SCOPE)?;
        drop(again);
        let last = provision(model)?;
        assert_eq!(last.model().model_hash(), changed, "{rule:?}");
        assert_eq!(last.read().active_definitions_version()?, Some(2));
        Ok(())
    })
}

#[test]
fn a_record_whose_states_cannot_be_resolved_is_not_created() -> TestResult {
    let domain = [false, true]
        .into_iter()
        .flat_map(|stated| [false, true].map(|readable| (stated, readable)));
    check_oracle(domain, |(stated, readable)| {
        let declared = if stated {
            Declared::Interface
        } else {
            Declared::Own
        };
        let mut entities = ruled(BIN, (Rule::Frozen, declared), Marked::default(), &[]);
        let text = json!({"kind": "text"});
        if stated {
            let states = entities
                .iter()
                .find_map(|entity| entity.pointer("/interface/lifecycles").cloned())
                .ok_or("no states")?;
            for entity in &mut entities {
                if let Some(own) = entity.pointer_mut("/objectType/lifecycles") {
                    *own = states.clone();
                }
                if let Some(phase) = entity.pointer_mut("/interface/properties/0/type")
                    && !readable
                {
                    *phase = text.clone();
                }
            }
        } else if !readable {
            *entities
                .iter_mut()
                .find_map(|entity| entity.pointer_mut("/objectType/properties/2/type"))
                .ok_or("no phase")? = text;
        }
        let (model, _) = installing(&with_markings(entities), 1)?;
        let mut store = HostStore::open_in_memory(model)?;
        store.bind("scope", SCOPE)?;
        let mut cell = SqliteCell::new(store, SCOPE, |_| JsonObject::new())?;
        let row = Row {
            note: 1,
            held: "first",
            phase: "open",
        };
        let told = change(&mut cell, (BIN, "bin"), Some(row.values()))?;
        let case = format!("{stated} {readable} {told:?}");
        assert_eq!(told.is_ok(), readable, "{case}");
        let saved = readable.then(|| row.values());
        assert_eq!(kept(&cell, BIN, "bin", &FIELDS)?, saved, "{case}");
        Ok(())
    })
}

fn saving_rows() -> TestResult<Value> {
    let mut action = saving(Named::only_note(2), false)?;
    let stated = &mut action["extensions"][V2_EXTENSION_SLOT]["action"];
    stated["inputSchema"]["crates"] = json!({"kind": "list", "maxLen": 3,
    "elem": {"kind": "record", "members": {
        "note": {"kind": "int", "lo": 0, "hi": 9},
        "held": {"kind": "text", "maxBytes": 64}
    }}});
    stated["ownedRows"] = json!([{"binding": "bin", "collection": "crates",
        "childType": CRATE, "input": "crates"}]);
    Ok(action)
}

fn replace_row(
    definitions: &[Value],
    (before, given): (Row, Option<(i64, &str)>),
) -> TestResult<(Asked, Option<RuntimeObject>)> {
    let mut values = before.values();
    values.insert("row_id".to_owned(), "crate".into());
    values.insert("position".to_owned(), RuntimeValue::from(1_i64));
    let bin = BTreeMap::from([("note".to_owned(), RuntimeValue::from(1_i64))]);
    let rows = [
        (BIN.to_owned(), "bin".to_owned(), bin),
        (CRATE.to_owned(), "crate".to_owned(), values),
    ];
    let links = vec![add_link(BIN, "crates", "bin", "crate")];
    let mut cell = stocked(definitions, &rows, links)?;
    let crates: Vec<Value> = given
        .iter()
        .map(|(note, held)| json!({"note": note, "held": held}))
        .collect();
    let action = saving_rows()?;
    let asked = ask(
        &mut cell,
        &policy_of(definitions)?,
        (&action, false),
        ("bin", &json!({"qty": 1, "crates": crates})),
    )?;
    Ok((asked, kept(&cell, CRATE, "crate", &FIELDS)?))
}

#[test]
fn a_row_an_action_owns_changes_only_as_its_type_allows() -> TestResult {
    let given = [
        Some((1, "first")),
        Some((2, "first")),
        Some((1, "second")),
        None,
    ];
    let domain = RULES.into_iter().flat_map(|rule| {
        PHASES
            .into_iter()
            .flat_map(move |phase| given.map(|given| (rule, phase, given)))
    });
    check_oracle(domain, |(rule, phase, given)| {
        let before = Row {
            note: 1,
            held: "first",
            phase,
        };
        let after = given.map(|(note, held)| Row { note, held, phase });
        let case = format!("{rule:?} {before:?} {after:?}");
        let definitions = owning(rule, Marked::default());
        let (asked, saved) = replace_row(&definitions, (before, given))?;
        let broken = broken_by_change(rule, before, after);
        let [checked, told] = asked.first;
        assert_eq!(checked, told, "{case}");
        match &told {
            Ok(()) => assert!(broken.is_empty(), "{case}"),
            Err((code, _)) => assert!(broken.contains(code.as_str()), "{case} {code}"),
        }
        let expected = if told.is_ok() { after } else { Some(before) };
        assert_eq!(saved, expected.map(Row::values), "{case}");
        Ok(())
    })
}

#[test]
fn a_guess_at_a_hidden_field_of_an_owned_row_is_answered_the_same() -> TestResult {
    let domain = [
        (Rule::AppendOnly, "open", APPEND_ONLY),
        (Rule::Frozen, "closed", FROZEN),
        (Rule::CreateOnly, "open", CREATE_ONLY),
    ]
    .into_iter()
    .flat_map(|(rule, phase, code)| [false, true].map(|hidden| (rule, phase, code, hidden)));
    check_oracle(domain, |(rule, phase, code, hidden)| {
        let marked = Marked {
            note: false,
            held: hidden,
            phase: false,
        };
        let definitions = owning(rule, marked);
        let answer = |held: &'static str| -> TestResult<([Told; 2], Told)> {
            let before = Row {
                note: 1,
                held,
                phase,
            };
            let given = Some((1, "first"));
            let (asked, _) = replace_row(&definitions, (before, given))?;
            Ok((asked.first, asked.again))
        };
        let (right, wrong) = (answer("first")?, answer("second")?);
        let case = format!("{rule:?} {hidden} {right:?} {wrong:?}");
        if hidden {
            assert_eq!(right, wrong, "{case}");
        } else {
            let ([_, right], _) = &right;
            let ([_, wrong], _) = &wrong;
            assert!(right.is_ok(), "{case}");
            let told = wrong.as_ref().err().map(|(code, _)| code.as_str());
            assert_eq!(told, Some(code), "{case}");
        }
        Ok(())
    })
}

#[test]
fn a_value_written_in_another_form_is_not_a_change() -> TestResult {
    let same = [
        ("amount", vec![json!("1"), json!("1.0"), json!("1.00")]),
        (
            "at",
            vec![
                json!("2027-01-01T10:00:00Z"),
                json!("2027-01-01T11:00:00+01:00"),
            ],
        ),
        ("text", vec![json!(null)]),
        ("filled", vec![json!("given")]),
    ];
    let other = json!({"amount": "1.01", "at": "2027-01-01T10:00:01Z", "text": "x", "filled": "y"});
    let definitions = with_markings(vec![object(&json!({"name": BIN, "immutable": true,
    "properties": [
        {"id": "amount", "type": {"kind": "decimal", "scale": 2}},
        {"id": "at", "type": {"kind": "timestamp", "timezone": "utc"}},
        {"id": "text", "type": {"kind": "text"}, "constraints": {"nullable": true}},
        {"id": "filled", "type": {"kind": "text"}, "default": "given"}
    ]}))]);
    let base: RuntimeObject = from_value(json!({"amount": "1.00", "at": "2027-01-01T10:00:00Z",
        "text": null, "filled": "given"}))?;
    let rows = [(BIN.to_owned(), "bin".to_owned(), base.clone())];
    let mut cell = stocked(&definitions, &rows, Vec::new())?;
    check_oracle(same, |(field, forms)| {
        let mut writes: Vec<(RuntimeObject, bool)> = Vec::new();
        for form in forms {
            let mut values = base.clone();
            values.insert(field.to_owned(), RuntimeValue::from_json(form)?);
            writes.push((values, true));
        }
        if field == "text" || field == "filled" {
            let mut values = base.clone();
            values.remove(field);
            writes.push((values, true));
        }
        let mut values = base.clone();
        values.insert(
            field.to_owned(),
            RuntimeValue::from_json(other[field].clone())?,
        );
        writes.push((values, false));
        for (values, unchanged) in writes {
            let case = format!("{field} {values:?}");
            let told = change(&mut cell, (BIN, "bin"), Some(values))?;
            let expected = if unchanged { Ok(()) } else { Err(APPEND_ONLY) };
            assert_eq!(told, expected, "{case}");
        }
        Ok(())
    })
}

const SHELF: &str = "stock.Shelf";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Created,
    Added,
    Removed,
    Repointed,
    AddedWhileMoving,
}

const STEPS: [Step; 5] = [
    Step::Created,
    Step::Added,
    Step::Removed,
    Step::Repointed,
    Step::AddedWhileMoving,
];

fn broken_by_link(rule: Rule, phase: &str, step: Step) -> Option<&'static str> {
    match rule {
        _ if step == Step::Created => None,
        Rule::AppendOnly => Some(APPEND_ONLY),
        Rule::Frozen if phase == "closed" => Some(FROZEN),
        Rule::Open | Rule::CreateOnly | Rule::Frozen => None,
    }
}

fn shelved(rule: Rule, declared: Declared, marked: Marked) -> TestResult<Vec<Value>> {
    let mut entities = ruled(BIN, (rule, declared), marked, &[]);
    let bin = entities
        .iter_mut()
        .find(|entity| entity.pointer("/objectType/name") == Some(&json!(BIN)))
        .ok_or("no bin")?;
    bin["objectType"]["links"] = json!([{"id": "shelf", "target": SHELF,
        "cardinality": {"from": "many", "to": "one"}}]);
    entities.push(object(&json!({"name": SHELF,
        "properties": [{"id": "note", "type": {"kind": "integer"}}]})));
    Ok(with_markings(entities))
}

fn beside_shelves(
    bins: Vec<(String, String, RuntimeObject)>,
) -> Vec<(String, String, RuntimeObject)> {
    let note = || BTreeMap::from([("note".to_owned(), RuntimeValue::from(1_i64))]);
    let shelves = ["old", "new"].map(|key| (SHELF.to_owned(), key.to_owned(), note()));
    bins.into_iter().chain(shelves).collect()
}

fn shelves_of(cell: &Cell, bin: &str) -> TestResult<Vec<String>> {
    let edges = cell.owner().read().links_touching("main", BIN, bin)?;
    Ok(edges.into_iter().map(|edge| edge.target).collect())
}

#[test]
fn a_fixed_record_keeps_its_links() -> TestResult {
    check_oracle(rules_and_places(), |(rule, declared)| {
        let definitions = shelved(rule, declared, Marked::default())?;
        let cases: Vec<(String, &'static str, Step)> = PHASES
            .into_iter()
            .flat_map(|phase| STEPS.map(move |step| (phase, step)))
            .filter(|(phase, step)| *step != Step::AddedWhileMoving || *phase != "voided")
            .enumerate()
            .map(|(at, (phase, step))| (format!("bin-{at}"), phase, step))
            .collect();
        let row = |phase| Row {
            note: 1,
            held: "first",
            phase,
        };
        let held = |step: Step| matches!(step, Step::Removed | Step::Repointed);
        let bins = cases.iter().filter(|(.., step)| *step != Step::Created);
        let bins = bins
            .map(|(key, phase, _)| (BIN.to_owned(), key.clone(), row(phase).values()))
            .collect();
        let links = cases.iter().filter(|(.., step)| held(*step));
        let links = links
            .map(|(key, ..)| add_link(BIN, "shelf", key, "old"))
            .collect();
        let mut cell = stocked(&definitions, &beside_shelves(bins), links)?;
        for (key, phase, step) in cases {
            let bin = FactKey::new(BIN, key.as_str());
            let link = |shelf: &str| LinkKey::new(bin.clone(), "shelf", FactKey::new(SHELF, shelf));
            let mut links = Vec::new();
            if held(step) {
                links.push(LinkWrite {
                    expected: cell.load_link(&link("old"))?.version,
                    key: link("old"),
                    mutation: LinkMutation::Remove,
                });
            }
            if step != Step::Removed {
                links.push(LinkWrite {
                    key: link("new"),
                    expected: FactVersion::ABSENT,
                    mutation: LinkMutation::Add {
                        values: JsonObject::new(),
                    },
                });
            }
            let next = MOVES.iter().find(|(_, from, _)| *from == phase);
            let after = match step {
                Step::Created => Some("open"),
                Step::AddedWhileMoving => next.map(|(.., to)| *to),
                Step::Added | Step::Removed | Step::Repointed => None,
            };
            let expected = cell.load(&bin)?.version;
            let writes = after.map(|phase| FactWrite {
                key: bin.clone(),
                expected,
                mutation: FactMutation::Put {
                    values: row(phase).values(),
                },
            });
            let saved = cell.commit(CellCommit {
                writes: writes.into_iter().collect(),
                links,
                ..CellCommit::empty()
            });
            let told = saved.map(|_| ()).map_err(|error| error.code());
            let broken = broken_by_link(rule, phase, step);
            let case = format!("{rule:?} {declared:?} {phase} {step:?}");
            assert_eq!(told.err(), broken, "{case}");
            let expected: &[&str] = match (broken.is_some(), step) {
                (false, Step::Removed)
                | (true, Step::Added | Step::AddedWhileMoving | Step::Created) => &[],
                (true, Step::Removed | Step::Repointed) => &["old"],
                (false, _) => &["new"],
            };
            assert_eq!(shelves_of(&cell, &key)?, expected, "{case}");
        }
        Ok(())
    })
}

#[test]
fn a_deleted_record_is_not_created_again() -> TestResult {
    check_oracle(RULES, |rule| {
        let definitions = with_markings(ruled(BIN, (rule, Declared::Own), Marked::default(), &[]));
        let [first, second] = HELD.map(|held| Row {
            note: 1,
            held,
            phase: "open",
        });
        let rows = [(BIN.to_owned(), "bin".to_owned(), first.values())];
        let mut cell = stocked(&definitions, &rows, Vec::new())?;
        let (deleted, again) = if rule == Rule::AppendOnly {
            (Some(APPEND_ONLY), APPEND_ONLY)
        } else {
            (None, "core.identity.reuse")
        };
        let told = change(&mut cell, (BIN, "bin"), None)?;
        assert_eq!(told.err(), deleted, "{rule:?}");
        let told = change(&mut cell, (BIN, "bin"), None)?;
        assert_ne!(told.err(), Some("commit.effective_values"), "{rule:?}");
        let told = change(&mut cell, (BIN, "bin"), Some(second.values()))?;
        assert_eq!(told.err(), Some(again), "{rule:?}");
        Ok(())
    })
}

#[test]
fn another_record_can_link_to_a_fixed_one() -> TestResult {
    let domain = RULES
        .into_iter()
        .flat_map(|rule| PHASES.map(|phase| (rule, phase)));
    check_oracle(domain, |(rule, phase)| {
        let mut entities = ruled(BIN, (rule, Declared::Own), Marked::default(), &[]);
        entities.push(object(&json!({"name": CRATE, "properties": [],
            "links": [{"id": "bin", "target": BIN,
                "cardinality": {"from": "many", "to": "one"}}]})));
        let row = Row {
            note: 1,
            held: "first",
            phase,
        };
        let rows = [
            (BIN.to_owned(), "bin".to_owned(), row.values()),
            (CRATE.to_owned(), "crate".to_owned(), RuntimeObject::new()),
        ];
        let mut cell = stocked(&with_markings(entities), &rows, Vec::new())?;
        let key = LinkKey::new(
            FactKey::new(CRATE, "crate"),
            "bin",
            FactKey::new(BIN, "bin"),
        );
        let saved = cell.commit(CellCommit {
            links: vec![LinkWrite {
                key,
                expected: FactVersion::ABSENT,
                mutation: LinkMutation::Add {
                    values: JsonObject::new(),
                },
            }],
            ..CellCommit::empty()
        });
        assert!(saved.is_ok(), "{rule:?} {phase} {saved:?}");
        Ok(())
    })
}

const GENERAL: &str = "stock.Holder";

#[test]
fn a_more_general_name_does_not_open_a_fixed_record() -> TestResult {
    let domain = RULES
        .into_iter()
        .flat_map(|rule| [(false, 3), (true, 3), (true, 2_100)].map(|held| (rule, held)));
    check_oracle(domain, |(rule, (hidden, length))| {
        let name = "b".repeat(length);
        let marked = Marked {
            note: false,
            held: false,
            phase: hidden,
        };
        let mut entities = ruled(BIN, (rule, Declared::Own), marked, &[]);
        let bin = entities.first_mut().ok_or("no bin")?;
        bin["objectType"]["extends"] = json!(GENERAL);
        entities.push(object(&json!({"name": GENERAL, "properties": [],
            "links": [{"id": "shelf", "target": SHELF,
                "cardinality": {"from": "many", "to": "one"}}]})));
        entities.push(object(&json!({"name": SHELF,
            "properties": [{"id": "note", "type": {"kind": "integer"}}]})));
        let definitions = with_markings(entities);
        let policy = policy_of(&definitions)?;
        let mut action = relinking()?;
        let stated = &mut action["extensions"][V2_EXTENSION_SLOT]["action"];
        stated["contract"]["bindings"][0]["objectType"] = json!(GENERAL);
        stated["linkWrites"][0]["objectType"] = json!(GENERAL);
        let mut answers = Vec::new();
        for phase in PHASES {
            let row = Row {
                note: 1,
                held: "first",
                phase,
            };
            let case = format!("{rule:?} {hidden} {length} {phase}");
            let rows = beside_shelves(vec![(BIN.to_owned(), name.clone(), row.values())]);
            let key = LinkKey::new(
                FactKey::new(GENERAL, name.as_str()),
                "shelf",
                FactKey::new(SHELF, "new"),
            );
            let mut cell = stocked(&definitions, &rows, Vec::new())?;
            let saved = cell.commit(CellCommit {
                links: vec![LinkWrite {
                    key: key.clone(),
                    expected: FactVersion::ABSENT,
                    mutation: LinkMutation::Add {
                        values: JsonObject::new(),
                    },
                }],
                ..CellCommit::empty()
            });
            let told = saved.map(|_| ()).map_err(|error| error.code());
            let broken = broken_by_link(rule, phase, Step::Added);
            assert_eq!(told.err(), broken, "{case}");

            let mut cell = stocked(&definitions, &rows, Vec::new())?;
            let given = json!({"qty": 1});
            let asked = ask(&mut cell, &policy, (&action, false), (&name, &given))?;
            let [checked, saved] = asked.first;
            assert_eq!(checked, saved, "{case}");
            let linked = cell.load_link(&key)?.version != FactVersion::ABSENT;
            assert!(!linked && saved.is_err(), "{case} {saved:?}");
            answers.push((saved, asked.again));
        }
        answers.dedup();
        assert_eq!(answers.len(), 1, "{rule:?} {hidden} {answers:?}");
        Ok(())
    })
}

fn relinking() -> TestResult<Value> {
    let named = Named {
        note: None,
        held: None,
        phase: None,
    };
    let mut action = saving(named, false)?;
    let stated = &mut action["extensions"][V2_EXTENSION_SLOT]["action"];
    stated["contract"]["bindings"] = json!([
        {"mode": "pin", "name": "bin", "objectType": BIN},
        {"mode": "pin", "name": "shelf", "objectType": SHELF}
    ]);
    stated["linkWrites"] = json!([{"alias": "bin", "link": "shelf", "objectType": BIN,
        "targetType": SHELF, "targetBinding": "shelf"}]);
    action["inputSchema"]["properties"]["ids"] = json!({"type": "object",
        "additionalProperties": false, "required": ["bin", "shelf"],
        "properties": {"bin": {"type": "string"}, "shelf": {"type": "string"}}});
    Ok(action)
}

#[test]
fn an_action_leaves_the_links_of_a_fixed_record() -> TestResult {
    let domain = RULES
        .into_iter()
        .flat_map(|rule| [false, true].map(|hidden| (rule, hidden)));
    check_oracle(domain, |(rule, hidden)| {
        let marked = Marked {
            note: false,
            held: false,
            phase: hidden,
        };
        let definitions = shelved(rule, Declared::Own, marked)?;
        let policy = policy_of(&definitions)?;
        let mut answers = Vec::new();
        for phase in PHASES {
            let row = Row {
                note: 1,
                held: "first",
                phase,
            };
            let rows = beside_shelves(vec![(BIN.to_owned(), "bin".to_owned(), row.values())]);
            let links = vec![add_link(BIN, "shelf", "bin", "old")];
            let mut cell = stocked(&definitions, &rows, links)?;
            let action = relinking()?;
            let given = json!({"qty": 1});
            let asked = ask(&mut cell, &policy, (&action, false), ("bin", &given))?;
            let [checked, saved] = asked.first;
            let case = format!("{rule:?} {hidden} {phase} {saved:?}");
            let code = saved.as_ref().err().map(|(code, _)| code.as_str());
            if hidden {
                assert!(code.is_some(), "{case}");
            } else {
                assert_eq!(checked, saved, "{case}");
                assert_eq!(code, broken_by_link(rule, phase, Step::Repointed), "{case}");
            }
            let expected = if saved.is_ok() { "new" } else { "old" };
            assert_eq!(shelves_of(&cell, "bin")?, [expected], "{case}");
            answers.push((saved, asked.again));
        }
        if hidden {
            answers.dedup();
            assert_eq!(answers.len(), 1, "{rule:?} {answers:?}");
        }
        Ok(())
    })
}

#[test]
fn a_fixed_record_keeps_the_rows_it_owns() -> TestResult {
    let domain = RULES.into_iter().flat_map(|rule| {
        PHASES.into_iter().flat_map(move |phase| {
            [BIN, GENERAL].into_iter().flat_map(move |named| {
                [(0, 1), (1, 0), (1, 1), (1, 2)].map(|rows| (rule, phase, named, rows))
            })
        })
    });
    check_oracle(domain, |(rule, phase, named, (held, given))| {
        let mut entities = ruled(BIN, (rule, Declared::Own), Marked::default(), &[]);
        let bin = entities.first_mut().ok_or("no bin")?;
        bin["objectType"]["extends"] = json!(GENERAL);
        entities.push(object(&json!({"name": GENERAL, "properties": [],
            "links": [{"id": "crates", "target": CRATE,
                "cardinality": {"from": "one", "to": "many"}}],
            "ownedCollections": [{"id": "crates", "childType": CRATE,
                "rowIdProperty": "row_id", "orderingKey": "position",
                "cascadeOnParentDelete": true, "maxRows": 3}]})));
        entities.push(object(&json!({"name": CRATE, "properties": [
            {"id": "note", "type": {"kind": "integer"}},
            {"id": "held", "type": {"kind": "text"}},
            {"id": "row_id", "type": {"kind": "text"}},
            {"id": "position", "type": {"kind": "integer"}}
        ]})));
        let definitions = with_markings(entities);
        let row = Row {
            note: 1,
            held: "first",
            phase,
        };
        let mut rows = vec![(BIN.to_owned(), "bin".to_owned(), row.values())];
        let mut links = Vec::new();
        if held == 1 {
            let values = BTreeMap::from([
                ("note".to_owned(), RuntimeValue::from(1_i64)),
                ("held".to_owned(), "first".into()),
                ("row_id".to_owned(), "crate".into()),
                ("position".to_owned(), RuntimeValue::from(1_i64)),
            ]);
            rows.push((CRATE.to_owned(), "crate".to_owned(), values));
            links.push(add_link(GENERAL, "crates", "bin", "crate"));
        }
        let mut cell = stocked(&definitions, &rows, links)?;
        let mut action = saving_rows()?;
        action["extensions"][V2_EXTENSION_SLOT]["action"]["writes"] = json!([]);
        action["extensions"][V2_EXTENSION_SLOT]["action"]["contract"]["bindings"][0]["objectType"] =
            json!(named);
        let crates = vec![json!({"note": 2, "held": "second"}); given];
        let sent = json!({"qty": 1, "crates": crates});
        let policy = policy_of(&definitions)?;
        let asked = ask(&mut cell, &policy, (&action, false), ("bin", &sent))?;
        let [_, saved] = asked.first;
        let case = format!("{rule:?} {phase} {named} {held} {crates:?} {saved:?}");
        let code = saved.as_ref().err().map(|(code, _)| code.as_str());
        let broken = broken_by_link(rule, phase, Step::Added);
        let unstated = named == GENERAL;
        if unstated {
            assert!(code.is_some(), "{case}");
        } else {
            assert_eq!(code, broken, "{case}");
        }
        let reader = cell.owner().read();
        let mut notes = Vec::new();
        for edge in reader.links_touching("main", BIN, "bin")? {
            let record = reader.object("main", CRATE, &edge.target)?;
            notes.push(record.and_then(|record| record.values.get("note").cloned()));
        }
        let expected = if broken.is_some() || unstated {
            vec![Some(RuntimeValue::from(1_i64)); held]
        } else {
            vec![Some(RuntimeValue::from(2_i64)); crates.len()]
        };
        assert_eq!(notes, expected, "{case}");
        Ok(())
    })
}
