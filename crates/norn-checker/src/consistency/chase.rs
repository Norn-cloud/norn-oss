//! Bounded, deterministic restricted chase with conflict explanation.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use norn_datalog::graph::{Budget, Direction, Graph, reachability};

use super::theory::{Atom, Dependency, Term, Tgd, Theory, TheoryError, record_arity, variables};

/// A value in an instance.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Value {
    Const(String),
    Null(usize),
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Const(t) => write!(f, "{t:?}"),
            Self::Null(id) => write!(f, "_:n{id}"),
        }
    }
}

/// One tuple of a relation.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Fact {
    pub relation: String,
    pub values: Vec<Value>,
}

impl fmt::Display for Fact {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}(", self.relation)?;
        for (i, v) in self.values.iter().enumerate() {
            if i > 0 {
                f.write_str(", ")?;
            }
            write!(f, "{v}")?;
        }
        f.write_str(")")
    }
}

/// Resource ceilings for one chase, including conflict minimisation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChaseBudget {
    pub max_facts: usize,
    pub max_nulls: usize,
    pub max_steps: usize,
}

impl Default for ChaseBudget {
    fn default() -> Self {
        Self {
            max_facts: 4096,
            max_nulls: 4096,
            max_steps: 1_000_000,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct AdmissionWork(std::rc::Rc<std::cell::Cell<usize>>, usize);

impl AdmissionWork {
    pub(crate) fn new(steps: usize) -> Self {
        Self(std::rc::Rc::new(std::cell::Cell::new(steps)), steps)
    }

    pub(crate) fn charge(&self) -> Result<(), ChaseError> {
        self.charge_units(1)
    }

    pub(crate) fn charge_units(&self, units: usize) -> Result<(), ChaseError> {
        let rem = self.0.get();
        if rem < units {
            return Err(ChaseError::BudgetExceeded {
                resource: "whole-admission work",
                limit: self.1,
            });
        }
        self.0.set(rem.saturating_sub(units));
        Ok(())
    }
}

impl std::io::Write for &AdmissionWork {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.charge_units(bytes.len())
            .map_err(|e| std::io::Error::other(format!("{e:?}")))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Why a chase was refused. A refusal never means "consistent".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChaseError {
    Theory(TheoryError),
    NotWeaklyAcyclic {
        rules: Vec<String>,
    },
    BudgetExceeded {
        resource: &'static str,
        limit: usize,
    },
    Internal(String),
}

/// An EGD equated two distinct constants: no common model exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    pub egd: String,
    pub left: Value,
    pub right: Value,
    pub rules: Vec<String>,
    pub witness: Vec<Fact>,
    pub matched: Vec<Fact>,
}

/// The result of a chase that ran to completion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChaseOutcome {
    Model(Vec<Fact>),
    Conflict(Conflict),
}

/// Chase `facts` with `theory`.
///
/// # Errors
/// Malformed theory, non-weakly-acyclic theory, or exhausted budget.
pub fn chase(
    theory: &Theory,
    facts: &[Fact],
    budget: ChaseBudget,
) -> Result<ChaseOutcome, ChaseError> {
    chase_with_work(theory, facts, budget, &AdmissionWork::new(usize::MAX))
}

struct Job<'a> {
    deps: &'a [Dependency],
    facts: &'a [Fact],
    budget: ChaseBudget,
    work: &'a AdmissionWork,
}

impl Job<'_> {
    fn run(&self, rules: &[usize], inputs: &[usize]) -> Result<Vec<Fact>, Halt> {
        let mut state = State::new(self.budget, self.work);
        for &idx in inputs {
            let Some(fact) = self.facts.get(idx) else {
                continue;
            };
            for v in &fact.values {
                if let Value::Null(id) = v {
                    state.next_null = state
                        .next_null
                        .zip(id.checked_add(1))
                        .map(|(a, b)| a.max(b));
                }
            }
            state.insert(fact.clone(), BTreeSet::new(), BTreeSet::from([idx]))?;
        }
        let active: Vec<_> = rules
            .iter()
            .filter_map(|&i| self.deps.get(i).map(|d| (i, d)))
            .collect();
        loop {
            state.equate(&active)?;
            let mut changed = false;
            for &(i, dep) in &active {
                if let Dependency::Tgd(tgd) = dep {
                    changed |= state.generate(i, tgd)?;
                }
            }
            if !changed {
                return Ok(state.records.into_iter().map(|r| r.fact).collect());
            }
        }
    }

