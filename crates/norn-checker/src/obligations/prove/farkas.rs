//! Farkas certificate producer for linear obligations.
//!
//! [`farkas_certificate`] runs exact Fourier-Motzkin elimination over the
//! hypotheses `coefficients · x + constant >= 0`, tracking for every derived
//! row the non-negative integer multipliers of the original rows that produce
//! it. A derived row `0 >= -k` with `k > 0` is a Farkas refutation over the
//! rationals, emitted as [`Certificate::FarkasLra`]. The producer is untrusted:
//! [`certify_infeasible`] admits its output only through `norn_cert::verify`.
//! [`super::LinearSolver`] decides the same fragment for the agreement checks
//! but yields no certificate.

use std::collections::BTreeMap;

use crate::residual_slicer::{
    BoundCertificate, CertBudget, CertError, CertGoal, Certificate, LawSite, LinearInequality,
    Obligation, VerifiedCertificate,
};

/// Derived-row ceiling of one elimination step.
const MAX_ROWS: usize = 4096;

/// Everything a certificate for one law site is bound to, except its obligation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GoalContext {
    pub definition_digest: [u8; 32],
    pub frame_assumptions_digest: [u8; 32],
    pub semantics_version: u32,
    pub arithmetic_scale: u32,
}

impl GoalContext {
    /// The context binding certificates to `site`.
    #[must_use]
    pub fn for_site(site: &LawSite, semantics_version: u32, arithmetic_scale: u32) -> Self {
        Self {
            definition_digest: site.definition_digest(),
            frame_assumptions_digest: site.writer_set_digest,
            semantics_version,
            arithmetic_scale,
        }
    }

    /// The canonical `norn-cert` goal for `obligation` under this context.
    #[must_use]
    pub fn goal(&self, obligation: Obligation) -> CertGoal {
        CertGoal::new(
            self.definition_digest,
            self.frame_assumptions_digest,
            self.semantics_version,
            self.arithmetic_scale,
            obligation,
        )
    }
}

/// Why a linear obligation was not certified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FarkasFailure {
    /// Elimination found the rows feasible, or exceeded its row or 128-bit budget.
    NoCertificate,
    /// `norn-cert` refused the produced certificate.
    Rejected(CertError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    coefficients: Vec<i128>,
    constant: i128,
    provenance: Vec<i128>,
}

/// Farkas multipliers refuting `rows` over `variables` columns, or `None` when
/// the rows are feasible over the rationals, malformed, or past the budget.
#[must_use]
pub fn farkas_certificate(variables: u32, rows: &[LinearInequality]) -> Option<Certificate> {
    let columns = usize::try_from(variables).ok()?;
    let mut current = rows
        .iter()
        .enumerate()
        .map(|(index, row)| {
            (row.coefficients.len() == columns).then(|| Row {
                coefficients: row.coefficients.iter().copied().map(i128::from).collect(),
                constant: i128::from(row.constant),
                provenance: (0..rows.len())
                    .map(|other| i128::from(other == index))
                    .collect(),
            })
        })
        .collect::<Option<Vec<_>>>()?;
    for column in 0..columns {
        if let Some(found) = contradiction(&current) {
            return multipliers(found);
        }
        current = eliminate(&current, column)?;
    }
    contradiction(&current).and_then(multipliers)
}

fn contradiction(rows: &[Row]) -> Option<&Row> {
    rows.iter()
        .find(|row| row.constant < 0 && row.coefficients.iter().all(|value| *value == 0))
}

fn multipliers(row: &Row) -> Option<Certificate> {
    let multipliers = row
        .provenance
        .iter()
        .map(|value| {
            i64::try_from(*value)
                .ok()
                .filter(|multiplier| *multiplier >= 0)
                .map(|multiplier| multiplier.to_string())
        })
        .collect::<Option<Vec<_>>>()?;
    Some(Certificate::FarkasLra { multipliers })
}

fn eliminate(rows: &[Row], column: usize) -> Option<Vec<Row>> {
    let sign = |row: &Row| row.coefficients.get(column).copied().unwrap_or(0);
    let mut derived: BTreeMap<(Vec<i128>, i128), Vec<i128>> = BTreeMap::new();
    let pairs = rows.iter().filter(|row| sign(row) > 0).flat_map(|upper| {
        rows.iter()
            .filter(|row| sign(row) < 0)
            .map(move |lower| (upper, lower))
    });
    let unchanged = rows.iter().filter(|row| sign(row) == 0).cloned().map(Some);
    let combined =
        pairs.map(|(upper, lower)| combine(upper, sign(lower).checked_neg()?, lower, sign(upper)));
    for row in unchanged.chain(combined) {
        let row = row?;
        derived
            .entry((row.coefficients, row.constant))
            .or_insert(row.provenance);
        if derived.len() > MAX_ROWS {
            return None;
        }
    }
    Some(
        derived
            .into_iter()
            .map(|((coefficients, constant), provenance)| Row {
                coefficients,
                constant,
                provenance,
            })
            .collect(),
    )
}

fn combine(left: &Row, left_scale: i128, right: &Row, right_scale: i128) -> Option<Row> {
    let mix = |a: &[i128], b: &[i128]| -> Option<Vec<i128>> {
        a.iter()
            .zip(b)
            .map(|(x, y)| {
                x.checked_mul(left_scale)?
                    .checked_add(y.checked_mul(right_scale)?)
            })
            .collect()
    };
    let constant = left
        .constant
        .checked_mul(left_scale)?
        .checked_add(right.constant.checked_mul(right_scale)?)?;
    let mut row = Row {
        coefficients: mix(&left.coefficients, &right.coefficients)?,
        constant,
        provenance: mix(&left.provenance, &right.provenance)?,
    };
    let divisor = row
        .coefficients
        .iter()
        .chain(&row.provenance)
        .chain(std::iter::once(&row.constant))
        .try_fold(0_i128, |acc, value| Some(gcd(acc, value.checked_abs()?)))?;
    if divisor > 1 {
        for value in row
            .coefficients
            .iter_mut()
            .chain(row.provenance.iter_mut())
            .chain(std::iter::once(&mut row.constant))
        {
            *value = value.checked_div(divisor)?;
        }
    }
    Some(row)
}

fn gcd(mut a: i128, mut b: i128) -> i128 {
    while let Some(remainder) = a.checked_rem(b) {
        a = b;
        b = remainder;
    }
    a
}

/// Certify that `rows` over `variables` columns are infeasible under
/// `context`, admitting the produced certificate only through `norn-cert`.
///
/// # Errors
///
/// [`FarkasFailure`] when no certificate is found or `norn-cert` refuses it.
pub fn certify_infeasible(
    context: &GoalContext,
    variables: u32,
    rows: &[LinearInequality],
    budget: &CertBudget,
) -> Result<VerifiedCertificate, FarkasFailure> {
    let goal = context.goal(Obligation::LinearInfeasible {
        variables,
        inequalities: rows.to_vec(),
    });
    let certificate = farkas_certificate(variables, rows).ok_or(FarkasFailure::NoCertificate)?;
    let bound = BoundCertificate {
        binding: goal.binding(),
        certificate,
    };
    norn_cert::verify(&goal, &bound, budget).map_err(FarkasFailure::Rejected)
}
