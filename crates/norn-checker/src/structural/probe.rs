//! Primitive 3: [`BoundaryProbe`] — deterministic typed-domain boundary
//! probing for fast non-equivalence rejection and threshold-cliff / smurfing
//! witness synthesis (`#46`).
//!
//! For every variable referenced in a [`NormalizedExpr`], generates boundary
//! values around every literal threshold `T` (`T - 1`, `T`, `T + 1`) plus
//! domain anchors (`-1`, `0`, `1`, `false`, `true`, `""`, referenced strings,
//! `null`), evaluates normalized ASTs under a strict fuel budget, and yields:
//!
//! 1. Concrete [`ProbeWitness`] counterexamples fast-rejecting non-equivalent
//!    candidate pairs before invoking deeper relation proofs.
//! 2. [`ThresholdCliff`] witnesses where `T - 1` flips a guard outcome relative
//!    to `T` (surfacing structuring / smurfing cliffs in approval limits,
//!    laws, and decision tables).

use std::collections::{BTreeMap, BTreeSet};

use super::normalizer::{NormExpr, NormalizedExpr};

/// Maximum evaluation steps per probe point (guaranteed termination).
const MAX_EVAL_STEPS: usize = 512;
/// Maximum Cartesian probe points generated per pair.
const MAX_PROBE_POINTS: usize = 256;

/// Typed scalar value used during pure boundary probing.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum ProbeValue {
    /// Null / absent value.
    Null,
    /// Boolean value.
    Bool(bool),
    /// Exact integer value.
    Int(i128),
    /// String value.
    Str(String),
}

/// Variable slot → probed value environment.
pub type ProbeEnv = BTreeMap<usize, ProbeValue>;

/// Concrete counterexample distinguishing two expressions `left` and `right`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeWitness {
    /// Variable name (or `vN`) → witness value.
    pub assignment: BTreeMap<String, ProbeValue>,
    /// Evaluated result of the left expression.
    pub left: ProbeValue,
    /// Evaluated result of the right expression.
    pub right: ProbeValue,
}

/// Threshold-cliff witness where adjacent integer inputs (`low_input` vs
/// `high_input`, either `(T - 1, T)` or `(T, T + 1)`) flip the guard outcome
/// around literal threshold `T` (classic structuring / smurfing boundary).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThresholdCliff {
    /// Source variable path (e.g. `order.total`).
    pub variable: String,
    /// Threshold constant `T`.
    pub threshold: i128,
    /// Lower probed integer (`T - 1` for lower bounds, `T` for upper bounds).
    pub low_input: i128,
    /// Upper probed integer (`T` for lower bounds, `T + 1` for upper bounds).
    pub high_input: i128,
    /// Guard result at `low_input`.
    pub low_result: ProbeValue,
    /// Guard result at `high_input`.
    pub high_result: ProbeValue,
}

/// Pure, deterministic boundary prober over [`NormalizedExpr`].
#[derive(Debug, Default)]
pub struct BoundaryProbe;

impl BoundaryProbe {
    /// Evaluate a normalized expression under `env` with a fixed step budget.
    #[must_use]
    pub fn evaluate(expr: &NormExpr, env: &ProbeEnv) -> Option<ProbeValue> {
        let mut budget = MAX_EVAL_STEPS;
        eval_expr(expr, env, &mut budget)
    }

    /// Generate deterministic boundary environments covering all variables
    /// referenced by `exprs`.
    #[must_use]
    pub fn generate_probes(exprs: &[&NormExpr]) -> Vec<ProbeEnv> {
        let mut domains: BTreeMap<usize, BTreeSet<ProbeValue>> = BTreeMap::new();
        for expr in exprs {
            collect_domains(expr, &mut domains);
        }
        if domains.is_empty() {
            return vec![BTreeMap::new()];
        }
        let mut envs = vec![BTreeMap::new()];
        for (slot, values) in domains {
            let mut next = Vec::new();
            for env in &envs {
                for val in &values {
                    if next.len() >= MAX_PROBE_POINTS {
                        break;
                    }
                    let mut cloned = env.clone();
                    cloned.insert(slot, val.clone());
                    next.push(cloned);
                }
                if next.len() >= MAX_PROBE_POINTS {
                    break;
                }
            }
            envs = next;
        }
        envs
    }