    fn fails(&self, rules: &[usize], inputs: &[usize]) -> Result<bool, ChaseError> {
        match self.run(rules, inputs) {
            Ok(_) => Ok(false),
            Err(Halt::Conflict(_)) => Ok(true),
            Err(Halt::Refused(err)) => Err(err),
        }
    }
}

pub(crate) fn chase_with_work(
    theory: &Theory,
    facts: &[Fact],
    budget: ChaseBudget,
    work: &AdmissionWork,
) -> Result<ChaseOutcome, ChaseError> {
    work.charge()?;
    let mut sig = theory.signature().map_err(ChaseError::Theory)?;
    for f in facts {
        record_arity(&mut sig, &f.relation, f.values.len()).map_err(ChaseError::Theory)?;
    }
    weakly_acyclic(theory, &sig, budget, work)?;
    let job = Job {
        deps: &theory.dependencies,
        facts,
        budget,
        work,
    };
    let all_rules: Vec<usize> = (0..job.deps.len()).collect();
    let all_facts: Vec<usize> = (0..facts.len()).collect();
    let failure = match job.run(&all_rules, &all_facts) {
        Ok(model) => return Ok(ChaseOutcome::Model(model)),
        Err(Halt::Refused(err)) => return Err(err),
        Err(Halt::Conflict(f)) => *f,
    };
    let mut rules: Vec<usize> = failure.rules.into_iter().collect();
    let mut inputs: Vec<usize> = failure.inputs.into_iter().collect();
    if !job.fails(&rules, &inputs)? {
        rules.clone_from(&all_rules);
        inputs.clone_from(&all_facts);
    }
    shrink(&mut rules, |kept| job.fails(kept, &inputs))?;
    shrink(&mut inputs, |kept| job.fails(&rules, kept))?;
    let min = match job.run(&rules, &inputs) {
        Err(Halt::Conflict(m)) => *m,
        Err(Halt::Refused(err)) => return Err(err),
        Ok(_) => {
            return Err(ChaseError::Internal(
                "the minimised conflict no longer fails".into(),
            ));
        }
    };
    let rule_id = |i: &usize| job.deps.get(*i).map(|d| d.id().to_owned());
    Ok(ChaseOutcome::Conflict(Conflict {
        egd: rule_id(&min.egd).unwrap_or_default(),
        left: min.left,
        right: min.right,
        rules: rules.iter().filter_map(rule_id).collect(),
        witness: inputs
            .iter()
            .filter_map(|i| facts.get(*i).cloned())
            .collect(),
        matched: min.matched,
    }))
}

fn shrink(
    items: &mut Vec<usize>,
    mut still_fails: impl FnMut(&[usize]) -> Result<bool, ChaseError>,
) -> Result<(), ChaseError> {
    let mut pos = 0;
    while pos < items.len() {
        let mut cand = items.clone();
        cand.remove(pos);
        if still_fails(&cand)? {
            *items = cand;
        } else {
            pos = pos.saturating_add(1);
        }
    }
    Ok(())
}

