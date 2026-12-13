use super::finite::{Bounds, Row, snapshot_of};
use super::graph::{Graph, build_within};
use crate::grades::Grade;
use crate::obligations::explicit::{Budget, Halt, Meter, System, explore};
use crate::{EffectiveCatalog, EffectiveKind, EffectiveObjectType};
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, LawModality, LawResponse, PropertyType, RuntimeValue,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[path = "inventory.rs"]
mod inventory;
pub use inventory::check_lifecycles_within;

pub const DEAD_STATE: &str = "domain.lifecycle.dead_state";
pub const DEAD_TRANSITION: &str = "domain.lifecycle.dead_transition";
pub const LAW_REFUSED_TRANSITION: &str = "domain.lifecycle.law_refused_transition";
pub const NO_LAWFUL_INITIAL: &str = "domain.lifecycle.no_lawful_initial";

pub const FINITE_EXHAUSTIVE: &str = "finite-exhaustive";

const MAX_DOMAIN: usize = 16;
const MAX_ROWS: usize = 4_096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DerivedFinding {
    pub code: &'static str,
    pub message: String,
    pub witness: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LifecycleCheck {
    pub object_type: String,
    pub property: String,
    pub grade: Grade,
    pub fragment: Option<&'static str>,
    pub reason: String,
    pub domains: BTreeMap<String, Vec<String>>,
    pub rows: usize,
    pub reachable: usize,
    pub steps: u64,
    pub findings: Vec<DerivedFinding>,
    inventory: inventory::Inventory,
}

impl LifecycleCheck {
    fn unknown(object_type: &str, property: &str, reason: String) -> Self {
        Self {
            object_type: object_type.to_owned(),
            property: property.to_owned(),
            grade: Grade::Unknown,
            fragment: None,
            reason,
            domains: BTreeMap::new(),
            rows: 0,
            reachable: 0,
            steps: 0,
            findings: Vec::new(),
            inventory: inventory::Inventory::default(),
        }
    }

    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "kind": "lifecycle",
            "inventory": self.inventory_json(),
            "objectType": self.object_type,
            "property": self.property,
            "grade": self.grade.as_str(),
            "fragment": self.fragment,
            "reason": self.reason,
            "domains": self.domains,
            "rows": self.rows,
            "reachable": self.reachable,
            "steps": self.steps,
            "findings": self.findings.iter().map(|finding| json!({
                "code": finding.code,
                "message": finding.message,
                "witness": finding.witness,
            })).collect::<Vec<_>>(),
        })
    }
}

struct Rows {
    initial: Vec<usize>,
    adjacency: BTreeMap<usize, Vec<(String, usize)>>,
}

impl System for Rows {
    type State = usize;
    type Label = String;

    fn initial(&self) -> Result<Vec<usize>, Halt> {
        Ok(self.initial.clone())
    }

    fn successors(
        &self,
        state: &usize,
        meter: &mut Meter,
        out: &mut Vec<(String, usize)>,
    ) -> Result<(), Halt> {
        for (transition, to) in self.adjacency.get(state).map_or(&[][..], Vec::as_slice) {
            meter.step()?;
            out.push((transition.clone(), *to));
        }
        Ok(())
    }

    fn state_bytes(&self) -> u64 {
        64
    }
}

const BUDGET: Budget = Budget {
    max_steps: 262_144,
    max_states: MAX_ROWS,
    max_depth: MAX_ROWS,
    max_memory_bytes: 8 * 1024 * 1024,
};

pub const WORK: u64 = 4_000_000;

#[derive(Debug)]
pub struct Work {
    limit: u64,
    left: u64,
}

impl Work {
    #[must_use]
    pub const fn new(units: u64) -> Self {
        Self {
            limit: units,
            left: units,
        }
    }

    fn charge(&mut self, units: usize, phase: &str) -> Result<(), String> {
        let units = u64::try_from(units).unwrap_or(u64::MAX);
        if let Some(left) = self.left.checked_sub(units) {
            self.left = left;
            Ok(())
        } else {
            self.left = 0;
            Err(format!(
                "derived-check work budget exhausted during {phase}"
            ))
        }
    }
}

#[must_use]
pub fn check_lifecycles(
    pool: &[ArtifactEnvelope],
    registry: &BTreeSet<norn_ir::PropertyTypeName>,
) -> Vec<LifecycleCheck> {
    check_lifecycles_within(pool, registry, &mut Work::new(WORK))
}

