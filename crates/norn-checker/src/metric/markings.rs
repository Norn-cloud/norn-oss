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
    let bound: Vec<_> = metrics
        .iter()
        .enumerate()
        .filter_map(|(i, def)| super::bind_metric(def).ok().map(|metric| (i, metric)))
        .collect();
    let mut checker = checker(catalog);
    checker.metrics.extend(
        bound
            .iter()
            .map(|(i, metric)| (metric.name.as_str(), (*i, metric))),
    );
    for (i, metric) in &bound {
        let at = format!("/metrics/{i}");
        let root = match &metric.measure {
            super::BoundMeasure::Property {
                object_type,
                property,
                ..
            } => {
                checker.check_measure_markings(
                    object_type.as_str(),
                    property.as_ref(),
                    &metric.time_dimension,
                    &at,
                );
                object_type.0.clone()
            }
            super::BoundMeasure::Ratio { .. } if !metric.default_filters.is_empty() => {
                let Some(signature) = checker.metric(&metric.name) else {
                    continue;
                };
                signature.object_type
            }
            super::BoundMeasure::Ratio { .. } => continue,
        };
        for (j, filter) in metric.default_filters.iter().enumerate() {
            if let Some(path) = checker.path(&root, &filter.path, &format!("{at}/filters/{j}")) {
                checker.check_path_markings(&path.properties, &format!("{at}/filters/{j}"));
            }
        }
        for (j, path) in metric.snapshot_groupings.iter().enumerate() {
            checker.unmarked(&root, path, &format!("{at}/window/groupBy/{j}"));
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
    let roots = question_roots(question, catalog);
    if roots.is_none() && !question.dimensions.is_empty() {
        checker.reject(codes::UNKNOWN_PATH, "/questions/0/searchAround");
    }
    for root in roots.into_iter().flatten() {
        for (i, d) in question.dimensions.iter().enumerate() {
            let at = format!("/questions/0/groupBy/{i}");
            if let Some(path) = checker.path(&root, &d.path, &at) {
                checker.check_path_markings(&path.properties, &at);
            }
        }
    }
    for finding in checker.out {
        if !findings.contains(&finding) {
            findings.push(finding);
        }
    }
    findings
}
