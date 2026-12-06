//! Marking validation for retained questions.

use super::{
    Checker, EffectiveCatalog, QuestionIR, check_metrics_and_questions, codes, question_roots,
};
use crate::Diagnostic;
use std::collections::{BTreeMap, BTreeSet};

/// Recheck the properties read by an already installed question against a
/// candidate ontology, including local inline measures and linked populations.
#[must_use]
pub fn retained_question_markings(
    question: &QuestionIR,
    catalog: &EffectiveCatalog,
) -> Vec<Diagnostic> {
    let mut findings = check_metrics_and_questions(&[], std::slice::from_ref(question), catalog);
    findings.retain(|d| {
        matches!(
            d.code.as_str(),
            codes::MARKED_FIELD | "verification.analysis.refused"
        )
    });
    let mut checker = Checker {
        catalog,
        metrics: BTreeMap::new(),
        signatures: BTreeMap::new(),
        active: BTreeSet::new(),
        out: Vec::new(),
    };
    for root in question_roots(question, catalog).into_iter().flatten() {
        for (i, d) in question.dimensions.iter().enumerate() {
            checker.unmarked(&root, &d.path, &format!("/questions/0/groupBy/{i}"));
        }
    }
    for finding in checker.out {
        if !findings.contains(&finding) {
            findings.push(finding);
        }
    }
    findings
}
