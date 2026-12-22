use std::collections::{BTreeMap, BTreeSet};

use norn_checker::{Diagnostic, Span};
use norn_datalog::{
    Atom, Budget, ExecBudget, Facts, Literal, Mode as RuleMode, Predicate, Program, RelationKind,
    Rule, Term, Value, Version, evaluate,
};
use serde::{Deserialize, Serialize};

pub const SURFACES_FORMAT: &str = "norn-ui-surfaces/1";
pub const EXCEPTIONS_FORMAT: &str = "norn-ui-exceptions/1";
pub const MAX_EXCEPTION_DAYS: i64 = 92;

pub const UNHOSTED: &str = "ui.coverage.unhosted";
pub const UNBOUND: &str = "ui.coverage.unbound";
pub const BLOCKED: &str = "ui.coverage.blocked";
pub const UNREACHABLE: &str = "ui.coverage.unreachable";
pub const NO_OUTCOME: &str = "ui.coverage.no_outcome";
pub const UNKNOWN: &str = "ui.coverage.unknown";
pub const EXPIRED: &str = "ui.coverage.expired";
pub const STALE: &str = "ui.coverage.stale";
pub const INVALID: &str = "ui.coverage.invalid";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    See,
    Do,
    Author,
}

impl Mode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::See => "see",
            Self::Do => "do",
            Self::Author => "author",
        }
    }

    const fn outcomes(self) -> &'static [Outcome] {
        match self {
            Self::See => &[Outcome::Shown],
            Self::Do | Self::Author => &[Outcome::Committed, Outcome::Refused],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Shown,
    Committed,
    Refused,
}

