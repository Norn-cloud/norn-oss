//! Marking validation for retained metrics and questions.

use norn_ir::metric::DimensionPath;

use super::{
    BoundMeasure, Checker, EffectiveCatalog, QuestionIR, check_metrics_and_questions, codes,
    dimension_path, questions::question_roots,
};
use crate::Diagnostic;

impl Checker<'_> {
    pub(super) fn unmarked(&mut self, root: &str, path: &DimensionPath, at: &str) {
        let before = self.out.len();
        let resolved = self.path(root, path, &format!("{at}/path"));
        self.out.truncate(before);
        if let Some(p) = resolved {
            self.check_path_markings(&p.properties, at);
        }
    }

    pub(super) fn check_path_markings(
        &mut self,
        properties: &[&crate::EffectiveProperty],
        at: &str,
    ) {
        match crate::path_markings(properties.iter().copied()) {
            Ok(m) if !m.is_empty() => self.reject(codes::MARKED_FIELD, at),
            Err(_) => self.reject("verification.analysis.refused", at),
            Ok(_) => {}
        }
    }

    pub(super) fn check_measure_markings(
        &mut self,
        object_type: &str,
        property: Option<&str>,
        time_dimension: &DimensionPath,
        at: &str,
    ) {
        if let Some(prop) = property {
            self.unmarked(
                object_type,
                &dimension_path(prop),
                &format!("{at}/aggregate"),
            );
        }
        self.unmarked(object_type, time_dimension, &format!("{at}/window"));
    }
}

/// Check a hosted metric's measure, time dimension and default filters against proposed markings.
#[must_use]
pub fn retained_metric_markings(
    metrics: &[norn_ir::MetricDefinition],
    catalog: &EffectiveCatalog,
) -> Vec<Diagnostic> {
    let bound: Vec<_> = metrics
        .iter()
        .enumerate()
        .filter_map(|(i, def)| super::bind_metric(i, def).ok())
        .collect();
    let mut checker = Checker::new(catalog);
    checker.metrics.extend(
        bound
            .iter()
            .map(|m| (m.def.name.as_str(), (m.source_index, m))),
    );
    for m in &bound {
        let at = format!("/metrics/{}", m.source_index);
        let root = match m.measure {
            BoundMeasure::Property {
                object_type,
                property,
                ..
            } => {
                checker.check_measure_markings(object_type, property, &m.time_dimension, &at);
                object_type
            }
            BoundMeasure::Ratio { .. } if !m.def.norn.default_filters.is_empty() => {
                let Some(sig) = checker.metric(&m.def.name) else {
                    continue;
                };
                sig.object_type
            }
            BoundMeasure::Ratio { .. } => continue,
        };
        for (j, filter) in m.def.norn.default_filters.iter().enumerate() {
            let ptr = format!("{at}/filters/{j}");
            if let Some(p) = checker.path(root, &filter.path, &ptr) {
                checker.check_path_markings(&p.properties, &ptr);
            }
        }
        for (j, path) in m.snapshot_groupings.iter().enumerate() {
            checker.unmarked(root, path, &format!("{at}/window/groupBy/{j}"));
        }
    }
    checker.out
}

fn push_unique(findings: &mut Vec<Diagnostic>, item: Diagnostic) {
    if !findings.contains(&item) {
        findings.push(item);
    }
}

/// Recheck the properties read by an already installed question against a candidate ontology.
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
    let mut checker = Checker::new(catalog);
    let roots = question_roots(question, catalog);
    if roots.is_none() && !question.dimensions.is_empty() {
        checker.reject(codes::UNKNOWN_PATH, "/questions/0/searchAround");
    }
    for root in roots.into_iter().flatten() {
        for (i, d) in question.dimensions.iter().enumerate() {
            let at = format!("/questions/0/groupBy/{i}");
            if let Some(p) = checker.path(&root, &d.path, &at) {
                checker.check_path_markings(&p.properties, &at);
            }
        }
    }
    for finding in checker.out {
        push_unique(&mut findings, finding);
    }
    findings
}
