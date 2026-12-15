//! Schema compatibility, instance validation and mapping totality.

use std::collections::{BTreeMap, BTreeSet};

use super::chase::{
    AdmissionWork, ChaseBudget, ChaseError, ChaseOutcome, Fact, Value, chase, chase_with_work,
    first_violation, first_violation_with_work,
};
use super::theory::{Atom, Dependency, Term, Tgd, Theory, TheoryError, variables};
use super::{codes, conflict_message, finding, origin_of, refusal, render_facts};
use crate::{Diagnostic, DiagnosticSeverity};

/// A data-exchange setting: source constraints, source-to-target TGDs and target constraints.
#[derive(Debug, Clone, Copy)]
pub struct Exchange<'a> {
    /// Every source relation with its column names, constrained or not.
    pub source_schema: &'a BTreeMap<String, Vec<String>>,
    /// Source system constraints.
    pub source: &'a Theory,
    /// TGDs from source to target relations.
    pub mapping: &'a Theory,
    /// Target constraints.
    pub target: &'a Theory,
}

impl Exchange<'_> {
    fn merged(&self) -> Theory {
        join(&[self.source, self.mapping, self.target])
    }

    pub(crate) fn validate(&self) -> Result<(), ChaseError> {
        if let Some(egd) = self
            .mapping
            .dependencies
            .iter()
            .find(|d| matches!(d, Dependency::Egd(_)))
        {
            return Err(ChaseError::Theory(TheoryError::EgdInMapping(
                egd.id().to_owned(),
            )));
        }
        self.merged().validate().map_err(ChaseError::Theory)
    }
}

fn join(theories: &[&Theory]) -> Theory {
    Theory {
        dependencies: theories
            .iter()
            .flat_map(|t| &t.dependencies)
            .cloned()
            .collect(),
    }
}

fn with_egds(base: &Theory, constraints: &Theory) -> Theory {
    let mut out = base.clone();
    out.dependencies.extend(
        constraints
            .dependencies
            .iter()
            .filter(|d| matches!(d, Dependency::Egd(_)))
            .cloned(),
    );
    out
}

/// Schema compatibility: error when no tuple of a source relation can be exchanged,
/// warning with verified witness when source + mapping can break a target constraint.
#[must_use]
pub fn check_schema_compatibility(exchange: &Exchange<'_>, budget: ChaseBudget) -> Vec<Diagnostic> {
    check_schema_compatibility_with_work(exchange, budget, &AdmissionWork::new(usize::MAX))
}

pub(crate) fn check_schema_compatibility_with_work(
    exchange: &Exchange<'_>,
    budget: ChaseBudget,
    work: &AdmissionWork,
) -> Vec<Diagnostic> {
    if let Err(err) = exchange.validate() {
        return vec![refusal(exchange.mapping, &err)];
    }
    let merged = exchange.merged();
    let mut findings = Vec::new();
    for (rel, cols) in exchange.source_schema {
        let frozen = Fact {
            relation: rel.clone(),
            values: (0..cols.len()).map(Value::Null).collect(),
        };
        match chase_with_work(&merged, &[frozen], budget, work) {
            Ok(ChaseOutcome::Model(_)) => {}
            Ok(ChaseOutcome::Conflict(c)) => findings.push(finding(
                codes::INCOMPATIBLE,
                DiagnosticSeverity::Error,
                format!("no {rel} tuple can be mapped: {}", conflict_message(&c)),
                origin_of(&merged, &c.egd),
            )),
            Err(err) => {
                findings.push(refusal(&merged, &err));
                return findings;
            }
        }
    }
    let source_side = join(&[exchange.source, exchange.mapping]);
    let equations = with_egds(exchange.mapping, exchange.target);
    let source_sig = exchange.source.signature().unwrap_or_default();
    let source: BTreeSet<&str> = exchange
        .source_schema
        .keys()
        .chain(source_sig.keys())
        .map(String::as_str)
        .collect();
    let heads = index_mapping_heads(exchange.mapping);
    for constraint in &exchange.target.dependencies {
        match unpreserved(
            constraint,
            &heads,
            &equations,
            &source_side,
            &source,
            budget,
            work,
        ) {
            Ok(None) => {}
            Ok(Some(witness)) => findings.push(finding(
                codes::UNPRESERVED,
                DiagnosticSeverity::Warning,
                format!(
                    "the source admits data that breaks {}: {}",
                    constraint.id(),
                    render_facts(&witness)
                ),
                Some(constraint.origin()),
            )),
            Err(err) => {
                findings.push(refusal(&merged, &err));
                return findings;
            }
        }
    }
    findings
}

