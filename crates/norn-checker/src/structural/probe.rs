//! Primitive 3: [`BoundaryProbe`] — deterministic typed-domain boundary probing
//! and threshold-cliff / smurfing witness synthesis (`#46`).

use std::collections::{BTreeMap, BTreeSet};

use super::normalizer::{NormExpr, NormalizedExpr};

const MAX_EVAL_STEPS: usize = 512;
const MAX_PROBE_POINTS: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum ProbeValue {
    Null,
    Bool(bool),
    Int(i128),
    Str(String),
}

pub type ProbeEnv = BTreeMap<usize, ProbeValue>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeWitness {
    pub assignment: BTreeMap<String, ProbeValue>,
    pub left: ProbeValue,
    pub right: ProbeValue,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThresholdCliff {
    pub variable: String,
    pub threshold: i128,
    pub low_input: i128,
    pub high_input: i128,
    pub low_result: ProbeValue,
    pub high_result: ProbeValue,
}

#[derive(Debug, Default)]
pub struct BoundaryProbe;

impl BoundaryProbe {
    #[must_use]
    pub fn evaluate(expr: &NormExpr, env: &ProbeEnv) -> Option<ProbeValue> {
        let mut budget = MAX_EVAL_STEPS;
        eval_expr(expr, env, &mut budget)
    }

    #[must_use]
    pub fn generate_probes(exprs: &[&NormExpr]) -> Vec<ProbeEnv> {
        let mut domains: BTreeMap<usize, BTreeSet<ProbeValue>> = BTreeMap::new();
        for expr in exprs {
            collect_domains(expr, &mut domains);
        }
        let mut envs = vec![BTreeMap::new()];
        for (slot, values) in domains {
            let mut next = Vec::new();
            'outer: for env in &envs {
                for val in &values {
                    if next.len() >= MAX_PROBE_POINTS {
                        break 'outer;
                    }
                    let mut cloned = env.clone();
                    cloned.insert(slot, val.clone());
                    next.push(cloned);
                }
            }
            envs = next;
        }
        envs
    }

    #[must_use]
    pub fn find_distinguishing_witness(
        left: &NormalizedExpr,
        right: &NormalizedExpr,
    ) -> Option<ProbeWitness> {
        let slot_names = invert_var_map(&left.var_map, &right.var_map);
        for env in Self::generate_probes(&[&left.expr, &right.expr]) {
            if let (Some(l), Some(r)) = (
                Self::evaluate(&left.expr, &env),
                Self::evaluate(&right.expr, &env),
            ) && l != r
            {
                return Some(ProbeWitness {
                    assignment: name_env(&env, &slot_names),
                    left: l,
                    right: r,
                });
            }
        }
        None
    }

    #[must_use]
    pub fn detect_threshold_cliffs(expr: &NormalizedExpr) -> Vec<ThresholdCliff> {
        let slot_names = invert_var_map(&expr.var_map, &BTreeMap::new());
        let base_probes = Self::generate_probes(&[&expr.expr]);
        let mut cliffs = Vec::new();
        for &(slot, threshold) in &expr.thresholds {
            let check = |lo: Option<i128>, hi: Option<i128>| {
                let (lo, hi) = (lo?, hi?);
                let (lr, hr) = find_threshold_flip(&expr.expr, &base_probes, slot, lo, hi)?;
                Some((lo, hi, lr, hr))
            };
            if let Some((low_input, high_input, low_result, high_result)) =
                check(threshold.checked_sub(1), Some(threshold))
                    .or_else(|| check(Some(threshold), threshold.checked_add(1)))
            {
                cliffs.push(ThresholdCliff {
                    variable: slot_names
                        .get(&slot)
                        .cloned()
                        .unwrap_or_else(|| format!("v{slot}")),
                    threshold,
                    low_input,
                    high_input,
                    low_result,
                    high_result,
                });
            }
        }
        cliffs
    }
}

