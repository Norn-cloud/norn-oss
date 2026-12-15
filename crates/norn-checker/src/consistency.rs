//! Consistency engine: bounded chase, non-vacuity, schema compatibility,
//! instance validation, mapping totality, diagnosis and local closure.

pub(crate) mod chase;
pub mod diagnosis;
mod divergence;
mod exchange;
pub mod finite;
pub mod lcwa;
pub(crate) mod path_mapping;
mod preservation;
pub mod report;
pub(crate) mod theory;

pub use chase::{
    ChaseBudget, ChaseError, ChaseOutcome, Conflict, Fact, Value, chase, first_violation,
};
pub use divergence::{CanonKey, Divergence, MappedObservation, WitnessIdentity, find_divergences};
pub use exchange::{Exchange, check_instance, check_mapping_totality, check_schema_compatibility};
pub use path_mapping::{
    PATH_MAPPING_INVALID, PreservationClass, PreservationEvidence, admit_path_mapping,
    compose_path_mappings,
};
pub use theory::{
    Atom, Dependency, Egd, RuleOrigin, Term, Tgd, Theory, TheoryError, lower_path_equations,
};
pub(crate) use theory::{declares_path_equations, path_equation_declaration};

use crate::{Diagnostic, DiagnosticCode, DiagnosticRemediation, DiagnosticSeverity, Span};

/// Stable consistency diagnostic codes.
pub mod codes {
    /// The lowered theory is malformed (duplicate rule, arity, unbound variable).
    pub const MALFORMED: &str = "consistency.theory.malformed";
    /// TGDs create existential values on a cycle; the chase may not terminate.
    pub const NOT_WEAKLY_ACYCLIC: &str = "consistency.theory.not_weakly_acyclic";
    /// A relation can never hold a tuple under the theory.
    pub const VACUOUS: &str = "consistency.theory.vacuous";
    /// The chase exhausted its budget; nothing is claimed.
    pub const CHASE_REFUSED: &str = "consistency.chase.refused";
    /// No tuple of a source relation can be exchanged into the target.
    pub const INCOMPATIBLE: &str = "consistency.schema.incompatible";
    /// The source and mapping permit data that breaks a target constraint.
    pub const UNPRESERVED: &str = "consistency.schema.unpreserved_constraint";
    /// Sample or real data breaks a source or target constraint.
    pub const INSTANCE_VIOLATION: &str = "consistency.instance.violation";
    /// A source relation or column never reaches the target.
    pub const NON_TOTAL: &str = "consistency.mapping.non_total";
}

/// The non-vacuity witness for `relation`: chase one tuple of fresh labelled nulls.
///
/// # Errors
/// See [`chase`], or [`TheoryError::UnknownRelation`].
pub fn non_vacuity_witness(
    theory: &Theory,
    relation: &str,
    budget: ChaseBudget,
) -> Result<ChaseOutcome, ChaseError> {
    let signature = theory.signature().map_err(ChaseError::Theory)?;
    let Some(&arity) = signature.get(relation) else {
        return Err(ChaseError::Theory(TheoryError::UnknownRelation(
            relation.to_owned(),
        )));
    };
    let frozen = Fact {
        relation: relation.to_owned(),
        values: (0..arity).map(Value::Null).collect(),
    };
    chase(theory, &[frozen], budget)
}

/// Report every relation of `theory` that has no instance.
#[must_use]
pub fn check_non_vacuity(theory: &Theory, budget: ChaseBudget) -> Vec<Diagnostic> {
    let signature = match theory.signature() {
        Ok(signature) => signature,
        Err(error) => return vec![refusal(theory, &ChaseError::Theory(error))],
    };
    let mut findings = Vec::new();
    for relation in signature.keys() {
        match non_vacuity_witness(theory, relation, budget) {
            Ok(ChaseOutcome::Model(_)) => {}
            Ok(ChaseOutcome::Conflict(conflict)) => findings.push(finding(
                codes::VACUOUS,
                DiagnosticSeverity::Error,
                format!(
                    "{relation} can never hold a tuple: {}",
                    conflict_message(&conflict)
                ),
                origin_of(theory, &conflict.egd),
            )),
            Err(error) => {
                let mut refused = refusal(theory, &error);
                refused.message = format!(
                    "{relation}: {}; relations after it were not checked",
                    refused.message
                );
                findings.push(refused);
                return findings;
            }
        }
    }
    findings
}

pub(crate) fn render_facts(facts: &[Fact]) -> String {
    facts
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// `from <witness> the rules [<rules>] force <left> = <right> (EGD <id> on <facts>)`.
fn conflict_message(conflict: &Conflict) -> String {
    format!(
        "from {} the rules [{}] force {} = {} (EGD {} on {})",
        render_facts(&conflict.witness),
        conflict.rules.join(", "),
        conflict.left,
        conflict.right,
        conflict.egd,
        render_facts(&conflict.matched),
    )
}

fn refusal(theory: &Theory, error: &ChaseError) -> Diagnostic {
    let (code, message, origin) = match error {
        ChaseError::Theory(err) => (
            codes::MALFORMED,
            format!("the lowered theory is malformed: {err:?}"),
            None,
        ),
        ChaseError::NotWeaklyAcyclic { rules } => (
            codes::NOT_WEAKLY_ACYCLIC,
            format!(
                "TGDs [{}] create existential values on a cycle, so the chase may not terminate",
                rules.join(", ")
            ),
            rules.first().and_then(|rule| origin_of(theory, rule)),
        ),
        ChaseError::BudgetExceeded { resource, limit } => (
            codes::CHASE_REFUSED,
            format!("the chase exceeded its {resource} budget of {limit}; consistency is unknown"),
            None,
        ),
        ChaseError::Internal(detail) => (
            codes::CHASE_REFUSED,
            format!("the chase was refused: {detail}; consistency is unknown"),
            None,
        ),
    };
    finding(code, DiagnosticSeverity::Error, message, origin)
}

fn origin_of<'a>(theory: &'a Theory, rule: &str) -> Option<&'a RuleOrigin> {
    theory
        .dependencies
        .iter()
        .find(|d| d.id() == rule)
        .map(Dependency::origin)
}

pub(crate) fn finding(
    code: &str,
    severity: DiagnosticSeverity,
    message: String,
    origin: Option<&RuleOrigin>,
) -> Diagnostic {
    Diagnostic {
        witness: None,
        code: DiagnosticCode::new(code),
        severity,
        message,
        span: origin.map(|o| Span::pointer(o.pointer.clone())),
        artifact_id: origin.and_then(|o| o.artifact_id.clone()),
        remediation: crate::RemediationHint::Suggested(DiagnosticRemediation::FixDefinition),
    }
}