struct Context<'a> {
    pool: &'a [ArtifactEnvelope],
    registry: &'a BTreeSet<norn_ir::PropertyTypeName>,
    catalog: &'a EffectiveCatalog,
    object: &'a EffectiveObjectType,
    property: &'a str,
    laws: &'a [(&'a ArtifactEnvelope, norn_ir::LawIR)],
}

struct Derived {
    domains: BTreeMap<String, Vec<String>>,
    finite: bool,
    mutable: Vec<String>,
}

fn derive_domains(context: &Context<'_>, work: &mut Work) -> Result<Derived, String> {
    let (object, property) = (context.object, context.property);
    let sources = deciding_sources(object, context.laws)?;
    let guard_programs = object
        .lifecycles
        .iter()
        .flat_map(|machine| &machine.lifecycle.transitions)
        .flat_map(|transition| &transition.guards);
    let guard_bytes = guard_programs
        .map(|guard| {
            norn_canonical::serialize_json_verbatim(guard).map_or(usize::MAX, |bytes| bytes.len())
        })
        .sum::<usize>();
    let source_bytes = sources
        .iter()
        .map(String::len)
        .sum::<usize>()
        .saturating_add(guard_bytes);
    work.charge(
        object
            .properties
            .len()
            .saturating_mul(source_bytes.saturating_mul(4).saturating_add(16)),
        "domain expansion",
    )?;
    let mut read: BTreeSet<String> = BTreeSet::new();
    for transition in object
        .lifecycles
        .iter()
        .flat_map(|machine| &machine.lifecycle.transitions)
    {
        for path in transition.guard_reads() {
            if path.alias != "self" || !path.hops.is_empty() {
                return Err("lifecycle guard contains a non-local state read".into());
            }
            read.insert(path.property.as_str().to_owned());
        }
    }
    for source in &sources {
        read.extend(reads(source).ok_or("a guard or law does not parse")?);
    }
    let mut derived = Derived {
        domains: BTreeMap::new(),
        finite: true,
        mutable: Vec::new(),
    };
    for field in &object.properties {
        if field.id.as_str() == property {
            continue;
        }
        let decides = object.invariants.is_declared() || read.contains(field.id.as_str());
        if decides && !field.immutable_after_create() {
            derived.mutable.push(field.id.as_str().to_owned());
        }
        let (values, complete) = domain(field, decides, &sources)?;
        derived.finite = derived.finite && complete;
        derived.domains.insert(field.id.as_str().to_owned(), values);
    }
    Ok(derived)
}

fn check_one(context: &Context<'_>, work: &mut Work) -> LifecycleCheck {
    let (object, property) = (context.object, context.property);
    let name = object.name.0.as_str();
    let derived = match derive_domains(context, work) {
        Ok(derived) => derived,
        Err(reason) => return LifecycleCheck::unknown(name, property, reason),
    };
    let rows = derived.domains.values().fold(
        object
            .lifecycle(property)
            .map_or(0, |machine| machine.states.len()),
        |rows, values| rows.saturating_mul(values.len()),
    );
    let unknown = |reason: String| {
        let mut check = LifecycleCheck::unknown(name, property, reason);
        check.domains.clone_from(&derived.domains);
        check
    };
    if rows > MAX_ROWS {
        return unknown(format!(
            "the derived space has {rows} rows, over the {MAX_ROWS}-row budget"
        ));
    }
    if let Err(reason) = work.charge(
        rows.saturating_mul(object.properties.len().saturating_add(1)),
        "graph construction",
    ) {
        return unknown(reason);
    }
    let bounds = Bounds {
        object_type: name.to_owned(),
        property: property.to_owned(),
        frozen: derived.domains.clone(),
        seed: 0,
    };
    let graph = match snapshot_of(context.pool, context.registry, context.catalog, &bounds) {
        Ok(Ok(snapshot)) => build_within(snapshot, property, &mut work.left)
            .map_err(|reason| format!("graph construction: {reason}")),
        Ok(Err(reason)) => Err(reason),
        Err(error) => Err(format!("{error:?}")),
    };
    let graph = match graph {
        Ok(graph) => graph,
        Err(reason) => return unknown(reason),
    };
    if let Err(reason) = work.charge(
        graph.edges.len().saturating_add(graph.initial.len()),
        "graph construction",
    ) {
        return unknown(reason);
    }
    let patched = patched_transitions(context.pool, name);
    let budget = Budget {
        max_steps: BUDGET.max_steps.min(work.left),
        ..BUDGET
    };
    let mut check = match explore_graph(&graph, name, property, &patched, work, &budget) {
        Ok(mut check) => {
            grade(&mut check, derived.finite, &derived.mutable);
            check
        }
        Err(reason) => LifecycleCheck::unknown(name, property, reason),
    };
    check.inventory.exploration = Some(budget);
    check.domains = derived.domains;
    check
}

