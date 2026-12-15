//! Question-level validation, inline metric lowering, comparison and rollup checks.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::metric::{
    AdditivityAxis, ComparisonMetricMapping, DimensionPath, MeasureAggregate, MetricAdditivity,
    MetricAggregationParams, MetricDefinition, MetricRollup, MetricType, MetricTypeParams,
    QuestionComparison, QuestionMetric, Reaggregate,
};
use norn_ir::{ObjectTypeName, PropertyType, QuestionIR};

use super::{
    BoundMeasure, BoundMetric, Checker, MAX_DEPTH, PathMult, Signature, SignatureCurrency, codes,
    field_name, is_count, is_scalar, is_time, path_is_fixed, step_role, valid_freshness,
    valid_name, valid_utc,
};
use crate::entity_instance::{EffectiveCatalog, EffectiveKind, EffectiveProperty};
use crate::property_types::error;
use crate::{Diagnostic, Span};

pub(super) fn lower_inline_questions(
    questions: &[QuestionIR],
    out: &mut Vec<Diagnostic>,
) -> Vec<QuestionIR> {
    let names: BTreeMap<(&str, &str), String> = questions
        .iter()
        .flat_map(|q| {
            q.metrics
                .iter()
                .filter(|s| s.inline.is_some())
                .map(move |s| {
                    (
                        (q.name.as_str(), s.metric.as_str()),
                        format!("{}.inline.{}", q.name, s.metric),
                    )
                })
        })
        .collect();
    let orig: BTreeMap<&str, &QuestionIR> =
        questions.iter().map(|q| (q.name.as_str(), q)).collect();
    let mut lowered = questions.to_vec();
    for q in &mut lowered {
        for sel in &mut q.metrics {
            if let Some(inline) = &mut sel.inline {
                if inline.name != sel.metric {
                    out.push(error(
                        codes::INVALID_MEASURE,
                        "Inline output and selection names must agree".into(),
                        Span::pointer("/questions"),
                    ));
                }
                if let Some(name) = names.get(&(q.name.as_str(), sel.metric.as_str())).cloned() {
                    sel.metric.clone_from(&name);
                    inline.name = name;
                }
            }
        }
        if let Some(
            QuestionComparison::Plan {
                question: reference,
                mapping,
            }
            | QuestionComparison::Forecast {
                question: reference,
                mapping,
            },
        ) = &mut q.comparison
        {
            if mapping.is_empty()
                && let Some(src) = orig.get(q.name.as_str())
            {
                *mapping = src
                    .metrics
                    .iter()
                    .map(|s| ComparisonMetricMapping {
                        metric: s.metric.clone(),
                        reference_metric: s.metric.clone(),
                    })
                    .collect();
            }
            for e in mapping {
                if let Some(name) = names.get(&(q.name.as_str(), e.metric.as_str())).cloned() {
                    e.metric = name;
                }
                if let Some(name) = names
                    .get(&(reference.as_str(), e.reference_metric.as_str()))
                    .cloned()
                {
                    e.reference_metric = name;
                }
            }
        }
    }
    lowered
}

fn has_inline_metric(q: &QuestionIR) -> bool {
    q.metrics.iter().any(|s| s.inline.is_some())
}

pub(super) fn collect_inline_metrics(
    questions: &[QuestionIR],
    catalog: &EffectiveCatalog,
    all: &mut Vec<MetricDefinition>,
    out: &mut Vec<Diagnostic>,
) -> BTreeMap<usize, (usize, usize)> {
    let mut locs = BTreeMap::new();
    for (qi, q) in questions.iter().enumerate() {
        let roots = question_roots(q, catalog);
        let single = roots
            .as_ref()
            .filter(|r| r.len() == 1)
            .and_then(|r| r.iter().next());
        if let Some(root) = single {
            for (si, sel) in q.metrics.iter().enumerate() {
                let Some(inline) = sel.inline.as_ref() else {
                    continue;
                };
                locs.insert(all.len(), (qi, si));
                let mut norn = inline.norn.clone();
                norn.time_dimension = Some(inline.agg_time_dimension.clone());
                all.push(MetricDefinition {
                    name: inline.name.clone(),
                    label: inline.name.clone(),
                    display: None,
                    metric_type: MetricType::Simple,
                    type_params: MetricTypeParams {
                        expr: inline.property.as_ref().map(|p| p.0.clone()),
                        metric_aggregation_params: Some(MetricAggregationParams {
                            semantic_model: ObjectTypeName(root.clone()),
                            agg: inline.agg,
                            agg_time_dimension: field_name(&inline.agg_time_dimension),
                            non_additive_dimension: None,
                        }),
                        ..Default::default()
                    },
                    norn,
                });
            }
        } else if has_inline_metric(q) {
            out.push(error(
                codes::GRAIN_MISMATCH,
                "Inline aggregates require one concrete terminal object type".into(),
                Span::pointer(format!("/questions/{qi}/inline")),
            ));
        }
    }
    locs
}

