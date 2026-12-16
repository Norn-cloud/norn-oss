#![doc = " Differential SMT oracle: fail-closed admission of external solver answers."]
#![doc = ""]
#![doc = " Ring 0 runs no external process. A host implements [`SmtOracle`] (for"]
#![doc = " example an in-process pure-Rust `oxiz` SMT backend on a native target);"]
#![doc = " where none is installed, including `wasm32`, [`UnavailableOracle`] answers"]
#![doc = " every query with [`SolverReply::Unavailable`]. [`decide`] asks a primary"]
#![doc = " certificate producer and a differential oracle and admits:"]
#![doc = ""]
#![doc = " - `Proved` only when both prove and the primary's certificate passes"]
#![doc = "   `norn_cert::verify` against the Ring-0 goal;"]
#![doc = " - `Refuted` only when both refute and the primary's model replays through"]
#![doc = "   `norn_core::eval` to a law value of `false`."]
#![doc = ""]
#![doc = " Every timeout, crash, unavailable solver, disagreement, refused certificate"]
#![doc = " or spurious model is [`OracleAnswer::Unknown`], never `Proved`."]

use std::collections::BTreeMap;

use norn_core::{AdmittedCore, EvalExit, ValidatedInputs, Value, eval};
use norn_ir::DecimalLiteral;
use norn_ir::v2::core::Literal;
use norn_ir::v2::idx::{DagNodeId, Idx};
use norn_ir::v2::proof::{DiagnosticWitness, ProofOutcome};
use norn_ir::v2::ty::CoreType;

use crate::residual_slicer::{
    BoundCertificate, CertBudget, CertError, CertGoal, Certificate, VerifiedCertificate,
};

#[doc = " One solver's answer to one query script."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SolverReply {
    #[doc = " `unsat`, with a certificate claimed for the query's goal."]
    Proved(BoundCertificate),
    #[doc = " `sat`, with the law parameters of a claimed counterexample."]
    Refuted(Vec<Value>),
    Timeout,
    Crashed,
    Unavailable,
}

#[doc = " An external SMT solver behind a host boundary."]
pub trait SmtOracle {
    #[doc = " Run `script` and report the solver's answer."]
    fn solve(&mut self, script: &str) -> SolverReply;
}

#[doc = " The oracle of a host with no solver: every query is unavailable."]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UnavailableOracle;

impl SmtOracle for UnavailableOracle {
    fn solve(&mut self, _script: &str) -> SolverReply {
        SolverReply::Unavailable
    }
}

#[doc = " One law query: the Ring-0 goal a proof must establish, the script sent to"]
#[doc = " the solvers, and the admitted law program a counterexample must violate."]
#[derive(Debug, Clone, Copy)]
pub struct OracleQuery<'a> {
    pub goal: &'a CertGoal,
    pub script: &'a str,
    pub law: &'a AdmittedCore,
    pub budget: &'a CertBudget,
}

#[doc = " Why an oracle answer degraded to unknown."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnknownCause {
    Timeout,
    Crashed,
    Unavailable,
    #[doc = " The primary and the differential oracle disagree."]
    Disagreement,
    #[doc = " `norn-cert` refused the primary's certificate."]
    CertificateRejected(CertError),
    #[doc = " The primary's model does not violate the law on replay."]
    SpuriousModel,
}

#[doc = " The admitted answer to one query."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OracleAnswer {
    Proved {
        verified: VerifiedCertificate,
        certificate: Certificate,
    },
    Refuted(Vec<Value>),
    Unknown(UnknownCause),
}

const fn failed(reply: &SolverReply) -> Option<UnknownCause> {
    match reply {
        SolverReply::Proved(_) | SolverReply::Refuted(_) => None,
        SolverReply::Timeout => Some(UnknownCause::Timeout),
        SolverReply::Crashed => Some(UnknownCause::Crashed),
        SolverReply::Unavailable => Some(UnknownCause::Unavailable),
    }
}

