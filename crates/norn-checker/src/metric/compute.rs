//! Checked, identity-grained lowering for the bounded exact query profile.

pub mod arithmetic;
pub mod certificate;
pub mod contribution;

use std::collections::BTreeMap;

use norn_ir::metric::{FilterOperator, FreshnessPolicy, MetricFilter, TimeGrain};
use norn_ir::{MetricDefinition, ObjectTypeName, PropertyId, PropertyType, QuestionIR};

use super::{BoundMeasure, bind_metric, check_metrics_and_questions};
use crate::entity_instance::{
    EffectiveCatalog, EffectiveKind, EffectiveLink, EffectiveObjectType, EffectiveProperty,
};
use crate::property_types::error;
use crate::{Diagnostic, Span};
use norn_ir::metric::MeasureAggregate;

/// The selected query cannot determine an unambiguous contribution grain.
pub const AMBIGUOUS_GRAIN: &str = "core.compute.ambiguous_grain";
/// Calendar grains this profile buckets a time property by.
pub const GRAINS: &[TimeGrain] = &[
    TimeGrain::Day,
    TimeGrain::Week,
    TimeGrain::Month,
    TimeGrain::Quarter,
    TimeGrain::Year,
];
/// Filter operators this profile admits.
pub const OPERATORS: &[FilterOperator] = &[FilterOperator::Eq, FilterOperator::Ne];
/// Most group-bys one question may have in this profile.
pub const MAX_GROUP_BY: usize = 4;
/// The requested semantics have no qualified execution in this profile.
pub const UNSUPPORTED_ENGINE: &str = "core.compute.unsupported_engine";

/// One exact sum, counted once per root object key in each output bucket.
#[derive(Debug, Clone)]
pub struct KeyedSum {
    /// Metric identity retained for contribution lineage.
    pub name: String,
    /// Stored numeric property and its effective unit, scale and constraints.
    pub property: EffectiveProperty,
    /// Direct effective-time property used by the question window.
    pub time_property: PropertyId,
    /// Predicates applied to this measure before summation.
    pub filters: Vec<MetricFilter>,
    /// Snapshot (as-of) sum over each subject's versions.
    pub as_of: bool,
    /// To-one link through which `time_property` is read.
    pub time_link: Option<LinkedTime>,
}

/// METRIC-GRAIN-LINK-1: a sum's time read through one to-one link.
#[derive(Debug, Clone)]
pub struct LinkedTime {
    /// The to-one link from the measured object.
    pub link: norn_ir::LinkId,
    /// The one concrete object type the link reaches.
    pub target_type: ObjectTypeName,
    /// The linked object's stored, non-null time property.
    pub property: EffectiveProperty,
}

/// QUERY-GRAIN-1: a checked sum or ratio of sums. Construction is through [`admit`].
#[derive(Debug, Clone)]
pub struct QuestionPlan {
    question: QuestionIR,
    sums: Vec<KeyedSum>,
    max_items: u32,
    properties: Vec<EffectiveProperty>,
    definitions: Vec<MetricDefinition>,
}

impl QuestionPlan {
    /// Original admitted question.
    #[must_use]
    pub const fn question(&self) -> &QuestionIR {
        &self.question
    }

    /// Contribution identity is `(object type, object key)`.
    #[must_use]
    pub const fn grain(&self) -> &ObjectTypeName {
        &self.question.object_set
    }

    /// One sum, or numerator then denominator for a ratio.
    #[must_use]
    pub fn sums(&self) -> &[KeyedSum] {
        &self.sums
    }

    /// Checked effective properties used for projection and store-model binding.
    #[must_use]
    pub fn properties(&self) -> &[EffectiveProperty] {
        &self.properties
    }

    /// Canonically ordered declarations, retained for content-addressing the plan.
    #[must_use]
    pub fn definitions(&self) -> &[MetricDefinition] {
        &self.definitions
    }

    /// METRIC-GRAIN-LINK-1: the to-one link this plan's time is read through.
    #[must_use]
    pub fn time_link(&self) -> Option<&LinkedTime> {
        self.sums.first().and_then(|s| s.time_link.as_ref())
    }

    /// METRIC-SNAPSHOT-ASOF-1: whether this plan is a snapshot (as-of) sum.
    #[must_use]
    pub fn as_of(&self) -> bool {
        self.sums.iter().any(|s| s.as_of)
    }

    /// Full-population bound; exceeding it must discard the result.
    #[must_use]
    pub const fn max_items(&self) -> u32 {
        self.max_items
    }

    /// ASOF-KNOWLEDGE-1: declared `AsOf` instant as exact UTC `(seconds, nanoseconds)`.
    #[must_use]
    pub fn as_of_instant(&self) -> Option<(i64, u32)> {
        match &self.question.freshness {
            FreshnessPolicy::AsOf { at } => {
                norn_expr::temporal::timestamp_ordering_key(at.as_str()).ok()
            }
            FreshnessPolicy::Live { .. } | FreshnessPolicy::Delayed { .. } => None,
        }
    }