pub(super) fn question_roots(
    q: &QuestionIR,
    catalog: &EffectiveCatalog,
) -> Option<BTreeSet<String>> {
    if q.search_around.len() > MAX_DEPTH
        || !matches!(
            catalog.object_type_named(q.object_set.as_str()),
            Some(Ok(_))
        )
    {
        return None;
    }
    let mut roots = BTreeSet::from([q.object_set.0.clone()]);
    for role in &q.search_around {
        roots = step_role(catalog, &roots, role)?.0;
    }
    Some(roots)
}

fn comparison_target(q: &QuestionIR) -> Option<&str> {
    if let Some(
        QuestionComparison::Plan { question, .. } | QuestionComparison::Forecast { question, .. },
    ) = &q.comparison
    {
        Some(question)
    } else {
        None
    }
}

fn any_invalid_dimension(props: &[&EffectiveProperty], has_grain: bool) -> bool {
    props
        .iter()
        .any(|p| !is_scalar(p) || (has_grain && !is_time(p)))
}

impl<'a> Checker<'a> {
    pub(super) fn questions(&mut self, questions: &[QuestionIR]) {
        let mut by_name = BTreeMap::new();
        for (i, q) in questions.iter().enumerate() {
            let at = format!("/questions/{i}");
            if !valid_name(&q.name) {
                self.reject_at(codes::QUESTION_NAME, &at, "name");
            }
            if by_name.insert(q.name.as_str(), q).is_some() {
                self.reject_at(codes::DUPLICATE_QUESTION, &at, "name");
            }
            self.question_shape(q, &at);
            if question_roots(q, self.catalog).is_none() {
                self.reject_at(codes::UNKNOWN_PATH, &at, "searchAround");
            }
            for (fi, f) in q.filters.iter().enumerate() {
                let f_at = format!("{at}/filter/{fi}");
                self.filter(q.object_set.as_str(), f, &f_at);
                self.unmarked(q.object_set.as_str(), &f.path, &f_at);
            }
            let mut dims = BTreeSet::new();
            for (di, dim) in q.dimensions.iter().enumerate() {
                if !dims.insert(&dim.path) {
                    self.reject(codes::DUPLICATE_SELECTION, &format!("{at}/groupBy/{di}"));
                }
            }
            let mut selected = BTreeSet::new();
            for (mi, sel) in q.metrics.iter().enumerate() {
                let sel_at = format!("{at}/aggregate/{mi}");
                if sel.inline.as_ref().is_some_and(|il| il.name != sel.metric) {
                    self.reject_at(codes::INVALID_MEASURE, &sel_at, "inline/name");
                }
                if !selected.insert(&sel.metric) {
                    self.reject(codes::DUPLICATE_SELECTION, &sel_at);
                }
                let Some(&(_, metric)) = self.metrics.get(sel.metric.as_str()) else {
                    self.reject_at(codes::UNKNOWN_METRIC, &sel_at, "metric");
                    continue;
                };
                if self
                    .signatures
                    .get(metric.def.name.as_str())
                    .is_none_or(Option::is_none)
                {
                    continue;
                }
                self.measure_paths(q, metric, &at);
                if let Some(rollup) = &sel.reaggregate {
                    self.rollup(q, metric, rollup, &format!("{sel_at}/reaggregate"));
                }
            }
        }
        for (i, q) in questions.iter().enumerate() {
            let at = format!("/questions/{i}/compare");
            if let Some(target) = comparison_target(q)
                && !by_name
                    .get(target)
                    .is_some_and(|o| self.comparison_compatible(q, o))
            {
                self.reject(codes::UNKNOWN_COMPARISON, &at);
            }
            let (mut cur, mut visited) = (Some(q), BTreeSet::new());
            while let Some(node) = cur {
                if !visited.insert(node.name.as_str()) {
                    self.reject(codes::COMPARISON_CYCLE, &at);
                    break;
                }
                cur = comparison_target(node).and_then(|t| by_name.get(t).copied());
            }
        }
    }