fn weakly_acyclic(
    theory: &Theory,
    signature: &BTreeMap<String, usize>,
    budget: ChaseBudget,
    work: &AdmissionWork,
) -> Result<(), ChaseError> {
    let nodes: Vec<_> = signature
        .iter()
        .flat_map(|(r, &a)| (0..a).map(|i| (r.clone(), i)))
        .collect();
    let (mut edges, mut special) = (BTreeSet::new(), BTreeSet::new());
    for dep in &theory.dependencies {
        let Dependency::Tgd(tgd) = dep else {
            continue;
        };
        let (bvars, hvars, hpos) = (
            variables(&tgd.body),
            variables(&tgd.head),
            positions(&tgd.head),
        );
        for (var, from) in positions(&tgd.body) {
            let in_head = BTreeSet::contains(&hvars, var);
            for (hvar, to) in &hpos {
                work.charge()?;
                if *hvar == var {
                    edges.insert((from.clone(), to.clone()));
                } else if in_head && !BTreeSet::contains(&bvars, hvar) {
                    edges.insert((from.clone(), to.clone()));
                    special.insert((from.clone(), to.clone(), tgd.id.as_str()));
                }
            }
        }
    }
    let graph = Graph {
        nodes,
        edges: edges.into_iter().collect(),
    };
    let limits = Budget {
        max_nodes: graph.nodes.len(),
        max_edges: graph.edges.len(),
        max_steps: budget.max_steps,
    };
    let mut cyclic = BTreeSet::new();
    let unit = graph.nodes.len().saturating_add(graph.edges.len());
    for (from, to, rule) in special {
        work.charge_units(unit)?;
        let reached =
            reachability(&graph, &[to], Direction::Downstream, limits).map_err(|err| {
                if let norn_datalog::graph::Error::BudgetExceeded(e) = &err {
                    ChaseError::BudgetExceeded {
                        resource: "steps",
                        limit: e.limit,
                    }
                } else {
                    ChaseError::Internal(err.to_string())
                }
            })?;
        if BTreeSet::contains(&reached, &from) {
            cyclic.insert(rule.to_owned());
        }
    }
    if cyclic.is_empty() {
        Ok(())
    } else {
        Err(ChaseError::NotWeaklyAcyclic {
            rules: cyclic.into_iter().collect(),
        })
    }
}

fn positions(atoms: &[Atom]) -> Vec<(&str, (String, usize))> {
    atoms
        .iter()
        .flat_map(|a| {
            a.terms.iter().enumerate().filter_map(|(i, t)| match t {
                Term::Var(n) => Some((n.as_str(), (a.relation.clone(), i))),
                Term::Const(_) => None,
            })
        })
        .collect()
}

/// First match of `dependency` left unsatisfied by `facts`, checked closed-world.
///
/// # Errors
/// An exhausted step budget.
pub fn first_violation(
    dependency: &Dependency,
    facts: &[Fact],
    budget: ChaseBudget,
) -> Result<Option<Vec<Fact>>, ChaseError> {
    first_violation_with_work(dependency, facts, budget, &AdmissionWork::new(usize::MAX))
}

pub(crate) fn first_violation_with_work(
    dependency: &Dependency,
    facts: &[Fact],
    budget: ChaseBudget,
    work: &AdmissionWork,
) -> Result<Option<Vec<Fact>>, ChaseError> {
    let mut state = State::new(budget, work);
    for f in facts {
        state.push_unchecked(f.clone(), BTreeSet::new(), BTreeSet::new());
    }
    let refused = |h| match h {
        Halt::Refused(e) => e,
        Halt::Conflict(_) => ChaseError::Internal("closed-world check cannot conflict".into()),
    };
    let found = state
        .matches(dependency.body(), &mut Binding::new(), false)
        .map_err(refused)?;
    for (mut binding, used) in found {
        let violated = match dependency {
            Dependency::Tgd(t) => state
                .matches(&t.head, &mut binding, true)
                .map_err(refused)?
                .is_empty(),
            Dependency::Egd(e) => resolve(&e.left, &binding) != resolve(&e.right, &binding),
        };
        if violated {
            return Ok(Some(state.facts_at(&used)));
        }
    }
    Ok(None)
}

type Binding = BTreeMap<String, Value>;

struct Record {
    fact: Fact,
    rules: BTreeSet<usize>,
    inputs: BTreeSet<usize>,
}

struct Failure {
    egd: usize,
    left: Value,
    right: Value,
    matched: Vec<Fact>,
    rules: BTreeSet<usize>,
    inputs: BTreeSet<usize>,
}

enum Halt {
    Conflict(Box<Failure>),
    Refused(ChaseError),
}

fn over(resource: &'static str, limit: usize) -> Halt {
    Halt::Refused(ChaseError::BudgetExceeded { resource, limit })
}

