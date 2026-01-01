use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use norn_graph::{Direction, Graph};
use serde::{Deserialize, Serialize};

use crate::{Atom, Literal, Program, RelationKind, Rule, Term, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Code {
    #[serde(rename = "datalog.budget_exhausted")]
    BudgetExhausted,
    #[serde(rename = "datalog.invalid_symbol")]
    InvalidSymbol,
    #[serde(rename = "datalog.noncanonical_constant")]
    NoncanonicalConstant,
    #[serde(rename = "datalog.duplicate_rule_id")]
    DuplicateRuleId,
    #[serde(rename = "datalog.duplicate_predicate")]
    DuplicatePredicate,
    #[serde(rename = "datalog.undefined_predicate")]
    UndefinedPredicate,
    #[serde(rename = "datalog.arity_mismatch")]
    ArityMismatch,
    #[serde(rename = "datalog.input_in_head")]
    InputInHead,
    #[serde(rename = "datalog.unsafe_head_variable")]
    UnsafeHeadVariable,
    #[serde(rename = "datalog.unsafe_negative_variable")]
    UnsafeNegativeVariable,
    #[serde(rename = "datalog.aggregate_not_admitted")]
    AggregateNotAdmitted,
    #[serde(rename = "datalog.recursion_through_negation")]
    RecursionThroughNegation,
    #[serde(rename = "datalog.graph_refused")]
    GraphRefused,
    #[serde(rename = "datalog.derived_in_input")]
    DerivedInInput,
    #[serde(rename = "datalog.unencodable_value")]
    UnencodableValue,
    #[serde(rename = "datalog.executor_invariant")]
    ExecutorInvariant,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Diagnostic {
    pub code: Code,
    pub rule_id: Option<String>,
    pub symbol: Option<String>,
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "Datalog refused: {:?}", self.code)
    }
}

impl std::error::Error for Diagnostic {}