#[doc = " Ask `primary` and `differential` and admit the answer fail-closed."]
pub fn decide(
    query: &OracleQuery<'_>,
    primary: &mut dyn SmtOracle,
    differential: &mut dyn SmtOracle,
) -> OracleAnswer {
    let first = primary.solve(query.script);
    if let Some(cause) = failed(&first) {
        return OracleAnswer::Unknown(cause);
    }
    let second = differential.solve(query.script);
    if let Some(cause) = failed(&second) {
        return OracleAnswer::Unknown(cause);
    }
    let agree = matches!(
        (&first, &second),
        (SolverReply::Proved(_), SolverReply::Proved(_))
            | (SolverReply::Refuted(_), SolverReply::Refuted(_))
    );
    if !agree {
        return OracleAnswer::Unknown(UnknownCause::Disagreement);
    }
    match first {
        SolverReply::Proved(bound) => match norn_cert::verify(query.goal, &bound, query.budget) {
            Ok(verified) => OracleAnswer::Proved {
                verified,
                certificate: bound.certificate,
            },
            Err(error) => OracleAnswer::Unknown(UnknownCause::CertificateRejected(error)),
        },
        SolverReply::Refuted(model) if violates(query.law, &model) => OracleAnswer::Refuted(model),
        SolverReply::Refuted(_) => OracleAnswer::Unknown(UnknownCause::SpuriousModel),
        SolverReply::Timeout | SolverReply::Crashed | SolverReply::Unavailable => {
            OracleAnswer::Unknown(UnknownCause::Disagreement)
        }
    }
}

#[doc = " Whether `model` is a valid input of `law` on which it evaluates to `false`."]
#[must_use]
pub fn violates(law: &AdmittedCore, model: &[Value]) -> bool {
    ValidatedInputs::new(law, model.to_vec(), BTreeMap::new())
        .and_then(|inputs| eval(law, &inputs))
        .is_ok_and(|report| {
            matches!(
                report.exit,
                EvalExit::Value(Value::Bool(false)) | EvalExit::Trap(_)
            )
        })
}

impl OracleAnswer {
    #[doc = " The canonical outcome for law `law_id`; a model with a value no literal"]
    #[doc = " carries is `Unknown`."]
    #[must_use]
    pub fn outcome(&self, law_id: &str, law: &AdmittedCore) -> ProofOutcome {
        match self {
            Self::Proved { certificate, .. } => ProofOutcome::Proved {
                certificate: certificate.clone(),
            },
            Self::Refuted(model) => law
                .program()
                .params
                .iter()
                .zip(model)
                .map(|(param, value)| Some((param.name.clone(), literal(value, &param.ty)?)))
                .collect::<Option<BTreeMap<_, _>>>()
                .map_or_else(
                    || unknown("counterexample value has no literal"),
                    |assignment| ProofOutcome::Refuted {
                        witness: Box::new(DiagnosticWitness::LawCounterexample {
                            law: law_id.to_owned(),
                            node: DagNodeId::from_raw(0),
                            assignment,
                        }),
                    },
                ),
            Self::Unknown(cause) => unknown(&format!("{cause:?}")),
        }
    }
}

fn unknown(reason: &str) -> ProofOutcome {
    ProofOutcome::Unknown {
        reason: reason.to_owned(),
    }
}

fn literal(value: &Value, ty: &CoreType) -> Option<Literal> {
    match value {
        Value::Bool(flag) => Some(Literal::Bool(*flag)),
        Value::Int(number) => Some(Literal::Int(*number)),
        Value::Dec(decimal) => Some(Literal::Decimal(DecimalLiteral(decimal.to_string()))),
        Value::Text(text) => match ty {
            CoreType::Enum { .. } => Some(Literal::Enum(text.clone())),
            CoreType::Bool
            | CoreType::Int(_)
            | CoreType::Decimal(_)
            | CoreType::Quantity(_)
            | CoreType::Currency
            | CoreType::Text { .. }
            | CoreType::Instant
            | CoreType::Date
            | CoreType::Duration
            | CoreType::Option { .. }
            | CoreType::List { .. }
            | CoreType::Record { .. }
            | CoreType::JsonExt => Some(Literal::Text(text.clone())),
        },
        Value::Date(date) => Some(Literal::Date(date.to_string())),
        Value::None => Some(Literal::None),
        Value::Instant(_)
        | Value::Duration(_)
        | Value::Some(_)
        | Value::List(_)
        | Value::Record(_)
        | Value::Json(_) => None,
    }
}