struct State {
    records: Vec<Record>,
    by_rel: BTreeMap<String, Vec<usize>>,
    seen: BTreeSet<Fact>,
    next_null: Option<usize>,
    created_nulls: usize,
    work: AdmissionWork,
    steps: usize,
    budget: ChaseBudget,
}

impl State {
    fn new(budget: ChaseBudget, work: &AdmissionWork) -> Self {
        Self {
            records: Vec::new(),
            by_rel: BTreeMap::new(),
            seen: BTreeSet::new(),
            next_null: Some(0),
            created_nulls: 0,
            work: work.clone(),
            steps: 0,
            budget,
        }
    }

    fn step(&mut self) -> Result<(), Halt> {
        self.work.charge().map_err(Halt::Refused)?;
        if self.steps >= self.budget.max_steps {
            return Err(over("steps", self.budget.max_steps));
        }
        self.steps = self.steps.saturating_add(1);
        Ok(())
    }

    fn push_unchecked(&mut self, fact: Fact, rules: BTreeSet<usize>, inputs: BTreeSet<usize>) {
        let idx = self.records.len();
        self.by_rel
            .entry(fact.relation.clone())
            .or_default()
            .push(idx);
        self.records.push(Record {
            fact,
            rules,
            inputs,
        });
    }

    fn insert(
        &mut self,
        fact: Fact,
        rules: BTreeSet<usize>,
        inputs: BTreeSet<usize>,
    ) -> Result<bool, Halt> {
        if !self.seen.insert(fact.clone()) {
            return Ok(false);
        }
        if self.records.len() >= self.budget.max_facts {
            self.seen.remove(&fact);
            return Err(over("facts", self.budget.max_facts));
        }
        self.push_unchecked(fact, rules, inputs);
        Ok(true)
    }

    fn facts_at(&self, indices: &[usize]) -> Vec<Fact> {
        indices
            .iter()
            .filter_map(|&i| self.records.get(i).map(|r| r.fact.clone()))
            .collect()
    }

    fn fresh_null(&mut self) -> Result<Value, Halt> {
        if self.created_nulls >= self.budget.max_nulls {
            return Err(over("nulls", self.budget.max_nulls));
        }
        let id = self
            .next_null
            .ok_or_else(|| over("null labels", usize::MAX))?;
        self.next_null = id.checked_add(1);
        self.created_nulls = self.created_nulls.saturating_add(1);
        Ok(Value::Null(id))
    }

    fn matches(
        &mut self,
        atoms: &[Atom],
        binding: &mut Binding,
        first_only: bool,
    ) -> Result<Vec<(Binding, Vec<usize>)>, Halt> {
        let mut out = MatchOut {
            used: Vec::new(),
            found: Vec::new(),
            first_only,
        };
        self.extend(atoms, binding, &mut out)?;
        Ok(out.found)
    }

    fn extend(
        &mut self,
        atoms: &[Atom],
        binding: &mut Binding,
        out: &mut MatchOut,
    ) -> Result<(), Halt> {
        let Some((atom, rest)) = atoms.split_first() else {
            out.found.push((binding.clone(), out.used.clone()));
            return Ok(());
        };
        let Some(indices) = self.by_rel.get(&atom.relation).cloned() else {
            return Ok(());
        };
        for index in indices {
            if out.first_only && !out.found.is_empty() {
                return Ok(());
            }
            self.step()?;
            let Some(rec) = self.records.get(index) else {
                continue;
            };
            if rec.fact.values.len() != atom.terms.len() {
                continue;
            }
            let mut bound = Vec::new();
            let unified = atom
                .terms
                .iter()
                .zip(&rec.fact.values)
                .all(|(t, v)| match t {
                    Term::Const(text) => matches!(v, Value::Const(c) if c == text),
                    Term::Var(name) => {
                        if let Some(ex) = binding.get(name) {
                            ex == v
                        } else {
                            binding.insert(name.clone(), v.clone());
                            bound.push(name.clone());
                            true
                        }
                    }
                });
            if unified {
                out.used.push(index);
                self.extend(rest, binding, out)?;
                out.used.pop();
            }
            for name in bound {
                binding.remove(&name);
            }
        }
        Ok(())
    }

