use std::collections::{BTreeMap, BTreeSet};

use norn_cell::{InstalledDefinitionInput, Model, StoreOptions};
use norn_checker::ifc::v2::admission::ProgramFacts;
use norn_core::fuel::V2_RULE_FUEL;
use norn_core::{CoreEnv, Date, EvalExit, ValidatedInputs, eval};
use norn_ir::v2::core::{ReadPath, ReadSource, RulePayloadV3};
use norn_ir::{ActionRoot, ArtifactEnvelope, RuntimeObject};
use norn_kernel::action_commit::v2_exec::V2Policy;
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionCallRecord, ActionDenial, ActionOutcome,
    ActionReadAuthzRequest, ActionReadTypeAuthzRequest, CellCommit, CellHost, FactKey,
    FactMutation, FactState, FactVersion, FactWrite, LinkKey, LinkMutation, LinkWrite, LogicalTime,
    Refusable, commit_action,
};
use norn_testkit::assert_hegel;
use norn_testkit::hegel::{TestCase, generators as gs};
use serde_json::{Map, Value, from_value, json, to_value};

use super::review_journey::{Cell, Installable, ResultOf, call, documents, installable};

const ACTION: &str = "/payload/extensions/norn.v2~11.0.0/action";
const LAWS: &str = "/payload/extensions/norn.v2~11.0.0/laws";
const TICKET: &str = "desk.Ticket";
const BOARD: &str = "desk.Board";
const PRIVATE: &str = "desk.private";
const PERSON: &str = "__norn_actor_id";
const TODAY: &str = "__norn_today";
const EPOCH: &str = "1970-01-01";
const GIVEN: &str = "2026-05-04";
const LABEL: &str = "given";
const NUMBERS: [&str; 3] = ["a", "b", "c"];
const TICKETS: [&str; 3] = ["first", "second", "third"];
const CODES: [&str; 2] = ["held", "late"];
const LONGEST: usize = 256;
const TOO_LONG: usize = 257;

const OBJECTS: &str = r#"import { E, Norn, T } from "@norn/authoring/v2"

export const desk = Norn.domain({ namespace: "desk", version: "1.0.0", scope: ["org", "environment"], access: "desk.floor", timezone: "UTC" })

export const Board = Norn.object(desk, {
  name: "Board",
  implements: ["core.Document"],
  properties: { rank: T.int({ lo: 0, hi: 9 }) },
})

export const Ticket = Norn.object(desk, {
  name: "Ticket",
  implements: ["core.Document"],
  properties: {
    level: T.int({ lo: 0, hi: 9 }),
    rank: T.int({ lo: 0, hi: 9 }),
    secret: T.protected("desk.private", T.int({ lo: 0, hi: 9 })),
    total: T.int({ lo: 0, hi: 9 }),
    kept: T.protected("desk.private", T.int({ lo: 0, hi: 99 })),
    note: T.text({ maxBytes: 256 }),
    day: T.date(),
  },
  links: { board: T.link(Board, "one") },
  invariants: { counted: (ticket) => ticket.total >= 0 },
})

export const Held = Norn.refusal(desk, { code: "held", status: "conflict", payload: { amount: T.int({ lo: 0, hi: 99 }), by: T.text({ maxBytes: 256 }) } })

export const Late = Norn.refusal(desk, { code: "late", status: "conflict", payload: { amount: T.int({ lo: 0, hi: 99 }), by: T.text({ maxBytes: 256 }) } })
"#;

const ACCESS: &str = r#"
export const floor = Norn.access(desk, {
  id: "floor",
  roles: ["boss"],
  grants: { clerk: [change], lead: [change] },
  reveal: { boss: ["desk.private"], lead: ["desk.private"] },
  declassify: { boss: ["desk.private"], lead: ["desk.private"] },
})
"#;

const WIDE_LAW: &str = r#"
export const wide = Norn.law({
  id: "desk.wide",
  params: { a: T.int({ lo: 0, hi: 9 }), b: T.int({ lo: 0, hi: 9 }) },
  slice: { row: { objectType: "desk.Ticket", key: "trigger" } },
  holds: E.bool(true),
})
"#;

type Stored = BTreeMap<String, i64>;

fn below(tc: &TestCase, end: usize) -> usize {
    tc.draw(
        gs::integers::<usize>()
            .min_value(0)
            .max_value(end.saturating_sub(1)),
    )
}

