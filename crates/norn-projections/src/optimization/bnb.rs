//! Deterministic Best-Bound Branch-and-Bound MILP search engine.
//!
//! Uses `BTreeMap` keyed by `(OrderedF64, node_id)` for strictly deterministic
//! node expansion and fails closed with [`SolveStatus::WorkBudgetExhausted`]
//! when either the Branch-and-Bound node budget or simplex iteration budget is
//! exhausted.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use super::simplex::{
    IndexedLp, compute_max_violation, evaluate_objective, normalize_float, solve_indexed_lp,
};
use super::solver::{
    ObjectiveSense, SolveOutcome, SolveStatus, SolverConfig, VariableKind, failed_outcome,
};

#[derive(Debug, Clone, Copy)]
struct OrderedF64(f64);

impl PartialEq for OrderedF64 {
    fn eq(&self, other: &Self) -> bool {
        self.0.total_cmp(&other.0) == Ordering::Equal
    }
}

impl Eq for OrderedF64 {}

impl PartialOrd for OrderedF64 {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for OrderedF64 {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0)
    }
}

struct BnbNode {
    lower: Vec<f64>,
    upper: Vec<f64>,
    parent_min_bound: f64,
}

struct Incumbent {
    min_obj: f64,
    orig_obj: f64,
    primal: Vec<f64>,
    violation: f64,
}

pub(super) fn solve_branch_and_bound(
    var_names: &[String],
    kinds: &[VariableKind],
    base_lp: &IndexedLp,
    config: &SolverConfig,
) -> SolveOutcome {
    let Some((root_lower, root_upper)) =
        tighten_integer_root_bounds(base_lp, kinds, config.feasibility_tolerance)
    else {
        return failed_outcome(SolveStatus::Infeasible, 0, 0);
    };

    let obj_sign = match base_lp.obj_sense {
        ObjectiveSense::Minimize => 1.0,
        ObjectiveSense::Maximize => -1.0,
    };

    let mut queue: BTreeMap<(OrderedF64, usize), BnbNode> = BTreeMap::new();
    let mut next_node_id = 1_usize;
    queue.insert(
        (OrderedF64(f64::NEG_INFINITY), 0),
        BnbNode {
            lower: root_lower,
            upper: root_upper,
            parent_min_bound: f64::NEG_INFINITY,
        },
    );

    let mut incumbent: Option<Incumbent> = None;
    let mut nodes_explored = 0_usize;
    let mut total_simplex_iters = 0_usize;

    while let Some((_, node)) = queue.pop_first() {
        if let Some(best) = &incumbent
            && node.parent_min_bound >= best.min_obj - config.optimality_tolerance
        {
            continue;
        }
        if nodes_explored >= config.max_bnb_nodes {
            return failed_outcome(
                SolveStatus::WorkBudgetExhausted,
                total_simplex_iters,
                nodes_explored,
            );
        }
        nodes_explored = nodes_explored.saturating_add(1);

        let node_cfg = SolverConfig {
            max_simplex_iterations: config
                .max_simplex_iterations
                .saturating_sub(total_simplex_iters),
            ..*config
        };
        let mut node_lp = base_lp.clone();
        node_lp.lower.clone_from(&node.lower);
        node_lp.upper.clone_from(&node.upper);

        let lp_res = solve_indexed_lp(&node_lp, &node_cfg);
        total_simplex_iters = total_simplex_iters.saturating_add(lp_res.iterations);

        match lp_res.status {
            SolveStatus::WorkBudgetExhausted => {
                return failed_outcome(
                    SolveStatus::WorkBudgetExhausted,
                    total_simplex_iters,
                    nodes_explored,
                );
            }
            SolveStatus::Infeasible => continue,
            SolveStatus::Unbounded => {
                return failed_outcome(SolveStatus::Unbounded, total_simplex_iters, nodes_explored);
            }
            SolveStatus::Optimal => {}
        }

        let Some(orig_obj) = lp_res.objective_value else {
            continue;
        };
        let min_obj = obj_sign * orig_obj;
        if let Some(best) = &incumbent
            && min_obj >= best.min_obj - config.optimality_tolerance
        {
            continue;
        }

        if let Some((branch_idx, frac_val)) =
            pick_branch_var(&lp_res.primal, kinds, config.integrality_tolerance)
        {
            push_branch_children(
                &mut queue,
                &mut next_node_id,
                node,
                branch_idx,
                frac_val,
                min_obj,
                config.feasibility_tolerance,
            );
        } else {
            try_record_incumbent(
                &mut incumbent,
                base_lp,
                kinds,
                lp_res.primal,
                obj_sign,
                config.feasibility_tolerance,
            );
        }
    }

    finalize_bnb(var_names, incumbent, total_simplex_iters, nodes_explored)
}