    fn equate(&mut self, active: &[(usize, &Dependency)]) -> Result<(), Halt> {
        'restart: loop {
            for &(index, dep) in active {
                let Dependency::Egd(egd) = dep else {
                    continue;
                };
                for (binding, used) in self.matches(&egd.body, &mut Binding::new(), false)? {
                    let (Some(left), Some(right)) =
                        (resolve(&egd.left, &binding), resolve(&egd.right, &binding))
                    else {
                        continue;
                    };
                    if left == right {
                        continue;
                    }
                    let (mut rules, inputs) = self.support(&used);
                    rules.insert(index);
                    let replace_left = match (&left, &right) {
                        (Value::Const(_), Value::Const(_)) => {
                            let matched = self.facts_at(&used);
                            return Err(Halt::Conflict(Box::new(Failure {
                                egd: index,
                                left,
                                right,
                                matched,
                                rules,
                                inputs,
                            })));
                        }
                        (Value::Null(_), Value::Const(_)) => true,
                        (Value::Const(_), Value::Null(_)) => false,
                        (Value::Null(a), Value::Null(b)) => a > b,
                    };
                    let (from, to) = if replace_left {
                        (left, right)
                    } else {
                        (right, left)
                    };
                    self.substitute(&from, &to, &rules, &inputs)?;
                    continue 'restart;
                }
            }
            return Ok(());
        }
    }

    fn substitute(
        &mut self,
        from: &Value,
        to: &Value,
        rules: &BTreeSet<usize>,
        inputs: &BTreeSet<usize>,
    ) -> Result<(), Halt> {
        let records = std::mem::take(&mut self.records);
        self.by_rel.clear();
        self.seen.clear();
        for mut rec in records {
            self.step()?;
            let mut hit = false;
            for v in &mut rec.fact.values {
                if v == from {
                    v.clone_from(to);
                    hit = true;
                }
            }
            if hit {
                rec.rules.extend(rules);
                rec.inputs.extend(inputs);
            }
            self.insert(rec.fact, rec.rules, rec.inputs)?;
        }
        Ok(())
    }

    fn generate(&mut self, index: usize, tgd: &Tgd) -> Result<bool, Halt> {
        let mut changed = false;
        for (mut binding, used) in self.matches(&tgd.body, &mut Binding::new(), false)? {
            if !self.matches(&tgd.head, &mut binding, true)?.is_empty() {
                continue;
            }
            let (mut rules, inputs) = self.support(&used);
            rules.insert(index);
            for atom in &tgd.head {
                let mut values = Vec::with_capacity(atom.terms.len());
                for term in &atom.terms {
                    let val = match term {
                        Term::Const(t) => Value::Const(t.clone()),
                        Term::Var(name) => {
                            if let Some(v) = binding.get(name) {
                                v.clone()
                            } else {
                                let fresh = self.fresh_null()?;
                                binding.insert(name.clone(), fresh.clone());
                                fresh
                            }
                        }
                    };
                    values.push(val);
                }
                changed |= self.insert(
                    Fact {
                        relation: atom.relation.clone(),
                        values,
                    },
                    rules.clone(),
                    inputs.clone(),
                )?;
            }
        }
        Ok(changed)
    }

    fn support(&self, used: &[usize]) -> (BTreeSet<usize>, BTreeSet<usize>) {
        let (mut rules, mut inputs) = (BTreeSet::new(), BTreeSet::new());
        for r in used.iter().filter_map(|&i| self.records.get(i)) {
            rules.extend(&r.rules);
            inputs.extend(&r.inputs);
        }
        (rules, inputs)
    }
}

fn resolve(term: &Term, binding: &Binding) -> Option<Value> {
    match term {
        Term::Const(t) => Some(Value::Const(t.clone())),
        Term::Var(n) => binding.get(n).cloned(),
    }
}

struct MatchOut {
    used: Vec<usize>,
    found: Vec<(Binding, Vec<usize>)>,
    first_only: bool,
}