fn one_of(tc: &TestCase, names: &[&'static str]) -> &'static str {
    tc.draw(gs::sampled_from(names.to_vec()))
}

#[derive(Debug, Clone)]
struct Number {
    text: String,
    row: Option<&'static str>,
    value: i64,
    secret: bool,
}

#[derive(Debug, Clone)]
struct Whole {
    text: String,
    value: i64,
    parts: Vec<Number>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Words {
    Fixed,
    Label,
    Person,
}

impl Words {
    fn drawn(tc: &TestCase) -> Self {
        tc.draw(gs::sampled_from(vec![
            Self::Fixed,
            Self::Label,
            Self::Person,
        ]))
    }

    fn text(self) -> &'static str {
        match self {
            Self::Fixed => "\"fixed\"",
            Self::Label => "ctx.input.label",
            Self::Person => "ctx.actor.id",
        }
    }

    fn value(self, person: &str) -> String {
        match self {
            Self::Fixed => "fixed".to_owned(),
            Self::Label => LABEL.to_owned(),
            Self::Person => person.to_owned(),
        }
    }
}

#[derive(Debug, Clone)]
enum When {
    More(Number, Number),
    Named,
}

#[derive(Debug, Clone)]
struct Guard {
    code: &'static str,
    when: When,
    amount: Whole,
    by: Words,
}

#[derive(Debug, Clone)]
enum Put {
    Number(&'static str, Whole),
    Note(Words),
    Day { given: bool },
}

#[derive(Debug, Clone)]
struct Drawn {
    tickets: Vec<&'static str>,
    board: bool,
    inputs: BTreeMap<&'static str, i64>,
    stored: Stored,
    guards: Vec<Guard>,
    puts: Vec<(&'static str, Put)>,
}

struct Draw<'t> {
    tc: &'t TestCase,
    tickets: Vec<&'static str>,
    board: bool,
    inputs: BTreeMap<&'static str, i64>,
    stored: Stored,
}

impl Draw<'_> {
    fn number(&self) -> Number {
        let ticket = one_of(self.tc, &self.tickets);
        let (text, row, place) = match below(self.tc, 16) {
            0..=6 => {
                let name = one_of(self.tc, &NUMBERS);
                let value = self.inputs.get(name).copied().unwrap_or(0);
                return Number {
                    text: format!("ctx.input.{name}"),
                    row: None,
                    value,
                    secret: false,
                };
            }
            7..=11 => {
                let field = one_of(self.tc, &["level", "rank"]);
                (
                    format!("ctx.{ticket}.{field}"),
                    ticket,
                    format!("{ticket}.{field}"),
                )
            }
            12 => (
                format!("ctx.{ticket}.secret"),
                ticket,
                format!("{ticket}.secret"),
            ),
            13 | 14 if self.board => ("ctx.board.rank".into(), "board", "board.rank".into()),
            _ => (
                "ctx.first.board.rank".into(),
                "first",
                "board.rank".to_owned(),
            ),
        };
        Number {
            secret: text.ends_with("secret"),
            value: self.stored.get(&place).copied().unwrap_or(0),
            row: Some(row),
            text,
        }
    }

    fn whole(&self) -> Whole {
        let (one, two) = (self.number(), self.number());
        match below(self.tc, 4) {
            0 => {
                let value = tc_digit(self.tc);
                Whole {
                    text: value.to_string(),
                    value,
                    parts: Vec::new(),
                }
            }
            1 => Whole {
                text: one.text.clone(),
                value: one.value,
                parts: vec![one],
            },
            2 => Whole {
                text: format!("{} + {}", one.text, two.text),
                value: one.value.saturating_add(two.value),
                parts: vec![one, two],
            },
            _ => {
                let (three, four) = (self.number(), self.number());
                let taken = if one.value > two.value { &three } else { &four };
                Whole {
                    text: format!(
                        "({} > {} ? {} : {})",
                        one.text, two.text, three.text, four.text
                    ),
                    value: taken.value,
                    parts: vec![one, two, three, four],
                }
            }
        }
    }
}

fn tc_digit(tc: &TestCase) -> i64 {
    tc.draw(gs::integers::<i64>().min_value(0).max_value(9))
}

impl Drawn {
    fn of(tc: &TestCase) -> Self {
        let mut stored = Stored::from([("board.rank".to_owned(), tc_digit(tc))]);
        for ticket in TICKETS {
            for field in ["level", "rank", "secret"] {
                stored.insert(format!("{ticket}.{field}"), tc_digit(tc));
            }
        }
        let draw = Draw {
            tc,
            tickets: TICKETS
                .into_iter()
                .take(below(tc, 3).saturating_add(1))
                .collect(),
            board: tc.draw(gs::booleans()),
            inputs: NUMBERS
                .into_iter()
                .map(|name| (name, tc_digit(tc)))
                .collect(),
            stored,
        };
        let mut guards = Vec::new();
        for code in CODES {
            if tc.draw(gs::booleans()) {
                guards.push(Guard {
                    code,
                    when: if below(tc, 4) == 0 {
                        When::Named
                    } else {
                        When::More(draw.number(), draw.number())
                    },
                    amount: draw.whole(),
                    by: Words::drawn(tc),
                });
            }
        }
        let mut puts = vec![("first", Put::Number("total", draw.whole()))];
        for ticket in draw.tickets.iter().copied() {
            if ticket != "first" && tc.draw(gs::booleans()) {
                puts.push((ticket, Put::Number("total", draw.whole())));
            }
            if below(tc, 3) == 0 {
                puts.push((ticket, Put::Number("kept", draw.whole())));
            }
            if tc.draw(gs::booleans()) {
                puts.push((ticket, Put::Note(Words::drawn(tc))));
            }
            if below(tc, 3) == 0 {
                puts.push((
                    ticket,
                    Put::Day {
                        given: tc.draw(gs::booleans()),
                    },
                ));
            }
        }
        let Draw {
            tickets,
            board,
            inputs,
            stored,
            ..
        } = draw;
        Self {
            tickets,
            board,
            inputs,
            stored,
            guards,
            puts,
        }
    }

    fn pinned(&self) -> Vec<&'static str> {
        let board = self.board.then_some("board");
        self.tickets.iter().copied().chain(board).collect()
    }

    fn source(&self, law: &str) -> String {
        let pins: Vec<String> = self
            .pinned()
            .into_iter()
            .map(|name| {
                let kind = if name == "board" { "Board" } else { "Ticket" };
                format!("{name}: {kind}")
            })
            .collect();
        let refuse: Vec<String> = self
            .guards
            .iter()
            .map(|guard| {
                let when = match &guard.when {
                    When::More(one, two) => format!("{} > {}", one.text, two.text),
                    When::Named => "ctx.actor.id === \"blocked\"".to_owned(),
                };
                let name = if guard.code == "held" { "Held" } else { "Late" };
                format!(
                    "Norn.refuseIf({when}, {name}, {{ amount: {}, by: {} }})",
                    guard.amount.text,
                    guard.by.text()
                )
            })
            .collect();
        let mut rows: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for (ticket, put) in &self.puts {
            let written = match put {
                Put::Number(field, whole) => format!("{field}: {}", whole.text),
                Put::Note(words) => format!("note: {}", words.text()),
                Put::Day { given: true } => "day: ctx.input.day".to_owned(),
                Put::Day { given: false } => "day: ctx.today".to_owned(),
            };
            rows.entry(ticket).or_default().push(written);
        }
        let write: Vec<String> = rows
            .iter()
            .map(|(ticket, fields)| format!("{ticket}: {{ {} }}", fields.join(", ")))
            .collect();
        format!(
            "{OBJECTS}{law}
export const change = Norn.action(desk, {{
  id: \"change\",
  pins: {{ {} }},
  input: {{
    a: T.int({{ lo: 0, hi: 9 }}),
    b: T.int({{ lo: 0, hi: 9 }}),
    c: T.int({{ lo: 0, hi: 9 }}),
    day: T.date(),
    idle: T.bool(),
    label: T.text({{ maxBytes: 256 }}),
  }},
  refusal: [Held, Late],
  decide: (ctx) => ({{
    refuse: [{}],
    write: {{ {} }},
  }}),
}})
{ACCESS}",
            pins.join(", "),
            refuse.join(", "),
            write.join(", ")
        )
    }

    fn wholes(&self) -> impl Iterator<Item = &Whole> {
        let amounts = self.guards.iter().map(|guard| &guard.amount);
        let written = self.puts.iter().filter_map(|(_, put)| match put {
            Put::Number(_, whole) => Some(whole),
            Put::Note(_) | Put::Day { .. } => None,
        });
        amounts.chain(written)
    }

    fn numbers(&self) -> impl Iterator<Item = &Number> {
        let judged = self.guards.iter().flat_map(|guard| match &guard.when {
            When::More(one, two) => vec![one, two],
            When::Named => Vec::new(),
        });
        judged.chain(self.wholes().flat_map(|whole| &whole.parts))
    }

    fn names_the_person(&self) -> bool {
        let guarded = self
            .guards
            .iter()
            .any(|guard| guard.by == Words::Person || matches!(guard.when, When::Named));
        guarded
            || self
                .puts
                .iter()
                .any(|(_, put)| matches!(put, Put::Note(Words::Person)))
    }

    fn with_the_person_in_an_unused_reason(mut self) -> Self {
        let taken = |field: &str| {
            let place = format!("first.{field}");
            let value = self.stored.get(&place).copied().unwrap_or(0);
            let text = format!("ctx.{place}");
            let number = Number {
                text: text.clone(),
                row: Some("first"),
                value,
                secret: field == "secret",
            };
            Whole {
                text,
                value,
                parts: vec![number],
            }
        };
        let (level, secret) = (taken("level"), taken("secret"));
        let same = level.parts.first().cloned();
        self.guards = same
            .map(|number| Guard {
                code: "held",
                when: When::More(number.clone(), number),
                amount: level.clone(),
                by: Words::Person,
            })
            .into_iter()
            .collect();
        self.puts
            .retain(|(_, put)| !matches!(put, Put::Number(..) | Put::Note(Words::Person)));
        self.puts.push(("first", Put::Number("total", level)));
        self.puts.push(("first", Put::Number("kept", secret)));
        self
    }

    fn uses_today(&self) -> bool {
        self.puts
            .iter()
            .any(|(_, put)| matches!(put, Put::Day { given: false }))
    }

    fn fires(guard: &Guard, person: &str) -> bool {
        match &guard.when {
            When::More(one, two) => one.value > two.value,
            When::Named => person == "blocked",
        }
    }

    fn results(&self, person: &str) -> BTreeMap<String, norn_core::Value> {
        use norn_core::Value as Of;
        let mut results = BTreeMap::new();
        for guard in &self.guards {
            let id = format!("desk.change.refuse.{}", guard.code);
            results.insert(format!("{id}.amount"), Of::Int(guard.amount.value));
            results.insert(format!("{id}.by"), Of::Text(guard.by.value(person)));
            results.insert(id, Of::Bool(Self::fires(guard, person)));
        }
        for (ticket, put) in &self.puts {
            let (field, value) = match put {
                Put::Number(field, whole) => (*field, Some(Of::Int(whole.value))),
                Put::Note(words) => ("note", Some(Of::Text(words.value(person)))),
                Put::Day { given } => {
                    let day = if *given { GIVEN } else { EPOCH };
                    ("day", Date::parse(day).map(Of::Date))
                }
            };
            if let Some(value) = value {
                results.insert(format!("desk.change.write.{ticket}.{field}"), value);
            }
        }
        results
    }

    fn answer(&self, person: &str) -> Answer {
        let long = person.len() > LONGEST;
        for guard in &self.guards {
            if long && matches!(guard.when, When::Named) {
                return Answer::Refused("core.contract".to_owned());
            }
            if Self::fires(guard, person) {
                return Answer::Refused(if long && guard.by == Words::Person {
                    "core.contract".to_owned()
                } else {
                    format!("desk.{}", guard.code)
                });
            }
        }
        let mut written = BTreeMap::new();
        for (ticket, put) in &self.puts {
            let (field, value) = match put {
                Put::Number("total", whole) if whole.value > 9 => {
                    return Answer::Refused("core.out_of_range".to_owned());
                }
                Put::Number(field, whole) => (*field, json!(whole.value)),
                Put::Note(Words::Person) if long => {
                    return Answer::Refused("core.contract".to_owned());
                }
                Put::Note(words) => ("note", json!(words.value(person))),
                Put::Day { given } => ("day", json!(if *given { GIVEN } else { EPOCH })),
            };
            written.insert(format!("{ticket}.{field}"), value);
        }
        Answer::Written(written)
    }
}

#[derive(Debug, PartialEq)]
enum Answer {
    Refused(String),
    Written(BTreeMap<String, Value>),
}

fn rules_mut<'a>(action: &'a mut Map<String, Value>, out: &mut Vec<&'a mut Value>) {
    for (part, value) in action.iter_mut() {
        if part != "writes" && part != "preconditions" {
            continue;
        }
        for entry in value.as_array_mut().into_iter().flatten() {
            for (name, value) in entry.as_object_mut().into_iter().flatten() {
                if name == "rule" {
                    out.push(value);
                } else if name == "payload" {
                    out.extend(value.as_object_mut().into_iter().flat_map(Map::values_mut));
                }
            }
        }
    }
}

