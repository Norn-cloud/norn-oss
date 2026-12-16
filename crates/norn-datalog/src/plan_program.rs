#![doc = " Rule compiler, stratification planner, and join-order optimizer for surface Datalog."]

use std::collections::{BTreeMap, BTreeSet};

use crate::program::{
    ArithOp, Clause, CompareOp, DepKind, HeadAggregate, HeadTerm, SurfaceAtom, SurfaceError,
    SurfaceProgram, SurfaceResult, SurfaceRule, SurfaceTerm, SurfaceValue,
};

#[derive(Debug, Clone)]
pub(crate) enum CompiledSlot {
    Var(usize),
    Const(usize),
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
    Const(usize),
    Aggregate {
        aggregate: HeadAggregate,
        var: usize,
    },
}

#[doc = " Worst-case optimal Leapfrog Triejoin plan for a 3-way cyclic binary join over `(var_x, var_y, var_z)`."]
#[derive(Debug, Clone)]
pub(crate) struct TrianglePlan {
    pub(crate) var_x: usize,
    pub(crate) var_y: usize,
    pub(crate) var_z: usize,
    pub(crate) rel_xy: usize,
    pub(crate) xy_col_x: usize,
    pub(crate) xy_col_y: usize,
    pub(crate) rel_xz: usize,
    pub(crate) xz_col_x: usize,
    pub(crate) xz_col_z: usize,
    pub(crate) rel_yz: usize,
    pub(crate) yz_col_y: usize,
    pub(crate) yz_col_z: usize,
}

#[doc = " Ordered positive join plan with pushed-down per-step filters and anti-joins."]
#[derive(Debug, Clone)]
pub(crate) struct JoinPlan {
    pub(crate) atoms: Vec<CompiledAtom>,
    pub(crate) step_filters: Vec<Vec<usize>>,
    pub(crate) step_negatives: Vec<Vec<usize>>,
    pub(crate) tail_filters: Vec<usize>,
    pub(crate) tail_negatives: Vec<usize>,
    pub(crate) triangle: Option<TrianglePlan>,
}

#[derive(Debug, Clone)]
pub(crate) struct CompiledRule {
    pub(crate) head_rel: usize,
    pub(crate) head_terms: Vec<CompiledHeadTerm>,
    pub(crate) is_aggregate: bool,
    pub(crate) num_vars: usize,
    pub(crate) positive: JoinPlan,
    pub(crate) delta_plans: Vec<(usize, JoinPlan)>,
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

#[doc = " A validated, stratified, and join-planned surface Datalog program ready for evaluation."]
#[derive(Debug, Clone)]
pub struct PreparedProgram {
    pub(crate) predicates: Vec<String>,
    pub(crate) arities: Vec<usize>,
    pub(crate) constants: Vec<SurfaceValue>,
    pub(crate) inline_facts: Vec<InlineFact>,
    pub(crate) strata: Vec<CompiledStratum>,
    pub(crate) program_snapshot: SurfaceProgram,
}

#[derive(Default)]
struct ConstantPool {
    ids: BTreeMap<SurfaceValue, usize>,
    values: Vec<SurfaceValue>,
}

impl ConstantPool {
    fn intern(&mut self, value: &SurfaceValue) -> usize {
        if let Some(&id) = self.ids.get(value) {
            id
        } else {
            let id = self.values.len();
            self.ids.insert(value.clone(), id);
            self.values.push(value.clone());
            id
        }
    }
}

impl PreparedProgram {
    #[doc = " Validate, stratify, and compile `program` into a reusable execution plan."]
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