pub(crate) fn refusal(code: Code, rule: Option<&str>, symbol: Option<&str>) -> Diagnostic {
    Diagnostic {
        code,
        rule_id: rule.map(str::to_owned),
        symbol: symbol.map(str::to_owned),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    pub max_predicates: usize,
    pub max_rules: usize,
    pub max_atoms: usize,
    pub max_terms: usize,
    pub max_arity: usize,
    pub max_rule_variables: usize,
    pub max_body_atoms: usize,
    pub max_text_bytes: usize,
    pub max_work: usize,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            max_predicates: 128,
            max_rules: 512,
            max_atoms: 4_096,
            max_terms: 16_384,
            max_arity: 16,
            max_rule_variables: 32,
            max_body_atoms: 16,
            max_text_bytes: 262_144,
            max_work: 1_000_000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Group {
    pub predicates: Vec<String>,
    pub stratum: usize,
    pub recursive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Plan {
    pub groups: Vec<Group>,
}

struct Meter {
    budget: Budget,
    work: usize,
    atoms: usize,
    terms: usize,
    bytes: usize,
}

impl Meter {
    fn charge(&mut self, work: usize) -> Result<(), Diagnostic> {
        self.work = self.work.checked_add(work).ok_or_else(exhausted)?;
        check(self.work, self.budget.max_work)
    }

    fn text(&mut self, text: &str) -> Result<(), Diagnostic> {
        self.bytes = self.bytes.checked_add(text.len()).ok_or_else(exhausted)?;
        check(self.bytes, self.budget.max_text_bytes)?;
        self.charge(text.len())
    }

    fn symbol(&mut self, text: &str) -> Result<(), Diagnostic> {
        self.text(text)?;
        if text.is_empty()
            || !text
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
        {
            return Err(refusal(Code::InvalidSymbol, None, None));
        }
        Ok(())
    }

    fn constant_text(&mut self, text: &str) -> Result<(), Diagnostic> {
        self.text(text)?;
        if norn_canonical::nfc(text) != text {
            return Err(refusal(Code::NoncanonicalConstant, None, None));
        }
        Ok(())
    }

    fn atom(&mut self, atom: &Atom) -> Result<(), Diagnostic> {
        self.atoms = self.atoms.checked_add(1).ok_or_else(exhausted)?;
        check(self.atoms, self.budget.max_atoms)?;
        self.terms = self
            .terms
            .checked_add(atom.terms.len())
            .ok_or_else(exhausted)?;
        check(self.terms, self.budget.max_terms)?;
        self.symbol(&atom.predicate)?;
        for term in &atom.terms {
            self.charge(1)?;
            match term {
                Term::Variable(name) => self.symbol(name)?,
                Term::Constant(value) => {
                    for text in constant_texts(value) {
                        self.constant_text(text)?;
                    }
                }
                Term::Aggregate(_) => return Err(refusal(Code::AggregateNotAdmitted, None, None)),
            }
        }
        Ok(())
    }

    fn graph_budget<N>(&mut self, graph: &Graph<N>) -> Result<norn_graph::Budget, Diagnostic> {
        let size = graph
            .nodes
            .len()
            .checked_add(graph.edges.len())
            .ok_or_else(exhausted)?;
        let steps = size
            .checked_mul(8)
            .and_then(|n| n.checked_add(1))
            .ok_or_else(exhausted)?;
        self.charge(steps)?;
        Ok(norn_graph::Budget {
            max_nodes: graph.nodes.len(),
            max_edges: graph.edges.len(),
            max_steps: steps,
        })
    }
}

pub(crate) fn constant_texts(value: &Value) -> Vec<&str> {
    match value {
        Value::Text(text) => vec![text.as_str()],
        Value::Bool(_) => Vec::new(),
        Value::Scope(scope) => [
            &scope.org_id,
            &scope.tenant_id,
            &scope.workspace_id,
            &scope.environment_id,
            &scope.business_unit_id,
        ]
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect(),
    }
}

fn rule_shape(rule: &Rule, budget: Budget, meter: &mut Meter) -> Result<(), Diagnostic> {
    let too_wide = || refusal(Code::BudgetExhausted, Some(&rule.id), None);
    if rule.body.len() > budget.max_body_atoms {
        return Err(too_wide());
    }
    let mut variables = BTreeSet::new();
    for atom in std::iter::once(&rule.head).chain(rule.body.iter().map(Literal::atom)) {
        if atom.terms.len() > budget.max_arity {
            return Err(too_wide());
        }
        for term in &atom.terms {
            meter.charge(1)?;
            if let Term::Variable(name) = term {
                variables.insert(name.as_str());
                if variables.len() > budget.max_rule_variables {
                    return Err(too_wide());
                }
            }
        }
    }
    Ok(())
}

fn exhausted() -> Diagnostic {
    refusal(Code::BudgetExhausted, None, None)
}

fn check(size: usize, limit: usize) -> Result<(), Diagnostic> {
    if size > limit {
        Err(exhausted())
    } else {
        Ok(())
    }
}

fn preflight(program: &Program, budget: Budget) -> Result<Meter, Diagnostic> {
    check(program.predicates.len(), budget.max_predicates)?;
    check(program.rules.len(), budget.max_rules)?;
    let mut meter = Meter {
        budget,
        work: 0,
        atoms: 0,
        terms: 0,
        bytes: 0,
    };
    for predicate in &program.predicates {
        meter.charge(1)?;
        check(predicate.arity, budget.max_arity)?;
        meter.symbol(&predicate.name)?;
    }
    for rule in &program.rules {
        meter.charge(1)?;
        meter.symbol(&rule.id)?;
        rule_shape(rule, budget, &mut meter)?;
        meter.atom(&rule.head)?;
        for literal in &rule.body {
            meter.charge(1)?;
            meter.atom(literal.atom())?;
        }
    }
    Ok(meter)
}

pub fn validate(program: &Program, budget: Budget) -> Result<Plan, Diagnostic> {
    let mut meter = preflight(program, budget)?;
    let mut signatures = BTreeMap::new();
    for predicate in &program.predicates {
        meter.charge(1)?;
        if signatures
            .insert(predicate.name.as_str(), predicate)
            .is_some()
        {
            return Err(refusal(
                Code::DuplicatePredicate,
                None,
                Some(&predicate.name),
            ));
        }
    }
    let mut rules = BTreeMap::new();
    for rule in &program.rules {
        meter.charge(1)?;
        if rules.insert(rule.id.as_str(), rule).is_some() {
            return Err(refusal(Code::DuplicateRuleId, Some(&rule.id), None));
        }
    }
    let mut defined = BTreeSet::new();
    let mut edges = BTreeSet::new();
    let mut negative = BTreeSet::new();
    for rule in rules.values() {
        check_rule(rule, &signatures, &mut meter)?;
        defined.insert(rule.head.predicate.as_str());
        for literal in &rule.body {
            meter.charge(1)?;
            let dependency = (
                literal.atom().predicate.as_str(),
                rule.head.predicate.as_str(),
            );
            edges.insert(dependency);
            if matches!(literal, Literal::Negative(_)) {
                negative.insert(dependency);
            }
        }
    }
    for predicate in signatures.values() {
        meter.charge(1)?;
        if predicate.kind == RelationKind::Derived && !defined.contains(predicate.name.as_str()) {
            return Err(refusal(
                Code::UndefinedPredicate,
                None,
                Some(&predicate.name),
            ));
        }
    }
    let graph = Graph {
        nodes: signatures.keys().copied().collect(),
        edges: edges.into_iter().collect(),
    };
    stratify(&graph, &negative, &mut meter)
}

fn signature<'a>(
    atom: &Atom,
    rule: &Rule,
    signatures: &'a BTreeMap<&str, &crate::Predicate>,
) -> Result<&'a crate::Predicate, Diagnostic> {
    let predicate = signatures
        .get(atom.predicate.as_str())
        .copied()
        .ok_or_else(|| {
            refusal(
                Code::UndefinedPredicate,
                Some(&rule.id),
                Some(&atom.predicate),
            )
        })?;
    if predicate.arity != atom.terms.len() {
        return Err(refusal(
            Code::ArityMismatch,
            Some(&rule.id),
            Some(&atom.predicate),
        ));
    }
    Ok(predicate)
}

fn check_rule(
    rule: &Rule,
    signatures: &BTreeMap<&str, &crate::Predicate>,
    meter: &mut Meter,
) -> Result<(), Diagnostic> {
    if signature(&rule.head, rule, signatures)?.kind == RelationKind::Input {
        return Err(refusal(
            Code::InputInHead,
            Some(&rule.id),
            Some(&rule.head.predicate),
        ));
    }
    let mut bound = BTreeSet::new();
    for literal in &rule.body {
        meter.charge(1)?;
        signature(literal.atom(), rule, signatures)?;
        if let Literal::Positive(atom) = literal {
            for term in &atom.terms {
                meter.charge(1)?;
                if let Term::Variable(name) = term {
                    bound.insert(name.as_str());
                }
            }
        }
    }
    for (atom, code) in std::iter::once((&rule.head, Code::UnsafeHeadVariable)).chain(
        rule.body.iter().filter_map(|literal| {
            if let Literal::Negative(atom) = literal {
                Some((atom, Code::UnsafeNegativeVariable))
            } else {
                None
            }
        }),
    ) {
        for term in &atom.terms {
            meter.charge(1)?;
            if let Term::Variable(name) = term
                && !bound.contains(name.as_str())
            {
                return Err(refusal(code, Some(&rule.id), Some(name)));
            }
        }
    }
    Ok(())
}

fn graph_error<N>(error: &norn_graph::Error<N>) -> Diagnostic {
    if matches!(error, norn_graph::Error::BudgetExceeded(_)) {
        exhausted()
    } else {
        refusal(Code::GraphRefused, None, None)
    }
}

fn components<'a>(
    graph: &Graph<&'a str>,
    meter: &mut Meter,
) -> Result<Vec<BTreeSet<&'a str>>, Diagnostic> {
    let mut assigned = BTreeSet::new();
    let mut groups = Vec::new();
    for node in &graph.nodes {
        meter.charge(1)?;
        if assigned.contains(node) {
            continue;
        }
        let down = norn_graph::reachability(
            graph,
            &[*node],
            Direction::Downstream,
            meter.graph_budget(graph)?,
        )
        .map_err(|error| graph_error(&error))?;
        let up = norn_graph::reachability(
            graph,
            &[*node],
            Direction::Upstream,
            meter.graph_budget(graph)?,
        )
        .map_err(|error| graph_error(&error))?;
        let mut group = BTreeSet::new();
        for member in down.intersection(&up) {
            meter.charge(1)?;
            assigned.insert(*member);
            group.insert(*member);
        }
        groups.push(group);
    }
    Ok(groups)
}