impl Outcome {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Shown => "shown",
            Self::Committed => "committed",
            Self::Refused => "refused",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Need {
    Screen(Mode),
    Host(Mode),
    None,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Capability {
    pub id: String,
    pub need: Need,
}

impl Capability {
    #[must_use]
    pub fn new(id: impl Into<String>, need: Need) -> Self {
        Self {
            id: id.into(),
            need,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Admission {
    pub capability: String,
    pub mode: Mode,
    pub site: String,
    #[serde(default)]
    pub blocked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub id: String,
    pub admits: Vec<Admission>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Control {
    pub page: String,
    pub binding: String,
    pub site: String,
    pub outcomes: BTreeSet<Outcome>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Surfaces {
    pub format: String,
    pub sources: BTreeMap<String, Vec<String>>,
    pub roots: Vec<String>,
    pub links: BTreeMap<String, Vec<String>>,
    pub bindings: Vec<Binding>,
    pub controls: Vec<Control>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exception {
    pub subject: String,
    pub mode: Mode,
    pub owner: String,
    pub reason: String,
    pub expires: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exceptions {
    pub format: String,
    pub exceptions: Vec<Exception>,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub needed: usize,
    pub covered: usize,
    pub excepted: usize,
    pub diagnostics: Vec<Diagnostic>,
}

impl Report {
    #[must_use]
    pub fn diagnostics_json(&self) -> Vec<serde_json::Value> {
        self.diagnostics.iter().map(Diagnostic::to_json).collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Day(i64);

impl Day {
    #[must_use]
    pub const fn from_unix_days(days: i64) -> Self {
        Self(days)
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split('-');
        let (year, month, day) = (parts.next()?, parts.next()?, parts.next()?);
        if parts.next().is_some()
            || (year.len(), month.len(), day.len()) != (4, 2, 2)
            || !text.bytes().all(|b| b == b'-' || b.is_ascii_digit())
        {
            return None;
        }
        let (year, month, day): (i64, i64, i64) =
            (year.parse().ok()?, month.parse().ok()?, day.parse().ok()?);
        let length = month_length(year, month)?;
        if year < 1970 || !(1..=length).contains(&day) {
            return None;
        }
        let before = (1970..year)
            .flat_map(|year| (1..=12).map(move |month| (year, month)))
            .chain((1..month).map(|month| (year, month)))
            .filter_map(|(year, month)| month_length(year, month));
        Some(Self(before.chain([day, -1]).sum()))
    }
}

fn month_length(year: i64, month: i64) -> Option<i64> {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => Some(31),
        4 | 6 | 9 | 11 => Some(30),
        2 if leap => Some(29),
        2 => Some(28),
        _ => None,
    }
}

fn text(value: &str) -> Value {
    Value::Text(value.to_owned())
}

fn atom(predicate: &str, terms: &[&str]) -> Atom {
    Atom {
        predicate: predicate.to_owned(),
        terms: terms
            .iter()
            .map(|name| Term::Variable((*name).to_owned()))
            .collect(),
    }
}

const INPUTS: &[(&str, usize)] = &[
    ("known", 1),
    ("need", 2),
    ("hosted", 1),
    ("admits", 3),
    ("blocked", 2),
    ("control", 3),
    ("offers", 2),
    ("expects", 2),
    ("root", 1),
    ("link", 2),
];

type Clause = (
    &'static str,
    &'static [&'static str],
    &'static [(&'static str, &'static [&'static str])],
    &'static [(&'static str, &'static [&'static str])],
);

const CLAUSES: &[Clause] = &[
    ("reach", &["P"], &[("root", &["P"])], &[]),
    (
        "reach",
        &["Q"],
        &[("reach", &["P"]), ("link", &["P", "Q"])],
        &[],
    ),
    ("bound", &["C", "M"], &[("admits", &["B", "C", "M"])], &[]),
    (
        "served",
        &["C", "M", "B"],
        &[("admits", &["B", "C", "M"])],
        &[("blocked", &["B", "C"])],
    ),
    ("relayed", &["C", "M"], &[("served", &["C", "M", "B"])], &[]),
    (
        "held",
        &["C", "M", "K"],
        &[
            ("served", &["C", "M", "B"]),
            ("control", &["K", "P", "B"]),
            ("reach", &["P"]),
        ],
        &[],
    ),
    ("touched", &["C", "M"], &[("held", &["C", "M", "K"])], &[]),
    (
        "short",
        &["K", "M", "O"],
        &[("control", &["K", "P", "B"]), ("expects", &["M", "O"])],
        &[("offers", &["K", "O"])],
    ),
    ("lacking", &["K", "M"], &[("short", &["K", "M", "O"])], &[]),
    (
        "done",
        &["C", "M"],
        &[("held", &["C", "M", "K"])],
        &[("lacking", &["K", "M"])],
    ),
    (
        "unhosted",
        &["C", "M"],
        &[("need", &["C", "M"])],
        &[("hosted", &["C"])],
    ),
    (
        "unbound",
        &["C", "M"],
        &[("need", &["C", "M"]), ("hosted", &["C"])],
        &[("bound", &["C", "M"])],
    ),
    (
        "refused",
        &["C", "M"],
        &[
            ("need", &["C", "M"]),
            ("hosted", &["C"]),
            ("bound", &["C", "M"]),
        ],
        &[("relayed", &["C", "M"])],
    ),
    (
        "unreachable",
        &["C", "M"],
        &[
            ("need", &["C", "M"]),
            ("hosted", &["C"]),
            ("relayed", &["C", "M"]),
        ],
        &[("touched", &["C", "M"])],
    ),
    (
        "silent",
        &["C", "M"],
        &[
            ("need", &["C", "M"]),
            ("hosted", &["C"]),
            ("touched", &["C", "M"]),
        ],
        &[("done", &["C", "M"])],
    ),
    (
        "unknown",
        &["C", "M"],
        &[("admits", &["B", "C", "M"])],
        &[("known", &["C"])],
    ),
];

fn program() -> Program {
    let mut predicates: Vec<Predicate> = INPUTS
        .iter()
        .map(|(name, arity)| Predicate {
            name: (*name).to_owned(),
            arity: *arity,
            kind: RelationKind::Input,
        })
        .collect();
    let derived: BTreeMap<&str, usize> = CLAUSES
        .iter()
        .map(|(head, terms, _, _)| (*head, terms.len()))
        .collect();
    predicates.extend(derived.into_iter().map(|(name, arity)| Predicate {
        name: name.to_owned(),
        arity,
        kind: RelationKind::Derived,
    }));
    let rules = CLAUSES
        .iter()
        .enumerate()
        .map(|(index, (head, terms, positive, negative))| Rule {
            id: format!("coverage_{head}_{index}"),
            mode: RuleMode::Validation,
            head: atom(head, terms),
            body: positive
                .iter()
                .map(|(name, vars)| Literal::Positive(atom(name, vars)))
                .chain(
                    negative
                        .iter()
                        .map(|(name, vars)| Literal::Negative(atom(name, vars))),
                )
                .collect(),
        })
        .collect();
    Program {
        version: Version::V1,
        predicates,
        rules,
    }
}

fn facts(inventory: &[Capability], surfaces: &Surfaces) -> Facts {
    let mut facts: Facts = INPUTS
        .iter()
        .map(|(name, _)| ((*name).to_owned(), Vec::new()))
        .collect();
    let mut push = |name: &str, tuple: Vec<Value>| {
        facts.entry(name.to_owned()).or_default().push(tuple);
    };
    for capability in inventory {
        push("known", vec![text(&capability.id)]);
        match capability.need {
            Need::Screen(mode) => {
                push("need", vec![text(&capability.id), text(mode.as_str())]);
                push("hosted", vec![text(&capability.id)]);
            }
            Need::Host(mode) => push("need", vec![text(&capability.id), text(mode.as_str())]),
            Need::None => push("hosted", vec![text(&capability.id)]),
        }
    }
    for binding in &surfaces.bindings {
        for admission in &binding.admits {
            push(
                "admits",
                vec![
                    text(&binding.id),
                    text(&admission.capability),
                    text(admission.mode.as_str()),
                ],
            );
            if admission.blocked {
                push(
                    "blocked",
                    vec![text(&binding.id), text(&admission.capability)],
                );
            }
        }
    }
    for control in &surfaces.controls {
        push(
            "control",
            vec![
                text(&control.site),
                text(&control.page),
                text(&control.binding),
            ],
        );
        for outcome in &control.outcomes {
            push("offers", vec![text(&control.site), text(outcome.as_str())]);
        }
    }
    for mode in [Mode::See, Mode::Do, Mode::Author] {
        for outcome in mode.outcomes() {
            push("expects", vec![text(mode.as_str()), text(outcome.as_str())]);
        }
    }
    for root in &surfaces.roots {
        push("root", vec![text(root)]);
    }
    for (page, targets) in &surfaces.links {
        for target in targets {
            push("link", vec![text(page), text(target)]);
        }
    }
    facts
}

type Gap = (String, Mode);

fn gap(tuple: &[Value]) -> Option<Gap> {
    let [Value::Text(subject), Value::Text(mode)] = tuple else {
        return None;
    };
    let mode = [Mode::See, Mode::Do, Mode::Author]
        .into_iter()
        .find(|candidate| candidate.as_str() == mode)?;
    Some((subject.clone(), mode))
}

const STAGES: &[(&str, &str, &str)] = &[
    ("unhosted", UNHOSTED, "no running host reaches it"),
    ("unbound", UNBOUND, "no admitted binding calls it"),
    (
        "refused",
        BLOCKED,
        "every binding for it is blocked by its gateway",
    ),
    (
        "unreachable",
        UNREACHABLE,
        "no control on a reachable page uses it",
    ),
    (
        "silent",
        NO_OUTCOME,
        "no reachable control shows every outcome it needs",
    ),
    (
        "unknown",
        UNKNOWN,
        "a screen calls it but the engine does not declare it",
    ),
];

fn finding(code: &str, subject: &str, mode: Mode, detail: &str) -> Diagnostic {
    Diagnostic::error_at(
        code,
        format!("{} {subject}: {detail}", mode.as_str()),
        Span::from_segments(["coverage", mode.as_str(), subject]),
    )
}

fn site(surfaces: &Surfaces, code: &str, gap: &Gap) -> String {
    let admission = surfaces
        .bindings
        .iter()
        .flat_map(|binding| binding.admits.iter().map(move |admits| (binding, admits)))
        .find(|(_, admits)| admits.capability == gap.0 && admits.mode == gap.1);
    let Some((binding, admits)) = admission else {
        return String::new();
    };
    let control = surfaces
        .controls
        .iter()
        .find(|control| control.binding == binding.id)
        .filter(|_| code == NO_OUTCOME);
    let place = control.map_or(&admits.site, |control| &control.site);
    format!(" ({} at {place})", binding.id)
}

fn shape_errors(surfaces: &Surfaces, inventory: &[Capability]) -> Vec<String> {
    let mut errors = Vec::new();
    if surfaces.format != SURFACES_FORMAT {
        errors.push(format!("surfaces format must be {SURFACES_FORMAT}"));
    }
    if surfaces.roots.is_empty() {
        errors.push("surfaces declare no root page".to_owned());
    }
    let mut known = BTreeSet::new();
    for capability in inventory {
        if !known.insert(&capability.id) {
            errors.push(format!("capability {} is declared twice", capability.id));
        }
    }
    let mut bindings = BTreeSet::new();
    for binding in &surfaces.bindings {
        if !bindings.insert(binding.id.as_str()) {
            errors.push(format!("binding {} is declared twice", binding.id));
        }
    }
    let mut sites = BTreeSet::new();
    for control in &surfaces.controls {
        if !bindings.contains(control.binding.as_str()) {
            errors.push(format!(
                "control {} uses unknown binding {}",
                control.site, control.binding
            ));
        }
        if !sites.insert(control.site.as_str()) {
            errors.push(format!("control {} is declared twice", control.site));
        }
    }
    errors
}

fn exception_error(exception: &Exception, today: Day) -> Option<(&'static str, String)> {
    if [&exception.subject, &exception.owner, &exception.reason]
        .iter()
        .any(|field| field.trim().is_empty())
        || exception.subject.contains('*')
    {
        return Some((
            INVALID,
            "an exception names one subject, an owner and a reason".to_owned(),
        ));
    }
    let Some(expires) = Day::parse(&exception.expires) else {
        return Some((
            INVALID,
            format!("expiry {} is not a YYYY-MM-DD date", exception.expires),
        ));
    };
    if expires < today {
        return Some((
            EXPIRED,
            format!(
                "exception owned by {} expired on {}",
                exception.owner, exception.expires
            ),
        ));
    }
    (expires.0.saturating_sub(today.0) > MAX_EXCEPTION_DAYS).then(|| {
        (
            INVALID,
            format!(
                "expiry {} is more than {MAX_EXCEPTION_DAYS} days away",
                exception.expires
            ),
        )
    })
}

#[must_use]
pub fn check_coverage(
    inventory: &[Capability],
    surfaces: &Surfaces,
    exceptions: &Exceptions,
    today: Day,
) -> Report {
    let invalid =
        |detail: String| Diagnostic::error_at(INVALID, detail, Span::from_segments(["coverage"]));
    let mut errors = shape_errors(surfaces, inventory);
    if exceptions.format != EXCEPTIONS_FORMAT {
        errors.push(format!("exceptions format must be {EXCEPTIONS_FORMAT}"));
    }
    let evaluation = evaluate(
        &program(),
        &facts(inventory, surfaces),
        Budget::default(),
        ExecBudget::default(),
    );
    let evaluation = match evaluation {
        Ok(evaluation) if errors.is_empty() => evaluation,
        Ok(_) => {
            return Report {
                diagnostics: errors.into_iter().map(invalid).collect(),
                ..Report::default()
            };
        }
        Err(error) => {
            errors.push(format!("coverage rule refused its facts: {error:?}"));
            return Report {
                diagnostics: errors.into_iter().map(invalid).collect(),
                ..Report::default()
            };
        }
    };

    let mut gaps: BTreeMap<Gap, (&str, &str)> = BTreeMap::new();
    for (relation, code, detail) in STAGES {
        for found in evaluation.tuples(relation).iter().filter_map(|t| gap(t)) {
            gaps.insert(found, (code, detail));
        }
    }
    let needed: BTreeSet<Gap> = inventory
        .iter()
        .filter_map(|capability| match capability.need {
            Need::Screen(mode) | Need::Host(mode) => Some((capability.id.clone(), mode)),
            Need::None => None,
        })
        .collect();
    let covered = needed
        .iter()
        .filter(|need| !gaps.contains_key(*need))
        .count();

    let mut diagnostics = Vec::new();
    let mut seen = BTreeSet::new();
    let mut excepted = BTreeSet::new();
    for exception in &exceptions.exceptions {
        let key = (exception.subject.clone(), exception.mode);
        let refusal = if !seen.insert(key.clone()) {
            Some((INVALID, "the exception is listed twice".to_owned()))
        } else if let Some(refusal) = exception_error(exception, today) {
            Some(refusal)
        } else if gaps.contains_key(&key) {
            None
        } else {
            Some((STALE, "the exception no longer matches a gap".to_owned()))
        };
        if let Some((code, detail)) = refusal {
            diagnostics.push(finding(code, &exception.subject, exception.mode, &detail));
        } else {
            gaps.remove(&key);
            excepted.insert(key);
        }
    }
    for (found, (code, detail)) in &gaps {
        let detail = format!("{detail}{}", site(surfaces, code, found));
        diagnostics.push(finding(code, &found.0, found.1, &detail));
    }
    Report {
        needed: needed.len(),
        covered,
        excepted: excepted.len(),
        diagnostics,
    }
}

fn ids<'a>(value: Option<&'a serde_json::Value>, key: &str) -> Vec<&'a str> {
    value
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| item.get(key).and_then(serde_json::Value::as_str))
        .collect()
}