fn respell(value: &mut Value, names: &[String], all: &[String]) -> Option<()> {
    match value {
        Value::Array(items) => items
            .iter_mut()
            .try_for_each(|item| respell(item, names, all)),
        Value::Object(fields) => fields.iter_mut().try_for_each(|(key, value)| {
            if key == "param" {
                let name = names.get(usize::try_from(value.as_u64()?).ok()?)?;
                *value = json!(all.iter().position(|other| other == name)?);
                Some(())
            } else {
                respell(value, names, all)
            }
        }),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => Some(()),
    }
}

fn in_full(rule: &mut Value, inputs: &Map<String, Value>, slice: &Value) -> Option<()> {
    let names = rule
        .pointer("/program/params")?
        .as_array()?
        .iter()
        .map(|param| Some(param.get("name")?.as_str()?.to_owned()))
        .collect::<Option<Vec<_>>>()?;
    let all: Vec<String> = inputs.keys().cloned().collect();
    let program = rule.get_mut("program")?;
    respell(program, &names, &all)?;
    let params: Vec<Value> = inputs
        .iter()
        .map(|(name, ty)| json!({"name": name, "ty": ty}))
        .collect();
    program
        .as_object_mut()?
        .insert("params".into(), json!(params));
    let rule = rule.as_object_mut()?;
    rule.insert("params".into(), json!(inputs));
    rule.insert("slice".into(), slice.clone());
    Some(())
}

