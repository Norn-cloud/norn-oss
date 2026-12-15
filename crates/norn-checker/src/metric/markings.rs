//! Compact marking validation for retained metrics and questions.

use norn_ir::metric::{DimensionPath, MetricDefinition, QuestionIR};

use crate::Diagnostic;
use crate::Span;
use crate::entity_instance::EffectiveCatalog;
use crate::property_types::error;

const MARKED_FIELD: &str = "metric.validation.marked_field";

fn check_property_marked(
    catalog: &EffectiveCatalog,
    object_type: &str,
    path: &DimensionPath,
    pointer: &str,
    out: &mut Vec<Diagnostic>,
) {
    if !path.links.is_empty() {
        return;
    }
    let Some(Ok(obj)) = catalog.object_type_named(object_type) else {
        return;
    };
    if obj
        .properties
        .iter()
        .find(|p| p.id == path.property)
        .is_some_and(|p| !p.markings.is_empty())
    {
        out.push(error(
            MARKED_FIELD,
            format!(
                "property {} on {object_type} carries markings",
                path.property.as_str()
            ),
            Span::pointer(pointer),
        ));
    }
}

/// Check a hosted metric's measure, time dimension and default filters against
/// the markings in the proposed catalogue.
#[must_use]
pub fn retained_metric_markings(
    metrics: &[MetricDefinition],
    catalog: &EffectiveCatalog,
) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for (i, def) in metrics.iter().enumerate() {
        let Ok(metric) = super::bind_metric(def) else {
            continue;
        };
        let super::BoundMeasure::Property {
            object_type,
            property,
            ..
        } = &metric.measure
        else {
            continue;
        };
        let at = format!("/metrics/{i}");
        if let Some(prop) = property {
            let path = DimensionPath {
                links: Vec::new(),
                property: prop.clone(),
            };
            check_property_marked(catalog, object_type.as_str(), &path, &at, &mut out);
        }
        check_property_marked(
            catalog,
            object_type.as_str(),
            &metric.time_dimension,
            &format!("{at}/timeDimension"),
            &mut out,
        );
        for (j, filter) in metric.default_filters.iter().enumerate() {
            check_property_marked(
                catalog,
                object_type.as_str(),
                &filter.path,
                &format!("{at}/filters/{j}"),
                &mut out,
            );
        }
    }
    out
}

/// Recheck the properties read by an already installed question against a
/// candidate ontology.
#[must_use]
pub fn retained_question_markings(
    metrics: &[MetricDefinition],
    question: &QuestionIR,
    catalog: &EffectiveCatalog,
) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for selection in &question.metrics {
        let Some(def) = metrics.iter().find(|m| m.name == selection.metric) else {
            continue;
        };
        let Ok(bound) = super::bind_metric(def) else {
            continue;
        };
        if let super::BoundMeasure::Property { object_type, .. } = bound.measure {
            for (i, dim) in question.dimensions.iter().enumerate() {
                check_property_marked(
                    catalog,
                    object_type.as_str(),
                    &dim.path,
                    &format!("/questions/0/groupBy/{i}"),
                    &mut out,
                );
            }
        }
    }
    out
}
