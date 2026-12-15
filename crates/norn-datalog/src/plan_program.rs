//! Rule compiler, stratification planner, and join-order optimizer for surface Datalog.

use std::collections::{BTreeMap, BTreeSet};

use crate::program::{
    ArithOp, Clause, CompareOp, DepKind, HeadAggregate, HeadTerm, SurfaceAtom, SurfaceError,
    SurfaceProgram, SurfaceResult, SurfaceRule, SurfaceTerm, SurfaceValue,
};

#[derive(Debug, Clone)]
pub(crate) enum CompiledSlot {
    Var(usize),
    Const(SurfaceValue),
    Wildcard,
}

#[derive(Debug, Clone)]
pub(crate) enum CompiledExpr {
    Var(usize),
    Const(SurfaceValue),
    Binary {
        op: ArithOp,
        left: Box<Self>,
        right: Box<Self>,
    },
}

#[derive(Debug, Clone)]
pub(crate) enum ProbeKind {
    FullScan,
    FullMatch,
    SingleCol { col: usize },
    MultiCol { cols: Vec<usize> },
}

#[derive(Debug, Clone)]
pub(crate) struct CompiledAtom {
    pub(crate) rel_id: usize,
    pub(crate) slots: Vec<CompiledSlot>,
    pub(crate) probe: ProbeKind,
}

#[derive(Debug, Clone)]
pub(crate) struct EqBinding {
    pub(crate) target_var: usize,
    pub(crate) expr: CompiledExpr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StringBuiltin {
    StartsWith,
    NotStartsWith,
    EndsWith,
    NotEndsWith,
    Contains,
    NotContains,
}

impl StringBuiltin {
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        match name {
            "startsWith" => Some(Self::StartsWith),
            "notStartsWith" => Some(Self::NotStartsWith),
            "endsWith" => Some(Self::EndsWith),
            "notEndsWith" => Some(Self::NotEndsWith),
            "contains" => Some(Self::Contains),
            "notContains" => Some(Self::NotContains),
            _ => None,
        }
    }

