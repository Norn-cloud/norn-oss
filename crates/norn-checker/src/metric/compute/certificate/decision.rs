//! COMPUTE-DETERMINISTIC-1 decision core: per-node DBSP algebra verdicts.

/// Closed homomorphisms; mathematical operations, not user assertions.
#[derive(Debug, Clone, Copy)]
pub enum Homomorphism {
    /// Fixed predicate on rows, extended by signed multiplicity.
    Select,
    /// Fixed row mapping, summing multiplicities on collisions.
    Project,
    /// Exact keyed sum, without rounding.
    GroupSum,
    /// Natural multiplicity sum; valid only for insert-only changes.
    MonoidSum,
}

/// One dependency-ordered operator. References must point strictly backwards.
#[derive(Debug, Clone)]
pub enum Operator {
    /// Signed multiset input (Z-set).
    Input,
    /// A declared closed homomorphism.
    Homomorphism {
        /// Prior operator index.
        input: usize,
        /// Absent declarations never inherit a law from sampled behavior.
        law: Option<Homomorphism>,
    },
    /// Bilinear equijoin, with coefficients for J(dL,R), J(L,dR), J(dL,dR).
    Join {
        /// Prior left operator.
        left: usize,
        /// Prior right operator.
        right: usize,
        /// Old snapshots on both sides; the cross term is mandatory.
        coefficients: [i8; 3],
    },
    /// Semantics outside the supported fragment.
    Unknown,
}

/// One node's verdict; `certificate.rs` attaches the public reason text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// The node matches a closed algebraic rule.
    Proved,
    /// A bilinear expansion has an incorrect coefficient at this term.
    Refuted(usize),
    /// More than 256 operators.
    OverBudget,
    /// A homomorphism without a declared law.
    UndeclaredFold,
    /// A monoid sum under signed changes.
    MonoidUnderDeletions,
    /// An operator outside the supported fragment.
    Unsupported,
    /// A dependency that is not strictly earlier or not itself proved.
    InvalidDependency,
}

/// The largest composition checked; larger ones are all `OverBudget`.
pub const OPERATOR_BUDGET: usize = 256;

fn proved_before(results: &[Verdict], dependency: usize) -> bool {
    results.get(dependency) == Some(&Verdict::Proved)
}

fn join_verdict(coefficients: [i8; 3]) -> Verdict {
    coefficients
        .into_iter()
        .position(|c| c != 1)
        .map_or(Verdict::Proved, Verdict::Refuted)
}

/// One verdict per operator, in order.
#[must_use]
pub fn check(operators: &[Operator], signed_changes: bool) -> Vec<Verdict> {
    if operators.len() > OPERATOR_BUDGET {
        return vec![Verdict::OverBudget; operators.len()];
    }
    let mut results = Vec::with_capacity(operators.len());
    for op in operators {
        let verdict = match op {
            Operator::Input => Verdict::Proved,
            Operator::Homomorphism { input, law } => {
                if proved_before(&results, *input) {
                    match law {
                        None => Verdict::UndeclaredFold,
                        Some(Homomorphism::MonoidSum) if signed_changes => {
                            Verdict::MonoidUnderDeletions
                        }
                        Some(
                            Homomorphism::Select
                            | Homomorphism::Project
                            | Homomorphism::GroupSum
                            | Homomorphism::MonoidSum,
                        ) => Verdict::Proved,
                    }
                } else {
                    Verdict::InvalidDependency
                }
            }
            Operator::Join {
                left,
                right,
                coefficients,
            } => {
                if !proved_before(&results, *left) || !proved_before(&results, *right) {
                    Verdict::InvalidDependency
                } else {
                    join_verdict(*coefficients)
                }
            }
            Operator::Unknown => Verdict::Unsupported,
        };
        results.push(verdict);
    }
    results
}
