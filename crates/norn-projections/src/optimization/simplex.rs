//! Pure-Rust deterministic Two-Phase Tableau Simplex solver with Bland's
//! anti-cycling rule.
//!
//! Ring 0 — zero IO, zero C toolchain, zero third-party dependencies,
//! `wasm32-unknown-unknown` compatible, and guaranteed finite termination.

use super::solver::{ConstraintSense, ObjectiveSense, SolveStatus, SolverConfig};

const PIVOT_TOL: f64 = 1e-10;
const RATIO_TIE_TOL: f64 = 1e-12;
const ZERO_SNAP_TOL: f64 = 1e-13;

/// Internal LP model in dense variable-index form used by both continuous LP
/// solving and Branch-and-Bound LP relaxations.
#[derive(Debug, Clone)]
pub(super) struct IndexedLp {
    pub(super) num_vars: usize,
    pub(super) lower: Vec<f64>,
    pub(super) upper: Vec<f64>,
    pub(super) obj_sense: ObjectiveSense,
    pub(super) obj_coeffs: Vec<f64>,
    pub(super) obj_constant: f64,
    pub(super) rows: Vec<IndexedConstraint>,
}

#[derive(Debug, Clone)]
pub(super) struct IndexedConstraint {
    pub(super) coeffs: Vec<(usize, f64)>,
    pub(super) sense: ConstraintSense,
    pub(super) rhs: f64,
}

#[derive(Debug, Clone)]
pub(super) struct LpResult {
    pub(super) status: SolveStatus,
    pub(super) primal: Vec<f64>,
    pub(super) objective_value: Option<f64>,
    pub(super) max_constraint_violation: f64,
    pub(super) iterations: usize,
}

#[derive(Debug, Clone, Copy)]
enum VarTransform {
    Fixed(f64),
    ShiftLower { lower: f64, col: usize },
    ShiftUpper { upper: f64, col: usize },
    Free { pos_col: usize, neg_col: usize },
}

struct Tableau {
    rows: Vec<Vec<f64>>,
    rhs: Vec<f64>,
    basis: Vec<usize>,
    rc: Vec<f64>,
    obj_val: f64,
    num_cols: usize,
}

enum PivotStep {
    Optimal,
    Unbounded,
    BudgetExhausted,
}