fn find_threshold_flip(
    expr: &NormExpr,
    base_probes: &[ProbeEnv],
    slot: usize,
    low: i128,
    high: i128,
) -> Option<(ProbeValue, ProbeValue)> {
    for base in base_probes {
        let mut env = base.clone();
        env.insert(slot, ProbeValue::Int(low));
        let Some(r_low) = BoundaryProbe::evaluate(expr, &env) else {
            continue;
        };
        env.insert(slot, ProbeValue::Int(high));
        let Some(r_high) = BoundaryProbe::evaluate(expr, &env) else {
            continue;
        };
        if r_low != r_high {
            return Some((r_low, r_high));
        }
    }
    None
}

pub(crate) fn invert_var_map(
    left: &BTreeMap<String, usize>,
    right: &BTreeMap<String, usize>,
) -> BTreeMap<usize, String> {
    let mut out = BTreeMap::new();
    for (name, &slot) in left.iter().chain(right.iter()) {
        out.entry(slot).or_insert_with(|| name.clone());
    }
    out
}

pub(crate) fn name_env(
    env: &ProbeEnv,
    slot_names: &BTreeMap<usize, String>,
) -> BTreeMap<String, ProbeValue> {
    env.iter()
        .map(|(&s, v)| {
            (
                slot_names
                    .get(&s)
                    .cloned()
                    .unwrap_or_else(|| format!("v{s}")),
                v.clone(),
            )
        })
        .collect()
}

fn add_bools(domains: &mut BTreeMap<usize, BTreeSet<ProbeValue>>, slot: usize) {
    domains
        .entry(slot)
        .or_default()
        .extend([ProbeValue::Bool(false), ProbeValue::Bool(true)]);
}

fn add_int_anchors(domains: &mut BTreeMap<usize, BTreeSet<ProbeValue>>, slot: usize, center: i128) {
    let set = domains.entry(slot).or_default();
    set.extend([ProbeValue::Int(center), ProbeValue::Int(0)]);
    set.extend(center.checked_sub(1).map(ProbeValue::Int));
    set.extend(center.checked_add(1).map(ProbeValue::Int));
}

fn collect_domains(expr: &NormExpr, domains: &mut BTreeMap<usize, BTreeSet<ProbeValue>>) {
    match expr {
        NormExpr::Var(slot) => {
            let entry = domains.entry(*slot).or_default();
            if entry.is_empty() {
                entry.extend([
                    ProbeValue::Bool(false),
                    ProbeValue::Bool(true),
                    ProbeValue::Int(0),
                ]);
            }
        }
        NormExpr::Lt(a, b) | NormExpr::Le(a, b) | NormExpr::Eq(a, b) | NormExpr::Ne(a, b) => {
            let is_eq = matches!(expr, NormExpr::Eq(..) | NormExpr::Ne(..));
            match (a.as_ref(), b.as_ref()) {
                (NormExpr::Var(s), NormExpr::Int(n)) | (NormExpr::Int(n), NormExpr::Var(s)) => {
                    add_int_anchors(domains, *s, *n);
                }
                (NormExpr::Var(s1), NormExpr::Var(s2)) if !is_eq => {
                    add_int_anchors(domains, *s1, 0);
                    add_int_anchors(domains, *s2, 0);
                }
                (NormExpr::Var(s), NormExpr::Str(t)) | (NormExpr::Str(t), NormExpr::Var(s))
                    if is_eq =>
                {
                    domains.entry(*s).or_default().extend([
                        ProbeValue::Str(t.clone()),
                        ProbeValue::Str(String::new()),
                        ProbeValue::Str("__other__".to_owned()),
                    ]);
                }
                (NormExpr::Var(s), NormExpr::Bool(_)) | (NormExpr::Bool(_), NormExpr::Var(s))
                    if is_eq =>
                {
                    add_bools(domains, *s);
                }
                (NormExpr::Var(s), NormExpr::Null) | (NormExpr::Null, NormExpr::Var(s))
                    if is_eq =>
                {
                    domains
                        .entry(*s)
                        .or_default()
                        .extend([ProbeValue::Null, ProbeValue::Int(0)]);
                }
                _ => {}
            }
            collect_domains(a, domains);
            collect_domains(b, domains);
        }
        NormExpr::Not(x) | NormExpr::Neg(x) => {
            if let NormExpr::Var(slot) = x.as_ref() {
                if matches!(expr, NormExpr::Not(_)) {
                    add_bools(domains, *slot);
                } else {
                    add_int_anchors(domains, *slot, 0);
                }
            }
            collect_domains(x, domains);
        }
        NormExpr::And(xs)
        | NormExpr::Or(xs)
        | NormExpr::Add(xs)
        | NormExpr::Mul(xs)
        | NormExpr::Call(_, xs) => {
            let is_bool = matches!(expr, NormExpr::And(_) | NormExpr::Or(_));
            for x in xs {
                if let NormExpr::Var(slot) = x {
                    if is_bool {
                        add_bools(domains, *slot);
                    } else {
                        add_int_anchors(domains, *slot, 0);
                    }
                }
                collect_domains(x, domains);
            }
        }
        NormExpr::Bool(_)
        | NormExpr::Int(_)
        | NormExpr::Str(_)
        | NormExpr::Null
        | NormExpr::Raw(_) => {}
    }
}

