//! Shared LP/MILP lowering and solving builder for the intelligence compilers.

use std::collections::BTreeMap;

use crate::optimization::{
    DecisionVariable, LexicographicOutcome, LexicographicProblem, LinearConstraint,
    LinearObjective, MilpProblem, SolveOutcome, SolveStatus, SolverConfig, solve_lexicographic,
    solve_milp,
};

use super::{IntelligenceError, finite};

pub(super) fn solver_error(error: impl std::fmt::Display) -> IntelligenceError {
    IntelligenceError::Solver(error.to_string())
}

pub(super) fn require_optimal(outcome: &SolveOutcome) -> Result<(), IntelligenceError> {
    if outcome.status == SolveStatus::Optimal {
        Ok(())
    } else {
        Err(IntelligenceError::Solver(
            outcome.status.as_str().to_owned(),
        ))
    }
}

pub(super) fn read_var(outcome: &SolveOutcome, variable: &str) -> Result<f64, IntelligenceError> {
    outcome
        .solution
        .get(variable)
        .copied()
        .ok_or(IntelligenceError::Arithmetic)
}

pub(super) fn solve_lex(
    problem: &LexicographicProblem,
    config: &SolverConfig,
) -> Result<LexicographicOutcome, IntelligenceError> {
    solve_lexicographic(problem, config).map_err(solver_error)
}

pub(super) struct LpBuilder {
    problem: MilpProblem,
}

impl LpBuilder {
    fn with_objective(objective: LinearObjective) -> Self {
        Self {
            problem: MilpProblem {
                variables: Vec::new(),
                constraints: Vec::new(),
                objective,
            },
        }
    }

    pub(super) fn minimize() -> Self {
        Self::with_objective(LinearObjective::minimize(BTreeMap::<String, f64>::new()))
    }

    pub(super) fn maximize() -> Self {
        Self::with_objective(LinearObjective::maximize(BTreeMap::<String, f64>::new()))
    }

    pub(super) fn add_var(
        &mut self,
        name: impl Into<String>,
        min: f64,
        max: f64,
        integral: bool,
        coeff: f64,
    ) -> Result<(), IntelligenceError> {
        let (name, min, max, coeff) = (name.into(), finite(min)?, finite(max)?, finite(coeff)?);
        let var = if integral {
            DecisionVariable::integer(name.clone(), min, max)
        } else {
            DecisionVariable::continuous(name.clone(), min, max)
        };
        self.problem.variables.push(var);
        self.problem.objective.terms.insert(name, coeff);
        Ok(())
    }

    pub(super) fn add_continuous_unbounded(
        &mut self,
        name: impl Into<String>,
        min: f64,
        max: f64,
        coeff: f64,
    ) {
        let name = name.into();
        self.problem
            .variables
            .push(DecisionVariable::continuous(name.clone(), min, max));
        self.problem.objective.terms.insert(name, coeff);
    }

    pub(super) fn add_binary(&mut self, name: impl Into<String>) {
        self.problem.variables.push(DecisionVariable::binary(name));
    }

    pub(super) fn add_le<I: IntoIterator<Item = (K, f64)>, K: Into<String>>(
        &mut self,
        name: impl Into<String>,
        terms: I,
        rhs: f64,
    ) {
        self.problem
            .constraints
            .push(LinearConstraint::le(name, terms, rhs));
    }

    pub(super) fn add_eq<I: IntoIterator<Item = (K, f64)>, K: Into<String>>(
        &mut self,
        name: impl Into<String>,
        terms: I,
        rhs: f64,
    ) {
        self.problem
            .constraints
            .push(LinearConstraint::equal(name, terms, rhs));
    }

    pub(super) fn push_constraint(&mut self, constraint: LinearConstraint) {
        self.problem.constraints.push(constraint);
    }

    pub(super) fn clear_objective(&mut self) {
        self.problem.objective.terms.clear();
    }

    pub(super) fn set_objective(&mut self, objective: LinearObjective) {
        self.problem.objective = objective;
    }

    pub(super) fn var_count(&self) -> usize {
        self.problem.variables.len()
    }

    pub(super) fn into_milp(self) -> MilpProblem {
        self.problem
    }

    pub(super) fn solve_default(&self) -> Result<SolveOutcome, IntelligenceError> {
        solve_milp(&self.problem, &SolverConfig::default()).map_err(solver_error)
    }
}