    /// Narrow this admitted plan's exclusive effective window end to `min(end, declared_end)`.
    #[must_use]
    pub fn with_effective_end(&self, end: norn_ir::UtcTimestamp) -> Option<Self> {
        let parse = norn_expr::temporal::timestamp_ordering_key;
        let start_key = parse(self.question.time_window.start.as_str()).ok()?;
        let declared_end_key = parse(self.question.time_window.end.as_str()).ok()?;
        let requested_end_key = parse(end.as_str()).ok()?;
        if requested_end_key <= start_key {
            return None;
        }
        let mut narrowed = self.clone();
        if requested_end_key < declared_end_key {
            narrowed.question.time_window.end = end;
        }
        Some(narrowed)
    }

    pub(super) fn property(&self, id: &str) -> Option<&EffectiveProperty> {
        self.properties.iter().find(|p| p.id.as_str() == id)
    }
}

/// COMPUTE-DETERMINISTIC-1: lower metric/question algebra to direct keyed sums or a ratio.
///
/// # Errors
/// Returns ordinary ontology/metric diagnostics first, then Core 03 refusals.
pub fn admit(
    definitions: &[MetricDefinition],
    question: &QuestionIR,
    catalog: &EffectiveCatalog,
    max_items: u32,
) -> Result<QuestionPlan, Vec<Diagnostic>> {
    let mut findings =
        check_metrics_and_questions(definitions, std::slice::from_ref(question), catalog);
    if findings.iter().any(|f| {
        matches!(
            f.code.as_str(),
            super::codes::FAN_OUT | super::codes::GRAIN_MISMATCH | super::codes::FAN_OUT_ROLLUP
        )
    }) {
        findings.extend(refusal(AMBIGUOUS_GRAIN));
    }
    for (i, d) in question.dimensions.iter().enumerate() {
        if !d.path.links.is_empty() && d.grain.is_none() {
            findings.push(linked_path(&format!("/questions/0/groupBy/{i}")));
        }
    }
    for (i, f) in question.filters.iter().enumerate() {
        if !f.path.links.is_empty() {
            findings.push(linked_path(&format!("/questions/0/filter/{i}")));
        }
    }
    if !findings.is_empty() {
        return Err(findings);
    }
    let refuse = || refusal(UNSUPPORTED_ENGINE);
    let [selection] = question.metrics.as_slice() else {
        return Err(refuse());
    };
    let max_scanned = norn_ir::ResourceLimitProfile::norn_limits_v1()
        .question_limits()
        .max_scanned_records;
    if max_items == 0
        || max_items > max_scanned
        || !question.search_around.is_empty()
        || question.comparison.is_some()
        || selection.inline.is_some()
        || selection.reaggregate.is_some()
        || question.dimensions.len() > MAX_GROUP_BY
        || question.dimensions.iter().any(|d| {
            (!d.path.links.is_empty() && d.grain.is_none())
                || !d.grain.is_none_or(|g| GRAINS.contains(&g))
        })
        || question.filters.iter().any(unsupported_filter)
    {
        return Err(refuse());
    }
    let by_name: BTreeMap<&str, &MetricDefinition> =
        definitions.iter().map(|m| (m.name.as_str(), m)).collect();
    let definition = by_name
        .get(selection.metric.as_str())
        .copied()
        .ok_or_else(refuse)?;
    let bound = bind_metric(0, definition).map_err(|_err| refuse())?;
    let names = match &bound.measure {
        BoundMeasure::Property { .. } => vec![bound.def.name.as_str()],
        BoundMeasure::Ratio {
            numerator,
            denominator,
        } => {
            if !bound.def.norn.default_filters.is_empty()
                || bound.def.norn.currency.is_some()
                || definition.norn.freshness.is_some()
                || definition.norn.authz.is_some()
            {
                return Err(refuse());
            }
            vec![*numerator, *denominator]
        }
    };
    let sums = names
        .into_iter()
        .map(|name| {
            let def = by_name.get(name).copied().ok_or_else(refuse)?;
            lower_sum(def, question, catalog)
        })
        .collect::<Result<Vec<_>, _>>()?;
    if unsupported_time_shape(question, &sums) {
        return Err(refuse());
    }
    let properties = catalog
        .object_type_named(question.object_set.as_str())
        .and_then(Result::ok)
        .ok_or_else(refuse)?
        .properties
        .clone();
    let mut definitions = definitions.to_vec();
    definitions.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(QuestionPlan {
        properties,
        definitions,
        question: question.clone(),
        sums,
        max_items,
    })
}