        let mut const_pool = ConstantPool::default();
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
                        let compiled =
                            compile_rule(rule, &predicate_ids, &pred_set, &mut const_pool)?;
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
            constants: const_pool.values,
            inline_facts,
            strata,
            program_snapshot: program.clone(),
        })
    }

    #[doc = " Return the underlying validated [`SurfaceProgram`]."]
    #[must_use]
    pub const fn program(&self) -> &SurfaceProgram {
        &self.program_snapshot
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "single-pass rule compiler for positive/delta plans, pushdowns, filters, and heads"
)]
fn compile_rule(
    rule: &SurfaceRule,
    predicate_ids: &BTreeMap<String, usize>,
    stratum_preds: &BTreeSet<usize>,
    const_pool: &mut ConstantPool,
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
                raw_positive.push(compile_atom_slots(
                    atom,
                    predicate_ids,
                    &mut vars,
                    const_pool,
                )?);
            }
            Clause::Negated(atom) => {
                raw_negative.push(compile_atom_slots(
                    atom,
                    predicate_ids,
                    &mut vars,
                    const_pool,
                )?);
            }
            Clause::Compare { op, left, right } => raw_compares.push((*op, left, right)),
            Clause::Builtin { name, args } => raw_builtins.push((name.as_str(), args.as_slice())),
        }
    }

    let mut bound = BTreeSet::new();
    let positive_atoms = plan_join_order(&raw_positive, &mut bound, false);

    let mut raw_delta_plans = Vec::new();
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
            let planned = plan_join_order(&reordered, &mut delta_bound, true);
            raw_delta_plans.push((atom.rel_id, planned));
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

    let positive = build_join_plan(positive_atoms, &filters, &negative, true);
    let delta_plans = raw_delta_plans
        .into_iter()
        .map(|(rel_id, atoms)| (rel_id, build_join_plan(atoms, &filters, &negative, false)))
        .collect();

    let mut head_terms = Vec::with_capacity(rule.head.args.len());
    for term in &rule.head.args {
        match term {
            HeadTerm::Term(SurfaceTerm::Var(name)) => {
                head_terms.push(CompiledHeadTerm::Var(intern_var(&mut vars, name)));
            }
            HeadTerm::Term(SurfaceTerm::Const(value)) => {
                head_terms.push(CompiledHeadTerm::Const(const_pool.intern(value)));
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
    const_pool: &mut ConstantPool,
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
            SurfaceTerm::Const(value) => slots.push(CompiledSlot::Const(const_pool.intern(value))),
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

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct JoinOrderKey {
    rank: u8,
    bound_cols: std::cmp::Reverse<usize>,
    arity: usize,
    idx: usize,
}

fn probe_priority(probe: &ProbeKind) -> (u8, usize) {
    match probe {
        ProbeKind::FullMatch => (0, usize::MAX),
        ProbeKind::MultiCol { cols } => (1, cols.len()),
        ProbeKind::SingleCol { .. } => (2, 1),
        ProbeKind::FullScan => (3, 0),
    }
}

#[doc = " Greedy boundness- and selectivity-aware join ordering."]
#[doc = " When `pin_first` is true (semi-naive delta plans), atom 0 stays pinned at position 0."]
fn plan_join_order(
    atoms: &[CompiledAtom],
    bound: &mut BTreeSet<usize>,
    pin_first: bool,
) -> Vec<CompiledAtom> {
    let count = atoms.len();
    if count == 0 {
        return Vec::new();
    }
    let mut used = vec![false; count];
    let mut out = Vec::with_capacity(count);

    for step in 0..count {
        let chosen_idx = if step == 0 && pin_first {
            0
        } else {
            let mut best: Option<(usize, JoinOrderKey)> = None;
            for (idx, atom) in atoms.iter().enumerate() {
                if used.get(idx).copied().unwrap_or(true) {
                    continue;
                }
                let probe = choose_probe(&atom.slots, bound);
                let (rank, bound_cols) = probe_priority(&probe);
                let key = JoinOrderKey {
                    rank,
                    bound_cols: std::cmp::Reverse(bound_cols),
                    arity: atom.slots.len(),
                    idx,
                };
                if best.as_ref().is_none_or(|(_, best_key)| key < *best_key) {
                    best = Some((idx, key));
                }
            }
            best.map_or(0, |(idx, _)| idx)
        };

        if let Some(flag) = used.get_mut(chosen_idx) {
            *flag = true;
        }
        if let Some(atom) = atoms.get(chosen_idx) {
            let mut planned = atom.clone();
            planned.probe = choose_probe(&planned.slots, bound);
            for slot in &planned.slots {
                if let CompiledSlot::Var(id) = slot {
                    bound.insert(*id);
                }
            }
            out.push(planned);
        }
    }
    out
}

fn collect_expr_vars(expr: &CompiledExpr, out: &mut BTreeSet<usize>) {
    match expr {
        CompiledExpr::Var(var) => {
            out.insert(*var);
        }
        CompiledExpr::Const(_) => {}
        CompiledExpr::Binary { left, right, .. } => {
            collect_expr_vars(left, out);
            collect_expr_vars(right, out);
        }
    }
}

fn collect_filter_vars(filter: &FilterClause) -> BTreeSet<usize> {
    let mut vars = BTreeSet::new();
    match filter {
        FilterClause::Compare { left, right, .. } => {
            collect_expr_vars(left, &mut vars);
            collect_expr_vars(right, &mut vars);
        }
        FilterClause::StringOp {
            haystack, needle, ..
        } => {
            collect_expr_vars(haystack, &mut vars);
            collect_expr_vars(needle, &mut vars);
        }
    }
    vars
}

fn collect_atom_vars(atom: &CompiledAtom) -> BTreeSet<usize> {
    let mut vars = BTreeSet::new();
    for slot in &atom.slots {
        if let CompiledSlot::Var(var) = slot {
            vars.insert(*var);
        }
    }
    vars
}

fn build_join_plan(
    atoms: Vec<CompiledAtom>,
    filters: &[FilterClause],
    negative: &[CompiledAtom],
    allow_triangle: bool,
) -> JoinPlan {
    let mut bound_after = Vec::with_capacity(atoms.len());
    let mut running = BTreeSet::new();
    for atom in &atoms {
        for slot in &atom.slots {
            if let CompiledSlot::Var(var) = slot {
                running.insert(*var);
            }
        }
        bound_after.push(running.clone());
    }

    let mut step_filters = vec![Vec::new(); atoms.len()];
    let mut tail_filters = Vec::new();
    for (idx, filter) in filters.iter().enumerate() {
        let needed = collect_filter_vars(filter);
        if let Some(pos) = bound_after.iter().position(|bound| needed.is_subset(bound))
            && let Some(bucket) = step_filters.get_mut(pos)
        {
            bucket.push(idx);
        } else {
            tail_filters.push(idx);
        }
    }

    let mut step_negatives = vec![Vec::new(); atoms.len()];
    let mut tail_negatives = Vec::new();
    for (idx, neg) in negative.iter().enumerate() {
        let needed = collect_atom_vars(neg);
        if let Some(pos) = bound_after.iter().position(|bound| needed.is_subset(bound))
            && let Some(bucket) = step_negatives.get_mut(pos)
        {
            bucket.push(idx);
        } else {
            tail_negatives.push(idx);
        }
    }

    let triangle = if allow_triangle {
        detect_triangle_plan(&atoms)
    } else {
        None
    };

    JoinPlan {
        atoms,
        step_filters,
        step_negatives,
        tail_filters,
        tail_negatives,
        triangle,
    }
}

#[allow(
    clippy::similar_names,
    reason = "triangle edge decomposition uses standard xy/xz/yz orientation names"
)]
fn detect_triangle_plan(atoms: &[CompiledAtom]) -> Option<TrianglePlan> {
    if atoms.len() != 3 {
        return None;
    }
    let mut edges = Vec::with_capacity(3);
    let mut var_set = BTreeSet::new();
    for atom in atoms {
        let [CompiledSlot::Var(v0), CompiledSlot::Var(v1)] = atom.slots.as_slice() else {
            return None;
        };
        if v0 == v1 {
            return None;
        }
        var_set.insert(*v0);
        var_set.insert(*v1);
        edges.push((atom.rel_id, *v0, *v1));
    }
    let vars: Vec<usize> = var_set.into_iter().collect();
    let [var_x, var_y, var_z] = *vars.as_slice() else {
        return None;
    };

    let mut xy: Option<(usize, usize, usize)> = None;
    let mut xz: Option<(usize, usize, usize)> = None;
    let mut yz: Option<(usize, usize, usize)> = None;
    for (rel_id, v0, v1) in edges {
        if v0 == var_x && v1 == var_y {
            xy = Some((rel_id, 0, 1));
        } else if v0 == var_y && v1 == var_x {
            xy = Some((rel_id, 1, 0));
        } else if v0 == var_x && v1 == var_z {
            xz = Some((rel_id, 0, 1));
        } else if v0 == var_z && v1 == var_x {
            xz = Some((rel_id, 1, 0));
        } else if v0 == var_y && v1 == var_z {
            yz = Some((rel_id, 0, 1));
        } else if v0 == var_z && v1 == var_y {
            yz = Some((rel_id, 1, 0));
        } else {
            return None;
        }
    }
    let (rel_xy, xy_col_x, xy_col_y) = xy?;
    let (rel_xz, xz_col_x, xz_col_z) = xz?;
    let (rel_yz, yz_col_y, yz_col_z) = yz?;
    Some(TrianglePlan {
        var_x,
        var_y,
        var_z,
        rel_xy,
        xy_col_x,
        xy_col_y,
        rel_xz,
        xz_col_x,
        xz_col_z,
        rel_yz,
        yz_col_y,
        yz_col_z,
    })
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

#[doc = " Tarjan's strongly connected components, emitting every dependency before its dependents."]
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