    pub(crate) fn eval(self, haystack: &str, needle: &str) -> bool {
        match self {
            Self::StartsWith => haystack.starts_with(needle),
            Self::NotStartsWith => !haystack.starts_with(needle),
            Self::EndsWith => haystack.ends_with(needle),
            Self::NotEndsWith => !haystack.ends_with(needle),
            Self::Contains => haystack.contains(needle),
            Self::NotContains => !haystack.contains(needle),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) enum FilterClause {
    Compare {
        op: CompareOp,
        left: CompiledExpr,
        right: CompiledExpr,
    },
    StringOp {
        op: StringBuiltin,
        haystack: CompiledExpr,
        needle: CompiledExpr,
    },
}

#[derive(Debug, Clone)]
pub(crate) enum CompiledHeadTerm {
    Var(usize),
    Const(SurfaceValue),
    Aggregate {
        aggregate: HeadAggregate,
        var: usize,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct CompiledRule {
    pub(crate) head_rel: usize,
    pub(crate) head_terms: Vec<CompiledHeadTerm>,
    pub(crate) is_aggregate: bool,
    pub(crate) num_vars: usize,
    pub(crate) positive: Vec<CompiledAtom>,
    pub(crate) delta_plans: Vec<(usize, Vec<CompiledAtom>)>,
    pub(crate) eq_bindings: Vec<EqBinding>,
    pub(crate) filters: Vec<FilterClause>,
    pub(crate) negative: Vec<CompiledAtom>,
}

#[derive(Debug, Clone)]
pub(crate) struct CompiledStratum {
    pub(crate) predicates: Vec<usize>,
    pub(crate) rules: Vec<CompiledRule>,
    pub(crate) recursive: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct InlineFact {
    pub(crate) rel_id: usize,
    pub(crate) values: Vec<SurfaceValue>,
}

/// A validated, stratified, and join-planned surface Datalog program ready for evaluation.
#[derive(Debug, Clone)]
pub struct PreparedProgram {
    pub(crate) predicates: Vec<String>,
    pub(crate) arities: Vec<usize>,
    pub(crate) inline_facts: Vec<InlineFact>,
    pub(crate) strata: Vec<CompiledStratum>,
    pub(crate) program_snapshot: SurfaceProgram,
}

impl PreparedProgram {
    /// Validate, stratify, and compile `program` into a reusable execution plan.
    pub fn compile(program: &SurfaceProgram) -> SurfaceResult<Self> {
        let arities_map = program.arities()?;
        let strata_names = program.strata()?;

        let mut predicates = Vec::with_capacity(arities_map.len());
        let mut predicate_ids = BTreeMap::new();
        let mut arities = Vec::with_capacity(arities_map.len());
        for (name, arity) in arities_map {
            let id = predicates.len();
            predicate_ids.insert(name.clone(), id);
            predicates.push(name);
            arities.push(arity);
        }

        let mut inline_facts = Vec::with_capacity(program.facts.len());
        for fact in &program.facts {
            let rel_id = predicate_ids.get(&fact.predicate).copied().ok_or_else(|| {
                SurfaceError::InvalidProgram {
                    message: format!("unknown predicate `{}`", fact.predicate),
                }
            })?;
            let mut values = Vec::with_capacity(fact.args.len());
            for arg in &fact.args {
                match arg {
                    SurfaceTerm::Const(value) => values.push(value.clone()),
                    SurfaceTerm::Var(_) | SurfaceTerm::Wildcard | SurfaceTerm::Binary { .. } => {
                        return Err(SurfaceError::InvalidProgram {
                            message: format!("fact `{}` must be ground", fact.predicate),
                        });
                    }
                }
            }
            inline_facts.push(InlineFact { rel_id, values });
        }

        let mut rules_by_head: BTreeMap<usize, Vec<&SurfaceRule>> = BTreeMap::new();
        for rule in &program.rules {
            if let Some(&rel_id) = predicate_ids.get(&rule.head.predicate) {
                rules_by_head.entry(rel_id).or_default().push(rule);
            }
        }

        let mut strata = Vec::with_capacity(strata_names.len());
        for group in strata_names {
            let mut pred_ids = Vec::with_capacity(group.len());
            let mut pred_set = BTreeSet::new();
            for name in &group {
                if let Some(&id) = predicate_ids.get(name) {
                    pred_ids.push(id);
                    pred_set.insert(id);
                }
            }
            let mut compiled_rules = Vec::new();
            let mut recursive = false;
            for &rel_id in &pred_ids {
                if let Some(rules) = rules_by_head.get(&rel_id) {
                    for rule in rules {
                        let compiled = compile_rule(rule, &predicate_ids, &pred_set)?;
                        if !compiled.delta_plans.is_empty() {
                            recursive = true;
                        }
                        compiled_rules.push(compiled);
                    }
                }
            }
            strata.push(CompiledStratum {
                predicates: pred_ids,
                rules: compiled_rules,
                recursive,
            });
        }

        Ok(Self {
            predicates,
            arities,
            inline_facts,
            strata,
            program_snapshot: program.clone(),
        })
    }

    /// Return the underlying validated [`SurfaceProgram`].
    #[must_use]
    pub const fn program(&self) -> &SurfaceProgram {
        &self.program_snapshot
    }
}

fn compile_rule(
    rule: &SurfaceRule,
    predicate_ids: &BTreeMap<String, usize>,
    stratum_preds: &BTreeSet<usize>,
) -> SurfaceResult<CompiledRule> {
    let head_rel = predicate_ids
        .get(&rule.head.predicate)
        .copied()
        .ok_or_else(|| SurfaceError::InvalidProgram {
            message: format!("unknown head predicate `{}`", rule.head.predicate),
        })?;
    let mut vars: BTreeMap<String, usize> = BTreeMap::new();
    let mut raw_positive = Vec::new();
    let mut raw_negative = Vec::new();
    let mut raw_compares = Vec::new();
    let mut raw_builtins = Vec::new();

    for clause in &rule.body {
        match clause {
            Clause::Atom(atom) => {
                raw_positive.push(compile_atom_slots(atom, predicate_ids, &mut vars)?);
            }
            Clause::Negated(atom) => {
                raw_negative.push(compile_atom_slots(atom, predicate_ids, &mut vars)?);
            }
            Clause::Compare { op, left, right } => raw_compares.push((*op, left, right)),
            Clause::Builtin { name, args } => raw_builtins.push((name.as_str(), args.as_slice())),
        }
    }

    let mut bound = BTreeSet::new();
    let positive = plan_join_order(&raw_positive, &mut bound);

    let mut delta_plans = Vec::new();
    for (pos, atom) in raw_positive.iter().enumerate() {
        if BTreeSet::contains(stratum_preds, &atom.rel_id) {
            let mut reordered = Vec::with_capacity(raw_positive.len());
            reordered.push(atom.clone());
            for (idx, other) in raw_positive.iter().enumerate() {
                if idx != pos {
                    reordered.push(other.clone());
                }
            }
            let mut delta_bound = BTreeSet::new();
            let planned = plan_join_order(&reordered, &mut delta_bound);
            delta_plans.push((atom.rel_id, planned));
        }
    }

    let (eq_bindings, mut filters) = split_compares(raw_compares, &mut vars, &mut bound)?;
    for (name, args) in raw_builtins {
        let Some(op) = StringBuiltin::from_name(name) else {
            return Err(SurfaceError::InvalidProgram {
                message: format!("unsupported builtin `{name}`"),
            });
        };
        let [haystack, needle] = args else {
            return Err(SurfaceError::InvalidProgram {
                message: format!("builtin `{name}` expects 2 arguments"),
            });
        };
        filters.push(FilterClause::StringOp {
            op,
            haystack: compile_expr(haystack, &mut vars)?,
            needle: compile_expr(needle, &mut vars)?,
        });
    }

    let mut negative = Vec::with_capacity(raw_negative.len());
    for mut atom in raw_negative {
        atom.probe = choose_probe(&atom.slots, &bound);
        negative.push(atom);
    }

    let mut head_terms = Vec::with_capacity(rule.head.args.len());
    for term in &rule.head.args {
        match term {
            HeadTerm::Term(SurfaceTerm::Var(name)) => {
                head_terms.push(CompiledHeadTerm::Var(intern_var(&mut vars, name)));
            }
            HeadTerm::Term(SurfaceTerm::Const(value)) => {
                head_terms.push(CompiledHeadTerm::Const(value.clone()));
            }
            HeadTerm::Aggregate {
                aggregate,
                variable,
            } => {
                head_terms.push(CompiledHeadTerm::Aggregate {
                    aggregate: *aggregate,
                    var: intern_var(&mut vars, variable),
                });
            }
            HeadTerm::Term(SurfaceTerm::Wildcard | SurfaceTerm::Binary { .. }) => {
                return Err(SurfaceError::InvalidProgram {
                    message: format!("invalid head term in `{}`", rule.head.predicate),
                });
            }
        }
    }

    Ok(CompiledRule {
        head_rel,
        head_terms,
        is_aggregate: rule.head.is_aggregate(),
        num_vars: vars.len(),
        positive,
        delta_plans,
        eq_bindings,
        filters,
        negative,
    })
}

fn split_compares(
    mut remaining: Vec<(CompareOp, &SurfaceTerm, &SurfaceTerm)>,
    vars: &mut BTreeMap<String, usize>,
    bound: &mut BTreeSet<usize>,
) -> SurfaceResult<(Vec<EqBinding>, Vec<FilterClause>)> {
    let mut eq_bindings = Vec::new();
    loop {
        let before = bound.len();
        let mut deferred = Vec::new();
        for (op, left, right) in remaining {
            if op == CompareOp::Eq
                && let SurfaceTerm::Var(name) = left
                && !is_var_bound(name, vars, bound)
                && expr_vars_bound(right, vars, bound)
            {
                let target_var = intern_var(vars, name);
                let expr = compile_expr(right, vars)?;
                bound.insert(target_var);
                eq_bindings.push(EqBinding { target_var, expr });
                continue;
            }
            if op == CompareOp::Eq
                && let SurfaceTerm::Var(name) = right
                && !is_var_bound(name, vars, bound)
                && expr_vars_bound(left, vars, bound)
            {
                let target_var = intern_var(vars, name);
                let expr = compile_expr(left, vars)?;
                bound.insert(target_var);
                eq_bindings.push(EqBinding { target_var, expr });
                continue;
            }
            deferred.push((op, left, right));
        }
        remaining = deferred;
        if bound.len() == before {
            break;
        }
    }
    let mut filters = Vec::with_capacity(remaining.len());
    for (op, left, right) in remaining {
        filters.push(FilterClause::Compare {
            op,
            left: compile_expr(left, vars)?,
            right: compile_expr(right, vars)?,
        });
    }
    Ok((eq_bindings, filters))
}

fn intern_var(vars: &mut BTreeMap<String, usize>, name: &str) -> usize {
    if let Some(&id) = vars.get(name) {
        id
    } else {
        let id = vars.len();
        vars.insert(name.to_owned(), id);
        id
    }
}

fn is_var_bound(name: &str, vars: &BTreeMap<String, usize>, bound: &BTreeSet<usize>) -> bool {
    vars.get(name)
        .is_some_and(|id| BTreeSet::contains(bound, id))
}

fn expr_vars_bound(
    term: &SurfaceTerm,
    vars: &BTreeMap<String, usize>,
    bound: &BTreeSet<usize>,
) -> bool {
    match term {
        SurfaceTerm::Var(name) => is_var_bound(name, vars, bound),
        SurfaceTerm::Const(_) | SurfaceTerm::Wildcard => true,
        SurfaceTerm::Binary { left, right, .. } => {
            expr_vars_bound(left, vars, bound) && expr_vars_bound(right, vars, bound)
        }
    }
}

fn compile_expr(
    term: &SurfaceTerm,
    vars: &mut BTreeMap<String, usize>,
) -> SurfaceResult<CompiledExpr> {
    match term {
        SurfaceTerm::Var(name) => Ok(CompiledExpr::Var(intern_var(vars, name))),
        SurfaceTerm::Const(value) => Ok(CompiledExpr::Const(value.clone())),
        SurfaceTerm::Wildcard => Err(SurfaceError::InvalidProgram {
            message: "wildcard `_` cannot appear in an expression or comparison".to_owned(),
        }),
        SurfaceTerm::Binary { op, left, right } => Ok(CompiledExpr::Binary {
            op: *op,
            left: Box::new(compile_expr(left, vars)?),
            right: Box::new(compile_expr(right, vars)?),
        }),
    }
}

fn compile_atom_slots(
    atom: &SurfaceAtom,
    predicate_ids: &BTreeMap<String, usize>,
    vars: &mut BTreeMap<String, usize>,
) -> SurfaceResult<CompiledAtom> {
    let rel_id = predicate_ids.get(&atom.predicate).copied().ok_or_else(|| {
        SurfaceError::InvalidProgram {
            message: format!("unknown predicate `{}`", atom.predicate),
        }
    })?;
    let mut slots = Vec::with_capacity(atom.args.len());
    for arg in &atom.args {
        match arg {
            SurfaceTerm::Var(name) => slots.push(CompiledSlot::Var(intern_var(vars, name))),
            SurfaceTerm::Const(value) => slots.push(CompiledSlot::Const(value.clone())),
            SurfaceTerm::Wildcard => slots.push(CompiledSlot::Wildcard),
            SurfaceTerm::Binary { .. } => {
                return Err(SurfaceError::InvalidProgram {
                    message: format!(
                        "arithmetic expression cannot appear directly inside atom `{}`",
                        atom.predicate
                    ),
                });
            }
        }
    }
    Ok(CompiledAtom {
        rel_id,
        slots,
        probe: ProbeKind::FullScan,
    })
}

fn choose_probe(slots: &[CompiledSlot], bound: &BTreeSet<usize>) -> ProbeKind {
    let mut bound_cols = Vec::new();
    for (col, slot) in slots.iter().enumerate() {
        match slot {
            CompiledSlot::Const(_) => bound_cols.push(col),
            CompiledSlot::Var(id) if BTreeSet::contains(bound, id) => bound_cols.push(col),
            CompiledSlot::Var(_) | CompiledSlot::Wildcard => {}
        }
    }
    if bound_cols.is_empty() {
        ProbeKind::FullScan
    } else if bound_cols.len() == slots.len() {
        ProbeKind::FullMatch
    } else if let [col] = bound_cols.as_slice() {
        ProbeKind::SingleCol { col: *col }
    } else {
        ProbeKind::MultiCol { cols: bound_cols }
    }
}

fn plan_join_order(atoms: &[CompiledAtom], bound: &mut BTreeSet<usize>) -> Vec<CompiledAtom> {
    let mut out = Vec::with_capacity(atoms.len());
    for atom in atoms {
        let mut planned = atom.clone();
        planned.probe = choose_probe(&planned.slots, bound);
        for slot in &planned.slots {
            if let CompiledSlot::Var(id) = slot {
                bound.insert(*id);
            }
        }
        out.push(planned);
    }
    out
}

pub(crate) fn compute_strata(program: &SurfaceProgram) -> SurfaceResult<Vec<Vec<String>>> {
    let _arities = program.arities()?;
    let mut aggregated = BTreeSet::new();
    let mut plain = BTreeSet::new();
    for rule in &program.rules {
        check_safe(rule)?;
        if rule.head.is_aggregate() {
            aggregated.insert(rule.head.predicate.as_str());
        } else {
            plain.insert(rule.head.predicate.as_str());
        }
    }
    for fact in &program.facts {
        plain.insert(fact.predicate.as_str());
    }
    if let Some(both) = aggregated.intersection(&plain).next() {
        return Err(SurfaceError::InvalidProgram {
            message: format!(
                "`{both}` is defined both by a rule that aggregates and by other rules or facts"
            ),
        });
    }

    let defined = program.defined();
    let names: Vec<&str> = defined.into_iter().collect();
    let mut index = BTreeMap::new();
    for (pos, name) in names.iter().enumerate() {
        index.insert(*name, pos);
    }
    let mut edges: Vec<Vec<(usize, DepKind)>> = vec![Vec::new(); names.len()];
    for rule in &program.rules {
        let Some(&head_idx) = index.get(rule.head.predicate.as_str()) else {
            continue;
        };
        let is_agg = rule.head.is_aggregate();
        if let Some(adj) = edges.get_mut(head_idx) {
            for (dep, kind) in rule.dependencies() {
                if let Some(&dep_idx) = index.get(dep) {
                    let edge_kind = if is_agg || kind == DepKind::Strict {
                        DepKind::Strict
                    } else {
                        DepKind::Positive
                    };
                    adj.push((dep_idx, edge_kind));
                }
            }
        }
    }

    let components = tarjan_scc(&edges);
    let mut component_of = vec![0_usize; names.len()];
    for (comp_idx, members) in components.iter().enumerate() {
        for &member in members {
            if let Some(slot) = component_of.get_mut(member) {
                *slot = comp_idx;
            }
        }
    }
    for (from, targets) in edges.iter().enumerate() {
        let from_comp = component_of.get(from).copied();
        for &(to, kind) in targets {
            if kind == DepKind::Strict && from_comp == component_of.get(to).copied() {
                let pred = names.get(from).copied().unwrap_or_default().to_owned();
                let dep = names.get(to).copied().unwrap_or_default().to_owned();
                return Err(SurfaceError::NotStratifiable {
                    predicate: pred,
                    depends_on: dep,
                });
            }
        }
    }

    let mut strata = Vec::with_capacity(components.len());
    for members in components {
        let mut group = Vec::with_capacity(members.len());
        for member in members {
            if let Some(name) = names.get(member) {
                group.push((*name).to_owned());
            }
        }
        strata.push(group);
    }
    Ok(strata)
}

fn all_vars_bound(term: &SurfaceTerm, bound: &BTreeSet<&str>) -> bool {
    match term {
        SurfaceTerm::Var(name) => BTreeSet::contains(bound, name.as_str()),
        SurfaceTerm::Const(_) | SurfaceTerm::Wildcard => true,
        SurfaceTerm::Binary { left, right, .. } => {
            all_vars_bound(left, bound) && all_vars_bound(right, bound)
        }
    }
}

fn check_safe(rule: &SurfaceRule) -> SurfaceResult<()> {
    let mut bound: BTreeSet<&str> = BTreeSet::new();
    for atom in rule.positive_atoms() {
        for arg in &atom.args {
            if let SurfaceTerm::Var(name) = arg {
                bound.insert(name.as_str());
            }
        }
    }
    loop {
        let before = bound.len();
        for clause in &rule.body {
            if let Clause::Compare {
                op: CompareOp::Eq,
                left,
                right,
            } = clause
            {
                if let SurfaceTerm::Var(name) = left
                    && all_vars_bound(right, &bound)
                {
                    bound.insert(name.as_str());
                }
                if let SurfaceTerm::Var(name) = right
                    && all_vars_bound(left, &bound)
                {
                    bound.insert(name.as_str());
                }
            }
        }
        if bound.len() == before {
            break;
        }
    }

    let unsafe_var = |variable: &str| SurfaceError::UnsafeRule {
        predicate: rule.head.predicate.clone(),
        variable: variable.to_owned(),
    };

    for term in &rule.head.args {
        match term {
            HeadTerm::Term(SurfaceTerm::Var(var)) | HeadTerm::Aggregate { variable: var, .. } => {
                if !BTreeSet::contains(&bound, var.as_str()) {
                    return Err(unsafe_var(var));
                }
            }
            HeadTerm::Term(SurfaceTerm::Const(_)) => {}
            HeadTerm::Term(other @ (SurfaceTerm::Wildcard | SurfaceTerm::Binary { .. })) => {
                return Err(SurfaceError::InvalidProgram {
                    message: format!(
                        "a head of `{}` has `{other}`: a head's terms must be variables, constants, or aggregates",
                        rule.head.predicate
                    ),
                });
            }
        }
    }

    for clause in &rule.body {
        match clause {
            Clause::Atom(_) => {}
            Clause::Negated(atom) => {
                for var in atom.variables() {
                    if !BTreeSet::contains(&bound, var) {
                        return Err(unsafe_var(var));
                    }
                }
            }
            Clause::Compare { left, right, .. } => {
                for var in left.variables().into_iter().chain(right.variables()) {
                    if !BTreeSet::contains(&bound, var) {
                        return Err(unsafe_var(var));
                    }
                }
            }
            Clause::Builtin { args, .. } => {
                for arg in args {
                    for var in arg.variables() {
                        if !BTreeSet::contains(&bound, var) {
                            return Err(unsafe_var(var));
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mark {
    Unvisited,
    OnStack(usize),
    Done(usize),
}

fn sort_component(component: &mut [usize]) {
    component.sort_unstable();
}

/// Tarjan's strongly connected components, emitting every dependency before its dependents.
fn tarjan_scc(edges: &[Vec<(usize, DepKind)>]) -> Vec<Vec<usize>> {
    struct State<'a> {
        edges: &'a [Vec<(usize, DepKind)>],
        marks: Vec<Mark>,
        low: Vec<usize>,
        stack: Vec<usize>,
        next_index: usize,
        components: Vec<Vec<usize>>,
    }

    fn visit(state: &mut State<'_>, node: usize) {
        let current = state.next_index;
        state.next_index = state.next_index.saturating_add(1);
        if let Some(mark) = state.marks.get_mut(node) {
            *mark = Mark::OnStack(current);
        }
        if let Some(low) = state.low.get_mut(node) {
            *low = current;
        }
        state.stack.push(node);

        if let Some(targets) = state.edges.get(node) {
            for &(to, _) in targets {
                match state.marks.get(to).copied().unwrap_or(Mark::Unvisited) {
                    Mark::Unvisited => {
                        visit(state, to);
                        let child_low = state.low.get(to).copied().unwrap_or(usize::MAX);
                        if let Some(low) = state.low.get_mut(node) {
                            *low = (*low).min(child_low);
                        }
                    }
                    Mark::OnStack(idx) => {
                        if let Some(low) = state.low.get_mut(node) {
                            *low = (*low).min(idx);
                        }
                    }
                    Mark::Done(_) => {}
                }
            }
        }

        if state.low.get(node).copied() == Some(current) {
            let mut component = Vec::new();
            while let Some(member) = state.stack.pop() {
                if let Some(mark) = state.marks.get_mut(member) {
                    let idx = match *mark {
                        Mark::OnStack(i) | Mark::Done(i) => i,
                        Mark::Unvisited => 0,
                    };
                    *mark = Mark::Done(idx);
                }
                component.push(member);
                if member == node {
                    break;
                }
            }
            sort_component(&mut component);
            state.components.push(component);
        }
    }

    let mut state = State {
        edges,
        marks: vec![Mark::Unvisited; edges.len()],
        low: vec![0; edges.len()],
        stack: Vec::new(),
        next_index: 0,
        components: Vec::new(),
    };
    for node in 0..edges.len() {
        if state.marks.get(node).copied() == Some(Mark::Unvisited) {
            visit(&mut state, node);
        }
    }
    state.components
}