fn action_of(documents: &mut [Value]) -> Option<&mut Map<String, Value>> {
    documents
        .iter_mut()
        .find_map(|document| document.pointer_mut(ACTION))?
        .as_object_mut()
}

fn all_in_full(mut documents: Vec<Value>) -> Option<Vec<Value>> {
    let action = action_of(&mut documents)?;
    let mut inputs = action.get("inputSchema")?.as_object()?.clone();
    if let Some(given) = action.get("systemParams").and_then(Value::as_object) {
        inputs.extend(given.clone());
    }
    inputs.sort_keys();
    let slice = action.get("slice")?.clone();
    let mut rules = Vec::new();
    rules_mut(action, &mut rules);
    for rule in rules {
        in_full(rule, &inputs, &slice)?;
    }
    Some(documents)
}

fn rules(documents: &[Value]) -> ResultOf<Vec<RulePayloadV3>> {
    let mut documents = documents.to_vec();
    let mut found = Vec::new();
    rules_mut(action_of(&mut documents).ok_or("no action")?, &mut found);
    found
        .into_iter()
        .map(|rule| Ok(from_value(rule.take())?))
        .collect()
}

fn run(
    rule: &RulePayloadV3,
    given: &BTreeMap<String, norn_core::Value>,
    stored: &Stored,
) -> ResultOf<(ProgramFacts, norn_core::EvalReport)> {
    let aliases = rule
        .slice
        .iter()
        .map(|entry| (entry.name.clone(), ReadSource::Snapshot))
        .collect();
    let budget = V2_RULE_FUEL;
    let facts = ProgramFacts::admit_rule(rule, &CoreEnv { aliases, budget })?;
    let core = facts.admitted();
    let params = rule
        .program
        .params
        .iter()
        .map(|param| given.get(&param.name).cloned())
        .collect::<Option<Vec<_>>>()
        .ok_or("an input has no value")?;
    let value = |path: &ReadPath| {
        let row = path.hops.last().map_or(path.alias.as_str(), |hop| &hop.0);
        let place = format!("{row}.{}", path.property.0);
        stored.get(&place).copied().map(norn_core::Value::Int)
    };
    let reads = core
        .read_types()
        .keys()
        .map(|path| Some((path.clone(), value(path)?)))
        .collect::<Option<BTreeMap<_, _>>>()
        .ok_or("a field has no value")?;
    let inputs = ValidatedInputs::new(core, params, reads).map_err(|error| format!("{error:?}"))?;
    let report = eval(core, &inputs).map_err(|error| format!("{error:?}"))?;
    Ok((facts, report))
}