fn eval_expr(expr: &NormExpr, env: &ProbeEnv, budget: &mut usize) -> Option<ProbeValue> {
    *budget = budget.checked_sub(1)?;
    match expr {
        NormExpr::Bool(b) => Some(ProbeValue::Bool(*b)),
        NormExpr::Int(n) => Some(ProbeValue::Int(*n)),
        NormExpr::Str(s) => Some(ProbeValue::Str(s.clone())),
        NormExpr::Null => Some(ProbeValue::Null),
        NormExpr::Var(slot) => env.get(slot).cloned(),
        NormExpr::Not(x) => match eval_expr(x, env, budget)? {
            ProbeValue::Bool(b) => Some(ProbeValue::Bool(!b)),
            ProbeValue::Null | ProbeValue::Int(_) | ProbeValue::Str(_) => None,
        },
        NormExpr::Neg(x) => match eval_expr(x, env, budget)? {
            ProbeValue::Int(n) => n.checked_neg().map(ProbeValue::Int),
            ProbeValue::Null | ProbeValue::Bool(_) | ProbeValue::Str(_) => None,
        },
        NormExpr::And(xs) => eval_bool_list(xs, true, env, budget),
        NormExpr::Or(xs) => eval_bool_list(xs, false, env, budget),
        NormExpr::Add(xs) => eval_int_fold(xs, 0, i128::checked_add, env, budget),
        NormExpr::Mul(xs) => eval_int_fold(xs, 1, i128::checked_mul, env, budget),
        NormExpr::Eq(a, b) | NormExpr::Ne(a, b) => {
            let eq = eval_expr(a, env, budget)? == eval_expr(b, env, budget)?;
            Some(ProbeValue::Bool(eq ^ matches!(expr, NormExpr::Ne(..))))
        }
        NormExpr::Lt(a, b) | NormExpr::Le(a, b) => {
            let (ProbeValue::Int(x), ProbeValue::Int(y)) =
                (eval_expr(a, env, budget)?, eval_expr(b, env, budget)?)
            else {
                return None;
            };
            Some(ProbeValue::Bool(if matches!(expr, NormExpr::Lt(..)) {
                x < y
            } else {
                x <= y
            }))
        }
        NormExpr::Call(_, _) | NormExpr::Raw(_) => None,
    }
}

fn eval_bool_list(
    xs: &[NormExpr],
    is_and: bool,
    env: &ProbeEnv,
    budget: &mut usize,
) -> Option<ProbeValue> {
    for x in xs {
        let ProbeValue::Bool(b) = eval_expr(x, env, budget)? else {
            return None;
        };
        if b != is_and {
            return Some(ProbeValue::Bool(!is_and));
        }
    }
    Some(ProbeValue::Bool(is_and))
}

fn eval_int_fold(
    xs: &[NormExpr],
    mut acc: i128,
    op: fn(i128, i128) -> Option<i128>,
    env: &ProbeEnv,
    budget: &mut usize,
) -> Option<ProbeValue> {
    for x in xs {
        let ProbeValue::Int(n) = eval_expr(x, env, budget)? else {
            return None;
        };
        acc = op(acc, n)?;
    }
    Some(ProbeValue::Int(acc))
}
