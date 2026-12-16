#![doc = " `LAWS`/`PROOF` split: certify a law from an untrusted inductive invariant."]
#![doc = ""]
#![doc = " The state is `variables` integer columns (scaled exact decimals). A law and"]
#![doc = " a proposed invariant `I` are conjunctions of rows `a · x + c >= 0`; every"]
#![doc = " effective writer is a linear relation over the current state (the first"]
#![doc = " `variables` columns) and the next state (the last `variables` columns)."]
#![doc = " [`certify_law`] splits the proof into three mechanical obligations, each a"]
#![doc = " linear infeasibility `norn-cert` checks:"]
#![doc = ""]
#![doc = " - `init(I)`: `init ∧ ¬I_k` is infeasible for every conjunct `I_k`;"]
#![doc = " - `preserved(I)`: `I(x) ∧ T_w(x, x') ∧ ¬I_k(x')` is infeasible for every"]
#![doc = "   writer `w` and conjunct `I_k`;"]
#![doc = " - `I ⇒ law`: `I ∧ ¬L_j` is infeasible for every law conjunct `L_j`."]
#![doc = ""]
#![doc = " The negation of `a · x + c >= 0` over integers is `-a · x - c - 1 >= 0`; a"]
#![doc = " rational refutation of the tightened rows refutes every integer state. The"]
#![doc = " proposal is trusted for nothing: a weak or non-inductive `I` simply yields"]
#![doc = " no certificate."]

use super::farkas::{FarkasFailure, GoalContext, certify_infeasible};
use crate::residual_slicer::{CertBudget, LawCertificate, LawSite, LinearInequality};

#[doc = " A linear transition system over `variables` integer state columns."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinearSystem {
    pub variables: u32,
    #[doc = " Rows every initial state satisfies."]
    pub init: Vec<LinearInequality>,
    #[doc = " Effective writers, each a relation over `2 * variables` columns."]
    pub writers: Vec<Vec<LinearInequality>>,
}

#[doc = " A law over the state of a [`LinearSystem`], enforced at `site`."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinearLaw {
    pub site: LawSite,
    pub conjuncts: Vec<LinearInequality>,
}

#[doc = " Which mechanical obligation of the split failed."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InductiveStep {
    #[doc = " `init ∧ ¬I_conjunct`."]
    Init { conjunct: usize },
    #[doc = " `I ∧ T_writer ∧ ¬I_conjunct'`."]
    Preserved { writer: usize, conjunct: usize },
    #[doc = " `I ∧ ¬law_conjunct`."]
    Implies { conjunct: usize },
}

#[doc = " Why a law was not certified."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InductiveFailure {
    #[doc = " One obligation was not certified."]
    Obligation {
        step: InductiveStep,
        cause: FarkasFailure,
    },
    #[doc = " The law has no conjunct, or a row's arithmetic leaves `i64`."]
    Malformed,
}

#[doc = " Certify `law` on `system` from the untrusted invariant `proposal`; every"]
#[doc = " obligation certificate is checked by `norn-cert` and bound to the law's site."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " The first [`InductiveFailure`]."]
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
    let mut prove =
        |step, variables, rows: Vec<LinearInequality>| -> Result<(), InductiveFailure> {
            let certificate = certify_infeasible(&context, variables, &rows, budget)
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
    LawCertificate::seal(law.site.clone(), certificates).ok_or(InductiveFailure::Malformed)
}

fn with(rows: &[LinearInequality], extra: LinearInequality) -> Vec<LinearInequality> {
    rows.iter().cloned().chain(std::iter::once(extra)).collect()
}

#[doc = " `a · x + c >= 0` negated over integers: `-a · x - c - 1 >= 0`."]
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

#[doc = " `row` with `before` zero columns ahead of it and `after` zero columns after."]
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
