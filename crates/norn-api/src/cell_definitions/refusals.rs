use http::StatusCode;
use norn_cell::CellError;

use super::codes;
use crate::refusal::{Refusal, RefusalDiagnostic, RefusalSpan};

fn conflict(code: &str, message: &str, explanation: String) -> Refusal {
    Refusal::new(StatusCode::CONFLICT, code, message, explanation)
}

#[doc = " HOST-INSTALL-LIVE-1: the definitions refusal of a store's live-law"]
#[doc = " check, which every install runs at the shared install boundary"]
#[doc = " (`norn_cell`'s migration preflight, over the migration candidate's view):"]
#[doc = " a violation is an error finding naming the object and the law; an object"]
#[doc = " no candidate law could be evaluated on is a `defs.live_data_unchecked`"]
#[doc = " finding (published as a warning) that holds the set back by its code; too"]
#[doc = " many objects to check is `defs.live_data_unbounded`. `None` for any other"]
#[doc = " error."]
#[must_use]
pub fn live_law_refusal(error: &CellError) -> Option<Refusal> {
    if let CellError::DefinitionLawUnbounded { object_type, limit } = error {
        return Some(conflict(
            codes::LIVE_DATA_UNBOUNDED,
            "the change would need more stored objects checked than one plan evaluates",
            format!(
                "a change that alters the laws of {object_type} is checked against at most {limit} stored objects"
            ),
        ));
    }
    let CellError::DefinitionLawRefused { findings, .. } = error else {
        return None;
    };
    let diagnostics: Vec<RefusalDiagnostic> = findings
        .iter()
        .map(|finding| RefusalDiagnostic {
            code: if finding.unchecked {
                codes::LIVE_DATA_UNCHECKED
            } else {
                codes::LIVE_DATA_VIOLATION
            }
            .to_owned(),
            severity: if finding.unchecked {
                "warning"
            } else {
                "error"
            }
            .to_owned(),
            message: finding.message.clone(),
            law: finding.law.clone(),
            span: Some(RefusalSpan {
                pointer: format!("/objects/{}/{}", finding.object_type, finding.id),
            }),
            witness: None,
        })
        .collect();
    Some(
        held_back(&diagnostics)
            .unwrap_or_else(|| Refusal::host("a refused live-law check carried no finding")),
    )
}

fn held_back(findings: &[RefusalDiagnostic]) -> Option<Refusal> {
    let errors: Vec<RefusalDiagnostic> = findings
        .iter()
        .filter(|finding| finding.severity == "error" || finding.code == codes::LIVE_DATA_UNCHECKED)
        .cloned()
        .collect();
    if errors.is_empty() {
        return None;
    }
    let mut refusal = conflict(
        codes::LIVE_DATA_REFUSED,
        "stored objects break the candidate laws; the definitions are held back",
        format!(
            "{} stored object finding(s); correct the objects or the laws, then plan again. Nothing was changed",
            errors.len()
        ),
    );
    refusal.diagnostics = errors;
    Some(refusal)
}
