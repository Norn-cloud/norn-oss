//! Chase certificates for path-mapping preservation (trusted check + bounded search).

use std::collections::BTreeMap;

use super::chase::{AdmissionWork, ChaseError};
use super::theory::{Atom as NamedAtom, Dependency, Term, Theory};

const MAX_CASES: usize = 64;
const MAX_STEPS: usize = 512;
const MAX_ATOMS: usize = 2048;
const MAX_MATCHES: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Atom {
    rel: usize,
    args: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Dep {
    Tgd {
        body: Vec<Atom>,
        head: Vec<Atom>,
    },
    Egd {
        body: Vec<Atom>,
        left: usize,
        right: usize,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Rule {
    body: Vec<Atom>,
    head: Atom,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Step {
    dep: usize,
    asg: Vec<usize>,
}

#[derive(Debug, Clone)]
struct State {
    atoms: Vec<Atom>,
    rep: Vec<usize>,
}

fn rep_of(rep: &[usize], x: usize) -> usize {
    rep.get(x).copied().unwrap_or(x)
}

fn value_at(asg: &[usize], v: usize) -> usize {
    asg.get(v).copied().unwrap_or(0)
}

fn merge_in_place(rep: &mut [usize], a: usize, b: usize) {
    let (into, from) = (rep_of(rep, a), rep_of(rep, b));
    if into != from {
        for entry in rep.iter_mut() {
            if *entry == from {
                *entry = into;
            }
        }
    }
}

fn max_var(atoms: &[Atom], acc: usize) -> usize {
    atoms
        .iter()
        .flat_map(|a| a.args.iter().copied())
        .fold(acc, usize::max)
}

fn width(atoms: &[Atom]) -> Option<usize> {
    max_var(atoms, 0).checked_add(1)
}

fn contains_var(atoms: &[Atom], v: usize) -> bool {
    atoms.iter().any(|a| a.args.contains(&v))
}

fn has_atom(state: &State, rel: usize, asg: &[usize], args: &[usize]) -> bool {
    state.atoms.iter().any(|a| {
        a.rel == rel
            && a.args.len() == args.len()
            && a.args
                .iter()
                .zip(args)
                .all(|(&e, &v)| rep_of(&state.rep, e) == rep_of(&state.rep, value_at(asg, v)))
    })
}

fn body_matches(state: &State, body: &[Atom], asg: &[usize]) -> bool {
    let next = state.rep.len();
    body.iter().all(|a| {
        a.args.iter().all(|&v| value_at(asg, v) < next) && has_atom(state, a.rel, asg, &a.args)
    })
}

fn apply(theory: &[Dep], mut state: State, step: &Step) -> Option<State> {
    match theory.get(step.dep)? {
        Dep::Egd { body, left, right } => {
            let (a, b, next) = (
                value_at(&step.asg, *left),
                value_at(&step.asg, *right),
                state.rep.len(),
            );
            (body_matches(&state, body, &step.asg) && a < next && b < next).then(|| {
                merge_in_place(&mut state.rep, a, b);
                state
            })
        }
        Dep::Tgd { body, head } => {
            if !body_matches(&state, body, &step.asg) {
                return None;
            }
            let base = state.rep.len();
            let size = base.checked_add(width(head)?)?;
            for atom in head {
                let args = atom
                    .args
                    .iter()
                    .map(|&v| {
                        if contains_var(body, v) {
                            Some(value_at(&step.asg, v))
                        } else {
                            base.checked_add(v)
                        }
                    })
                    .collect::<Option<Vec<_>>>()?;
                state.atoms.push(Atom {
                    rel: atom.rel,
                    args,
                });
            }
            state.rep.extend(base..size);
            Some(state)
        }
    }
}

fn case_elem(nb: usize, w: usize, i: usize, v: usize) -> Option<usize> {
    nb.checked_add(i.checked_mul(w)?)?.checked_add(v)
}

fn initial(rules: &[Rule], body: &[Atom], choice: &[usize]) -> Option<State> {
    let nb = width(body)?;
    let mut w = 1_usize;
    for rule in rules {
        let head_max = rule.head.args.iter().copied().max().unwrap_or(0);
        w = w.max(max_var(&rule.body, head_max).checked_add(1)?);
    }
    let size = nb.checked_add(choice.len().checked_mul(w)?)?;
    let mut atoms = Vec::new();
    let mut rep: Vec<usize> = (0..size).collect();
    for (i, &rule_idx) in choice.iter().enumerate() {
        let (rule, target) = (rules.get(rule_idx)?, body.get(i)?);
        for atom in &rule.body {
            let args = atom
                .args
                .iter()
                .map(|&v| case_elem(nb, w, i, v))
                .collect::<Option<Vec<_>>>()?;
            atoms.push(Atom {
                rel: atom.rel,
                args,
            });
        }
        for (&hv, &bv) in rule.head.args.iter().zip(&target.args) {
            let a = case_elem(nb, w, i, hv)?;
            if a >= rep.len() || bv >= rep.len() {
                return None;
            }
            merge_in_place(&mut rep, a, bv);
        }
    }
    Some(State { atoms, rep })
}

fn case_choices(rules: &[Rule], body: &[Atom]) -> Vec<Vec<usize>> {
    let mut out = vec![Vec::new()];
    for atom in body.iter().rev() {
        let mut next = Vec::new();
        for (index, rule) in rules.iter().enumerate() {
            if rule.head.rel == atom.rel && rule.head.args.len() == atom.args.len() {
                for tail in &out {
                    let mut row = Vec::with_capacity(tail.len().saturating_add(1));
                    row.push(index);
                    row.extend_from_slice(tail);
                    next.push(row);
                }
            }
        }
        out = next;
    }
    out
}

fn check(
    theory: &[Dep],
    rules: &[Rule],
    body: &[Atom],
    left: usize,
    right: usize,
    traces: &[Vec<Step>],
) -> bool {
    if !contains_var(body, left) || !contains_var(body, right) {
        return false;
    }
    let all = case_choices(rules, body);
    all.len() == traces.len()
        && all.iter().zip(traces).all(|(choice, trace)| {
            initial(rules, body, choice)
                .and_then(|start| trace.iter().try_fold(start, |cur, s| apply(theory, cur, s)))
                .is_some_and(|last| rep_of(&last.rep, left) == rep_of(&last.rep, right))
        })
}

fn span(atoms: &[Atom]) -> usize {
    atoms
        .iter()
        .fold(atoms.len(), |s, a| s.saturating_add(a.args.len()))
}

fn bounded_choices(
    rules: &[Rule],
    body: &[Atom],
    work: &AdmissionWork,
) -> Result<Option<Vec<Vec<usize>>>, ChaseError> {
    let prod = body.len().saturating_mul(rules.len());
    work.charge_units(prod)?;
    let mut count = 1_usize;
    for atom in body {
        let n = rules
            .iter()
            .filter(|r| r.head.rel == atom.rel && r.head.args.len() == atom.args.len())
            .count();
        if n == 0 {
            return Ok(None);
        }
        let Some(next) = count.checked_mul(n).filter(|&c| c <= MAX_CASES) else {
            return Ok(None);
        };
        count = next;
    }
    let cost = count
        .saturating_mul(body.len().saturating_add(1))
        .saturating_add(prod);
    work.charge_units(cost.saturating_mul(2))?;
    Ok(Some(case_choices(rules, body)))
}

fn setup_cost(rules: &[Rule], body: &[Atom], choice: &[usize]) -> usize {
    let mut measured = span(body);
    let mut w = 1_usize;
    for r in rules {
        measured = measured
            .saturating_add(span(&r.body))
            .saturating_add(r.head.args.len());
        let hm = r.head.args.iter().copied().max().unwrap_or(0);
        w = w.max(max_var(&r.body, hm).saturating_add(1));
    }
    let size = max_var(body, 0)
        .saturating_add(1)
        .saturating_add(choice.len().saturating_mul(w));
    let (mut copied, mut merges) = (0_usize, 0_usize);
    for (idx, target) in choice.iter().zip(body) {
        if let Some(r) = rules.get(*idx) {
            copied = copied.saturating_add(span(&r.body));
            merges = merges.saturating_add(r.head.args.len().min(target.args.len()));
        }
    }
    measured
        .saturating_add(size)
        .saturating_add(copied)
        .saturating_add(merges.saturating_mul(size))
}

fn step_cost(theory: &[Dep], state: &State, step: &Step) -> usize {
    let (body, head) = match theory.get(step.dep) {
        Some(Dep::Egd { body, .. }) => (span(body), 0),
        Some(Dep::Tgd { body, head }) => (span(body), span(head)),
        None => (0, 0),
    };
    let b = body.saturating_add(1);
    state
        .atoms
        .len()
        .saturating_add(1)
        .saturating_mul(b)
        .saturating_add(head.saturating_mul(b))
        .saturating_add(state.rep.len())
}

fn match_atoms(
    state: &State,
    atoms: &[Atom],
    asg: &mut [Option<usize>],
    out: &mut Vec<Vec<usize>>,
    limit: usize,
    work: &AdmissionWork,
) -> Result<(), ChaseError> {
    if out.len() >= limit {
        return Ok(());
    }
    let Some((atom, rest)) = atoms.split_first() else {
        work.charge_units(asg.len())?;
        out.push(asg.iter().map(|e| e.unwrap_or(0)).collect());
        return Ok(());
    };
    let mut set = Vec::new();
    for fact in &state.atoms {
        work.charge()?;
        if fact.rel != atom.rel || fact.args.len() != atom.args.len() {
            continue;
        }
        work.charge_units(asg.len().saturating_mul(2).saturating_add(fact.args.len()))?;
        set.clear();
        let mut ok = true;
        for (&v, &e) in atom.args.iter().zip(&fact.args) {
            let Some(slot) = asg.get_mut(v) else {
                ok = false;
                break;
            };
            match *slot {
                Some(b) if rep_of(&state.rep, b) != rep_of(&state.rep, e) => {
                    ok = false;
                    break;
                }
                Some(_) => {}
                None => {
                    *slot = Some(e);
                    set.push(v);
                }
            }
        }
        if ok {
            match_atoms(state, rest, asg, out, limit, work)?;
        }
        for &v in &set {
            if let Some(slot) = asg.get_mut(v) {
                *slot = None;
            }
        }
    }
    Ok(())
}

fn matches(
    state: &State,
    body: &[Atom],
    work: &AdmissionWork,
) -> Result<Vec<Vec<usize>>, ChaseError> {
    let mut out = Vec::new();
    match_atoms(
        state,
        body,
        &mut vec![None; width(body).unwrap_or(1)],
        &mut out,
        MAX_MATCHES,
        work,
    )?;
    Ok(out)
}

fn next_step(
    theory: &[Dep],
    state: &State,
    work: &AdmissionWork,
) -> Result<Option<Step>, ChaseError> {
    for (dep, item) in theory.iter().enumerate() {
        match item {
            Dep::Egd { body, left, right } => {
                for asg in matches(state, body, work)? {
                    if rep_of(&state.rep, value_at(&asg, *left))
                        != rep_of(&state.rep, value_at(&asg, *right))
                    {
                        return Ok(Some(Step { dep, asg }));
                    }
                }
            }
            Dep::Tgd { body, head } => {
                for asg in matches(state, body, work)? {
                    work.charge_units(span(body).saturating_add(span(head)))?;
                    let size = width(body).unwrap_or(1).max(width(head).unwrap_or(1));
                    let mut seeded = vec![None; size];
                    for &v in body.iter().flat_map(|a| &a.args) {
                        if let Some(slot) = seeded.get_mut(v) {
                            *slot = Some(value_at(&asg, v));
                        }
                    }
                    let mut found = Vec::new();
                    match_atoms(state, head, &mut seeded, &mut found, 1, work)?;
                    if found.is_empty() {
                        return Ok(Some(Step { dep, asg }));
                    }
                }
            }
        }
    }
    Ok(None)
}

fn certify(
    theory: &[Dep],
    rules: &[Rule],
    body: &[Atom],
    left: usize,
    right: usize,
    work: &AdmissionWork,
) -> Result<Option<Vec<Vec<Step>>>, ChaseError> {
    let Some(choices) = bounded_choices(rules, body, work)? else {
        return Ok(None);
    };
    let mut traces = Vec::with_capacity(choices.len());
    for choice in choices {
        work.charge_units(setup_cost(rules, body, &choice).saturating_mul(2))?;
        let Some(mut state) = initial(rules, body, &choice) else {
            return Ok(None);
        };
        let mut trace = Vec::new();
        while rep_of(&state.rep, left) != rep_of(&state.rep, right) {
            if trace.len() >= MAX_STEPS || state.atoms.len() >= MAX_ATOMS {
                return Ok(None);
            }
            let Some(step) = next_step(theory, &state, work)? else {
                return Ok(None);
            };
            work.charge_units(step_cost(theory, &state, &step).saturating_mul(2))?;
            let Some(next) = apply(theory, state, &step) else {
                return Ok(None);
            };
            state = next;
            trace.push(step);
        }
        traces.push(trace);
    }
    Ok(Some(traces))
}

#[derive(Default)]
struct Interner(BTreeMap<String, usize>);

impl Interner {
    fn atoms(
        &mut self,
        atoms: &[NamedAtom],
        vars: &mut BTreeMap<String, usize>,
    ) -> Option<Vec<Atom>> {
        atoms
            .iter()
            .map(|a| {
                let n = self.0.len();
                let rel = *self.0.entry(a.relation.clone()).or_insert(n);
                let args = a
                    .terms
                    .iter()
                    .map(|t| match t {
                        Term::Var(name) => {
                            let v = vars.len();
                            Some(*vars.entry(name.clone()).or_insert(v))
                        }
                        Term::Const(_) => None,
                    })
                    .collect::<Option<Vec<_>>>()?;
                Some(Atom { rel, args })
            })
            .collect()
    }

    fn dependency(&mut self, dep: &Dependency) -> Option<Dep> {
        let mut vars = BTreeMap::new();
        match dep {
            Dependency::Tgd(t) => Some(Dep::Tgd {
                body: self.atoms(&t.body, &mut vars)?,
                head: self.atoms(&t.head, &mut vars)?,
            }),
            Dependency::Egd(e) => {
                let body = self.atoms(&e.body, &mut vars)?;
                let var = |t: &Term| match t {
                    Term::Var(name) => vars.get(name).copied(),
                    Term::Const(_) => None,
                };
                Some(Dep::Egd {
                    body,
                    left: var(&e.left)?,
                    right: var(&e.right)?,
                })
            }
        }
    }

    fn rule(&mut self, dep: &Dependency) -> Option<Rule> {
        let Dependency::Tgd(t) = dep else {
            return None;
        };
        let [head_atom] = t.head.as_slice() else {
            return None;
        };
        let mut vars = BTreeMap::new();
        let body = self.atoms(&t.body, &mut vars)?;
        let head = self
            .atoms(std::slice::from_ref(head_atom), &mut vars)?
            .into_iter()
            .next()?;
        (!head.args.iter().any(|&v| !contains_var(&body, v))).then_some(Rule { body, head })
    }
}

pub(crate) fn certified(
    source: &Theory,
    mapping: &Theory,
    target: &Theory,
    work: &AdmissionWork,
) -> Result<bool, ChaseError> {
    let mut interner = Interner::default();
    let Some(theory) = source
        .dependencies
        .iter()
        .map(|d| interner.dependency(d))
        .collect::<Option<Vec<_>>>()
    else {
        return Ok(false);
    };
    let Some(rules) = mapping
        .dependencies
        .iter()
        .map(|d| interner.rule(d))
        .collect::<Option<Vec<_>>>()
    else {
        return Ok(false);
    };
    for dep in &target.dependencies {
        let Some(Dep::Egd { body, left, right }) = interner.dependency(dep) else {
            return Ok(false);
        };
        let Some(traces) = certify(&theory, &rules, &body, left, right, work)? else {
            return Ok(false);
        };
        if !check(&theory, &rules, &body, left, right, &traces) {
            return Ok(false);
        }
    }
    Ok(true)
}