fn unsupported_time_shape(question: &QuestionIR, sums: &[KeyedSum]) -> bool {
    let linked = sums
        .first()
        .and_then(|s| s.time_link.as_ref().map(|l| (&l.link, &s.time_property)));
    let linked_off = question.dimensions.iter().any(|d| {
        !d.path.links.is_empty()
            && linked.is_none_or(|(link, prop)| {
                d.path.links.as_slice() != std::slice::from_ref(link) || &d.path.property != prop
            })
    });
    let any_as_of = sums.iter().any(|s| s.as_of);
    let snapshot_off = any_as_of
        && question.dimensions.iter().any(|d| {
            d.grain.is_some()
                && sums
                    .first()
                    .is_none_or(|s| d.path.property != s.time_property)
        });
    let several = sums.len() != 1 && (linked.is_some() || any_as_of);
    several || linked_off || snapshot_off
}

fn lower_sum(
    definition: &MetricDefinition,
    question: &QuestionIR,
    catalog: &EffectiveCatalog,
) -> Result<KeyedSum, Vec<Diagnostic>> {
    let refuse = || refusal(UNSUPPORTED_ENGINE);
    let metric = bind_metric(0, definition).map_err(|_err| refuse())?;
    let BoundMeasure::Property {
        object_type,
        aggregate: MeasureAggregate::Sum,
        property: Some(property),
    } = &metric.measure
    else {
        return Err(refuse());
    };
    if *object_type != question.object_set.as_str()
        || metric.time_dimension.links.len() > 1
        || metric
            .def
            .norn
            .currency
            .as_ref()
            .is_some_and(|c| c.conversion.is_some())
        || definition.norn.freshness.is_some()
        || definition.norn.authz.is_some()
        || metric
            .def
            .norn
            .default_filters
            .iter()
            .any(unsupported_filter)
    {
        return Err(refuse());
    }
    let property = catalog
        .object_type_named(object_type)
        .and_then(Result::ok)
        .and_then(|o| o.property(property))
        .ok_or_else(refuse)?;
    if property.is_computed() || !super::is_numeric(property) {
        return Err(refuse());
    }
    let as_of = matches!(
        metric.def.norn.additivity,
        norn_ir::metric::MetricAdditivity::SemiAdditive { .. }
    );
    if as_of
        && (!metric.snapshot
            || !metric.snapshot_groupings.is_empty()
            || !metric.time_dimension.links.is_empty())
    {
        return Err(refuse());
    }
    let time_link = match metric.time_dimension.links.as_slice() {
        [] => None,
        [link] => Some(
            linked_time(catalog, object_type, link, &metric.time_dimension.property)
                .ok_or_else(refuse)?,
        ),
        _ => return Err(refuse()),
    };
    Ok(KeyedSum {
        name: metric.def.name.clone(),
        property: property.clone(),
        time_property: metric.time_dimension.property,
        filters: metric.def.norn.default_filters.clone(),
        as_of,
        time_link,
    })
}

pub(super) fn single_to_one_target<'a>(
    catalog: &'a EffectiveCatalog,
    link: &EffectiveLink,
) -> Option<&'a EffectiveObjectType> {
    if link.cardinality.to != norn_ir::Multiplicity::One {
        return None;
    }
    let targets = catalog.target_types(link.target.as_str())?;
    let mut iter = targets.into_iter();
    let target = iter.next()?;
    if iter.next().is_some() {
        return None;
    }
    catalog.object_type_named(&target)?.ok()
}

fn linked_time(
    catalog: &EffectiveCatalog,
    source: &str,
    link: &norn_ir::LinkId,
    property: &PropertyId,
) -> Option<LinkedTime> {
    let declared = catalog
        .links_for_object_type(source)?
        .iter()
        .find(|c| &c.id == link)?;
    let object = single_to_one_target(catalog, declared)?;
    let time = object.property(property.as_str())?;
    let valid = matches!(
        time.kind,
        EffectiveKind::Base(PropertyType::Timestamp { .. } | PropertyType::Date {})
    ) && !time.nullable
        && !time.is_computed();
    valid.then(|| LinkedTime {
        link: link.clone(),
        target_type: object.name.clone(),
        property: time.clone(),
    })
}

fn unsupported_filter(filter: &MetricFilter) -> bool {
    !filter.path.links.is_empty() || !OPERATORS.contains(&filter.operator)
}

fn linked_path(pointer: &str) -> Diagnostic {
    error(
        super::codes::LINKED_PATH,
        "a question can group across a link only by its linked time, and cannot filter across a link; grouping by another type's field is not supported yet".into(),
        Span::pointer(pointer),
    )
}

fn refusal(code: &str) -> Vec<Diagnostic> {
    vec![error(
        code,
        "Question is outside the bounded keyed sum/ratio profile".into(),
        Span::pointer("/questions/0"),
    )]
}
