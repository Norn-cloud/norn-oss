//! Marking validation for retained questions.

use super::{
    Checker, EffectiveCatalog, QuestionIR, check_metrics_and_questions, codes, question_roots,
};
use crate::Diagnostic;
use std::collections::{BTreeMap, BTreeSet};

fn checker(catalog: &EffectiveCatalog) -> Checker<'_> {
    Checker {
        catalog,
        metrics: BTreeMap::new(),
        signatures: BTreeMap::new(),
        active: BTreeSet::new(),
        out: Vec::new(),
    }
}

/// Check a hosted metric's measure, time dimension and default filters against
/// the markings in the proposed catalogue, even before a question selects it.
#[must_use]
pub fn retained_metric_markings(
    metrics: &[norn_ir::MetricDefinition],
    catalog: &EffectiveCatalog,
) -> Vec<Diagnostic> {
    let mut checker = checker(catalog);
    for (i, definition) in metrics.iter().enumerate() {
        let Ok(metric) = super::bind_metric(definition) else {
            continue;
        };
        if let super::BoundMeasure::Property {
            object_type,
            property,
            ..
        } = &metric.measure
        {
            let at = format!("/metrics/{i}");
            checker.check_measure_markings(
                object_type.as_str(),
                property.as_ref(),
                &metric.time_dimension,
                &at,
            );
            for (j, filter) in metric.default_filters.iter().enumerate() {
                checker.unmarked(
                    object_type.as_str(),
                    &filter.path,
                    &format!("{at}/filters/{j}"),
                );
            }
            for (j, path) in metric.snapshot_groupings.iter().enumerate() {
                checker.unmarked(
                    object_type.as_str(),
                    path,
                    &format!("{at}/window/groupBy/{j}"),
                );
            }
        }
    }
    checker.out
}

/// Recheck the properties read by an already installed question against a
/// candidate ontology, including local inline measures and linked populations.
#[must_use]
pub fn retained_question_markings(
    metrics: &[norn_ir::MetricDefinition],
    question: &QuestionIR,
    catalog: &EffectiveCatalog,
) -> Vec<Diagnostic> {
    let mut findings =
        check_metrics_and_questions(metrics, std::slice::from_ref(question), catalog);
    findings.retain(|d| {
        matches!(
            d.code.as_str(),
            codes::MARKED_FIELD | "verification.analysis.refused"
        )
    });
    let mut checker = checker(catalog);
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
