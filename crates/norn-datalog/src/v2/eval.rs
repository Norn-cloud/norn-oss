use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use crate::RelationKind;
use crate::v2::types::{
    AggOp, AggregateSpec, CmpOp, ColumnType, DerivationWitness, Expr, Guard, LatticeOp, TypedValue,
    V2Atom, V2Budget, V2Error, V2Literal, V2Predicate, V2Program, V2Rule, V2Term,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct V2Evaluation {
    pub relations: BTreeMap<String, Vec<Vec<TypedValue>>>,
    pub provenance: BTreeMap<(String, Vec<TypedValue>), DerivationWitness>,
    pub derived_facts: usize,
    pub rounds: usize,
    pub work: usize,
}

impl V2Evaluation {
    #[must_use]
    pub fn tuples(&self, predicate: &str) -> &[Vec<TypedValue>] {
        self.relations.get(predicate).map_or(&[], Vec::as_slice)
    }

    #[must_use]
    pub fn explain(&self, predicate: &str, tuple: &[TypedValue]) -> Option<&DerivationWitness> {
        self.provenance.get(&(predicate.to_owned(), tuple.to_vec()))
    }
}

fn check_lattice_schema(pred: &V2Predicate) -> Result<(), V2Error> {
    let Some(op) = pred.lattice else {
        return Ok(());
    };
    if pred.kind != RelationKind::Derived || pred.columns.len() < 2 {
        return Err(V2Error::InvalidLattice {
            predicate: pred.name.clone(),
        });
    }
    let Some(&val_ty) = pred.columns.last() else {
        return Err(V2Error::InvalidLattice {
            predicate: pred.name.clone(),
        });
    };
    let ok = match op {
        LatticeOp::Min | LatticeOp::Max => matches!(
            val_ty,
            ColumnType::Int | ColumnType::Decimal { .. } | ColumnType::TimestampMs
        ),
        LatticeOp::Or => val_ty == ColumnType::Bool,
    };
    if !ok {
        return Err(V2Error::InvalidLattice {
            predicate: pred.name.clone(),
        });
    }
    Ok(())
}

const MAX_DECIMAL_SCALE: u8 = 18;

fn check_expr_type(
    expr: &Expr,
    var_types: &BTreeMap<String, ColumnType>,
    rule_id: &str,
) -> Result<ColumnType, V2Error> {
    match expr {
        Expr::Var { name } => {
            var_types
                .get(name)
                .copied()
                .ok_or_else(|| V2Error::UnboundVariable {
                    rule: rule_id.to_owned(),
                    var: name.clone(),
                })
        }
        Expr::Lit { value } => Ok(value.column_type()),
        Expr::Add { lhs, rhs } | Expr::Sub { lhs, rhs } => {
            let lt = check_expr_type(lhs, var_types, rule_id)?;
            let rt = check_expr_type(rhs, var_types, rule_id)?;
            if lt != rt {
                return Err(V2Error::TypeMismatch {
                    detail: format!("{rule_id}: arithmetic operands {lt:?} and {rt:?} disagree"),
                });
            }
            if !matches!(
                lt,
                ColumnType::Int | ColumnType::Decimal { .. } | ColumnType::TimestampMs
            ) {
                return Err(V2Error::TypeMismatch {
                    detail: format!("{rule_id}: non-numeric arithmetic operand {lt:?}"),
                });
            }
            Ok(lt)
        }
        Expr::Mul { lhs, rhs } => {
            let lt = check_expr_type(lhs, var_types, rule_id)?;
            let rt = check_expr_type(rhs, var_types, rule_id)?;
            match (lt, rt) {
                (ColumnType::Int, ColumnType::Int) => Ok(ColumnType::Int),
                (ColumnType::Decimal { scale: sa }, ColumnType::Decimal { scale: sb }) => {
                    let scale = sa
                        .checked_add(sb)
                        .filter(|&s| s <= MAX_DECIMAL_SCALE)
                        .ok_or_else(|| V2Error::ArithmeticOverflow {
                            rule: rule_id.to_owned(),
                        })?;
                    Ok(ColumnType::Decimal { scale })
                }
                _ => Err(V2Error::TypeMismatch {
                    detail: format!("{rule_id}: multiplication unsupported for {lt:?} and {rt:?}"),
                }),
            }
        }
    }
}

fn bind_atom_types(
    atom: &V2Atom,
    preds: &BTreeMap<&str, &V2Predicate>,
    var_types: &mut BTreeMap<String, ColumnType>,
    require_bound: bool,
    rule_id: &str,
) -> Result<(), V2Error> {
    let pred = preds
        .get(atom.predicate.as_str())
        .ok_or_else(|| V2Error::UnknownPredicate(atom.predicate.clone()))?;
    if atom.terms.len() != pred.columns.len() {
        return Err(V2Error::ArityMismatch {
            predicate: atom.predicate.clone(),
        });
    }
    for (term, &expected_ty) in atom.terms.iter().zip(&pred.columns) {
        match term {
            V2Term::Const(val) => {
                if val.column_type() != expected_ty {
                    return Err(V2Error::TypeMismatch {
                        detail: format!(
                            "{rule_id}: constant {:?} does not match {expected_ty:?}",
                            val.column_type()
                        ),
                    });
                }
            }
            V2Term::Var(name) => {
                if let Some(&prev) = var_types.get(name) {
                    if prev != expected_ty {
                        return Err(V2Error::TypeMismatch {
                            detail: format!(
                                "{rule_id}: variable {name} has conflicting types {prev:?} vs {expected_ty:?}"
                            ),
                        });
                    }
                } else if require_bound {
                    return Err(V2Error::UnboundVariable {
                        rule: rule_id.to_owned(),
                        var: name.clone(),
                    });
                } else {
                    var_types.insert(name.clone(), expected_ty);
                }
            }
        }
    }
    Ok(())
}

fn validate_rule(rule: &V2Rule, preds: &BTreeMap<&str, &V2Predicate>) -> Result<(), V2Error> {
    let head_pred = preds
        .get(rule.head.predicate.as_str())
        .ok_or_else(|| V2Error::UnknownPredicate(rule.head.predicate.clone()))?;
    if head_pred.kind != RelationKind::Derived {
        return Err(V2Error::TypeMismatch {
            detail: format!("{}: head {} is not derived", rule.id, head_pred.name),
        });
    }
    let mut var_types = BTreeMap::new();
    for lit in &rule.body {
        if let V2Literal::Positive(atom) = lit {
            bind_atom_types(atom, preds, &mut var_types, false, &rule.id)?;
        }
    }
    for guard in &rule.guards {
        match guard {
            Guard::Bind { var, expr } => {
                let ty = check_expr_type(expr, &var_types, &rule.id)?;
                if let Some(&prev) = var_types.get(var) {
                    if prev != ty {
                        return Err(V2Error::TypeMismatch {
                            detail: format!("{}: bind {var} conflicts {prev:?} vs {ty:?}", rule.id),
                        });
                    }
                } else {
                    var_types.insert(var.clone(), ty);
                }
            }
            Guard::Compare { lhs, rhs, .. } => {
                let lt = check_expr_type(lhs, &var_types, &rule.id)?;
                let rt = check_expr_type(rhs, &var_types, &rule.id)?;
                if lt != rt {
                    return Err(V2Error::TypeMismatch {
                        detail: format!("{}: compare {lt:?} vs {rt:?}", rule.id),
                    });
                }
            }
        }
    }
    for lit in &rule.body {
        if let V2Literal::Negative(atom) = lit {
            bind_atom_types(atom, preds, &mut var_types, true, &rule.id)?;
        }
    }
    if let Some(agg) = &rule.aggregate {
        let mut post_agg_types = validate_aggregate(rule, agg, &var_types)?;
        bind_atom_types(&rule.head, preds, &mut post_agg_types, true, &rule.id)
    } else {
        bind_atom_types(&rule.head, preds, &mut var_types, true, &rule.id)
    }
}

fn validate_aggregate(
    rule: &V2Rule,
    agg: &AggregateSpec,
    var_types: &BTreeMap<String, ColumnType>,
) -> Result<BTreeMap<String, ColumnType>, V2Error> {
    let mut post_types = BTreeMap::new();
    for gv in &agg.group_by {
        let Some(&ty) = var_types.get(gv) else {
            return Err(V2Error::UnboundVariable {
                rule: rule.id.clone(),
                var: gv.clone(),
            });
        };
        post_types.insert(gv.clone(), ty);
    }
    let out_ty = match agg.op {
        AggOp::Count => {
            if let Some(target) = &agg.target
                && !var_types.contains_key(target)
            {
                return Err(V2Error::UnboundVariable {
                    rule: rule.id.clone(),
                    var: target.clone(),
                });
            }
            ColumnType::Int
        }
        AggOp::Sum | AggOp::Min | AggOp::Max => {
            let target = agg.target.as_ref().ok_or_else(|| V2Error::TypeMismatch {
                detail: format!("{}: aggregate requires target variable", rule.id),
            })?;
            let ty = *var_types
                .get(target)
                .ok_or_else(|| V2Error::UnboundVariable {
                    rule: rule.id.clone(),
                    var: target.clone(),
                })?;
            if agg.op == AggOp::Sum && !matches!(ty, ColumnType::Int | ColumnType::Decimal { .. }) {
                return Err(V2Error::TypeMismatch {
                    detail: format!("{}: sum requires numeric column, found {ty:?}", rule.id),
                });
            }
            ty
        }
    };
    post_types.insert(agg.output.clone(), out_ty);
    Ok(post_types)
}

type PremiseList = Vec<(String, Vec<TypedValue>)>;
type EnvMatch = (BTreeMap<String, TypedValue>, PremiseList);
type DerivedRow = (Vec<TypedValue>, PremiseList);

#[derive(Default)]
struct GroupBucket {
    env: BTreeMap<String, TypedValue>,
    values: Vec<TypedValue>,
    premises: PremiseList,
}

fn tarjan_scc(n: usize, edges: &[Vec<(usize, bool, bool)>]) -> (Vec<usize>, usize) {
    let mut comp = vec![usize::MAX; n];
    let mut index = vec![usize::MAX; n];
    let mut low = vec![usize::MAX; n];
    let mut on_stack = vec![false; n];
    let mut stack = Vec::new();
    let mut next_id = 0_usize;
    let mut scc_count = 0_usize;

    for start in 0..n {
        if index.get(start).copied() != Some(usize::MAX) {
            continue;
        }
        let mut work = vec![(start, 0_usize)];
        if let Some(s) = index.get_mut(start) {
            *s = next_id;
        }
        if let Some(s) = low.get_mut(start) {
            *s = next_id;
        }
        next_id = next_id.saturating_add(1);
        if let Some(s) = on_stack.get_mut(start) {
            *s = true;
        }
        stack.push(start);

        while let Some(&(u, pos)) = work.last() {
            let next_edge = edges.get(u).and_then(|adj| adj.get(pos)).copied();
            if let Some((v, _, _)) = next_edge {
                if let Some(top) = work.last_mut() {
                    top.1 = pos.saturating_add(1);
                }
                let v_idx = index.get(v).copied().unwrap_or(usize::MAX);
                if v_idx == usize::MAX {
                    if let Some(s) = index.get_mut(v) {
                        *s = next_id;
                    }
                    if let Some(s) = low.get_mut(v) {
                        *s = next_id;
                    }
                    next_id = next_id.saturating_add(1);
                    if let Some(s) = on_stack.get_mut(v) {
                        *s = true;
                    }
                    stack.push(v);
                    work.push((v, 0));
                } else if on_stack.get(v).copied().unwrap_or(false)
                    && let Some(lu) = low.get_mut(u)
                {
                    *lu = (*lu).min(v_idx);
                }
            } else {
                work.pop();
                let lu = low.get(u).copied().unwrap_or(usize::MAX);
                if let Some(&(p, _)) = work.last()
                    && let Some(lp) = low.get_mut(p)
                {
                    *lp = (*lp).min(lu);
                }
                if index.get(u).copied() == Some(lu) {
                    while let Some(top) = stack.pop() {
                        if let Some(s) = on_stack.get_mut(top) {
                            *s = false;
                        }
                        if let Some(s) = comp.get_mut(top) {
                            *s = scc_count;
                        }
                        if top == u {
                            break;
                        }
                    }
                    scc_count = scc_count.saturating_add(1);
                }
            }
        }
    }
    (comp, scc_count)
}

fn expr_mentions_any(expr: &Expr, vars: &BTreeSet<String>) -> bool {
    match expr {
        Expr::Var { name } => vars.contains(name),
        Expr::Lit { .. } => false,
        Expr::Add { lhs, rhs } | Expr::Sub { lhs, rhs } | Expr::Mul { lhs, rhs } => {
            expr_mentions_any(lhs, vars) || expr_mentions_any(rhs, vars)
        }
    }
}

fn is_nonneg_literal(expr: &Expr) -> bool {
    match expr {
        Expr::Lit {
            value: TypedValue::Int(n) | TypedValue::TimestampMs(n),
        } => *n >= 0,
        Expr::Lit {
            value: TypedValue::Decimal { unscaled, .. },
        } => *unscaled >= 0,
        Expr::Lit {
            value: TypedValue::Text(_) | TypedValue::Bool(_) | TypedValue::Scope(_),
        }
        | Expr::Var { .. }
        | Expr::Add { .. }
        | Expr::Sub { .. }
        | Expr::Mul { .. } => false,
    }
}

fn is_monotone_in(expr: &Expr, lattice_vars: &BTreeSet<String>) -> bool {
    match expr {
        Expr::Var { .. } | Expr::Lit { .. } => true,
        Expr::Add { lhs, rhs } => {
            is_monotone_in(lhs, lattice_vars) && is_monotone_in(rhs, lattice_vars)
        }
        Expr::Sub { lhs, rhs } => {
            is_monotone_in(lhs, lattice_vars) && !expr_mentions_any(rhs, lattice_vars)
        }
        Expr::Mul { lhs, rhs } => {
            let l_has = expr_mentions_any(lhs, lattice_vars);
            let r_has = expr_mentions_any(rhs, lattice_vars);
            if !l_has && !r_has {
                true
            } else if l_has && !r_has {
                is_monotone_in(lhs, lattice_vars) && is_nonneg_literal(rhs)
            } else if !l_has && r_has {
                is_nonneg_literal(lhs) && is_monotone_in(rhs, lattice_vars)
            } else {
                false
            }
        }
    }
}

fn validate_lattice_rule(
    rule: &V2Rule,
    op: LatticeOp,
    pred_ids: &BTreeMap<&str, usize>,
    comp: &[usize],
    scc_id: usize,
) -> Result<(), V2Error> {
    let mut lattice_vars = BTreeSet::new();
    for lit in &rule.body {
        let V2Literal::Positive(atom) = lit else {
            continue;
        };
        let is_same_scc = pred_ids
            .get(atom.predicate.as_str())
            .and_then(|&pid| comp.get(pid).copied())
            == Some(scc_id);
        if is_same_scc && let Some(V2Term::Var(v)) = atom.terms.last() {
            lattice_vars.insert(v.clone());
        }
    }
    if lattice_vars.is_empty() {
        return Ok(());
    }
    for lit in &rule.body {
        let V2Literal::Positive(atom) = lit else {
            continue;
        };
        let is_same_scc = pred_ids
            .get(atom.predicate.as_str())
            .and_then(|&pid| comp.get(pid).copied())
            == Some(scc_id);
        let checked_terms = if is_same_scc {
            atom.terms
                .split_last()
                .map_or(atom.terms.as_slice(), |(_, keys)| keys)
        } else {
            atom.terms.as_slice()
        };
        for term in checked_terms {
            if let V2Term::Var(v) = term
                && lattice_vars.contains(v)
            {
                return Err(V2Error::InvalidLattice {
                    predicate: rule.head.predicate.clone(),
                });
            }
        }
    }
    for guard in &rule.guards {
        match guard {
            Guard::Bind { var, expr } => {
                if expr_mentions_any(expr, &lattice_vars) {
                    if !is_monotone_in(expr, &lattice_vars) {
                        return Err(V2Error::InvalidLattice {
                            predicate: rule.head.predicate.clone(),
                        });
                    }
                    lattice_vars.insert(var.clone());
                }
            }
            Guard::Compare {
                lhs,
                op: rel_op,
                rhs,
            } => {
                let l_has = expr_mentions_any(lhs, &lattice_vars);
                let r_has = expr_mentions_any(rhs, &lattice_vars);
                if !l_has && !r_has {
                    continue;
                }
                if l_has && r_has {
                    return Err(V2Error::InvalidLattice {
                        predicate: rule.head.predicate.clone(),
                    });
                }
                let monotone_cmp = match (op, l_has, rel_op) {
                    (LatticeOp::Min, true, CmpOp::Lt | CmpOp::Le)
                    | (LatticeOp::Min, false, CmpOp::Gt | CmpOp::Ge)
                    | (LatticeOp::Max, true, CmpOp::Gt | CmpOp::Ge)
                    | (LatticeOp::Max, false, CmpOp::Lt | CmpOp::Le) => {
                        let target = if l_has { lhs } else { rhs };
                        is_monotone_in(target, &lattice_vars)
                    }
                    _ => false,
                };
                if !monotone_cmp {
                    return Err(V2Error::InvalidLattice {
                        predicate: rule.head.predicate.clone(),
                    });
                }
            }
        }
    }
    if let Some((_, key_terms)) = rule.head.terms.split_last() {
        for term in key_terms {
            if let V2Term::Var(v) = term
                && lattice_vars.contains(v)
            {
                return Err(V2Error::InvalidLattice {
                    predicate: rule.head.predicate.clone(),
                });
            }
        }
    }
    Ok(())
}

fn validate_lattice_scc(
    program: &V2Program,
    pred_ids: &BTreeMap<&str, usize>,
    comp: &[usize],
    scc_id: usize,
    rule_indices: &[usize],
) -> Result<(), V2Error> {
    let mut scc_preds = Vec::new();
    let mut has_lattice = false;
    let mut has_non_lattice = false;
    for (pid, pred) in program.predicates.iter().enumerate() {
        if comp.get(pid).copied() == Some(scc_id) {
            scc_preds.push(pred);
            if pred.lattice.is_some() {
                has_lattice = true;
            } else if pred.kind == RelationKind::Derived {
                has_non_lattice = true;
            }
        }
    }
    if !has_lattice {
        return Ok(());
    }
    if has_non_lattice {
        let name = scc_preds
            .first()
            .map_or_else(String::new, |p| p.name.clone());
        return Err(V2Error::InvalidLattice { predicate: name });
    }
    for &rule_idx in rule_indices {
        let Some(rule) = program.rules.get(rule_idx) else {
            continue;
        };
        let Some(op) = pred_ids
            .get(rule.head.predicate.as_str())
            .and_then(|&pid| program.predicates.get(pid))
            .and_then(|p| p.lattice)
        else {
            continue;
        };
        validate_lattice_rule(rule, op, pred_ids, comp, scc_id)?;
    }
    Ok(())
}

fn compute_strata(program: &V2Program) -> Result<Vec<Vec<usize>>, V2Error> {
    let mut pred_ids = BTreeMap::new();
    for (idx, pred) in program.predicates.iter().enumerate() {
        pred_ids.insert(pred.name.as_str(), idx);
    }
    let n = program.predicates.len();
    let mut edges: Vec<Vec<(usize, bool, bool)>> = vec![Vec::new(); n];
    for rule in &program.rules {
        let Some(&head_id) = pred_ids.get(rule.head.predicate.as_str()) else {
            return Err(V2Error::UnknownPredicate(rule.head.predicate.clone()));
        };
        let is_agg = rule.aggregate.is_some();
        for lit in &rule.body {
            let (atom, is_neg) = match lit {
                V2Literal::Positive(a) => (a, false),
                V2Literal::Negative(a) => (a, true),
            };
            let Some(&body_id) = pred_ids.get(atom.predicate.as_str()) else {
                return Err(V2Error::UnknownPredicate(atom.predicate.clone()));
            };
            if let Some(adj) = edges.get_mut(head_id) {
                adj.push((body_id, is_neg, is_agg));
            }
        }
    }

    let (comp, scc_count) = tarjan_scc(n, &edges);

    for (u, adj) in edges.iter().enumerate() {
        let cu = comp.get(u).copied().unwrap_or(usize::MAX);
        for &(v, is_neg, is_agg) in adj {
            let cv = comp.get(v).copied().unwrap_or(usize::MAX);
            if cu == cv {
                let name = program
                    .predicates
                    .get(u)
                    .map_or_else(String::new, |p| p.name.clone());
                if is_neg {
                    return Err(V2Error::UnstratifiedNegation { predicate: name });
                }
                if is_agg {
                    return Err(V2Error::UnstratifiedAggregate { predicate: name });
                }
            }
        }
    }

    let mut strata: Vec<Vec<usize>> = vec![Vec::new(); scc_count];
    for (rule_idx, rule) in program.rules.iter().enumerate() {
        if let Some(&pid) = pred_ids.get(rule.head.predicate.as_str())
            && let Some(&c) = comp.get(pid)
            && let Some(bucket) = strata.get_mut(c)
        {
            bucket.push(rule_idx);
        }
    }
    for (scc_id, bucket) in strata.iter().enumerate() {
        if !bucket.is_empty() {
            validate_lattice_scc(program, &pred_ids, &comp, scc_id, bucket)?;
        }
    }
    strata.retain(|bucket| !bucket.is_empty());
    Ok(strata)
}

pub fn validate_v2(program: &V2Program) -> Result<Vec<Vec<usize>>, V2Error> {
    let mut preds = BTreeMap::new();
    for pred in &program.predicates {
        if preds.insert(pred.name.as_str(), pred).is_some() {
            return Err(V2Error::DuplicatePredicate(pred.name.clone()));
        }
        check_lattice_schema(pred)?;
    }
    for rule in &program.rules {
        validate_rule(rule, &preds)?;
    }
    compute_strata(program)
}

fn eval_expr(
    expr: &Expr,
    env: &BTreeMap<String, TypedValue>,
    rule_id: &str,
) -> Result<TypedValue, V2Error> {
    match expr {
        Expr::Var { name } => env
            .get(name)
            .cloned()
            .ok_or_else(|| V2Error::UnboundVariable {
                rule: rule_id.to_owned(),
                var: name.clone(),
            }),
        Expr::Lit { value } => Ok(value.clone()),
        Expr::Add { lhs, rhs } => eval_arith(lhs, rhs, env, rule_id, ArithKind::Add),
        Expr::Sub { lhs, rhs } => eval_arith(lhs, rhs, env, rule_id, ArithKind::Sub),
        Expr::Mul { lhs, rhs } => eval_arith(lhs, rhs, env, rule_id, ArithKind::Mul),
    }
}

#[derive(Clone, Copy)]
enum ArithKind {
    Add,
    Sub,
    Mul,
}

fn eval_arith(
    lhs: &Expr,
    rhs: &Expr,
    env: &BTreeMap<String, TypedValue>,
    rule_id: &str,
    kind: ArithKind,
) -> Result<TypedValue, V2Error> {
    let lv = eval_expr(lhs, env, rule_id)?;
    let rv = eval_expr(rhs, env, rule_id)?;
    let ovf = || V2Error::ArithmeticOverflow {
        rule: rule_id.to_owned(),
    };
    match (lv, rv) {
        (TypedValue::Int(a), TypedValue::Int(b)) => {
            let v = match kind {
                ArithKind::Add => a.checked_add(b),
                ArithKind::Sub => a.checked_sub(b),
                ArithKind::Mul => a.checked_mul(b),
            }
            .ok_or_else(ovf)?;
            Ok(TypedValue::Int(v))
        }
        (TypedValue::TimestampMs(a), TypedValue::TimestampMs(b)) => {
            let v = match kind {
                ArithKind::Add => a.checked_add(b),
                ArithKind::Sub => a.checked_sub(b),
                ArithKind::Mul => {
                    return Err(V2Error::TypeMismatch {
                        detail: format!("{rule_id}: cannot multiply timestamps"),
                    });
                }
            }
            .ok_or_else(ovf)?;
            Ok(TypedValue::TimestampMs(v))
        }
        (
            TypedValue::Decimal {
                unscaled: a,
                scale: sa,
            },
            TypedValue::Decimal {
                unscaled: b,
                scale: sb,
            },
        ) => match kind {
            ArithKind::Add if sa == sb => Ok(TypedValue::Decimal {
                unscaled: a.checked_add(b).ok_or_else(ovf)?,
                scale: sa,
            }),
            ArithKind::Sub if sa == sb => Ok(TypedValue::Decimal {
                unscaled: a.checked_sub(b).ok_or_else(ovf)?,
                scale: sa,
            }),
            ArithKind::Mul => {
                let scale = sa
                    .checked_add(sb)
                    .filter(|&s| s <= MAX_DECIMAL_SCALE)
                    .ok_or_else(ovf)?;
                Ok(TypedValue::Decimal {
                    unscaled: a.checked_mul(b).ok_or_else(ovf)?,
                    scale,
                })
            }
            ArithKind::Add | ArithKind::Sub => Err(V2Error::TypeMismatch {
                detail: format!("{rule_id}: mismatched decimal scales {sa} vs {sb}"),
            }),
        },
        _ => Err(V2Error::TypeMismatch {
            detail: format!("{rule_id}: invalid arithmetic types"),
        }),
    }
}

fn eval_cmp(lhs: &TypedValue, op: CmpOp, rhs: &TypedValue) -> bool {
    let ord = lhs.cmp(rhs);
    match op {
        CmpOp::Eq => ord == Ordering::Equal,
        CmpOp::Ne => ord != Ordering::Equal,
        CmpOp::Lt => ord == Ordering::Less,
        CmpOp::Le => ord != Ordering::Greater,
        CmpOp::Gt => ord == Ordering::Greater,
        CmpOp::Ge => ord != Ordering::Less,
    }
}

fn improves(op: LatticeOp, candidate: &TypedValue, current: &TypedValue) -> bool {
    match op {
        LatticeOp::Min => candidate < current,
        LatticeOp::Max => candidate > current,
        LatticeOp::Or => matches!(
            (candidate, current),
            (TypedValue::Bool(true), TypedValue::Bool(false))
        ),
    }
}

enum StoreKind {
    Set(BTreeSet<Vec<TypedValue>>),
    Lattice {
        op: LatticeOp,
        entries: BTreeMap<Vec<TypedValue>, (TypedValue, usize)>,
    },
}

struct RelationStore {
    kind: StoreKind,
    rows: Vec<Vec<TypedValue>>,
    active: Vec<bool>,
    delta: Vec<usize>,
    next_delta: Vec<usize>,
    indexes: BTreeMap<Vec<usize>, BTreeMap<Vec<TypedValue>, Vec<usize>>>,
}

impl RelationStore {
    fn new(lattice: Option<LatticeOp>) -> Self {
        let kind = match lattice {
            Some(op) => StoreKind::Lattice {
                op,
                entries: BTreeMap::new(),
            },
            None => StoreKind::Set(BTreeSet::new()),
        };
        Self {
            kind,
            rows: Vec::new(),
            active: Vec::new(),
            delta: Vec::new(),
            next_delta: Vec::new(),
            indexes: BTreeMap::new(),
        }
    }

    fn contains(&self, tuple: &[TypedValue]) -> bool {
        match &self.kind {
            StoreKind::Set(set) => set.contains(tuple),
            StoreKind::Lattice { entries, .. } => {
                let Some((val, key)) = tuple.split_last() else {
                    return false;
                };
                entries.get(key).is_some_and(|(cur, _)| cur == val)
            }
        }
    }

    fn all_rows(&self) -> Vec<Vec<TypedValue>> {
        let mut out: Vec<Vec<TypedValue>> = self
            .rows
            .iter()
            .zip(&self.active)
            .filter(|&(_, &live)| live)
            .map(|(row, _)| row.clone())
            .collect();
        out.sort();
        out
    }

    fn has_delta(&self) -> bool {
        !self.delta.is_empty()
    }

    fn advance_delta(&mut self) {
        self.delta.clear();
        std::mem::swap(&mut self.delta, &mut self.next_delta);
    }

    fn insert(&mut self, tuple: Vec<TypedValue>) -> (bool, Option<Vec<TypedValue>>) {
        match &mut self.kind {
            StoreKind::Set(set) => {
                if !set.insert(tuple.clone()) {
                    return (false, None);
                }
                let row_id = self.rows.len();
                for (cols, index) in &mut self.indexes {
                    let key = project_cols(&tuple, cols);
                    index.entry(key).or_default().push(row_id);
                }
                self.rows.push(tuple);
                self.active.push(true);
                self.next_delta.push(row_id);
                (true, None)
            }
            StoreKind::Lattice { op, entries } => {
                let Some((val, key)) = tuple.split_last() else {
                    return (false, None);
                };
                let key_vec = key.to_vec();
                let mut replaced = None;
                if let Some((existing, old_id)) = entries.get(&key_vec) {
                    if !improves(*op, val, existing) {
                        return (false, None);
                    }
                    let mut old_row = Vec::with_capacity(key.len().saturating_add(1));
                    old_row.extend(key.iter().cloned());
                    old_row.push(existing.clone());
                    replaced = Some(old_row);
                    if let Some(flag) = self.active.get_mut(*old_id) {
                        *flag = false;
                    }
                }
                let row_id = self.rows.len();
                entries.insert(key_vec, (val.clone(), row_id));
                for (cols, index) in &mut self.indexes {
                    let proj = project_cols(&tuple, cols);
                    index.entry(proj).or_default().push(row_id);
                }
                self.rows.push(tuple);
                self.active.push(true);
                self.next_delta.push(row_id);
                (true, replaced)
            }
        }
    }

    fn key_count(&self) -> usize {
        match &self.kind {
            StoreKind::Set(set) => set.len(),
            StoreKind::Lattice { entries, .. } => entries.len(),
        }
    }

    fn ensure_index(&mut self, cols: &[usize]) {
        if self.indexes.contains_key(cols) {
            return;
        }
        let mut index: BTreeMap<Vec<TypedValue>, Vec<usize>> = BTreeMap::new();
        for (row_id, (row, &live)) in self.rows.iter().zip(&self.active).enumerate() {
            if live {
                let key = project_cols(row, cols);
                index.entry(key).or_default().push(row_id);
            }
        }
        self.indexes.insert(cols.to_vec(), index);
    }

    fn lookup_rows(
        &mut self,
        bound_cols: &[usize],
        key: &[TypedValue],
        delta_only: bool,
    ) -> Vec<Vec<TypedValue>> {
        if delta_only {
            let mut out = Vec::new();
            for &row_id in &self.delta {
                if self.active.get(row_id).copied().unwrap_or(false)
                    && let Some(row) = self.rows.get(row_id)
                {
                    let matches = bound_cols
                        .iter()
                        .zip(key)
                        .all(|(&c, k)| row.get(c) == Some(k));
                    if matches {
                        out.push(row.clone());
                    }
                }
            }
            return out;
        }
        if bound_cols.is_empty() {
            return self
                .rows
                .iter()
                .zip(&self.active)
                .filter(|&(_, &live)| live)
                .map(|(row, _)| row.clone())
                .collect();
        }
        self.ensure_index(bound_cols);
        let Some(index) = self.indexes.get(bound_cols) else {
            return Vec::new();
        };
        let Some(ids) = index.get(key) else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(ids.len());
        for &row_id in ids {
            if self.active.get(row_id).copied().unwrap_or(false)
                && let Some(row) = self.rows.get(row_id)
            {
                out.push(row.clone());
            }
        }
        out
    }
}

fn project_cols(row: &[TypedValue], cols: &[usize]) -> Vec<TypedValue> {
    let mut key = Vec::with_capacity(cols.len());
    for &c in cols {
        if let Some(val) = row.get(c) {
            key.push(val.clone());
        }
    }
    key
}

struct EvalContext {
    stores: BTreeMap<String, RelationStore>,
    provenance: BTreeMap<(String, Vec<TypedValue>), DerivationWitness>,
    budget: V2Budget,
    derived_facts: usize,
    work: usize,
    track_provenance: bool,
}

impl EvalContext {
    fn charge_work(&mut self, amount: usize) -> Result<(), V2Error> {
        self.work = self
            .work
            .checked_add(amount)
            .filter(|&w| w <= self.budget.max_work)
            .ok_or(V2Error::BudgetExceeded)?;
        Ok(())
    }

    fn charge_derived(&mut self) -> Result<(), V2Error> {
        self.derived_facts = self
            .derived_facts
            .checked_add(1)
            .filter(|&d| d <= self.budget.max_derived_facts)
            .ok_or(V2Error::BudgetExceeded)?;
        Ok(())
    }
}

fn apply_guards_and_negatives(
    rule: &V2Rule,
    negatives: &[&V2Atom],
    envs: Vec<EnvMatch>,
    ctx: &mut EvalContext,
) -> Result<Vec<EnvMatch>, V2Error> {
    let mut filtered = Vec::new();
    for (mut env, premises) in envs {
        let mut keep = true;
        for guard in &rule.guards {
            ctx.charge_work(1)?;
            match guard {
                Guard::Bind { var, expr } => {
                    let val = eval_expr(expr, &env, &rule.id)?;
                    if let Some(existing) = env.get(var) {
                        if *existing != val {
                            keep = false;
                            break;
                        }
                    } else {
                        env.insert(var.clone(), val);
                    }
                }
                Guard::Compare { lhs, op, rhs } => {
                    let lv = eval_expr(lhs, &env, &rule.id)?;
                    let rv = eval_expr(rhs, &env, &rule.id)?;
                    if !eval_cmp(&lv, *op, &rv) {
                        keep = false;
                        break;
                    }
                }
            }
        }
        if !keep {
            continue;
        }
        for neg in negatives {
            ctx.charge_work(1)?;
            let grounded = ground_atom(neg, &env, &rule.id)?;
            if ctx
                .stores
                .get(&neg.predicate)
                .is_some_and(|store| store.contains(&grounded))
            {
                keep = false;
                break;
            }
        }
        if keep {
            filtered.push((env, premises));
        }
    }
    Ok(filtered)
}

fn eval_rule_round(
    rule: &V2Rule,
    first_round: bool,
    ctx: &mut EvalContext,
    pending: &mut Vec<(String, Vec<TypedValue>, DerivationWitness)>,
) -> Result<(), V2Error> {
    if let Some(agg) = &rule.aggregate {
        if !first_round {
            return Ok(());
        }
        let matches = match_body_plan(rule, None, ctx)?;
        for (tuple, premises) in eval_aggregate_rule(rule, agg, matches)? {
            pending.push((
                rule.head.predicate.clone(),
                tuple,
                DerivationWitness {
                    rule_id: rule.id.clone(),
                    premises,
                },
            ));
        }
        return Ok(());
    }
    if first_round {
        for (env, premises) in match_body_plan(rule, None, ctx)? {
            let tuple = ground_atom(&rule.head, &env, &rule.id)?;
            pending.push((
                rule.head.predicate.clone(),
                tuple,
                DerivationWitness {
                    rule_id: rule.id.clone(),
                    premises,
                },
            ));
        }
        return Ok(());
    }
    for (pos_idx, pred_name) in rule
        .body
        .iter()
        .filter_map(|lit| match lit {
            V2Literal::Positive(a) => Some(a.predicate.as_str()),
            V2Literal::Negative(_) => None,
        })
        .enumerate()
    {
        if !ctx
            .stores
            .get(pred_name)
            .is_some_and(RelationStore::has_delta)
        {
            continue;
        }
        for (env, premises) in match_body_plan(rule, Some(pos_idx), ctx)? {
            let tuple = ground_atom(&rule.head, &env, &rule.id)?;
            pending.push((
                rule.head.predicate.clone(),
                tuple,
                DerivationWitness {
                    rule_id: rule.id.clone(),
                    premises,
                },
            ));
        }
    }
    Ok(())
}

fn match_body_plan(
    rule: &V2Rule,
    delta_pos: Option<usize>,
    ctx: &mut EvalContext,
) -> Result<Vec<EnvMatch>, V2Error> {
    let positives: Vec<&V2Atom> = rule
        .body
        .iter()
        .filter_map(|lit| match lit {
            V2Literal::Positive(a) => Some(a),
            V2Literal::Negative(_) => None,
        })
        .collect();
    let negatives: Vec<&V2Atom> = rule
        .body
        .iter()
        .filter_map(|lit| match lit {
            V2Literal::Positive(_) => None,
            V2Literal::Negative(a) => Some(a),
        })
        .collect();

    let mut order: Vec<(usize, bool)> = Vec::with_capacity(positives.len());
    if let Some(dpos) = delta_pos {
        order.push((dpos, true));
        for idx in 0..positives.len() {
            if idx != dpos {
                order.push((idx, false));
            }
        }
    } else {
        for idx in 0..positives.len() {
            order.push((idx, false));
        }
    }

    let mut envs: Vec<EnvMatch> = vec![(BTreeMap::new(), Vec::new())];
    for (atom_idx, delta_only) in order {
        let Some(&atom) = positives.get(atom_idx) else {
            continue;
        };
        let mut next = Vec::new();
        for (env, premises) in envs {
            let mut bound_cols = Vec::new();
            let mut key = Vec::new();
            for (col_idx, term) in atom.terms.iter().enumerate() {
                match term {
                    V2Term::Const(c) => {
                        bound_cols.push(col_idx);
                        key.push(c.clone());
                    }
                    V2Term::Var(name) => {
                        if let Some(val) = env.get(name) {
                            bound_cols.push(col_idx);
                            key.push(val.clone());
                        }
                    }
                }
            }
            let rows = ctx
                .stores
                .get_mut(&atom.predicate)
                .map_or_else(Vec::new, |store| {
                    store.lookup_rows(&bound_cols, &key, delta_only)
                });
            for row in &rows {
                ctx.charge_work(1)?;
                if let Some(bound) = unify_atom(atom, row, &env) {
                    let mut p = premises.clone();
                    if ctx.track_provenance {
                        p.push((atom.predicate.clone(), row.clone()));
                    }
                    next.push((bound, p));
                }
            }
        }
        envs = next;
    }
    apply_guards_and_negatives(rule, &negatives, envs, ctx)
}

fn unify_atom(
    atom: &V2Atom,
    row: &[TypedValue],
    env: &BTreeMap<String, TypedValue>,
) -> Option<BTreeMap<String, TypedValue>> {
    if atom.terms.len() != row.len() {
        return None;
    }
    let mut next = env.clone();
    for (term, val) in atom.terms.iter().zip(row) {
        match term {
            V2Term::Const(c) => {
                if c != val {
                    return None;
                }
            }
            V2Term::Var(name) => {
                if let Some(existing) = next.get(name) {
                    if existing != val {
                        return None;
                    }
                } else {
                    next.insert(name.clone(), val.clone());
                }
            }
        }
    }
    Some(next)
}

fn ground_atom(
    atom: &V2Atom,
    env: &BTreeMap<String, TypedValue>,
    rule_id: &str,
) -> Result<Vec<TypedValue>, V2Error> {
    atom.terms
        .iter()
        .map(|term| match term {
            V2Term::Const(c) => Ok(c.clone()),
            V2Term::Var(v) => env.get(v).cloned().ok_or_else(|| V2Error::UnboundVariable {
                rule: rule_id.to_owned(),
                var: v.clone(),
            }),
        })
        .collect()
}

fn eval_aggregate_rule(
    rule: &V2Rule,
    agg: &AggregateSpec,
    matches: Vec<EnvMatch>,
) -> Result<Vec<DerivedRow>, V2Error> {
    let mut groups: BTreeMap<Vec<TypedValue>, GroupBucket> = BTreeMap::new();
    for (env, premises) in matches {
        let mut key = Vec::with_capacity(agg.group_by.len());
        let mut group_env = BTreeMap::new();
        for gv in &agg.group_by {
            let val = env
                .get(gv)
                .cloned()
                .ok_or_else(|| V2Error::UnboundVariable {
                    rule: rule.id.clone(),
                    var: gv.clone(),
                })?;
            group_env.insert(gv.clone(), val.clone());
            key.push(val);
        }
        let entry = groups.entry(key).or_insert_with(|| GroupBucket {
            env: group_env,
            values: Vec::new(),
            premises: Vec::new(),
        });
        if let Some(target) = &agg.target {
            let v = env
                .get(target)
                .cloned()
                .ok_or_else(|| V2Error::UnboundVariable {
                    rule: rule.id.clone(),
                    var: target.clone(),
                })?;
            entry.values.push(v);
        } else {
            entry.values.push(TypedValue::Int(1));
        }
        entry.premises.extend(premises);
    }

    let mut out = Vec::with_capacity(groups.len());
    for (_, mut bucket) in groups {
        let agg_val = fold_aggregate(agg.op, &bucket.values, &rule.id)?;
        bucket.env.insert(agg.output.clone(), agg_val);
        let head_tuple = ground_atom(&rule.head, &bucket.env, &rule.id)?;
        out.push((head_tuple, bucket.premises));
    }
    Ok(out)
}

fn fold_aggregate(op: AggOp, values: &[TypedValue], rule_id: &str) -> Result<TypedValue, V2Error> {
    let ovf = || V2Error::ArithmeticOverflow {
        rule: rule_id.to_owned(),
    };
    match op {
        AggOp::Count => {
            let count = i64::try_from(values.len()).map_err(|_ovf| ovf())?;
            Ok(TypedValue::Int(count))
        }
        AggOp::Min => values
            .iter()
            .min()
            .cloned()
            .ok_or_else(|| V2Error::TypeMismatch {
                detail: format!("{rule_id}: empty min aggregate"),
            }),
        AggOp::Max => values
            .iter()
            .max()
            .cloned()
            .ok_or_else(|| V2Error::TypeMismatch {
                detail: format!("{rule_id}: empty max aggregate"),
            }),
        AggOp::Sum => {
            let Some(first) = values.first() else {
                return Err(V2Error::TypeMismatch {
                    detail: format!("{rule_id}: empty sum aggregate"),
                });
            };
            match first {
                TypedValue::Int(_) => {
                    let mut sum = 0_i64;
                    for v in values {
                        let TypedValue::Int(n) = v else {
                            return Err(V2Error::TypeMismatch {
                                detail: format!("{rule_id}: heterogeneous sum"),
                            });
                        };
                        sum = sum.checked_add(*n).ok_or_else(ovf)?;
                    }
                    Ok(TypedValue::Int(sum))
                }
                TypedValue::Decimal { scale, .. } => {
                    let mut sum = 0_i128;
                    for v in values {
                        let TypedValue::Decimal { unscaled, scale: s } = v else {
                            return Err(V2Error::TypeMismatch {
                                detail: format!("{rule_id}: heterogeneous decimal sum"),
                            });
                        };
                        if s != scale {
                            return Err(V2Error::TypeMismatch {
                                detail: format!("{rule_id}: mismatched decimal scale"),
                            });
                        }
                        sum = sum.checked_add(*unscaled).ok_or_else(ovf)?;
                    }
                    Ok(TypedValue::Decimal {
                        unscaled: sum,
                        scale: *scale,
                    })
                }
                TypedValue::Text(_)
                | TypedValue::Bool(_)
                | TypedValue::TimestampMs(_)
                | TypedValue::Scope(_) => Err(V2Error::TypeMismatch {
                    detail: format!("{rule_id}: non-numeric sum"),
                }),
            }
        }
    }
}

fn load_v2_stores(
    program: &V2Program,
    facts: &BTreeMap<String, Vec<Vec<TypedValue>>>,
) -> Result<BTreeMap<String, RelationStore>, V2Error> {
    let mut stores = BTreeMap::new();
    let mut schemas = BTreeMap::new();
    for pred in &program.predicates {
        stores.insert(pred.name.clone(), RelationStore::new(pred.lattice));
        schemas.insert(pred.name.as_str(), pred);
    }
    for (pred_name, rows) in facts {
        let pred = schemas
            .get(pred_name.as_str())
            .ok_or_else(|| V2Error::UnknownPredicate(pred_name.clone()))?;
        if pred.kind != RelationKind::Input {
            return Err(V2Error::TypeMismatch {
                detail: format!("cannot supply facts for derived predicate {pred_name}"),
            });
        }
        let store = stores
            .get_mut(pred_name)
            .ok_or_else(|| V2Error::UnknownPredicate(pred_name.clone()))?;
        for row in rows {
            if row.len() != pred.columns.len() {
                return Err(V2Error::ArityMismatch {
                    predicate: pred_name.clone(),
                });
            }
            for (val, &col_ty) in row.iter().zip(&pred.columns) {
                if val.column_type() != col_ty {
                    return Err(V2Error::TypeMismatch {
                        detail: format!("input {pred_name}: {:?} != {col_ty:?}", val.column_type()),
                    });
                }
            }
            let _ = store.insert(row.clone());
        }
    }
    Ok(stores)
}

fn eval_stratum(
    program: &V2Program,
    stratum: &[usize],
    ctx: &mut EvalContext,
    rounds: &mut usize,
) -> Result<(), V2Error> {
    let mut stratum_rounds = 0_usize;
    let mut lattice_preds: BTreeSet<String> = BTreeSet::new();
    for &rule_idx in stratum {
        if let Some(rule) = program.rules.get(rule_idx)
            && program
                .predicates
                .iter()
                .any(|p| p.name == rule.head.predicate && p.lattice.is_some())
        {
            lattice_preds.insert(rule.head.predicate.clone());
        }
    }
    for store in ctx.stores.values_mut() {
        store.advance_delta();
    }
    let mut first_round = true;
    loop {
        *rounds = rounds.saturating_add(1);
        stratum_rounds = stratum_rounds.saturating_add(1);
        if *rounds > ctx.budget.max_rounds {
            return Err(V2Error::BudgetExceeded);
        }
        let mut pending: Vec<(String, Vec<TypedValue>, DerivationWitness)> = Vec::new();
        for &rule_idx in stratum {
            let Some(rule) = program.rules.get(rule_idx) else {
                continue;
            };
            eval_rule_round(rule, first_round, ctx, &mut pending)?;
        }
        let mut changed = false;
        let mut improved_lattice: Option<String> = None;
        for (pred_name, tuple, witness) in pending {
            let Some(store) = ctx.stores.get_mut(&pred_name) else {
                continue;
            };
            let (inserted, replaced) = store.insert(tuple.clone());
            if inserted {
                ctx.charge_derived()?;
                if ctx.track_provenance {
                    if let Some(old_row) = replaced {
                        ctx.provenance.remove(&(pred_name.clone(), old_row));
                        if improved_lattice.is_none() {
                            improved_lattice = Some(pred_name.clone());
                        }
                    }
                    ctx.provenance.insert((pred_name, tuple), witness);
                } else if replaced.is_some() && improved_lattice.is_none() {
                    improved_lattice = Some(pred_name);
                }
                changed = true;
            }
        }
        for store in ctx.stores.values_mut() {
            store.advance_delta();
        }
        first_round = false;
        if !changed {
            return Ok(());
        }
        if let Some(pred_name) = improved_lattice {
            let total_keys: usize = lattice_preds
                .iter()
                .filter_map(|p| ctx.stores.get(p))
                .map(RelationStore::key_count)
                .sum();
            if stratum_rounds > total_keys.saturating_add(1) {
                return Err(V2Error::NegativeCycle {
                    predicate: pred_name,
                });
            }
        }
    }
}

pub fn evaluate_v2(
    program: &V2Program,
    facts: &BTreeMap<String, Vec<Vec<TypedValue>>>,
    budget: V2Budget,
    track_provenance: bool,
) -> Result<V2Evaluation, V2Error> {
    let strata = validate_v2(program)?;
    let stores = load_v2_stores(program, facts)?;

    let mut ctx = EvalContext {
        stores,
        provenance: BTreeMap::new(),
        budget,
        derived_facts: 0,
        work: 0,
        track_provenance,
    };
    let mut rounds = 0_usize;

    for stratum in &strata {
        eval_stratum(program, stratum, &mut ctx, &mut rounds)?;
    }

    let mut relations = BTreeMap::new();
    for pred in &program.predicates {
        if pred.kind == RelationKind::Derived
            && let Some(store) = ctx.stores.get(&pred.name)
        {
            relations.insert(pred.name.clone(), store.all_rows());
        }
    }
    Ok(V2Evaluation {
        relations,
        provenance: ctx.provenance,
        derived_facts: ctx.derived_facts,
        rounds,
        work: ctx.work,
    })
}