fn same_facts(drawn: &Drawn) -> ResultOf<()> {
    use norn_core::Value as Of;
    let short = documents(&drawn.source(""))?;
    let full = all_in_full(short.clone()).ok_or("the action has another form")?;
    assert_ne!(short, full);
    let mut given: BTreeMap<String, Of> = drawn
        .inputs
        .iter()
        .map(|(name, value)| ((*name).to_owned(), Of::Int(*value)))
        .collect();
    given.insert("idle".to_owned(), Of::Bool(true));
    given.insert("label".to_owned(), Of::Text(LABEL.to_owned()));
    given.insert(PERSON.to_owned(), Of::Text("lead".to_owned()));
    for (name, day) in [("day", GIVEN), (TODAY, EPOCH)] {
        let day = Date::parse(day).ok_or("not a date")?;
        given.insert(name.to_owned(), Of::Date(day));
    }
    let mut results = drawn.results("lead");
    for (one, two) in rules(&short)?.iter().zip(&rules(&full)?) {
        assert_eq!(one.rule_id, two.rule_id);
        let (facts, report) = run(one, &given, &drawn.stored)?;
        let (full_facts, full_report) = run(two, &given, &drawn.stored)?;
        let expected = results.remove(&one.rule_id).map(EvalExit::Value);
        assert_eq!(Some(&report.exit), expected.as_ref(), "{}", one.rule_id);
        assert_eq!(report, full_report, "{}", one.rule_id);
        assert_eq!(facts.total(), full_facts.total());
        assert_eq!(facts.over_budget(), full_facts.over_budget());
        assert_eq!(facts.escapes_output(), full_facts.escapes_output());
        let (core, full_core) = (facts.admitted(), full_facts.admitted());
        assert_eq!(core.report(), full_core.report());
        assert_eq!(core.range(), full_core.range());
        assert_eq!(core.footprints(), full_core.footprints());
        assert_eq!(core.read_types(), full_core.read_types());
        assert_eq!(core.match_reports(), full_core.match_reports());
    }
    assert!(results.is_empty(), "{results:?}");
    let findings = |documents: Vec<Value>| -> ResultOf<_> {
        let (_, artifacts, _) = installable(documents)?;
        Ok(norn_checker::v2_ext::check(&artifacts, &[]))
    };
    assert_eq!(findings(short)?, findings(full)?);
    Ok(())
}