pub(super) fn solve_indexed_lp(lp: &IndexedLp, config: &SolverConfig) -> LpResult {
    let feas_tol = config.feasibility_tolerance.max(1e-12);
    let opt_tol = config.optimality_tolerance.max(1e-12);

    let Some(mut plan) = build_var_transforms(lp, feas_tol) else {
        return empty_result(SolveStatus::Infeasible, 0);
    };

    let (min_c, min_const) = build_min_objective(lp, &plan.transforms, plan.num_base_cols);

    let mut std_rows: Vec<StdRow> =
        Vec::with_capacity(lp.rows.len().saturating_add(plan.upper_rows.len()));
    for row in &lp.rows {
        match transform_row(row, &plan.transforms, feas_tol) {
            RowTransform::Infeasible => return empty_result(SolveStatus::Infeasible, 0),
            RowTransform::Trivial => {}
            RowTransform::Active(non_trivial) => std_rows.push(non_trivial),
        }
    }
    std_rows.append(&mut plan.upper_rows);

    if std_rows.is_empty() {
        return solve_unconstrained(lp, &plan.transforms, &min_c, opt_tol, feas_tol);
    }

    let (mut tableau, num_real_cols, has_artificial) = build_tableau(plan.num_base_cols, &std_rows);
    let mut iterations = 0_usize;

    if has_artificial {
        init_phase1_objective(&mut tableau, num_real_cols);
        match run_bland_simplex(
            &mut tableau,
            opt_tol,
            config.max_simplex_iterations,
            &mut iterations,
        ) {
            PivotStep::BudgetExhausted => {
                return empty_result(SolveStatus::WorkBudgetExhausted, iterations);
            }
            PivotStep::Unbounded => {
                return empty_result(SolveStatus::Infeasible, iterations);
            }
            PivotStep::Optimal => {}
        }
        if tableau.obj_val > feas_tol.max(1e-7) {
            return empty_result(SolveStatus::Infeasible, iterations);
        }
        drive_out_artificials(&mut tableau, num_real_cols);
        strip_artificial_columns(&mut tableau, num_real_cols);
    }

    let mut phase2_c = vec![0.0; num_real_cols];
    for (idx, coeff) in min_c.iter().enumerate() {
        if let Some(slot) = phase2_c.get_mut(idx) {
            *slot = *coeff;
        }
    }
    install_objective(&mut tableau, &phase2_c, min_const);

    match run_bland_simplex(
        &mut tableau,
        opt_tol,
        config.max_simplex_iterations,
        &mut iterations,
    ) {
        PivotStep::BudgetExhausted => {
            return empty_result(SolveStatus::WorkBudgetExhausted, iterations);
        }
        PivotStep::Unbounded => {
            return empty_result(SolveStatus::Unbounded, iterations);
        }
        PivotStep::Optimal => {}
    }

    let primal = recover_primal(lp, &plan.transforms, &tableau);
    let violation = compute_max_violation(lp, &primal);
    if violation > feas_tol * 1_000.0 || !violation.is_finite() {
        return empty_result(SolveStatus::Infeasible, iterations);
    }
    let objective_value = evaluate_objective(lp, &primal);
    LpResult {
        status: SolveStatus::Optimal,
        primal,
        objective_value: Some(objective_value),
        max_constraint_violation: violation,
        iterations,
    }
}

fn empty_result(status: SolveStatus, iterations: usize) -> LpResult {
    LpResult {
        status,
        primal: Vec::new(),
        objective_value: None,
        max_constraint_violation: 0.0,
        iterations,
    }
}

struct StdRow {
    terms: Vec<(usize, f64)>,
    sense: ConstraintSense,
    rhs: f64,
}

struct VarTransformPlan {
    transforms: Vec<VarTransform>,
    num_base_cols: usize,
    upper_rows: Vec<StdRow>,
}

fn build_var_transforms(lp: &IndexedLp, feas_tol: f64) -> Option<VarTransformPlan> {
    let mut transforms = Vec::with_capacity(lp.num_vars);
    let mut next_col = 0_usize;
    let mut upper_rows = Vec::new();

    for idx in 0..lp.num_vars {
        let lb = lp.lower.get(idx).copied().unwrap_or(0.0);
        let ub = lp.upper.get(idx).copied().unwrap_or(f64::INFINITY);
        if lb > ub + feas_tol {
            return None;
        }
        if lb.is_finite() && ub.is_finite() && (ub - lb).abs() <= feas_tol {
            transforms.push(VarTransform::Fixed(lb));
        } else if lb.is_finite() {
            let col = next_col;
            next_col = next_col.saturating_add(1);
            transforms.push(VarTransform::ShiftLower { lower: lb, col });
            if ub.is_finite() {
                upper_rows.push(StdRow {
                    terms: vec![(col, 1.0)],
                    sense: ConstraintSense::Le,
                    rhs: ub - lb,
                });
            }
        } else if ub.is_finite() {
            let col = next_col;
            next_col = next_col.saturating_add(1);
            transforms.push(VarTransform::ShiftUpper { upper: ub, col });
        } else {
            let pos_col = next_col;
            let neg_col = next_col.saturating_add(1);
            next_col = next_col.saturating_add(2);
            transforms.push(VarTransform::Free { pos_col, neg_col });
        }
    }
    Some(VarTransformPlan {
        transforms,
        num_base_cols: next_col,
        upper_rows,
    })
}