fn grade(check: &mut LifecycleCheck, finite: bool, mutable: &[String]) {
    if finite && mutable.is_empty() {
        check.grade = Grade::Proved;
        check.fragment = Some(FINITE_EXHAUSTIVE);
        check.reason = "the whole finite state space was explored".into();
        return;
    }
    check.findings.retain(|finding| {
        [
            LAW_REFUSED_TRANSITION,
            crate::lifecycle_soundness::codes::FACT_REFUSED,
        ]
        .contains(&finding.code)
    });
    check.grade = Grade::Unknown;
    check.fragment = None;
    check.reason = if mutable.is_empty() {
        "numeric or text domains are sampled, not exhaustive".into()
    } else {
        format!("field mutable outside transitions: {}", mutable.join(", "))
    };
}

fn reads(source: &str) -> Option<BTreeSet<String>> {
    norn_expr::expression_read_paths(source, "self")
        .ok()
        .map(|paths| {
            paths
                .into_iter()
                .filter_map(|path| path.into_iter().next())
                .collect()
        })
}

fn deciding_sources(
    object: &EffectiveObjectType,
    laws: &[(&ArtifactEnvelope, norn_ir::LawIR)],
) -> Result<Vec<String>, String> {
    let mut sources = Vec::new();
    let is_a = |name: &str| {
        object.lineage.iter().any(|ty| ty.as_str() == name)
            || object.interfaces.iter().any(|ty| ty.as_str() == name)
    };
    for (_, law) in laws.iter().filter(|(_, law)| is_a(&law.subject)) {
        sources.extend(law.condition.iter().map(|c| c.as_str().to_owned()));
        if let LawModality::Until { predicate } = &law.modality {
            sources.push(predicate.as_str().to_owned());
        }
        match &law.response {
            LawResponse::Predicate { expression } => sources.push(expression.as_str().to_owned()),
            LawResponse::Invariant { .. }
            | LawResponse::TranslationPreserves { .. }
            | LawResponse::Action { .. }
            | LawResponse::Transition { .. } => {
                return Err("a governing law's response is not a row predicate".into());
            }
        }
    }
    Ok(sources)
}

fn literals(source: &str) -> (Vec<String>, Vec<String>) {
    let mut numbers = Vec::new();
    let mut texts = Vec::new();
    let mut rest = String::new();
    let mut chars = source.chars();
    while let Some(ch) = chars.next() {
        if ch == '\'' || ch == '"' {
            let mut text = String::new();
            while let Some(next) = chars.next() {
                if next == '\\' {
                    if let Some(escaped) = chars.next() {
                        text.push(escaped);
                    }
                } else if next == ch {
                    break;
                } else {
                    text.push(next);
                }
            }
            texts.push(text);
            rest.push(' ');
        } else {
            rest.push(ch);
        }
    }
    let mut current = String::new();
    let mut previous = ' ';
    for ch in rest.chars().chain([' ']) {
        let starts = current.is_empty()
            && ch.is_ascii_digit()
            && !(previous.is_ascii_alphanumeric() || previous == '_' || previous == '.');
        if starts || (!current.is_empty() && (ch.is_ascii_digit() || ch == '.')) {
            current.push(ch);
        } else if !current.is_empty() {
            numbers.push(current.trim_end_matches('.').to_owned());
            current.clear();
        }
        previous = ch;
    }
    (numbers, texts)
}

fn coefficient(text: &str, scale: u32) -> Option<i128> {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let fraction = fraction.trim_end_matches('0');
    let width = usize::try_from(scale).ok()?;
    if fraction.len() > width || whole.is_empty() || whole.len() > 24 {
        return None;
    }
    let padded = format!("{whole}{fraction:0<width$}");
    padded.parse().ok()
}