    fn comparison_compatible(&self, q: &QuestionIR, other: &QuestionIR) -> bool {
        let Some(
            QuestionComparison::Plan { mapping, .. } | QuestionComparison::Forecast { mapping, .. },
        ) = &q.comparison
        else {
            return false;
        };
        if q.dimensions != other.dimensions
            || q.calendar != other.calendar
            || q.time_window != other.time_window
            || q.metrics.len() != other.metrics.len()
            || (!mapping.is_empty() && mapping.len() != q.metrics.len())
        {
            return false;
        }
        let mut map_by: BTreeMap<&str, Option<&str>> = BTreeMap::new();
        for e in mapping {
            map_by
                .entry(e.metric.as_str())
                .and_modify(|slot| *slot = None)
                .or_insert(Some(e.reference_metric.as_str()));
        }
        let other_by: BTreeMap<&str, &QuestionMetric> = other
            .metrics
            .iter()
            .map(|m| (m.metric.as_str(), m))
            .collect();
        let mut used = BTreeSet::new();
        q.metrics.iter().all(|sel| {
            let target = if mapping.is_empty() {
                sel.metric.as_str()
            } else {
                let Some(Some(t)) = map_by.get(sel.metric.as_str()).copied() else {
                    return false;
                };
                t
            };
            if !used.insert(target) {
                return false;
            }
            let Some(reference) = other_by.get(target) else {
                return false;
            };
            let left = self
                .signatures
                .get(sel.metric.as_str())
                .and_then(Option::as_ref);
            let right = self.signatures.get(target).and_then(Option::as_ref);
            let same_time = matches!(
                (self.metrics.get(sel.metric.as_str()), self.metrics.get(target)),
                (Some((_, a)), Some((_, b))) if a.time_dimension == b.time_dimension
            );
            matches!((left, right), (Some(a), Some(b)) if a.unit == b.unit
                && a.currency == b.currency && a.object_type == b.object_type)
                && same_time
                && sel.reaggregate == reference.reaggregate
        })
    }

    fn question_shape(&mut self, q: &QuestionIR, at: &str) {
        if q.search_around.len() > MAX_DEPTH {
            self.reject_at(codes::COMPLEXITY_LIMIT, at, "searchAround");
        }
        if q.metrics.is_empty() {
            self.reject_at(codes::EMPTY_METRICS, at, "aggregate");
        }
        let s = norn_expr::temporal::timestamp_ordering_key(q.time_window.start.as_str());
        let e = norn_expr::temporal::timestamp_ordering_key(q.time_window.end.as_str());
        if !valid_utc(q.time_window.start.as_str())
            || !valid_utc(q.time_window.end.as_str())
            || !matches!((s, e), (Ok(s), Ok(e)) if s < e)
        {
            self.reject_at(codes::INVALID_WINDOW, at, "window");
        }
        if !valid_freshness(&q.freshness) {
            self.reject_at(codes::INVALID_FRESHNESS, at, "freshness");
        }
    }

    fn measure_paths(&mut self, q: &QuestionIR, metric: &'a BoundMetric<'a>, at: &str) {
        let mut pending = vec![(metric, metric.def.norn.safe_aggregation.is_some())];
        let mut visited = BTreeSet::new();
        while let Some((src, symmetric)) = pending.pop() {
            if !visited.insert((src.def.name.as_str(), symmetric)) {
                continue;
            }
            if matches!(
                src.def.norn.additivity,
                MetricAdditivity::SemiAdditive { .. }
            ) && !(src.snapshot
                && src.snapshot_groupings.is_empty()
                && src.time_dimension.links.is_empty()
                && src.def.norn.additivity
                    == MetricAdditivity::SemiAdditive {
                        over: AdditivityAxis::Time,
                        aggregate: Reaggregate::Last,
                    })
            {
                self.reject_at(codes::SNAPSHOT_AGGREGATION, at, "aggregate");
            }
            match src.measure {
                BoundMeasure::Ratio {
                    numerator,
                    denominator,
                } => {
                    for op in [numerator, denominator] {
                        if let Some(&(_, r)) = self.metrics.get(op) {
                            pending.push((r, symmetric || r.def.norn.safe_aggregation.is_some()));
                        }
                    }
                }
                BoundMeasure::Property {
                    object_type,
                    aggregate,
                    property,
                } => {
                    self.unit_partition(q, src, (object_type, aggregate, property), at);
                    if question_roots(q, self.catalog).is_none_or(|roots| {
                        roots != BTreeSet::from([object_type.to_owned()])
                            && self.catalog.target_types(object_type).as_ref() != Some(&roots)
                    }) {
                        self.reject_at(codes::GRAIN_MISMATCH, at, "objectSet");
                    }
                    self.question_paths(q, symmetric, object_type, at);
                    self.check_measure_markings(object_type, property, &src.time_dimension, at);
                }
            }
        }
    }