fn build_min_objective(
    lp: &IndexedLp,
    transforms: &[VarTransform],
    num_base_cols: usize,
) -> (Vec<f64>, f64) {
    let sign = match lp.obj_sense {
        ObjectiveSense::Minimize => 1.0,
        ObjectiveSense::Maximize => -1.0,
    };
    let mut min_c = vec![0.0; num_base_cols];
    let mut min_const = sign * lp.obj_constant;
    for (idx, transform) in transforms.iter().enumerate() {
        let coeff = sign * lp.obj_coeffs.get(idx).copied().unwrap_or(0.0);
        if coeff.abs() <= ZERO_SNAP_TOL {
            continue;
        }
        match *transform {
            VarTransform::Fixed(val) => min_const += coeff * val,
            VarTransform::ShiftLower { lower, col } => {
                min_const += coeff * lower;
                if let Some(slot) = min_c.get_mut(col) {
                    *slot += coeff;
                }
            }
            VarTransform::ShiftUpper { upper, col } => {
                min_const += coeff * upper;
                if let Some(slot) = min_c.get_mut(col) {
                    *slot -= coeff;
                }
            }
            VarTransform::Free { pos_col, neg_col } => {
                if let Some(slot) = min_c.get_mut(pos_col) {
                    *slot += coeff;
                }
                if let Some(slot) = min_c.get_mut(neg_col) {
                    *slot -= coeff;
                }
            }
        }
    }
    (min_c, min_const)
}

enum RowTransform {
    Infeasible,
    Trivial,
    Active(StdRow),
}

enum RowKind {
    Slack {
        slack_offset: usize,
    },
    SurplusArtificial {
        surplus_offset: usize,
        art_offset: usize,
    },
    EqArtificial {
        art_offset: usize,
    },
}

struct RowSpec {
    terms: Vec<(usize, f64)>,
    rhs: f64,
    kind: RowKind,
}

fn transform_row(
    row: &IndexedConstraint,
    transforms: &[VarTransform],
    feas_tol: f64,
) -> RowTransform {
    let mut rhs = row.rhs;
    let mut cols: Vec<(usize, f64)> = Vec::new();
    for &(var_idx, coeff) in &row.coeffs {
        if coeff.abs() <= ZERO_SNAP_TOL {
            continue;
        }
        let Some(transform) = transforms.get(var_idx) else {
            continue;
        };
        match *transform {
            VarTransform::Fixed(val) => rhs -= coeff * val,
            VarTransform::ShiftLower { lower, col } => {
                rhs -= coeff * lower;
                add_term(&mut cols, col, coeff);
            }
            VarTransform::ShiftUpper { upper, col } => {
                rhs -= coeff * upper;
                add_term(&mut cols, col, -coeff);
            }
            VarTransform::Free { pos_col, neg_col } => {
                add_term(&mut cols, pos_col, coeff);
                add_term(&mut cols, neg_col, -coeff);
            }
        }
    }
    cols.retain(|&(_, c)| c.abs() > ZERO_SNAP_TOL);
    if cols.is_empty() {
        let satisfied = match row.sense {
            ConstraintSense::Le => rhs >= -feas_tol,
            ConstraintSense::Ge => rhs <= feas_tol,
            ConstraintSense::Eq => rhs.abs() <= feas_tol,
        };
        return if satisfied {
            RowTransform::Trivial
        } else {
            RowTransform::Infeasible
        };
    }
    RowTransform::Active(StdRow {
        terms: cols,
        sense: row.sense,
        rhs,
    })
}

fn add_term(terms: &mut Vec<(usize, f64)>, col: usize, coeff: f64) {
    if let Some((_, existing)) = terms.iter_mut().find(|(c, _)| *c == col) {
        *existing += coeff;
    } else {
        terms.push((col, coeff));
    }
}

