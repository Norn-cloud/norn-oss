//! Commit-time admission of certified laws.
//!
//! A commit skips a law's runtime check only when the admission
//! [`ResidualPlan`] slices it with `norn-cert` verified certificates bound to
//! the law's current site. [`admit_certified_laws`] runs no solver: it checks
//! the plan's certificate bindings against the current program and writer-set
//! digests. A stale, unknown, ambiguous or tampered certificate refuses the
//! whole plan, and the commit then evaluates every law.

use std::collections::BTreeSet;

use norn_checker::{LawSite, ResidualPlan, SliceRefusal, residual_runtime_checks};

use crate::refusal::{Refusable, Refusal, RefusalCategory};

/// The laws one commit evaluates, and why its plan was refused, if it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertAdmission {
    /// Every law the commit must evaluate at run time.
    pub runtime_checks: BTreeSet<String>,
    /// Set when the plan was refused; `runtime_checks` then holds every law.
    pub refused: Option<Refusal>,
}

/// Admit `plan` against the current `sites`, failing closed to checking every
/// law of `sites`.
#[must_use]
pub fn admit_certified_laws(plan: &ResidualPlan, sites: &[LawSite]) -> CertAdmission {
    match residual_runtime_checks(plan, sites) {
        Ok(runtime_checks) => CertAdmission {
            runtime_checks,
            refused: None,
        },
        Err(refusal) => CertAdmission {
            runtime_checks: sites.iter().map(|site| site.law_id.clone()).collect(),
            refused: Some(refusal.refusal()),
        },
    }
}

impl Refusable for SliceRefusal {
    fn refusal(&self) -> Refusal {
        Refusal::new("commit.certificate_refused", RefusalCategory::Invalid, self)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn admission_fails_closed_for_unproved_and_ambiguous_sites() {
        let s = |id: &str| norn_checker::LawSite {
            law_id: id.into(),
            program_digest: [1; 32],
            writer_set_digest: [2; 32],
            semantics_version: 1,
            arithmetic_scale: 0,
            expected_goals: std::collections::BTreeSet::new(),
        };
        norn_testkit::finite::check_property(1..=12, |count| {
            let sites: Vec<_> = (0..count).map(|_| s("a")).collect();
            let got = super::admit_certified_laws(&norn_checker::ResidualPlan::default(), &sites);
            assert!(got.runtime_checks.contains("a"));
            assert_eq!(got.refused.is_some(), count > 1);
        });
    }
}
