use super::super::solver::certify_goal;
use super::farkas::{FarkasFailure, GoalContext};
use crate::residual_slicer::{CertBudget, LawCertificate, LawSite, LinearInequality};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinearSystem {
    pub variables: u32,
    pub init: Vec<LinearInequality>,
    pub writers: Vec<Vec<LinearInequality>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinearLaw {
    pub site: LawSite,
    pub conjuncts: Vec<LinearInequality>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InductiveStep {
    Init { conjunct: usize },
    Preserved { writer: usize, conjunct: usize },
    Implies { conjunct: usize },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InductiveFailure {
    Obligation {
        step: InductiveStep,
        cause: FarkasFailure,
    },
    Malformed,
}

pub fn certify_law(
    system: &LinearSystem,
    law: &LinearLaw,
    proposal: &[LinearInequality],
    (semantics_version, arithmetic_scale): (u32, u32),
    budget: &CertBudget,
) -> Result<LawCertificate, InductiveFailure> {
    if law.conjuncts.is_empty()
        || law.site.semantics_version != semantics_version
        || law.site.arithmetic_scale != arithmetic_scale
    {
        return Err(InductiveFailure::Malformed);
    }
    let context = GoalContext::for_site(&law.site, semantics_version, arithmetic_scale);
    let width = usize::try_from(system.variables).map_err(|_error| InductiveFailure::Malformed)?;
    let double = system
        .variables
        .checked_mul(2)
        .ok_or(InductiveFailure::Malformed)?;
    let current: Vec<_> = proposal.iter().map(|row| pad(row, 0, width)).collect();
    let mut certificates = Vec::new();
    let mut site = law.site.clone();
    let mut expected = std::collections::BTreeSet::new();
    let mut prove =
        |step, variables, rows: Vec<LinearInequality>| -> Result<(), InductiveFailure> {
            let goal = context.linear_goal(variables, &rows);
            expected.insert(goal.canonical_goal_hash());
            let certificate = certify_goal(&goal, variables, &rows, budget)
                .map_err(|cause| InductiveFailure::Obligation { step, cause })?;
            certificates.push(certificate);
            Ok(())
        };
    for (conjunct, row) in proposal.iter().enumerate() {
        let rows = with(&system.init, negate(row)?);
        prove(InductiveStep::Init { conjunct }, system.variables, rows)?;
    }
    for (writer, relation) in system.writers.iter().enumerate() {
        for (conjunct, row) in proposal.iter().enumerate() {
            let mut rows = current.clone();
            rows.extend_from_slice(relation);
            rows.push(pad(&negate(row)?, width, 0));
            prove(InductiveStep::Preserved { writer, conjunct }, double, rows)?;
        }
    }
    for (conjunct, row) in law.conjuncts.iter().enumerate() {
        let rows = with(proposal, negate(row)?);
        prove(InductiveStep::Implies { conjunct }, system.variables, rows)?;
    }
    if site.expected_goals.is_empty() {
        site.expected_goals = expected;
    } else if site.expected_goals != expected {
        return Err(InductiveFailure::Malformed);
    }
    LawCertificate::seal(site, certificates).ok_or(InductiveFailure::Malformed)
}

fn with(rows: &[LinearInequality], extra: LinearInequality) -> Vec<LinearInequality> {
    rows.iter().cloned().chain(std::iter::once(extra)).collect()
}

fn negate(row: &LinearInequality) -> Result<LinearInequality, InductiveFailure> {
    let coefficients = row
        .coefficients
        .iter()
        .map(|value| value.checked_neg())
        .collect::<Option<Vec<_>>>();
    let constant = row
        .constant
        .checked_neg()
        .and_then(|value| value.checked_sub(1));
    match (coefficients, constant) {
        (Some(coefficients), Some(constant)) => Ok(LinearInequality {
            coefficients,
            constant,
        }),
        (None, _) | (_, None) => Err(InductiveFailure::Malformed),
    }
}

fn pad(row: &LinearInequality, before: usize, after: usize) -> LinearInequality {
    let zeros = |count| std::iter::repeat_n(0, count);
    LinearInequality {
        coefficients: zeros(before)
            .chain(row.coefficients.iter().copied())
            .chain(zeros(after))
            .collect(),
        constant: row.constant,
    }
}