fn solve_unconstrained(
    lp: &IndexedLp,
    transforms: &[VarTransform],
    min_c: &[f64],
    opt_tol: f64,
    feas_tol: f64,
) -> LpResult {
    for &c in min_c {
        if c < -opt_tol {
            return empty_result(SolveStatus::Unbounded, 0);
        }
    }
    let mut primal = Vec::with_capacity(lp.num_vars);
    for transform in transforms {
        let val = match *transform {
            VarTransform::Fixed(v) => v,
            VarTransform::ShiftLower { lower, .. } => lower,
            VarTransform::ShiftUpper { upper, .. } => upper,
            VarTransform::Free { .. } => 0.0,
        };
        primal.push(val);
    }
    let violation = compute_max_violation(lp, &primal);
    if violation > feas_tol * 1_000.0 {
        return empty_result(SolveStatus::Infeasible, 0);
    }
    let objective_value = evaluate_objective(lp, &primal);
    LpResult {
        status: SolveStatus::Optimal,
        primal,
        objective_value: Some(objective_value),
        max_constraint_violation: violation,
        iterations: 0,
    }
}

fn plan_tableau_rows(std_rows: &[StdRow]) -> (Vec<RowSpec>, usize, usize) {
    let mut num_slack_surplus = 0_usize;
    let mut num_artificial = 0_usize;
    let mut row_specs = Vec::with_capacity(std_rows.len());

    for row in std_rows {
        let (flip, eff_sense) = match (row.sense, row.rhs < 0.0) {
            (ConstraintSense::Le, false) => (false, ConstraintSense::Le),
            (ConstraintSense::Le, true) => (true, ConstraintSense::Ge),
            (ConstraintSense::Ge, false) => (false, ConstraintSense::Ge),
            (ConstraintSense::Ge, true) => (true, ConstraintSense::Le),
            (ConstraintSense::Eq, neg) => (neg, ConstraintSense::Eq),
        };
        let eff_rhs = if flip { -row.rhs } else { row.rhs };
        let eff_terms: Vec<(usize, f64)> = if flip {
            row.terms.iter().map(|&(col, c)| (col, -c)).collect()
        } else {
            row.terms.clone()
        };
        let kind = match eff_sense {
            ConstraintSense::Le => {
                let slack_offset = num_slack_surplus;
                num_slack_surplus = num_slack_surplus.saturating_add(1);
                RowKind::Slack { slack_offset }
            }
            ConstraintSense::Ge => {
                let surplus_offset = num_slack_surplus;
                let art_offset = num_artificial;
                num_slack_surplus = num_slack_surplus.saturating_add(1);
                num_artificial = num_artificial.saturating_add(1);
                RowKind::SurplusArtificial {
                    surplus_offset,
                    art_offset,
                }
            }
            ConstraintSense::Eq => {
                let art_offset = num_artificial;
                num_artificial = num_artificial.saturating_add(1);
                RowKind::EqArtificial { art_offset }
            }
        };
        row_specs.push(RowSpec {
            terms: eff_terms,
            rhs: eff_rhs.max(0.0),
            kind,
        });
    }
    (row_specs, num_slack_surplus, num_artificial)
}