fn decimal(value: i128, scale: u32) -> String {
    let width = usize::try_from(scale).unwrap_or(0);
    let digits = format!(
        "{:0>pad$}",
        value.unsigned_abs(),
        pad = width.saturating_add(1)
    );
    let sign = if value < 0 { "-" } else { "" };
    let text = match digits.split_at_checked(digits.len().saturating_sub(width)) {
        Some((whole, fraction)) if !fraction.is_empty() => format!("{sign}{whole}.{fraction}"),
        Some(_) | None => format!("{sign}{digits}"),
    };
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        text
    }
}

fn admitted(property: &crate::EffectiveProperty, literal: &str) -> bool {
    RuntimeValue::from_json_text(literal).is_ok_and(|value| {
        property.check_runtime_value(&value).is_ok()
            && property.canonical_runtime_value(&value) == value
    })
}

fn quoted(text: &str) -> Option<String> {
    serde_json::to_string(text).ok()
}

fn decimal_scale(kind: &PropertyType) -> u32 {
    match kind {
        PropertyType::Decimal { scale, .. } => u32::try_from(scale.0).unwrap_or(u32::MAX),
        PropertyType::Text { .. }
        | PropertyType::Integer { .. }
        | PropertyType::DecimalBinding { .. }
        | PropertyType::Boolean {}
        | PropertyType::Timestamp { .. }
        | PropertyType::Date {}
        | PropertyType::Duration {}
        | PropertyType::Enum { .. }
        | PropertyType::Record { .. }
        | PropertyType::JsonExt { .. }
        | PropertyType::Ref { .. } => 0,
    }
}

fn text_literals(reading: &[&String]) -> Vec<String> {
    reading
        .iter()
        .flat_map(|source| literals(source).1)
        .filter_map(|text| quoted(&text))
        .collect()
}

fn read_candidates(
    property: &crate::EffectiveProperty,
    kind: &PropertyType,
    sources: &[String],
) -> Result<(Vec<String>, bool), String> {
    let reading: Vec<&String> = sources
        .iter()
        .filter(|source| reads(source).is_some_and(|names| names.contains(property.id.as_str())))
        .collect();
    let complete = !property.nullable;
    Ok(match kind {
        PropertyType::Enum { values } => (
            values
                .iter()
                .filter_map(|value| quoted(&value.value))
                .collect(),
            complete,
        ),
        PropertyType::Boolean {} => (vec!["true".to_owned(), "false".to_owned()], complete),
        PropertyType::Decimal { .. } | PropertyType::Integer { .. } => {
            let scale = decimal_scale(kind);
            if scale > 18 {
                return Err(format!(
                    "{}: decimal scale {scale} is outside the derived profile",
                    property.id.as_str()
                ));
            }
            if let (Some(min), Some(max)) =
                crate::obligations::values::storage_bounds(property, scale)
                && max >= min
                && max.checked_sub(min).is_some_and(|width| width < 16)
            {
                return Ok((
                    (min..=max).map(|value| decimal(value, scale)).collect(),
                    complete,
                ));
            }
            let mut points = BTreeSet::from([-1_i128, 0, 1]);
            for source in &reading {
                for number in literals(source).0 {
                    if let Some(value) = coefficient(&number, scale) {
                        points.extend([value.saturating_sub(1), value, value.saturating_add(1)]);
                    }
                }
            }
            (
                points
                    .into_iter()
                    .map(|value| decimal(value, scale))
                    .collect(),
                false,
            )
        }
        PropertyType::Text { .. } => {
            let mut texts = text_literals(&reading);
            texts.push("\"synthetic\"".to_owned());
            (texts, false)
        }
        PropertyType::DecimalBinding { .. }
        | PropertyType::Timestamp { .. }
        | PropertyType::Date {}
        | PropertyType::Duration {}
        | PropertyType::Record { .. }
        | PropertyType::JsonExt { .. }
        | PropertyType::Ref { .. } => (text_literals(&reading), false),
    })
}