fn stratify(
    graph: &Graph<&str>,
    negative: &BTreeSet<(&str, &str)>,
    meter: &mut Meter,
) -> Result<Plan, Diagnostic> {
    let groups = components(graph, meter)?;
    let mut owners = BTreeMap::new();
    for (index, members) in groups.iter().enumerate() {
        for member in members {
            meter.charge(1)?;
            owners.insert(*member, index);
        }
    }
    let owner = |name: &str| {
        owners
            .get(name)
            .copied()
            .ok_or_else(|| refusal(Code::GraphRefused, None, None))
    };
    let mut condensed = Graph {
        nodes: (0..groups.len()).collect(),
        edges: Vec::new(),
    };
    let mut incoming: BTreeMap<usize, Vec<(usize, bool)>> = BTreeMap::new();
    let mut recursive = BTreeSet::new();
    for (from, to) in &graph.edges {
        meter.charge(1)?;
        let (from_group, to_group) = (owner(from)?, owner(to)?);
        let negated = negative.contains(&(*from, *to));
        if from_group == to_group {
            if negated {
                return Err(refusal(Code::RecursionThroughNegation, None, Some(to)));
            }
            recursive.insert(from_group);
        } else {
            condensed.edges.push((from_group, to_group));
            incoming
                .entry(to_group)
                .or_default()
                .push((from_group, negated));
        }
    }
    let order = norn_graph::topological_order(&condensed, meter.graph_budget(&condensed)?)
        .map_err(|error| graph_error(&error))?;
    let mut strata: BTreeMap<usize, usize> = BTreeMap::new();
    for &index in &order {
        meter.charge(1)?;
        let mut stratum = 0;
        if let Some(dependencies) = incoming.get(&index) {
            for (dependency, negative) in dependencies {
                meter.charge(1)?;
                let previous = strata
                    .get(dependency)
                    .ok_or_else(|| refusal(Code::GraphRefused, None, None))?;
                stratum = stratum.max(
                    previous
                        .checked_add(usize::from(*negative))
                        .ok_or_else(exhausted)?,
                );
            }
        }
        strata.insert(index, stratum);
    }
    let mut result = Vec::new();
    for index in order {
        meter.charge(1)?;
        let members = groups
            .get(index)
            .ok_or_else(|| refusal(Code::GraphRefused, None, None))?;
        let stratum = strata
            .get(&index)
            .copied()
            .ok_or_else(|| refusal(Code::GraphRefused, None, None))?;
        result.push(Group {
            predicates: members.iter().map(|&name| name.to_owned()).collect(),
            stratum,
            recursive: recursive.contains(&index),
        });
    }
    result.sort_by_key(|group| group.stratum);
    Ok(Plan { groups: result })
}