fn build_tableau(num_base_cols: usize, std_rows: &[StdRow]) -> (Tableau, usize, bool) {
    let (row_specs, num_slack_surplus, num_artificial) = plan_tableau_rows(std_rows);
    let num_real_cols = num_base_cols.saturating_add(num_slack_surplus);
    let num_cols = num_real_cols.saturating_add(num_artificial);
    let mut rows = Vec::with_capacity(row_specs.len());
    let mut rhs = Vec::with_capacity(row_specs.len());
    let mut basis = Vec::with_capacity(row_specs.len());

    for spec in row_specs {
        let mut dense = vec![0.0; num_cols];
        for (col, coeff) in spec.terms {
            if let Some(slot) = dense.get_mut(col) {
                *slot += coeff;
            }
        }
        let basic_col = match spec.kind {
            RowKind::Slack { slack_offset } => {
                let col = num_base_cols.saturating_add(slack_offset);
                if let Some(slot) = dense.get_mut(col) {
                    *slot = 1.0;
                }
                col
            }
            RowKind::SurplusArtificial {
                surplus_offset,
                art_offset,
            } => {
                let s_col = num_base_cols.saturating_add(surplus_offset);
                let a_col = num_real_cols.saturating_add(art_offset);
                if let Some(slot) = dense.get_mut(s_col) {
                    *slot = -1.0;
                }
                if let Some(slot) = dense.get_mut(a_col) {
                    *slot = 1.0;
                }
                a_col
            }
            RowKind::EqArtificial { art_offset } => {
                let a_col = num_real_cols.saturating_add(art_offset);
                if let Some(slot) = dense.get_mut(a_col) {
                    *slot = 1.0;
                }
                a_col
            }
        };
        rows.push(dense);
        rhs.push(spec.rhs);
        basis.push(basic_col);
    }

    let tableau = Tableau {
        rows,
        rhs,
        basis,
        rc: vec![0.0; num_cols],
        obj_val: 0.0,
        num_cols,
    };
    (tableau, num_real_cols, num_artificial > 0)
}

fn init_phase1_objective(tableau: &mut Tableau, num_real_cols: usize) {
    let mut c = vec![0.0; tableau.num_cols];
    for col in num_real_cols..tableau.num_cols {
        if let Some(slot) = c.get_mut(col) {
            *slot = 1.0;
        }
    }
    install_objective(tableau, &c, 0.0);
}

fn install_objective(tableau: &mut Tableau, c: &[f64], constant: f64) {
    tableau.rc = vec![0.0; tableau.num_cols];
    for (idx, coeff) in c.iter().enumerate() {
        if let Some(slot) = tableau.rc.get_mut(idx) {
            *slot = *coeff;
        }
    }
    tableau.obj_val = constant;
    for row_idx in 0..tableau.rows.len() {
        let Some(&basic_col) = tableau.basis.get(row_idx) else {
            continue;
        };
        let factor = tableau.rc.get(basic_col).copied().unwrap_or(0.0);
        if factor.abs() <= ZERO_SNAP_TOL {
            continue;
        }
        let row_rhs = tableau.rhs.get(row_idx).copied().unwrap_or(0.0);
        tableau.obj_val += factor * row_rhs;
        if let Some(row) = tableau.rows.get(row_idx) {
            for (col, &a_val) in row.iter().enumerate() {
                if let Some(rc_slot) = tableau.rc.get_mut(col) {
                    *rc_slot -= factor * a_val;
                }
            }
        }
        if let Some(rc_slot) = tableau.rc.get_mut(basic_col) {
            *rc_slot = 0.0;
        }
    }
}

fn run_bland_simplex(
    tableau: &mut Tableau,
    opt_tol: f64,
    max_iters: usize,
    iterations: &mut usize,
) -> PivotStep {
    loop {
        // Bland's rule: smallest column index with strictly negative reduced cost.
        let enter_col = tableau
            .rc
            .iter()
            .enumerate()
            .find_map(|(col, &rc)| (rc < -opt_tol).then_some(col));
        let Some(enter_col) = enter_col else {
            return PivotStep::Optimal;
        };
        if *iterations >= max_iters {
            return PivotStep::BudgetExhausted;
        }

        // Minimum ratio test with Bland's anti-cycling tie-breaker (smallest basic var index).
        let mut best_row: Option<(usize, f64, usize)> = None;
        for row_idx in 0..tableau.rows.len() {
            let entry = tableau
                .rows
                .get(row_idx)
                .and_then(|r| r.get(enter_col))
                .copied()
                .unwrap_or(0.0);
            if entry <= PIVOT_TOL {
                continue;
            }
            let row_rhs = tableau.rhs.get(row_idx).copied().unwrap_or(0.0).max(0.0);
            let ratio = row_rhs / entry;
            let basic_var = tableau.basis.get(row_idx).copied().unwrap_or(usize::MAX);
            let replace = match best_row {
                None => true,
                Some((_, best_ratio, best_basic)) => {
                    ratio < best_ratio - RATIO_TIE_TOL
                        || ((ratio - best_ratio).abs() <= RATIO_TIE_TOL && basic_var < best_basic)
                }
            };
            if replace {
                best_row = Some((row_idx, ratio, basic_var));
            }
        }

        let Some((leave_row, _, _)) = best_row else {
            return PivotStep::Unbounded;
        };
        pivot(tableau, leave_row, enter_col);
        *iterations = iterations.saturating_add(1);
    }
}