fn domain(
    property: &crate::EffectiveProperty,
    read: bool,
    sources: &[String],
) -> Result<(Vec<String>, bool), String> {
    let EffectiveKind::Base(kind) = &property.kind else {
        return Err(format!(
            "{}: unresolved property type",
            property.id.as_str()
        ));
    };
    let mut candidates: Vec<String> = Vec::new();
    let mut complete = !read;
    if read {
        (candidates, complete) = read_candidates(property, kind, sources)?;
    } else if let Some(default) = property.default() {
        candidates.extend(serde_json::to_string(default).ok());
    }
    if !read || candidates.is_empty() {
        candidates.extend(
            [
                "\"synthetic\"",
                "0",
                "false",
                "\"2026-01-01\"",
                "\"2026-01-01T00:00:00Z\"",
                "\"PT0S\"",
            ]
            .map(str::to_owned),
        );
        if let PropertyType::Enum { values } = kind {
            candidates.extend(values.first().and_then(|value| quoted(&value.value)));
        }
    }
    let mut seen = BTreeSet::new();
    let mut admitted_values: Vec<String> = candidates
        .into_iter()
        .filter(|literal| seen.insert(literal.clone()) && admitted(property, literal))
        .collect();
    if !read {
        admitted_values.truncate(1);
    }
    if admitted_values.is_empty() {
        return Err(format!(
            "{}: no admitted value for its derived domain",
            property.id.as_str()
        ));
    }
    if admitted_values.len() > MAX_DOMAIN {
        return Err(format!(
            "{}: derived domain exceeds {MAX_DOMAIN} values",
            property.id.as_str()
        ));
    }
    Ok((admitted_values, complete))
}

fn exact(value: &RuntimeValue) -> Value {
    match value {
        RuntimeValue::Null => Value::Null,
        RuntimeValue::Bool(flag) => Value::Bool(*flag),
        RuntimeValue::Number(number) => Value::String(number.to_string()),
        RuntimeValue::String(text) => Value::String(text.clone()),
        RuntimeValue::Array(items) => Value::Array(items.iter().map(exact).collect()),
        RuntimeValue::Object(members) => Value::Object(
            members
                .iter()
                .map(|(name, value)| (name.clone(), exact(value)))
                .collect(),
        ),
    }
}

fn row_json(row: &Row) -> Value {
    Value::Object(
        row.iter()
            .map(|(name, value)| (name.clone(), exact(value)))
            .collect(),
    )
}

fn state_of(row: &Row, property: &str) -> Option<String> {
    match row.get(property) {
        Some(RuntimeValue::String(state)) => Some(state.clone()),
        Some(_) | None => None,
    }
}

fn chart_reachable(graph: &Graph) -> Option<BTreeSet<String>> {
    let chart = &graph.inputs.machine.lifecycle;
    let structure = norn_datalog::graph::Graph {
        nodes: graph.inputs.machine.states.clone(),
        edges: chart
            .transitions
            .iter()
            .flat_map(|transition| {
                transition
                    .from
                    .iter()
                    .map(|from| (from.clone(), transition.to.clone()))
            })
            .collect(),
    };
    let budget = norn_datalog::graph::Budget {
        max_nodes: structure.nodes.len(),
        max_edges: structure.edges.len(),
        max_steps: 1_000_000,
    };
    norn_datalog::graph::reachability(
        &structure,
        &chart.initial,
        norn_datalog::graph::Direction::Downstream,
        budget,
    )
    .ok()
}

struct Reached<'g> {
    graph: &'g Graph,
    name: &'g str,
    property: &'g str,
    explored: crate::obligations::explicit::Graph<usize, String>,
    rows: BTreeMap<usize, usize>,
    fired: BTreeSet<(usize, &'g str)>,
    first_blocked: BTreeMap<&'g str, &'g super::graph::Blocked>,
    patched: &'g Patched,
}