    fn unit_paths(
        &self,
        metric: &BoundMetric<'_>,
        (root, agg, property): (&str, MeasureAggregate, Option<&str>),
    ) -> Vec<(DimensionPath, &'static str)> {
        if is_count(agg) {
            return Vec::new();
        }
        let mut paths: Vec<_> = property
            .and_then(|id| {
                self.catalog
                    .object_type_named(root)
                    .and_then(Result::ok)?
                    .property(id)
            })
            .and_then(|p| {
                if let EffectiveKind::Base(PropertyType::Decimal { unit_source, .. }) = &p.kind {
                    Some(unit_source.clone())
                } else {
                    None
                }
            })
            .unwrap_or_default()
            .into_iter()
            .map(|property| {
                (
                    DimensionPath {
                        links: Vec::new(),
                        property,
                    },
                    codes::MIXED_UNIT,
                )
            })
            .collect();
        if let Some(Some(Signature {
            currency: Some(SignatureCurrency::Per(path)),
            ..
        })) = self.signatures.get(metric.def.name.as_str())
        {
            paths.push((path.clone(), codes::MIXED_CURRENCY));
        }
        paths
    }

    fn unit_partition(
        &mut self,
        q: &QuestionIR,
        metric: &BoundMetric<'_>,
        measure: (&str, MeasureAggregate, Option<&str>),
        at: &str,
    ) {
        let refused: BTreeSet<_> = self
            .unit_paths(metric, measure)
            .into_iter()
            .filter(|(p, _)| !path_is_fixed(q, &metric.def.norn.default_filters, p))
            .map(|(_, code)| code)
            .collect();
        for code in refused {
            self.reject_at(code, at, "groupBy");
        }
    }

    fn question_paths(&mut self, q: &QuestionIR, symmetric: bool, root: &str, at: &str) {
        for (i, dim) in q.dimensions.iter().enumerate() {
            let dim_at = format!("{at}/groupBy/{i}");
            if let Some(p) = self.path(root, &dim.path, &format!("{dim_at}/path")) {
                if p.mult == PathMult::FanOut && !symmetric {
                    self.reject(codes::FAN_OUT, &dim_at);
                }
                if any_invalid_dimension(&p.properties, dim.grain.is_some()) {
                    self.reject(codes::INVALID_DIMENSION, &dim_at);
                }
                self.check_path_markings(&p.properties, &dim_at);
            }
        }
    }

    fn rollup(
        &mut self,
        q: &QuestionIR,
        metric: &BoundMetric<'_>,
        rollup: &MetricRollup,
        at: &str,
    ) {
        let dims: BTreeSet<&DimensionPath> = q.dimensions.iter().map(|d| &d.path).collect();
        let mut seen = BTreeSet::new();
        for (i, axis) in rollup.across.iter().enumerate() {
            if !seen.insert(axis) || !BTreeSet::contains(&dims, axis) {
                self.reject(codes::INVALID_ROLLUP, &format!("{at}/across/{i}"));
            }
        }
        if rollup.across.is_empty() && !rollup.over_time {
            self.reject(codes::INVALID_ROLLUP, at);
        }
        if let BoundMeasure::Property {
            object_type,
            aggregate,
            property,
        } = metric.measure
        {
            let mut unit_map: BTreeMap<DimensionPath, &'static str> = BTreeMap::new();
            for (path, code) in self.unit_paths(metric, (object_type, aggregate, property)) {
                unit_map.entry(path).or_insert(code);
            }
            for (i, axis) in rollup.across.iter().enumerate() {
                if let Some(&code) = unit_map.get(axis) {
                    self.reject(code, &format!("{at}/across/{i}"));
                }
            }
        }
        let over_time = rollup.over_time || rollup.across.contains(&metric.time_dimension);
        if over_time && rollup.across.iter().any(|a| a != &metric.time_dimension) {
            self.reject(codes::MIXED_AXIS_ROLLUP, at);
        }
        if let Some(Some(sig)) = self.signatures.get(metric.def.name.as_str()) {
            let root = sig.object_type;
            for (i, axis) in rollup.across.iter().enumerate() {
                let axis_at = format!("{at}/across/{i}");
                if self
                    .path(root, axis, &axis_at)
                    .is_some_and(|p| p.mult == PathMult::FanOut)
                {
                    self.reject(codes::FAN_OUT_ROLLUP, &axis_at);
                }
            }
        }
        match &metric.def.norn.additivity {
            MetricAdditivity::NonAdditive => self.reject(codes::NON_ADDITIVE_ROLLUP, at),
            MetricAdditivity::SemiAdditive { aggregate, .. } if over_time => {
                if &rollup.aggregate != aggregate {
                    self.reject(codes::SEMI_ADDITIVE_TIME, at);
                }
            }
            MetricAdditivity::Additive | MetricAdditivity::SemiAdditive { .. } => {
                if rollup.aggregate != Reaggregate::Sum {
                    self.reject(codes::INVALID_ROLLUP, at);
                }
            }
        }
    }
}