fn pivot(tableau: &mut Tableau, leave_row: usize, enter_col: usize) {
    let pivot_val = tableau
        .rows
        .get(leave_row)
        .and_then(|r| r.get(enter_col))
        .copied()
        .unwrap_or(1.0);
    if pivot_val.abs() <= ZERO_SNAP_TOL {
        return;
    }

    if let Some(p_row) = tableau.rows.get_mut(leave_row) {
        for val in p_row.iter_mut() {
            *val /= pivot_val;
        }
        if let Some(slot) = p_row.get_mut(enter_col) {
            *slot = 1.0;
        }
    }
    if let Some(rhs_slot) = tableau.rhs.get_mut(leave_row) {
        *rhs_slot /= pivot_val;
        if *rhs_slot < 0.0 && rhs_slot.abs() <= 1e-11 {
            *rhs_slot = 0.0;
        }
    }

    let pivot_row = tableau.rows.get(leave_row).cloned().unwrap_or_default();
    let pivot_rhs = tableau.rhs.get(leave_row).copied().unwrap_or(0.0);

    for row_idx in 0..tableau.rows.len() {
        if row_idx == leave_row {
            continue;
        }
        let factor = tableau
            .rows
            .get(row_idx)
            .and_then(|r| r.get(enter_col))
            .copied()
            .unwrap_or(0.0);
        if factor.abs() <= ZERO_SNAP_TOL {
            continue;
        }
        if let Some(row) = tableau.rows.get_mut(row_idx) {
            for (slot, &p_val) in row.iter_mut().zip(pivot_row.iter()) {
                *slot -= factor * p_val;
            }
            if let Some(slot) = row.get_mut(enter_col) {
                *slot = 0.0;
            }
        }
        if let Some(rhs_slot) = tableau.rhs.get_mut(row_idx) {
            *rhs_slot -= factor * pivot_rhs;
            if *rhs_slot < 0.0 && rhs_slot.abs() <= 1e-11 {
                *rhs_slot = 0.0;
            }
        }
    }

    let rc_factor = tableau.rc.get(enter_col).copied().unwrap_or(0.0);
    if rc_factor.abs() > ZERO_SNAP_TOL {
        tableau.obj_val += rc_factor * pivot_rhs;
        for (slot, &p_val) in tableau.rc.iter_mut().zip(pivot_row.iter()) {
            *slot -= rc_factor * p_val;
        }
        if let Some(slot) = tableau.rc.get_mut(enter_col) {
            *slot = 0.0;
        }
    }

    if let Some(b_slot) = tableau.basis.get_mut(leave_row) {
        *b_slot = enter_col;
    }
}