type HeadIndex<'a> = BTreeMap<(&'a str, usize), Vec<(&'a [Atom], &'a Atom)>>;

fn index_mapping_heads(mapping: &Theory) -> HeadIndex<'_> {
    let mut idx: HeadIndex<'_> = BTreeMap::new();
    for dep in &mapping.dependencies {
        if let Dependency::Tgd(tgd) = dep {
            for head in &tgd.head {
                idx.entry((head.relation.as_str(), head.terms.len()))
                    .or_default()
                    .push((tgd.body.as_slice(), head));
            }
        }
    }
    idx
}

fn unpreserved(
    constraint: &Dependency,
    heads: &HeadIndex<'_>,
    equations: &Theory,
    source_side: &Theory,
    source: &BTreeSet<&str>,
    budget: ChaseBudget,
    work: &AdmissionWork,
) -> Result<Option<Vec<Fact>>, ChaseError> {
    let single = Theory {
        dependencies: vec![constraint.clone()],
    };
    for candidate in unfoldings(constraint.body(), heads, budget, work)? {
        let ChaseOutcome::Model(model) = chase_with_work(source_side, &candidate, budget, work)?
        else {
            continue;
        };
        let witness: Vec<Fact> = model
            .into_iter()
            .filter(|f| BTreeSet::contains(source, f.relation.as_str()))
            .collect();
        let prefix = fresh_prefix(&[source_side, equations, &single], &witness);
        let grounded: Vec<Fact> = witness
            .iter()
            .map(|f| Fact {
                relation: f.relation.clone(),
                values: f
                    .values
                    .iter()
                    .map(|v| match v {
                        Value::Null(id) => Value::Const(format!("{prefix}{id}")),
                        Value::Const(_) => v.clone(),
                    })
                    .collect(),
            })
            .collect();
        let violated = match chase_with_work(equations, &grounded, budget, work)? {
            ChaseOutcome::Conflict(c) => c.egd == constraint.id(),
            ChaseOutcome::Model(mapped) => {
                matches!(constraint, Dependency::Tgd(_))
                    && first_violation_with_work(constraint, &mapped, budget, work)?.is_some()
            }
        };
        if violated {
            return Ok(Some(witness));
        }
    }
    Ok(None)
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Body(String),
    Copy(usize, String),
    Const(String),
}

fn key(term: &Term, copy: Option<usize>) -> Key {
    match (term, copy) {
        (Term::Const(t), _) => Key::Const(t.clone()),
        (Term::Var(n), None) => Key::Body(n.clone()),
        (Term::Var(n), Some(c)) => Key::Copy(c, n.clone()),
    }
}

fn find(parent: &BTreeMap<Key, Key>, mut node: Key) -> Key {
    while let Some(next) = parent.get(&node) {
        node = next.clone();
    }
    node
}

fn unify(body: &[Atom], combo: &[(&[Atom], &Atom)]) -> Option<BTreeMap<Key, Key>> {
    let mut parent = BTreeMap::new();
    for (copy, (atom, (_, head))) in body.iter().zip(combo).enumerate() {
        for (l, r) in atom.terms.iter().zip(&head.terms) {
            let (a, b) = (
                find(&parent, key(l, None)),
                find(&parent, key(r, Some(copy))),
            );
            if a == b {
                continue;
            }
            match (matches!(a, Key::Const(_)), matches!(b, Key::Const(_))) {
                (true, true) => return None,
                (true, false) => {
                    parent.insert(b, a);
                }
                (false, _) => {
                    parent.insert(a, b);
                }
            }
        }
    }
    Some(parent)
}