    /// Find a concrete boundary witness where `left` and `right` evaluate to
    /// different values, or `None` if all bounded probes agree.
    #[must_use]
    pub fn find_distinguishing_witness(
        left: &NormalizedExpr,
        right: &NormalizedExpr,
    ) -> Option<ProbeWitness> {
        let probes = Self::generate_probes(&[&left.expr, &right.expr]);
        let slot_names = invert_var_map(&left.var_map, &right.var_map);
        for env in probes {
            let Some(l_val) = Self::evaluate(&left.expr, &env) else {
                continue;
            };
            let Some(r_val) = Self::evaluate(&right.expr, &env) else {
                continue;
            };
            if l_val != r_val {
                return Some(ProbeWitness {
                    assignment: name_env(&env, &slot_names),
                    left: l_val,
                    right: r_val,
                });
            }
        }
        None
    }

    /// Detect threshold cliffs (`T - 1` vs `T`, or `T` vs `T + 1` for upper
    /// bounds such as `<= T` and `> T`) where an integer threshold causes a
    /// discrete guard flip (smurfing / structuring sensitivity).
    #[must_use]
    pub fn detect_threshold_cliffs(expr: &NormalizedExpr) -> Vec<ThresholdCliff> {
        let slot_names = invert_var_map(&expr.var_map, &BTreeMap::new());
        let base_probes = Self::generate_probes(&[&expr.expr]);
        let mut cliffs = Vec::new();
        for &(slot, threshold) in &expr.thresholds {
            let found = threshold
                .checked_sub(1)
                .and_then(|below| {
                    find_threshold_flip(&expr.expr, &base_probes, slot, below, threshold)
                        .map(|(r_low, r_high)| (below, threshold, r_low, r_high))
                })
                .or_else(|| {
                    threshold.checked_add(1).and_then(|above| {
                        find_threshold_flip(&expr.expr, &base_probes, slot, threshold, above)
                            .map(|(r_low, r_high)| (threshold, above, r_low, r_high))
                    })
                });
            if let Some((low_input, high_input, low_result, high_result)) = found {
                let variable = slot_names
                    .get(&slot)
                    .cloned()
                    .unwrap_or_else(|| format!("v{slot}"));
                cliffs.push(ThresholdCliff {
                    variable,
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
        let mut env_low = base.clone();
        env_low.insert(slot, ProbeValue::Int(low));
        let mut env_high = base.clone();
        env_high.insert(slot, ProbeValue::Int(high));
        let (Some(r_low), Some(r_high)) = (
            BoundaryProbe::evaluate(expr, &env_low),
            BoundaryProbe::evaluate(expr, &env_high),
        ) else {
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
    for (name, &slot) in left {
        out.entry(slot).or_insert_with(|| name.clone());
    }
    for (name, &slot) in right {
        out.entry(slot).or_insert_with(|| name.clone());
    }
    out
}

pub(crate) fn name_env(
    env: &ProbeEnv,
    slot_names: &BTreeMap<usize, String>,
) -> BTreeMap<String, ProbeValue> {
    env.iter()
        .map(|(&slot, val)| {
            let key = slot_names
                .get(&slot)
                .cloned()
                .unwrap_or_else(|| format!("v{slot}"));
            (key, val.clone())
        })
        .collect()
}

fn collect_domains(expr: &NormExpr, domains: &mut BTreeMap<usize, BTreeSet<ProbeValue>>) {
    match expr {
        NormExpr::Var(slot) => {
            let entry = domains.entry(*slot).or_default();
            if entry.is_empty() {
                entry.insert(ProbeValue::Bool(false));
                entry.insert(ProbeValue::Bool(true));
                entry.insert(ProbeValue::Int(0));
            }
        }
        NormExpr::Lt(a, b) | NormExpr::Le(a, b) => {
            collect_int_pair(a, b, domains);
            collect_domains(a, domains);
            collect_domains(b, domains);
        }
        NormExpr::Eq(a, b) | NormExpr::Ne(a, b) => {
            collect_eq_pair(a, b, domains);
            collect_domains(a, domains);
            collect_domains(b, domains);
        }
        NormExpr::Not(x) => {
            if let NormExpr::Var(slot) = x.as_ref() {
                let entry = domains.entry(*slot).or_default();
                entry.insert(ProbeValue::Bool(false));
                entry.insert(ProbeValue::Bool(true));
            }
            collect_domains(x, domains);
        }
        NormExpr::Neg(x) => {
            if let NormExpr::Var(slot) = x.as_ref() {
                insert_int_anchors(domains.entry(*slot).or_default(), 0);
            }
            collect_domains(x, domains);
        }
        NormExpr::And(xs) | NormExpr::Or(xs) => {
            for x in xs {
                if let NormExpr::Var(slot) = x {
                    let entry = domains.entry(*slot).or_default();
                    entry.insert(ProbeValue::Bool(false));
                    entry.insert(ProbeValue::Bool(true));
                }
                collect_domains(x, domains);
            }
        }
        NormExpr::Add(xs) | NormExpr::Mul(xs) | NormExpr::Call(_, xs) => {
            for x in xs {
                if let NormExpr::Var(slot) = x {
                    insert_int_anchors(domains.entry(*slot).or_default(), 0);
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

fn collect_int_pair(
    a: &NormExpr,
    b: &NormExpr,
    domains: &mut BTreeMap<usize, BTreeSet<ProbeValue>>,
) {
    match (a, b) {
        (NormExpr::Var(slot), NormExpr::Int(n)) | (NormExpr::Int(n), NormExpr::Var(slot)) => {
            insert_int_anchors(domains.entry(*slot).or_default(), *n);
        }
        (NormExpr::Var(s1), NormExpr::Var(s2)) => {
            insert_int_anchors(domains.entry(*s1).or_default(), 0);
            insert_int_anchors(domains.entry(*s2).or_default(), 0);
        }
        _ => {}
    }
}

fn collect_eq_pair(
    a: &NormExpr,
    b: &NormExpr,
    domains: &mut BTreeMap<usize, BTreeSet<ProbeValue>>,
) {
    match (a, b) {
        (NormExpr::Var(slot), NormExpr::Int(n)) | (NormExpr::Int(n), NormExpr::Var(slot)) => {
            insert_int_anchors(domains.entry(*slot).or_default(), *n);
        }
        (NormExpr::Var(slot), NormExpr::Str(s)) | (NormExpr::Str(s), NormExpr::Var(slot)) => {
            let entry = domains.entry(*slot).or_default();
            entry.insert(ProbeValue::Str(s.clone()));
            entry.insert(ProbeValue::Str(String::new()));
            entry.insert(ProbeValue::Str("__other__".to_owned()));
        }
        (NormExpr::Var(slot), NormExpr::Bool(_)) | (NormExpr::Bool(_), NormExpr::Var(slot)) => {
            let entry = domains.entry(*slot).or_default();
            entry.insert(ProbeValue::Bool(false));
            entry.insert(ProbeValue::Bool(true));
        }
        (NormExpr::Var(slot), NormExpr::Null) | (NormExpr::Null, NormExpr::Var(slot)) => {
            let entry = domains.entry(*slot).or_default();
            entry.insert(ProbeValue::Null);
            entry.insert(ProbeValue::Int(0));
        }
        _ => {}
    }
}

fn insert_int_anchors(set: &mut BTreeSet<ProbeValue>, center: i128) {
    set.insert(ProbeValue::Int(center));
    if let Some(below) = center.checked_sub(1) {
        set.insert(ProbeValue::Int(below));
    }
    if let Some(above) = center.checked_add(1) {
        set.insert(ProbeValue::Int(above));
    }
    set.insert(ProbeValue::Int(0));
}

fn eval_expr(expr: &NormExpr, env: &ProbeEnv, budget: &mut usize) -> Option<ProbeValue> {
    if *budget == 0 {
        return None;
    }
    *budget = budget.saturating_sub(1);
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
        NormExpr::Eq(a, b) => Some(ProbeValue::Bool(
            eval_expr(a, env, budget)? == eval_expr(b, env, budget)?,
        )),
        NormExpr::Ne(a, b) => Some(ProbeValue::Bool(
            eval_expr(a, env, budget)? != eval_expr(b, env, budget)?,
        )),
        NormExpr::Lt(a, b) => match (eval_expr(a, env, budget)?, eval_expr(b, env, budget)?) {
            (ProbeValue::Int(x), ProbeValue::Int(y)) => Some(ProbeValue::Bool(x < y)),
            _ => None,
        },
        NormExpr::Le(a, b) => match (eval_expr(a, env, budget)?, eval_expr(b, env, budget)?) {
            (ProbeValue::Int(x), ProbeValue::Int(y)) => Some(ProbeValue::Bool(x <= y)),
            _ => None,
        },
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
        match eval_expr(x, env, budget)? {
            ProbeValue::Bool(b) if b != is_and => return Some(ProbeValue::Bool(!is_and)),
            ProbeValue::Bool(_) => {}
            ProbeValue::Null | ProbeValue::Int(_) | ProbeValue::Str(_) => return None,
        }
    }
    Some(ProbeValue::Bool(is_and))
}

fn eval_int_fold(
    xs: &[NormExpr],
    init: i128,
    op: fn(i128, i128) -> Option<i128>,
    env: &ProbeEnv,
    budget: &mut usize,
) -> Option<ProbeValue> {
    let mut acc = init;
    for x in xs {
        let ProbeValue::Int(n) = eval_expr(x, env, budget)? else {
            return None;
        };
        acc = op(acc, n)?;
    }
    Some(ProbeValue::Int(acc))
}
