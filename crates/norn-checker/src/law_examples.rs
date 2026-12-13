//! LAW-EXAMPLE-1: a checked example of a law or norm.
//!
//! An authored `example` names a law (or a norm's law), a subject value and the expected
//! verdict. [`evaluate`] gives the verdict the checker's own semantics assign: the condition,
//! then the exception tree ([`crate::law_exceptions::fold`]), then the response under the
//! modality. The authoring layer runs every example at check time and reports a mismatch with
//! [`codes::MISMATCH`]. Examples are evidence about one valuation only; they prove nothing about
//! others and grant nothing.

use norn_ir::{LawIR, LawModality, LawResponse, RuntimeObject, RuntimeValue};

/// Stable `law.example.*` codes.
pub mod codes {
    /// The verdict differs from the example's expected verdict.
    pub const MISMATCH: &str = "law.example.mismatch";
    /// The law cannot be evaluated on one valuation (timing, a non-predicate response,
    /// a malformed exception tree, or an expression that does not evaluate to a Boolean).
    pub const UNSUPPORTED: &str = "law.example.unsupported";
}

/// The verdict of a law on one subject value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// The condition does not hold: the law does not apply.
    NotApplicable,
    /// An exception lifts the law; `applied` are the applied exception ids, sorted.
    Excepted {
        /// Exceptions that applied.
        applied: Vec<String>,
    },
    /// The law applies and its response holds under the modality.
    Holds,
    /// The law applies and its response fails under the modality.
    Violated,
}

impl Verdict {
    /// `{"verdict": "not_applicable" | "excepted" | "holds" | "violated", "applied"?: [...]}`.
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        match self {
            Self::NotApplicable => serde_json::json!({"verdict": "not_applicable"}),
            Self::Excepted { applied } => {
                serde_json::json!({"verdict": "excepted", "applied": applied})
            }
            Self::Holds => serde_json::json!({"verdict": "holds"}),
            Self::Violated => serde_json::json!({"verdict": "violated"}),
        }
    }
}

fn boolean(program: &norn_ir::v2::core::CoreProgram, row: &RuntimeObject) -> Result<bool, String> {
    let mut work = crate::law_core::LAW_CORE_BUDGET;
    crate::law_core::evaluate_runtime_predicate(program, row, &mut work)
}

/// The checker's verdict of `law` on the subject value `subject` (bound as `self`).
///
/// # Errors
/// A [`codes::UNSUPPORTED`] reason: a timed or progress law, a non-predicate response, an
/// invalid exception tree, or an expression that does not evaluate to a Boolean.
pub fn evaluate(law: &LawIR, subject: &serde_json::Value) -> Result<Verdict, String> {
    let runtime: RuntimeValue =
        serde_json::from_value(subject.clone()).map_err(|error| error.to_string())?;
    evaluate_runtime(law, &runtime)
}

/// Exact-[`RuntimeValue`] counterpart of [`evaluate`] (avoids `serde_json` round-trips).
///
/// # Errors
/// As [`evaluate`].
pub fn evaluate_runtime(law: &LawIR, subject: &RuntimeValue) -> Result<Verdict, String> {
    if law.timing.is_some() {
        return Err("a timed law needs a run, not one state".into());
    }
    let expected = match law.modality {
        LawModality::Always {} => true,
        LawModality::Never {} => false,
        LawModality::Eventually {} | LawModality::Until { .. } => {
            return Err("a progress law needs a run, not one state".into());
        }
    };
    let LawResponse::Predicate { expression } = &law.response else {
        return Err("only a predicate response is evaluated on one value".into());
    };
    crate::law_exceptions::check_tree(&law.id, &law.exceptions)
        .map_err(|refusal| refusal.code().to_owned())?;
    let RuntimeValue::Object(row) = subject else {
        return Err("subject value must be an object".into());
    };
    if let Some(condition) = &law.condition
        && !boolean(condition, row)?
    {
        return Ok(Verdict::NotApplicable);
    }
    let matched = law
        .exceptions
        .iter()
        .map(|exception| boolean(&exception.condition, row))
        .collect::<Result<Vec<_>, _>>()?;
    let (lifted, applied) = crate::law_exceptions::fold(&law.id, &law.exceptions, &matched);
    if lifted {
        return Ok(Verdict::Excepted {
            applied: applied.into_iter().map(str::to_owned).collect(),
        });
    }
    Ok(if boolean(expression, row)? == expected {
        Verdict::Holds
    } else {
        Verdict::Violated
    })
}