fn unfoldings(
    body: &[Atom],
    heads: &HeadIndex<'_>,
    budget: ChaseBudget,
    work: &AdmissionWork,
) -> Result<Vec<Vec<Fact>>, ChaseError> {
    let mut combos: Vec<Vec<(&[Atom], &Atom)>> = vec![Vec::new()];
    for atom in body {
        let choices = heads
            .get(&(atom.relation.as_str(), atom.terms.len()))
            .map_or(&[][..], Vec::as_slice);
        let mut next = Vec::new();
        for prefix in &combos {
            for &choice in choices {
                work.charge()?;
                if next.len() >= budget.max_facts {
                    return Err(ChaseError::BudgetExceeded {
                        resource: "facts",
                        limit: budget.max_facts,
                    });
                }
                let mut ext = prefix.clone();
                ext.push(choice);
                next.push(ext);
            }
        }
        combos = next;
    }
    let mut candidates = Vec::new();
    for combo in combos {
        let Some(parent) = unify(body, &combo) else {
            continue;
        };
        let (mut nulls, mut facts) = (BTreeMap::new(), BTreeSet::new());
        for (copy, &(src_body, _)) in combo.iter().enumerate() {
            for atom in src_body {
                let values = atom
                    .terms
                    .iter()
                    .map(|t| match find(&parent, key(t, Some(copy))) {
                        Key::Const(text) => Value::Const(text),
                        cls @ (Key::Body(_) | Key::Copy(..)) => {
                            let n = nulls.len();
                            Value::Null(*nulls.entry(cls).or_insert(n))
                        }
                    })
                    .collect();
                work.charge()?;
                if facts.len() >= budget.max_facts {
                    return Err(ChaseError::BudgetExceeded {
                        resource: "unfolding facts",
                        limit: budget.max_facts,
                    });
                }
                facts.insert(Fact {
                    relation: atom.relation.clone(),
                    values,
                });
            }
        }
        candidates.push(facts.into_iter().collect());
    }
    Ok(candidates)
}

/// Instance validation: check source data closed-world, then map and check target constraints.
#[must_use]
pub fn check_instance(
    exchange: &Exchange<'_>,
    facts: &[Fact],
    budget: ChaseBudget,
) -> Vec<Diagnostic> {
    if let Err(err) = exchange.validate() {
        return vec![refusal(exchange.mapping, &err)];
    }
    let (mut findings, normalized) =
        closed_world(exchange.source, &Theory::default(), facts, budget);
    let mapped = normalized.as_deref().unwrap_or(facts);
    findings.extend(closed_world(exchange.target, exchange.mapping, mapped, budget).0);
    findings
}

fn closed_world(
    constraints: &Theory,
    derivations: &Theory,
    facts: &[Fact],
    budget: ChaseBudget,
) -> (Vec<Diagnostic>, Option<Vec<Fact>>) {
    let equations = with_egds(derivations, constraints);
    let model = match chase(&equations, facts, budget) {
        Ok(ChaseOutcome::Model(m)) => m,
        Ok(ChaseOutcome::Conflict(c)) => {
            return (
                vec![finding(
                    codes::INSTANCE_VIOLATION,
                    DiagnosticSeverity::Error,
                    format!("the data breaks {}: {}", c.egd, conflict_message(&c)),
                    origin_of(&equations, &c.egd),
                )],
                None,
            );
        }
        Err(err) => return (vec![refusal(&equations, &err)], None),
    };
    let mut findings = Vec::new();
    for c in constraints
        .dependencies
        .iter()
        .filter(|d| matches!(d, Dependency::Tgd(_)))
    {
        match first_violation(c, &model, budget) {
            Ok(None) => {}
            Ok(Some(matched)) => findings.push(finding(
                codes::INSTANCE_VIOLATION,
                DiagnosticSeverity::Error,
                format!(
                    "the data breaks {}: {} has no required match",
                    c.id(),
                    render_facts(&matched)
                ),
                Some(c.origin()),
            )),
            Err(err) => {
                findings.push(refusal(constraints, &err));
                return (findings, None);
            }
        }
    }
    (findings, Some(model))
}

fn column_used(reads: &[(&Atom, BTreeSet<&str>)], position: usize) -> bool {
    reads
        .iter()
        .any(|(atom, used)| match atom.terms.get(position) {
            Some(Term::Const(_)) => true,
            Some(Term::Var(name)) => used.contains(name.as_str()),
            None => false,
        })
}

/// Mapping totality: warn on source relations and columns that never reach the target.
#[must_use]
pub fn check_mapping_totality(exchange: &Exchange<'_>, gaps: &BTreeSet<String>) -> Vec<Diagnostic> {
    if let Err(err) = exchange.validate() {
        return vec![refusal(exchange.mapping, &err)];
    }
    let mut reads_by_rel: BTreeMap<&str, Vec<(&Atom, BTreeSet<&str>)>> = BTreeMap::new();
    for dep in &exchange.mapping.dependencies {
        let Dependency::Tgd(tgd) = dep else {
            continue;
        };
        let core = match core_body(tgd) {
            Ok(c) => c,
            Err(err) => return vec![refusal(exchange.mapping, &err)],
        };
        let mut used = variables(&tgd.head);
        let mut seen = BTreeSet::new();
        for term in core.iter().flat_map(|a| &a.terms) {
            if let Term::Var(name) = term
                && !seen.insert(name.as_str())
            {
                used.insert(name.as_str());
            }
        }
        for atom in core {
            reads_by_rel
                .entry(atom.relation.as_str())
                .or_default()
                .push((atom, used.clone()));
        }
    }
    let warn = |msg: String| finding(codes::NON_TOTAL, DiagnosticSeverity::Warning, msg, None);
    let mut findings = Vec::new();
    for (rel, cols) in exchange.source_schema {
        if BTreeSet::contains(gaps, rel) {
            continue;
        }
        let Some(reads) = reads_by_rel.get(rel.as_str()) else {
            findings.push(warn(format!("source relation {rel} is not mapped")));
            continue;
        };
        for (pos, col) in cols.iter().enumerate() {
            if !column_used(reads, pos) && !BTreeSet::contains(gaps, &format!("{rel}.{col}")) {
                findings.push(warn(format!("{rel}.{col} never reaches the target")));
            }
        }
    }
    findings
}