#[must_use]
pub fn model_inventory(artifacts: &[serde_json::Value]) -> Vec<Capability> {
    let mut found = BTreeSet::new();
    for artifact in artifacts {
        let Some(extension) = artifact.pointer("/payload/extensions/norn.v2~11.0.0") else {
            continue;
        };
        if extension.get("synthesizedStub") == Some(&serde_json::Value::Bool(true)) {
            continue;
        }
        let mut add = |family: &str, id: &str, mode| {
            found.insert(Capability::new(
                format!("{family}:{id}"),
                Need::Screen(mode),
            ));
        };
        if let Some(name) = extension
            .pointer("/object/name")
            .and_then(serde_json::Value::as_str)
        {
            add("object", name, Mode::See);
            for state in extension
                .pointer("/object/lifecycle/states")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(serde_json::Value::as_str)
            {
                add("state", &format!("{name}.{state}"), Mode::See);
            }
        }
        if let Some(action) = extension
            .pointer("/action/contract/actionId")
            .and_then(serde_json::Value::as_str)
        {
            add("action", action, Mode::Do);
        }
        for view in ids(extension.get("views"), "viewId") {
            add("view", view, Mode::See);
        }
        for refusal in ids(extension.get("refusals"), "code") {
            add("refusal", refusal, Mode::See);
        }
    }
    found.into_iter().collect()
}