impl Reached<'_> {
    fn run(&self, row: usize) -> Value {
        let trace = self
            .rows
            .get(&row)
            .map_or_else(Vec::new, |index| self.explored.trace(*index));
        let initial = trace
            .first()
            .and_then(|(_, root)| self.graph.inputs.nodes.get(*root));
        let path: Vec<_> = trace.into_iter().filter_map(|(label, _)| label).collect();
        json!({
            "initialRow": initial.map(row_json),
            "run": path,
            "row": self.graph.inputs.nodes.get(row).map_or(Value::Null, row_json),
        })
    }

    fn state(&self, row: usize) -> Option<String> {
        self.graph
            .inputs
            .nodes
            .get(row)
            .and_then(|row| state_of(row, self.property))
    }

    fn state_findings(&self, reached_states: &BTreeSet<String>) -> Vec<DerivedFinding> {
        let (name, property) = (self.name, self.property);
        let chart = &self.graph.inputs.machine.lifecycle;
        let mut findings = Vec::new();
        if self.graph.initial.is_empty() && !chart.initial.is_empty() {
            findings.push(DerivedFinding {
                code: NO_LAWFUL_INITIAL,
                message: format!(
                    "{name}.{property}: no declared initial state satisfies the governing laws and invariants"
                ),
                witness: json!({"initial": chart.initial}),
            });
        }
        if !self.graph.initial.is_empty()
            && let Some(structural) = chart_reachable(self.graph)
        {
            for state in &self.graph.inputs.machine.states {
                if structural.contains(state) && !reached_states.contains(state) {
                    findings.push(DerivedFinding {
                        code: DEAD_STATE,
                        message: format!(
                            "{name}.{property}: state `{state}` is on the chart's paths, but no lawful run reaches it: every path crosses a guard no reachable row satisfies or a law that refuses it"
                        ),
                        witness: json!({"state": state}),
                    });
                }
            }
        }
        findings
    }

    fn transition_findings(&self) -> Vec<DerivedFinding> {
        let (name, property, graph) = (self.name, self.property, self.graph);
        let mut findings = Vec::new();
        for transition in &graph.inputs.machine.lifecycle.transitions {
            let id = transition.id.as_str();
            let sources: Vec<usize> = self
                .rows
                .keys()
                .copied()
                .filter(|row| {
                    self.state(*row)
                        .is_some_and(|state| transition.from.contains(&state))
                })
                .collect();
            if sources.is_empty() {
                continue;
            }
            let fires = |from: &usize| self.fired.contains(&(*from, id));
            if !sources.iter().any(fires) {
                findings.push(DerivedFinding {
                    code: DEAD_TRANSITION,
                    message: format!(
                        "{name}.{property}: transition `{id}` is never enabled: its guard holds on no reachable row"
                    ),
                    witness: sources.iter().copied()
                        .min_by_key(|row| self.rows.get(row).copied())
                        .map_or(Value::Null, |row| self.attempt(row, id)),
                });
            }
            let replayed = !self.patched.all && !self.patched.transitions.contains(id);
            if let Some(blocked) = self.first_blocked.get(id).filter(|_| replayed) {
                let mut witness = self.attempt(blocked.from, id);
                if let Some(object) = witness.as_object_mut() {
                    object.insert("laws".to_owned(), json!(blocked.laws));
                    object.insert(
                        "after".to_owned(),
                        graph
                            .inputs
                            .nodes
                            .get(blocked.to)
                            .map_or(Value::Null, row_json),
                    );
                }
                findings.push(DerivedFinding {
                    code: LAW_REFUSED_TRANSITION,
                    message: format!(
                        "{name}.{property}: transition `{id}` is enabled on a reachable row, but its post-state violates {}: the action that fires it fails at commit",
                        blocked.laws.join(", ")
                    ),
                    witness,
                });
            }
        }
        findings
    }

    fn soundness_findings(&self) -> Result<Vec<DerivedFinding>, String> {
        let mut findings = Vec::new();
        for finding in self.graph.soundness()? {
            if !self.rows.contains_key(&finding.row) {
                continue;
            }
            let mut witness = self.run(finding.row);
            if let (Some(object), Some((transition, laws))) =
                (witness.as_object_mut(), &finding.blocked)
            {
                object.insert(
                    "blocked".to_owned(),
                    json!({"transition": transition, "laws": laws}),
                );
            }
            findings.push(DerivedFinding {
                code: finding.code,
                message: format!(
                    "{}.{}: {} at state `{}`",
                    self.name, self.property, finding.code, finding.state
                ),
                witness,
            });
        }
        Ok(findings)
    }
}

fn finding_cost(
    graph: &Graph,
    reachable: usize,
    explored: &crate::obligations::explicit::Graph<usize, String>,
) -> usize {
    let chart = &graph.inputs.machine;
    let scanned = graph
        .edges
        .len()
        .saturating_add(graph.blocked.len())
        .saturating_add(1);
    let depth = explored
        .nodes
        .iter()
        .map(|node| node.depth)
        .max()
        .unwrap_or(0)
        .saturating_add(1);
    let findings_bound = chart
        .states
        .len()
        .saturating_add(chart.lifecycle.transitions.len().saturating_mul(2))
        .saturating_add(graph.inputs.nodes.len());
    scanned
        .saturating_add(chart.lifecycle.transitions.len().saturating_mul(reachable))
        .saturating_add(
            graph
                .inputs
                .nodes
                .len()
                .saturating_add(scanned)
                .saturating_mul(2),
        )
        .saturating_add(findings_bound.saturating_mul(depth))
}