#[test]
fn a_rule_gives_the_same_result_with_only_what_it_uses() {
    assert_hegel(96, |tc| {
        let drawn = Drawn::of(&tc);
        let outcome = same_facts(&drawn).map_err(|error| error.to_string());
        assert_eq!(outcome, Ok(()), "{}", drawn.source(""));
    });
}

struct Desk {
    model: Model,
    artifacts: Vec<ArtifactEnvelope>,
    install: InstalledDefinitionInput,
    policy: V2Policy,
}

impl ActionAuthorizer for Desk {
    fn v2_policy(&self) -> Option<&V2Policy> {
        Some(&self.policy)
    }
    fn authorize(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
    fn authorize_read_type(&self, _: &ActionReadTypeAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
    fn authorize_read(&self, _: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
    fn reveals_marking(&self, actor: &str, id: &str) -> bool {
        actor.starts_with("lead") && id == PRIVATE
    }
    fn declassifies_marking(&self, actor: &str, id: &str) -> bool {
        actor.starts_with("lead") && id == PRIVATE
    }
}

#[derive(Debug, PartialEq)]
struct Seen {
    outcome: Result<ActionCallRecord, (String, String)>,
    rows: BTreeMap<&'static str, FactState>,
    markings: BTreeMap<(&'static str, String), Option<BTreeSet<String>>>,
    receipts: Vec<Value>,
}

fn key_of(name: &str) -> FactKey {
    FactKey::new(if name == "board" { BOARD } else { TICKET }, name)
}

impl Desk {
    fn of(documents: Vec<Value>) -> ResultOf<Self> {
        let (model, artifacts, install): Installable = installable(documents)?;
        let policy = V2Policy::from_artifacts(&artifacts)?;
        Ok(Self {
            model,
            artifacts,
            install,
            policy,
        })
    }

    fn filled(&self, dir: &tempfile::TempDir, drawn: &Drawn) -> ResultOf<Cell> {
        let mut cell = Cell::open(
            &dir.path().join("cell.db"),
            self.model.clone(),
            StoreOptions::default(),
            "example/dev",
            |_| RuntimeObject::new(),
        )?;
        cell.install_definitions(self.model.clone(), self.install.clone(), Some(0))?;
        cell.advance_to(LogicalTime::from_millis(100));
        let number = |place: String| drawn.stored.get(&place).copied().unwrap_or(0);
        let mut rows = vec![("board", json!({"rank": number("board.rank".to_owned())}))];
        for ticket in TICKETS {
            let values = json!({
                "level": number(format!("{ticket}.level")),
                "rank": number(format!("{ticket}.rank")),
                "secret": number(format!("{ticket}.secret")),
                "total": 1, "kept": 2, "note": "before", "day": EPOCH,
            });
            rows.push((ticket, values));
        }
        let mut commit = CellCommit::empty();
        for (name, values) in rows {
            commit.writes.push(FactWrite {
                key: key_of(name),
                expected: FactVersion::ABSENT,
                mutation: FactMutation::Put {
                    values: from_value(values)?,
                },
            });
        }
        for ticket in TICKETS {
            commit.links.push(LinkWrite {
                key: LinkKey::new(key_of(ticket), "board", key_of("board")),
                expected: FactVersion::ABSENT,
                mutation: LinkMutation::Add {
                    values: RuntimeObject::new(),
                },
            });
        }
        cell.commit(commit)?;
        Ok(cell)
    }

    fn change(&self, drawn: &Drawn, person: &str) -> ResultOf<Seen> {
        let dir = tempfile::tempdir()?;
        let mut cell = self.filled(&dir, drawn)?;
        let before = cell.owner().read().receipts()?.len();
        let document = self
            .artifacts
            .iter()
            .find(|document| document.artifact_id == "desk.change.action")
            .ok_or("no such action")?;
        let action: ActionRoot = document.payload.to_json_value().decode()?;
        let mut request = call(&action, "desk.change.action", "change");
        person.clone_into(&mut request.actor);
        let ids: BTreeMap<&str, &str> = drawn
            .pinned()
            .into_iter()
            .map(|name| (name, name))
            .collect();
        let mut input = json!({"day": GIVEN, "idle": true, "label": LABEL});
        for (name, value) in &drawn.inputs {
            input
                .as_object_mut()
                .ok_or("no input")?
                .insert((*name).to_owned(), json!(value));
        }
        request.input = from_value(json!({"ids": ids, "input": input}))?;
        let catalog = self
            .model
            .type_catalog()
            .with_governing_laws(self.model.law_artifacts());
        let done =
            cell.with_definitions_version(1, |cell| commit_action(cell, &catalog, &request, self))?;
        let outcome = match done {
            Ok(ActionOutcome::Committed { record, .. }) => Ok(record),
            Ok(ActionOutcome::Replayed { .. }) => return Err("the action was replayed".into()),
            Err(refused) => Err((refused.refusal().code, format!("{refused:?}"))),
        };
        let (mut rows, mut markings) = (BTreeMap::new(), BTreeMap::new());
        for name in TICKETS.into_iter().chain(["board"]) {
            let row = cell.load(&key_of(name))?;
            for field in row.values.iter().flat_map(RuntimeObject::keys) {
                let found = cell.fact_property_markings(
                    &key_of(name),
                    row.version,
                    Some(&[field.as_str()]),
                )?;
                markings.insert((name, field.clone()), found);
            }
            rows.insert(name, row);
        }
        let mut receipts = Vec::new();
        for receipt in cell.owner().read().receipts()?.iter().skip(before) {
            let mut body = to_value(&receipt.body)?;
            body.as_object_mut()
                .and_then(|body| body.remove("ledgerHead"))
                .ok_or("a receipt has another form")?;
            receipts.push(body);
        }
        Ok(Seen {
            outcome,
            rows,
            markings,
            receipts,
        })
    }
}

fn answered(seen: &Seen, drawn: &Drawn) -> ResultOf<Answer> {
    if let Err((code, _)) = &seen.outcome {
        return Ok(Answer::Refused(code.clone()));
    }
    let mut written = BTreeMap::new();
    for (ticket, put) in &drawn.puts {
        let field = match put {
            Put::Number(field, _) => *field,
            Put::Note(_) => "note",
            Put::Day { .. } => "day",
        };
        let row = seen.rows.get(ticket).and_then(|row| row.values.as_ref());
        let value = row.and_then(|row| row.get(field)).ok_or("no value")?;
        written.insert(format!("{ticket}.{field}"), to_value(value)?);
    }
    Ok(Answer::Written(written))
}

fn same_change(drawn: &Drawn, name: &str, person: &str) -> ResultOf<bool> {
    let short = documents(&drawn.source(""))?;
    let full = all_in_full(short.clone()).ok_or("the action has another form")?;
    let desk = Desk::of(short)?;
    let one = desk.change(drawn, person)?;
    let two = Desk::of(full)?.change(drawn, person)?;
    let marked = drawn.numbers().any(|number| number.secret);
    if !marked {
        assert_eq!(answered(&one, drawn)?, drawn.answer(person));
    }
    if person.len() <= LONGEST || !drawn.names_the_person() {
        assert_eq!(one, two);
        return Ok(one.outcome.is_ok());
    }
    let code = |seen: &Seen| seen.outcome.as_ref().err().map(|(code, _)| code.clone());
    let usual = desk.change(drawn, name)?;
    let contract = "core.contract".to_owned();
    let refused = code(&usual)
        .filter(|code| code.starts_with("ifc."))
        .unwrap_or_else(|| contract.clone());
    assert_eq!(code(&two).as_ref(), Some(&refused));
    if drawn.answer(person) == Answer::Refused(contract) {
        assert_eq!(code(&one), Some(refused));
    } else {
        assert_eq!(code(&one), code(&usual));
        assert_eq!(one.rows, usual.rows);
        assert_eq!(one.markings, usual.markings);
    }
    Ok(one.outcome.is_ok())
}

#[test]
fn an_action_does_the_same_with_only_what_its_rules_use() {
    assert_hegel(96, |tc| {
        let drawn = Drawn::of(&tc);
        let name = one_of(&tc, &["lead", "clerk", "blocked"]);
        let length = tc.draw(gs::sampled_from(vec![0, 0, LONGEST, TOO_LONG]));
        let person = format!("{name:x<length$}");
        let outcome = same_change(&drawn, name, &person).map_err(|error| error.to_string());
        assert!(outcome.is_ok(), "{outcome:?} {person} {}", drawn.source(""));
    });
}

#[test]
fn a_long_name_stops_only_the_rules_that_use_it() {
    assert_hegel(32, |tc| {
        let drawn = Drawn::of(&tc).with_the_person_in_an_unused_reason();
        let person = format!("{:x<TOO_LONG$}", "lead");
        let outcome = same_change(&drawn, "lead", &person).map_err(|error| error.to_string());
        assert_eq!(outcome, Ok(true), "{}", drawn.source(""));
    });
}

fn whole_number() -> Value {
    json!({"kind": "int", "lo": 0, "hi": 9})
}

fn own_lists(drawn: &Drawn) -> ResultOf<()> {
    let compiled = documents(&drawn.source(WIDE_LAW))?;
    let action = compiled
        .iter()
        .find_map(|document| document.pointer(ACTION))
        .ok_or("no action")?;
    let text = json!({"kind": "text", "maxBytes": 256});
    let inputs = json!({
        "a": whole_number(), "b": whole_number(), "c": whole_number(),
        "day": {"kind": "date"}, "idle": {"kind": "bool"}, "label": text,
    });
    assert_eq!(action.get("inputSchema"), Some(&inputs));
    let mut given = Map::new();
    if drawn.names_the_person() {
        given.insert(PERSON.to_owned(), text);
    }
    if drawn.uses_today() {
        given.insert(TODAY.to_owned(), json!({"kind": "date"}));
    }
    let listed = action.get("systemParams").cloned();
    assert_eq!(listed.unwrap_or_else(|| json!({})), Value::Object(given));
    let read: BTreeSet<&str> = drawn.numbers().filter_map(|number| number.row).collect();
    let entry = |name: &str| {
        if name == "board" {
            json!({"name": name, "objectType": BOARD,
                "key": {"link": {"from": "first", "link": "board"}}})
        } else {
            json!({"name": name, "objectType": TICKET, "key": "triggerObject"})
        }
    };
    let others = read.into_iter().filter(|name| *name != "first");
    let slice: Vec<Value> = std::iter::once("first").chain(others).map(entry).collect();
    assert_eq!(action.get("slice"), Some(&json!(slice)));
    let laws: Vec<&Value> = compiled
        .iter()
        .filter_map(|document| document.pointer(LAWS))
        .collect();
    let wide = json!([{
        "ruleId": "desk.wide", "ruleVersion": "3", "output": {"kind": "bool"},
        "params": {"a": whole_number(), "b": whole_number()},
        "slice": [{"name": "row", "objectType": TICKET, "key": "triggerObject"}],
        "program": {
            "params": [
                {"name": "a", "ty": whole_number()}, {"name": "b", "ty": whole_number()},
            ],
            "body": {"result": 0, "lets": [{
                "id": 0, "ty": {"kind": "bool"},
                "op": {"kind": "const", "value": {"kind": "bool", "value": true}},
            }]},
        },
    }]);
    assert_eq!(laws, [&wide]);
    Ok(())
}

#[test]
fn an_action_and_its_laws_keep_their_own_lists() {
    assert_hegel(64, |tc| {
        let drawn = Drawn::of(&tc);
        let outcome = own_lists(&drawn).map_err(|error| error.to_string());
        assert_eq!(outcome, Ok(()), "{}", drawn.source(WIDE_LAW));
    });
}