fn core_body(tgd: &Tgd) -> Result<Vec<&Atom>, ChaseError> {
    let head = variables(&tgd.head);
    let fixed: BTreeSet<&str> = variables(&tgd.body)
        .into_iter()
        .filter(|n| BTreeSet::contains(&head, n))
        .collect();
    let mut core: Vec<&Atom> = tgd.body.iter().collect();
    let mut idx = 0;
    while idx < core.len() {
        let rest: Vec<&Atom> = core
            .iter()
            .enumerate()
            .filter(|&(i, _)| i != idx)
            .map(|(_, a)| *a)
            .collect();
        if !rest.is_empty() && maps_into(&core, &rest, &fixed)? {
            core.remove(idx);
        } else {
            idx = idx.saturating_add(1);
        }
    }
    Ok(core)
}

fn maps_into<'a>(
    atoms: &[&'a Atom],
    target: &[&'a Atom],
    fixed: &BTreeSet<&'a str>,
) -> Result<bool, ChaseError> {
    fn go<'a>(
        atoms: &[&'a Atom],
        target: &[&'a Atom],
        env: &mut BTreeMap<&'a str, &'a Term>,
        steps: &mut usize,
    ) -> Result<bool, ChaseError> {
        let Some((atom, rest)) = atoms.split_first() else {
            return Ok(true);
        };
        for cand in target {
            let limit = ChaseBudget::default().max_steps;
            if *steps >= limit {
                return Err(ChaseError::BudgetExceeded {
                    resource: "steps",
                    limit,
                });
            }
            *steps = steps.saturating_add(1);
            if cand.relation != atom.relation || cand.terms.len() != atom.terms.len() {
                continue;
            }
            let mut bound = Vec::new();
            let ok = atom.terms.iter().zip(&cand.terms).all(|(l, r)| match l {
                Term::Const(_) => l == r,
                Term::Var(name) => {
                    if let Some(&existing) = env.get(name.as_str()) {
                        existing == r
                    } else {
                        env.insert(name.as_str(), r);
                        bound.push(name.as_str());
                        true
                    }
                }
            });
            if ok && go(rest, target, env, steps)? {
                return Ok(true);
            }
            for name in bound {
                env.remove(name);
            }
        }
        Ok(false)
    }
    let mut env = BTreeMap::new();
    for term in target.iter().flat_map(|a| &a.terms) {
        if let Term::Var(name) = term
            && BTreeSet::contains(fixed, name.as_str())
        {
            env.insert(name.as_str(), term);
        }
    }
    for &name in fixed {
        if !env.contains_key(name) {
            return Ok(false);
        }
    }
    go(atoms, target, &mut env, &mut 0)
}

fn any_starts_with(constants: &BTreeSet<&str>, prefix: &str) -> bool {
    constants.iter().any(|t| t.starts_with(prefix))
}

fn fresh_prefix(theories: &[&Theory], facts: &[Fact]) -> String {
    let mut constants: BTreeSet<&str> = facts
        .iter()
        .flat_map(|f| &f.values)
        .filter_map(|v| match v {
            Value::Const(t) => Some(t.as_str()),
            Value::Null(_) => None,
        })
        .collect();
    for dep in theories.iter().flat_map(|t| &t.dependencies) {
        let sides: &[&Term] = match dep {
            Dependency::Egd(e) => &[&e.left, &e.right],
            Dependency::Tgd(_) => &[],
        };
        for term in dep
            .atoms()
            .flat_map(|a| &a.terms)
            .chain(sides.iter().copied())
        {
            if let Term::Const(t) = term {
                constants.insert(t.as_str());
            }
        }
    }
    let mut prefix = "\u{0}witness:".to_owned();
    while any_starts_with(&constants, &prefix) {
        prefix.push('#');
    }
    prefix
}