#[derive(Debug, Default)]
struct Patched {
    all: bool,
    transitions: BTreeSet<String>,
}

fn patched_transitions(pool: &[ArtifactEnvelope], object: &str) -> Patched {
    let mut patched = Patched::default();
    for artifact in pool
        .iter()
        .filter(|artifact| artifact.kind() == ArtifactKind::Action)
    {
        let Ok(action) = serde_json::to_value(artifact.payload.to_json_value()) else {
            patched.all = true;
            continue;
        };
        let effect = action.get("effectProgram").unwrap_or(&Value::Null);
        if effect.get("objectKind").and_then(Value::as_str) != Some(object) {
            continue;
        }
        let kind = effect
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if kind == "fire_transition" {
            let sets = ["setFields", "set_fields"].iter().any(|key| {
                effect
                    .get(*key)
                    .and_then(Value::as_object)
                    .is_some_and(|fields| !fields.is_empty())
            });
            match effect.get("transition").and_then(Value::as_str) {
                Some(transition) if sets => {
                    patched.transitions.insert(transition.to_owned());
                }
                Some(_) => {}
                None => patched.all = true,
            }
        } else if !(kind == "upsert_input_object"
            && effect.pointer("/writeMode/kind").and_then(Value::as_str) == Some("create_only"))
        {
            patched.all = true;
        }
    }
    patched
}

fn explore_graph(
    graph: &Graph,
    name: &str,
    property: &str,
    patched: &Patched,
    work: &mut Work,
    budget: &Budget,
) -> Result<LifecycleCheck, String> {
    let mut adjacency: BTreeMap<usize, Vec<(String, usize)>> = BTreeMap::new();
    for edge in &graph.edges {
        adjacency
            .entry(edge.from)
            .or_default()
            .push((edge.transition.clone(), edge.to));
    }
    let system = Rows {
        initial: graph.initial.clone(),
        adjacency,
    };
    let explored =
        explore(&system, budget).map_err(|(Halt::Budget(reason) | Halt::Error(reason))| reason)?;
    if let Some(reason) = &explored.halted {
        return Err(reason.clone());
    }
    work.charge(
        explored
            .nodes
            .len()
            .saturating_add(usize::try_from(explored.steps).unwrap_or(usize::MAX)),
        "exploration",
    )?;
    let rows: BTreeMap<usize, usize> = explored
        .nodes
        .iter()
        .enumerate()
        .map(|(index, node)| (node.state, index))
        .collect();
    work.charge(
        finding_cost(graph, rows.len(), &explored),
        "finding generation",
    )?;
    let mut first_blocked = BTreeMap::new();
    for edge in &graph.blocked {
        if rows.contains_key(&edge.from) {
            first_blocked
                .entry(edge.transition.as_str())
                .and_modify(|prior: &mut &super::graph::Blocked| {
                    if rows.get(&edge.from) < rows.get(&prior.from) {
                        *prior = edge;
                    }
                })
                .or_insert(edge);
        }
    }
    let fired = graph
        .edges
        .iter()
        .map(|edge| (edge.from, edge.transition.as_str()))
        .chain(
            graph
                .blocked
                .iter()
                .map(|edge| (edge.from, edge.transition.as_str())),
        )
        .collect();
    let reached = Reached {
        graph,
        name,
        property,
        explored,
        rows,
        fired,
        first_blocked,
        patched,
    };
    let reached_states = reached
        .rows
        .keys()
        .filter_map(|row| reached.state(*row))
        .collect();
    let mut findings = reached.state_findings(&reached_states);
    findings.extend(reached.transition_findings());
    findings.extend(reached.soundness_findings()?);
    Ok(LifecycleCheck {
        object_type: name.to_owned(),
        property: property.to_owned(),
        grade: Grade::Checked,
        fragment: None,
        reason: String::new(),
        domains: BTreeMap::new(),
        rows: graph.inputs.nodes.len(),
        reachable: reached.rows.len(),
        steps: reached.explored.steps,
        findings,
        inventory: reached.inventory(&reached_states),
    })
}

#[cfg(test)]
#[path = "derived_tests.rs"]
mod tests;