fn finalize_bnb(
    var_names: &[String],
    incumbent: Option<Incumbent>,
    total_simplex_iters: usize,
    nodes_explored: usize,
) -> SolveOutcome {
    if let Some(best) = incumbent {
        let mut solution = BTreeMap::new();
        for (name, &val) in var_names.iter().zip(best.primal.iter()) {
            solution.insert(name.clone(), normalize_float(val));
        }
        SolveOutcome {
            status: SolveStatus::Optimal,
            objective_value: Some(best.orig_obj),
            solution,
            optimality_gap: Some(0.0),
            max_constraint_violation: best.violation,
            simplex_iterations: total_simplex_iters,
            bnb_nodes_explored: nodes_explored,
        }
    } else {
        failed_outcome(SolveStatus::Infeasible, total_simplex_iters, nodes_explored)
    }
}

fn tighten_integer_root_bounds(
    base_lp: &IndexedLp,
    kinds: &[VariableKind],
    feas_tol: f64,
) -> Option<(Vec<f64>, Vec<f64>)> {
    let mut root_lower = base_lp.lower.clone();
    let mut root_upper = base_lp.upper.clone();
    for (idx, &kind) in kinds.iter().enumerate() {
        if kind == VariableKind::Continuous {
            continue;
        }
        if let Some(lb) = root_lower.get_mut(idx)
            && lb.is_finite()
        {
            *lb = lb.ceil();
        }
        if let Some(ub) = root_upper.get_mut(idx)
            && ub.is_finite()
        {
            *ub = ub.floor();
        }
        let lb = root_lower.get(idx).copied().unwrap_or(0.0);
        let ub = root_upper.get(idx).copied().unwrap_or(f64::INFINITY);
        if lb > ub + feas_tol {
            return None;
        }
    }
    Some((root_lower, root_upper))
}

fn push_branch_children(
    queue: &mut BTreeMap<(OrderedF64, usize), BnbNode>,
    next_node_id: &mut usize,
    node: BnbNode,
    branch_idx: usize,
    frac_val: f64,
    min_obj: f64,
    feas_tol: f64,
) {
    let floor_val = frac_val.floor();
    let ceil_val = frac_val.ceil();
    let cur_lo = node
        .lower
        .get(branch_idx)
        .copied()
        .unwrap_or(f64::NEG_INFINITY);
    let cur_hi = node.upper.get(branch_idx).copied().unwrap_or(f64::INFINITY);

    if cur_lo <= floor_val + feas_tol {
        let mut left_upper = node.upper.clone();
        if let Some(slot) = left_upper.get_mut(branch_idx) {
            *slot = slot.min(floor_val);
        }
        let id = *next_node_id;
        *next_node_id = next_node_id.saturating_add(1);
        queue.insert(
            (OrderedF64(min_obj), id),
            BnbNode {
                lower: node.lower.clone(),
                upper: left_upper,
                parent_min_bound: min_obj,
            },
        );
    }
    if ceil_val <= cur_hi + feas_tol {
        let mut right_lower = node.lower;
        if let Some(slot) = right_lower.get_mut(branch_idx) {
            *slot = slot.max(ceil_val);
        }
        let id = *next_node_id;
        *next_node_id = next_node_id.saturating_add(1);
        queue.insert(
            (OrderedF64(min_obj), id),
            BnbNode {
                lower: right_lower,
                upper: node.upper,
                parent_min_bound: min_obj,
            },
        );
    }
}

fn try_record_incumbent(
    incumbent: &mut Option<Incumbent>,
    base_lp: &IndexedLp,
    kinds: &[VariableKind],
    mut primal: Vec<f64>,
    obj_sign: f64,
    feas_tol: f64,
) {
    for (val, &kind) in primal.iter_mut().zip(kinds.iter()) {
        if kind != VariableKind::Continuous {
            *val = normalize_float(val.round());
        }
    }
    let violation = compute_max_violation(base_lp, &primal);
    if violation <= feas_tol * 1_000.0 {
        let exact_orig_obj = evaluate_objective(base_lp, &primal);
        let exact_min_obj = obj_sign * exact_orig_obj;
        let better = incumbent
            .as_ref()
            .is_none_or(|best| exact_min_obj < best.min_obj);
        if better {
            *incumbent = Some(Incumbent {
                min_obj: exact_min_obj,
                orig_obj: exact_orig_obj,
                primal,
                violation,
            });
        }
    }
}

fn pick_branch_var(primal: &[f64], kinds: &[VariableKind], int_tol: f64) -> Option<(usize, f64)> {
    let mut chosen: Option<(usize, f64, f64)> = None;
    for (idx, (&val, &kind)) in primal.iter().zip(kinds.iter()).enumerate() {
        if kind == VariableKind::Continuous {
            continue;
        }
        let frac = (val - val.round()).abs();
        if frac <= int_tol {
            continue;
        }
        let replace = match chosen {
            None => true,
            Some((best_idx, _, best_frac)) => {
                frac > best_frac + 1e-12 || ((frac - best_frac).abs() <= 1e-12 && idx < best_idx)
            }
        };
        if replace {
            chosen = Some((idx, val, frac));
        }
    }
    chosen.map(|(idx, val, _)| (idx, val))
}