fn drive_out_artificials(tableau: &mut Tableau, num_real_cols: usize) {
    let mut keep_rows = Vec::with_capacity(tableau.rows.len());
    for row_idx in 0..tableau.rows.len() {
        let basic_col = tableau.basis.get(row_idx).copied().unwrap_or(0);
        if basic_col < num_real_cols {
            keep_rows.push(true);
            continue;
        }
        let enter_col = tableau.rows.get(row_idx).and_then(|row| {
            row.iter()
                .take(num_real_cols)
                .enumerate()
                .find_map(|(col, &v)| (v.abs() > PIVOT_TOL).then_some(col))
        });
        if let Some(col) = enter_col {
            pivot(tableau, row_idx, col);
            keep_rows.push(true);
        } else {
            keep_rows.push(false);
        }
    }
    if keep_rows.iter().any(|&keep| !keep) {
        let mut new_rows = Vec::new();
        let mut new_rhs = Vec::new();
        let mut new_basis = Vec::new();
        for (idx, &keep) in keep_rows.iter().enumerate() {
            if keep
                && let (Some(r), Some(&b_rhs), Some(&b_col)) = (
                    tableau.rows.get(idx),
                    tableau.rhs.get(idx),
                    tableau.basis.get(idx),
                )
            {
                new_rows.push(r.clone());
                new_rhs.push(b_rhs);
                new_basis.push(b_col);
            }
        }
        tableau.rows = new_rows;
        tableau.rhs = new_rhs;
        tableau.basis = new_basis;
    }
}

fn strip_artificial_columns(tableau: &mut Tableau, num_real_cols: usize) {
    for row in &mut tableau.rows {
        row.truncate(num_real_cols);
    }
    tableau.rc.truncate(num_real_cols);
    tableau.num_cols = num_real_cols;
}

fn recover_primal(lp: &IndexedLp, transforms: &[VarTransform], tableau: &Tableau) -> Vec<f64> {
    let mut y = vec![0.0; tableau.num_cols];
    for (row_idx, &basic_col) in tableau.basis.iter().enumerate() {
        if let (Some(slot), Some(&val)) = (y.get_mut(basic_col), tableau.rhs.get(row_idx)) {
            *slot = val.max(0.0);
        }
    }
    let mut primal = Vec::with_capacity(lp.num_vars);
    for transform in transforms {
        let val = match *transform {
            VarTransform::Fixed(v) => v,
            VarTransform::ShiftLower { lower, col } => lower + y.get(col).copied().unwrap_or(0.0),
            VarTransform::ShiftUpper { upper, col } => upper - y.get(col).copied().unwrap_or(0.0),
            VarTransform::Free { pos_col, neg_col } => {
                y.get(pos_col).copied().unwrap_or(0.0) - y.get(neg_col).copied().unwrap_or(0.0)
            }
        };
        primal.push(normalize_float(val));
    }
    primal
}

pub(super) fn evaluate_objective(lp: &IndexedLp, primal: &[f64]) -> f64 {
    let mut total = lp.obj_constant;
    for (coeff, val) in lp.obj_coeffs.iter().zip(primal.iter()) {
        total += coeff * val;
    }
    normalize_float(total)
}

pub(super) fn compute_max_violation(lp: &IndexedLp, primal: &[f64]) -> f64 {
    let mut max_viol = 0.0_f64;
    for idx in 0..lp.num_vars {
        let val = primal.get(idx).copied().unwrap_or(0.0);
        let lb = lp.lower.get(idx).copied().unwrap_or(f64::NEG_INFINITY);
        let ub = lp.upper.get(idx).copied().unwrap_or(f64::INFINITY);
        if lb.is_finite() && val < lb {
            max_viol = max_viol.max(lb - val);
        }
        if ub.is_finite() && val > ub {
            max_viol = max_viol.max(val - ub);
        }
    }
    for row in &lp.rows {
        let mut lhs = 0.0;
        for &(var_idx, coeff) in &row.coeffs {
            lhs += coeff * primal.get(var_idx).copied().unwrap_or(0.0);
        }
        let viol = match row.sense {
            ConstraintSense::Le => (lhs - row.rhs).max(0.0),
            ConstraintSense::Ge => (row.rhs - lhs).max(0.0),
            ConstraintSense::Eq => (lhs - row.rhs).abs(),
        };
        max_viol = max_viol.max(viol);
    }
    normalize_float(max_viol)
}

pub(super) fn normalize_float(value: f64) -> f64 {
    if value.abs() <= ZERO_SNAP_TOL {
        0.0
    } else {
        value
    }
}
