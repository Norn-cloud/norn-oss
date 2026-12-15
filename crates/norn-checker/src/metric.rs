//! Pure `MetricIR`/`QuestionIR` validation against the admitted effective ontology.

pub mod compute;
pub mod derive;
mod markings;
pub mod question_display;
mod questions;
pub mod restate;

pub use markings::{retained_metric_markings, retained_question_markings};

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::metric::{
    AdditivityAxis, DimensionPath, FilterOperator, FreshnessPolicy, MeasureAggregate as Agg,
    MetricAdditivity as Add, MetricCurrency, MetricDefinition, MetricFilter, MetricType,
    MetricTypeParams, Reaggregate, WindowChoice,
};
use norn_ir::{
    Multiplicity, PropertyAdditivity as PropAdd, PropertyId, PropertyType as PT, QuestionIR,
    RuntimeValue, TimezonePolicy, UnitRef,
};

use crate::entity_instance::{EffectiveCatalog, EffectiveKind as EK, EffectiveProperty};
use crate::property_types::error;
use crate::{Diagnostic, DiagnosticRemediation, RemediationHint, Span};

/// Stable diagnostic codes for this vocabulary.
pub mod codes {
    pub const UNDECLARED_ADDITIVITY: &str = "metric.validation.undeclared_additivity";
    pub const RATIO_AGGREGATION: &str = "metric.validation.ratio_aggregation";
    pub const UNSUPPORTED_SEMANTICS: &str = "metric.validation.unsupported_semantics";
    pub const INVALID_POLICY: &str = "metric.validation.invalid_policy";
    pub const ONTOLOGY_PROJECTION: &str = "metric.validation.ontology_projection";
    pub const IMPORT_GAP: &str = "metric.validation.import_gap";
    pub const CURRENCY_SOURCE_MISMATCH: &str = "metric.validation.currency_source_mismatch";
    pub const PARTIAL_PATH: &str = "metric.validation.partial_path";
    pub const FAN_OUT_ROLLUP: &str = "question.validation.fan_out_rollup";
    pub const SNAPSHOT_AGGREGATION: &str = "question.validation.snapshot_aggregation";
    pub const MIXED_AXIS_ROLLUP: &str = "question.validation.mixed_axis_rollup";
    pub const INVALID_NAME: &str = "metric.validation.invalid_name";
    pub const DUPLICATE_METRIC: &str = "metric.validation.duplicate_metric";
    pub const INVALID_OWNER: &str = "metric.validation.invalid_owner";
    pub const UNKNOWN_METRIC: &str = "metric.validation.unknown_metric";
    pub const METRIC_CYCLE: &str = "metric.validation.cycle";
    pub const INVALID_MEASURE: &str = "metric.validation.invalid_measure";
    pub const UNKNOWN_OBJECT: &str = "metric.validation.unknown_object";
    pub const UNKNOWN_PATH: &str = "metric.validation.unknown_path";
    pub const FAN_OUT: &str = "metric.validation.fan_out";
    pub const INVALID_TIME: &str = "metric.validation.invalid_time";
    pub const INVALID_DIMENSION: &str = "metric.validation.invalid_dimension";
    pub const INVALID_FILTER: &str = "metric.validation.invalid_filter";
    pub const INVALID_ADDITIVITY: &str = "metric.validation.invalid_additivity";
    pub const UNIT_MISMATCH: &str = "metric.validation.unit_mismatch";
    pub const GRAIN_MISMATCH: &str = "metric.validation.grain_mismatch";
    pub const INVALID_CURRENCY: &str = "metric.validation.invalid_currency";
    pub const MIXED_CURRENCY: &str = "metric.validation.mixed_currency";
    pub const MIXED_UNIT: &str = "metric.validation.mixed_unit";
    pub const INVALID_CONVERSION: &str = "metric.validation.invalid_conversion";
    pub const COMPLEXITY_LIMIT: &str = "metric.validation.complexity_limit";
    pub const QUESTION_NAME: &str = "question.validation.invalid_name";
    pub const MARKED_FIELD: &str = "question.validation.marked_field";
    pub const LINKED_PATH: &str = "question.validation.linked_path";
    pub const DUPLICATE_QUESTION: &str = "question.validation.duplicate_question";
    pub const EMPTY_METRICS: &str = "question.validation.empty_metrics";
    pub const DUPLICATE_SELECTION: &str = "question.validation.duplicate_selection";
    pub const INVALID_WINDOW: &str = "question.validation.invalid_window";
    pub const INVALID_FRESHNESS: &str = "question.validation.invalid_freshness";
    pub const UNKNOWN_COMPARISON: &str = "question.validation.unknown_comparison";
    pub const COMPARISON_CYCLE: &str = "question.validation.comparison_cycle";
    pub const INVALID_ROLLUP: &str = "question.validation.invalid_rollup";
    pub const SEMI_ADDITIVE_TIME: &str = "question.validation.semi_additive_time";
    pub const NON_ADDITIVE_ROLLUP: &str = "question.validation.non_additive_rollup";
}

const MAX_DEPTH: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq)]
enum PathMult {
    Single,
    FanOut,
}

struct Path<'a> {
    properties: Vec<&'a EffectiveProperty>,
    mult: PathMult,
    partial: bool,
}

#[derive(Clone, PartialEq, Eq)]
struct Signature<'a> {
    object_type: &'a str,
    unit: Option<UnitRef>,
    currency: Option<SignatureCurrency>,
    depth: usize,
}

#[derive(Clone, PartialEq, Eq)]
enum SignatureCurrency {
    Code(String),
    Per(DimensionPath),
}

struct BoundMetric<'a> {
    source_index: usize,
    def: &'a MetricDefinition,
    measure: BoundMeasure<'a>,
    time_dimension: DimensionPath,
    snapshot: bool,
    snapshot_groupings: Vec<DimensionPath>,
}

enum BoundMeasure<'a> {
    Property {
        object_type: &'a str,
        aggregate: Agg,
        property: Option<&'a str>,
    },
    Ratio {
        numerator: &'a str,
        denominator: &'a str,
    },
}

struct Checker<'a> {
    catalog: &'a EffectiveCatalog,
    metrics: BTreeMap<&'a str, (usize, &'a BoundMetric<'a>)>,
    signatures: BTreeMap<&'a str, Option<Signature<'a>>>,
    active: BTreeSet<&'a str>,
    out: Vec<Diagnostic>,
}

/// Check standalone BI definitions against an already admitted ontology.
#[must_use]
pub fn check_metrics_and_questions(
    definitions: &[MetricDefinition],
    questions: &[QuestionIR],
    catalog: &EffectiveCatalog,
) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let lowered = questions::lower_inline_questions(questions, &mut out);
    let def_names: BTreeSet<&str> = definitions.iter().map(|d| d.name.as_str()).collect();
    for (qi, q) in lowered.iter().enumerate() {
        for (si, sel) in q.metrics.iter().enumerate() {
            if sel.inline.is_none() && !BTreeSet::contains(&def_names, sel.metric.as_str()) {
                out.push(error(
                    codes::UNKNOWN_METRIC,
                    "Only declared metrics or local inline calculations are selectable".into(),
                    Span::pointer(format!("/questions/{qi}/aggregate/{si}/metric")),
                ));
            }
        }
    }
    let mut all = definitions.to_vec();
    let inline_locs = questions::collect_inline_metrics(&lowered, catalog, &mut all, &mut out);
    let mut bound = Vec::new();
    for (i, def) in all.iter().enumerate() {
        match bind_metric(i, def) {
            Ok(m) => bound.push(m),
            Err((code, field)) => out.push(error(
                code,
                format!("Cannot admit {}: {field}", def.name),
                Span::pointer(format!("/metrics/{i}/{field}")),
            )),
        }
    }
    out.extend(check_bound_metrics(&bound, &lowered, catalog));
    for diag in &mut out {
        if let Some(span) = &mut diag.span
            && let Some(rest) = span.pointer.strip_prefix("/metrics/")
            && let Some((idx_s, suffix)) = rest.split_once('/')
            && let Ok(mi) = idx_s.parse::<usize>()
            && let Some(&(qi, si)) = inline_locs.get(&mi)
        {
            let s = suffix
                .replace("type_params/expr", "property")
                .replace("type_params/metric_aggregation_params/agg", "agg")
                .replace("x-norn/timeDimension", "aggTimeDimension");
            span.pointer = format!("/questions/{qi}/aggregate/{si}/inline/{s}");
        }
    }
    out
}

fn check_bound_metrics<'a>(
    metrics: &'a [BoundMetric<'a>],
    questions: &[QuestionIR],
    catalog: &'a EffectiveCatalog,
) -> Vec<Diagnostic> {
    let mut c = Checker::new(catalog);
    for m in metrics {
        let at = format!("/metrics/{}", m.source_index);
        if !valid_name(&m.def.name) {
            c.reject_at(codes::INVALID_NAME, &at, "name");
        }
        if c.metrics.insert(&m.def.name, (m.source_index, m)).is_some() {
            c.reject_at(codes::DUPLICATE_METRIC, &at, "name");
        }
        let owner = m.def.norn.owner.as_str();
        if owner.trim().is_empty() || owner.trim() != owner {
            c.reject_at(codes::INVALID_OWNER, &at, "owner");
        }
    }
    for m in metrics {
        drop(c.metric(&m.def.name));
    }
    c.questions(questions);
    c.out
}

fn valid_name(name: &str) -> bool {
    name.split('.').all(|p| {
        p.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
            && p.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    })
}

fn currency_code(code: &str) -> bool {
    code.len() == 3 && code.bytes().all(|b| b.is_ascii_uppercase())
}

fn valid_utc(text: &str) -> bool {
    text.ends_with('Z') && crate::object_types::valid_timestamp(text, TimezonePolicy::Utc)
}

fn valid_freshness(policy: &FreshnessPolicy) -> bool {
    match policy {
        FreshnessPolicy::Live { max_age_ms } | FreshnessPolicy::Delayed { max_age_ms } => {
            max_age_ms.0 > 0
        }
        FreshnessPolicy::AsOf { at } => valid_utc(at.as_str()),
    }
}

fn is_count(agg: Agg) -> bool {
    matches!(agg, Agg::Count | Agg::CountDistinct)
}

fn is_time(p: &EffectiveProperty) -> bool {
    matches!(p.kind, EK::Base(PT::Date {} | PT::Timestamp { .. }))
}

fn is_numeric(p: &EffectiveProperty) -> bool {
    matches!(p.kind, EK::Base(PT::Integer { .. } | PT::Decimal { .. }))
}

fn is_iso_currency(p: &EffectiveProperty) -> bool {
    matches!(&p.kind, EK::Registry(n) if n.as_str() == "iso4217.currency_code")
}

fn is_scalar(p: &EffectiveProperty) -> bool {
    is_iso_currency(p)
        || matches!(
            p.kind,
            EK::Base(
                PT::Text { .. }
                    | PT::Integer { .. }
                    | PT::Decimal { .. }
                    | PT::Boolean {}
                    | PT::Timestamp { .. }
                    | PT::Date {}
                    | PT::Duration {}
                    | PT::Enum { .. }
            )
        )
}

pub(super) fn path_is_fixed(q: &QuestionIR, extra: &[MetricFilter], path: &DimensionPath) -> bool {
    q.dimensions.iter().any(|d| &d.path == path)
        || q.filters
            .iter()
            .chain(extra)
            .any(|f| matches!(f.operator, FilterOperator::Eq) && &f.path == path)
}

fn step_role(
    catalog: &EffectiveCatalog,
    current: &BTreeSet<String>,
    role: &norn_ir::LinkId,
) -> Option<(BTreeSet<String>, PathMult, bool)> {
    let (mut next, mut fan_out, mut partial) = (BTreeSet::new(), false, false);
    for src in current {
        let mut found = false;
        if let Some(links) = catalog.links_for_object_type(src) {
            for link in links.iter().filter(|l| &l.id == role) {
                found = true;
                fan_out |= link.cardinality.to == Multiplicity::Many;
                partial |= !link.cardinality.required;
                next.extend(catalog.target_types(link.target.as_str())?);
            }
        }
        if !found {
            for cand in catalog.object_type_names() {
                for link in catalog.links_for_object_type(cand).into_iter().flatten() {
                    if link.inverse.as_ref() == Some(role)
                        && catalog
                            .target_types(link.target.as_str())
                            .is_some_and(|t| BTreeSet::contains(&t, src))
                    {
                        found = true;
                        fan_out |= link.cardinality.from == Multiplicity::Many;
                        partial = true;
                        next.insert(cand.to_owned());
                    }
                }
            }
        }
        if !found {
            return None;
        }
    }
    let mult = if fan_out {
        PathMult::FanOut
    } else {
        PathMult::Single
    };
    (!next.is_empty()).then_some((next, mult, partial))
}

fn any_invalid_time(props: &[&EffectiveProperty]) -> bool {
    props.iter().any(|p| !is_time(p) || p.nullable)
}

fn any_invalid_grouping(props: &[&EffectiveProperty]) -> bool {
    props.iter().any(|p| !is_scalar(p) || p.nullable)
}

fn any_invalid_rate(props: &[&EffectiveProperty]) -> bool {
    props.iter().any(|p| {
        p.nullable
            || !matches!(
                p.kind,
                EK::Base(PT::Decimal {
                    unit: None,
                    currency_source: None,
                    ..
                })
            )
    })
}

fn all_currency_codes(values: &[norn_ir::EnumValue]) -> bool {
    !values.is_empty() && values.iter().all(|v| currency_code(&v.value))
}

const REWRITES: [(&str, &str); 9] = [
    (
        "/measure/objectType",
        "/type_params/metric_aggregation_params/semantic_model",
    ),
    ("/measure/property", "/type_params/expr"),
    ("/measure/", "/type_params/"),
    ("/measure", "/type_params"),
    ("/additivity", "/x-norn/additivity"),
    ("/owner", "/x-norn/owner"),
    ("/currency", "/x-norn/currency"),
    ("/timeDimension", "/x-norn/timeDimension"),
    ("/defaultFilters", "/x-norn/defaultFilters"),
];

impl<'a> Checker<'a> {
    pub(super) fn new(catalog: &'a EffectiveCatalog) -> Self {
        Self {
            catalog,
            metrics: BTreeMap::new(),
            signatures: BTreeMap::new(),
            active: BTreeSet::new(),
            out: Vec::new(),
        }
    }

    pub(super) fn reject_at(&mut self, code: &str, base: &str, sub: &str) {
        self.reject(code, &format!("{base}/{sub}"));
    }

    pub(super) fn reject(&mut self, code: &str, at: &str) {
        let message = crate::codes::lookup(code).map_or(code, |e| e.message);
        let mut ptr = at.to_owned();
        if ptr.starts_with("/metrics/") {
            for (from, to) in REWRITES {
                ptr = ptr.replace(from, to);
            }
        }
        let mut f = error(code, message.to_owned(), Span::pointer(ptr));
        if matches!(
            code,
            codes::UNDECLARED_ADDITIVITY | codes::RATIO_AGGREGATION
        ) {
            f.remediation = RemediationHint::Suggested(DiagnosticRemediation::FixDefinition);
        }
        self.out.push(f);
    }

    fn path(&mut self, root: &str, path: &DimensionPath, at: &str) -> Option<Path<'a>> {
        if path.links.len() > MAX_DEPTH {
            self.reject(codes::COMPLEXITY_LIMIT, at);
            return None;
        }
        let (mut cur, mut mult, mut partial) =
            (BTreeSet::from([root.to_owned()]), PathMult::Single, false);
        for (i, role) in path.links.iter().enumerate() {
            let Some((next, step_mult, step_partial)) = step_role(self.catalog, &cur, role) else {
                self.reject(codes::UNKNOWN_PATH, &format!("{at}/links/{i}"));
                return None;
            };
            if step_mult == PathMult::FanOut {
                mult = PathMult::FanOut;
            }
            partial |= step_partial;
            cur = next;
        }
        let mut properties = Vec::with_capacity(cur.len());
        for name in &cur {
            let Some(prop) = self
                .catalog
                .object_type_named(name)
                .and_then(Result::ok)
                .and_then(|o| o.property(path.property.as_str()))
            else {
                self.reject_at(codes::UNKNOWN_PATH, at, "property");
                return None;
            };
            if properties
                .first()
                .is_some_and(|f: &&EffectiveProperty| !f.same_contract(prop))
            {
                self.reject(codes::UNKNOWN_PATH, at);
                return None;
            }
            properties.push(prop);
        }
        Some(Path {
            properties,
            mult,
            partial,
        })
    }

    fn metric(&mut self, name: &'a str) -> Option<Signature<'a>> {
        if let Some(sig) = self.signatures.get(name) {
            return sig.clone();
        }
        let &(index, metric) = self.metrics.get(name)?;
        let at = format!("/metrics/{index}");
        if self.active.contains(name) {
            self.reject_at(codes::METRIC_CYCLE, &at, "measure");
            return None;
        }
        if self.active.len() >= MAX_DEPTH {
            self.reject_at(codes::COMPLEXITY_LIMIT, &at, "measure");
            return None;
        }
        self.active.insert(name);
        let before = self.out.len();
        let sig = match metric.measure {
            BoundMeasure::Property {
                object_type,
                aggregate,
                property,
            } => self.property_metric(metric, object_type, aggregate, property, &at),
            BoundMeasure::Ratio {
                numerator,
                denominator,
            } => self.ratio_metric(metric, numerator, denominator, &at),
        };
        if sig.as_ref().is_some_and(|s| s.depth > MAX_DEPTH) {
            self.reject_at(codes::COMPLEXITY_LIMIT, &at, "measure");
        }
        self.active.remove(name);
        let sig = (self.out.len() == before).then_some(sig).flatten();
        self.signatures.insert(name, sig.clone());
        sig
    }

    fn ratio_metric(
        &mut self,
        metric: &'a BoundMetric<'a>,
        num: &str,
        den: &str,
        at: &str,
    ) -> Option<Signature<'a>> {
        if metric.def.norn.additivity != Add::NonAdditive || metric.def.norn.currency.is_some() {
            self.reject_at(codes::INVALID_ADDITIVITY, at, "additivity");
        }
        let mut ops = Vec::with_capacity(2);
        for (field, op) in [("numerator", num), ("denominator", den)] {
            if let Some(&(_, r)) = self.metrics.get(op) {
                if matches!(
                    r.measure,
                    BoundMeasure::Property {
                        aggregate: Agg::Avg | Agg::Min | Agg::Max | Agg::CountDistinct,
                        ..
                    }
                ) {
                    self.reject(codes::RATIO_AGGREGATION, &format!("{at}/measure/{field}"));
                }
                if r.time_dimension != metric.time_dimension {
                    self.reject(codes::GRAIN_MISMATCH, &format!("{at}/measure/{field}"));
                }
                ops.push(self.metric(r.def.name.as_str()));
            } else {
                self.reject(codes::UNKNOWN_METRIC, &format!("{at}/measure/{field}"));
                ops.push(None);
            }
        }
        let [Some(l), Some(r)] = ops.as_slice() else {
            return None;
        };
        if l.unit != r.unit || l.currency != r.currency {
            self.reject_at(codes::UNIT_MISMATCH, at, "measure");
        }
        if l.object_type != r.object_type {
            self.reject_at(codes::GRAIN_MISMATCH, at, "measure");
        }
        self.time_and_filters(metric, l.object_type, at);
        Some(Signature {
            object_type: l.object_type,
            unit: None,
            currency: None,
            depth: l.depth.max(r.depth).saturating_add(1),
        })
    }

    fn numeric_additivity(
        &mut self,
        root: &str,
        prop: &EffectiveProperty,
        metric: &BoundMetric<'_>,
        agg: Agg,
        at: &str,
    ) {
        let EK::Base(kind) = &prop.kind else {
            return;
        };
        let refusal = match kind.additivity() {
            PropAdd::Undeclared {} if self.catalog.is_conserved_metric_term(root, &prop.id) => None,
            PropAdd::Undeclared {} => Some(codes::UNDECLARED_ADDITIVITY),
            PropAdd::Ratio { .. } => Some(codes::RATIO_AGGREGATION),
            PropAdd::NonAdditive {} => Some(codes::INVALID_ADDITIVITY),
            PropAdd::SemiAdditive {}
                if !matches!(metric.def.norn.additivity, Add::SemiAdditive { .. })
                    || agg != Agg::Sum =>
            {
                Some(codes::SEMI_ADDITIVE_TIME)
            }
            PropAdd::SemiAdditive {} | PropAdd::Additive {} => None,
        };
        if let Some(code) = refusal {
            self.reject_at(code, at, "measure/property");
            if let Some(f) = self.out.last_mut() {
                f.remediation = RemediationHint::Suggested(DiagnosticRemediation::FixDefinition);
            }
        }
    }

    fn property_metric(
        &mut self,
        metric: &BoundMetric<'a>,
        root: &'a str,
        agg: Agg,
        property: Option<&str>,
        at: &str,
    ) -> Option<Signature<'a>> {
        let Some(Ok(object)) = self.catalog.object_type_named(root) else {
            self.reject_at(codes::UNKNOWN_OBJECT, at, "measure/objectType");
            return None;
        };
        let resolved = property.and_then(|id| object.property(id));
        if let Some(prop) = resolved.filter(|p| is_numeric(p)) {
            self.numeric_additivity(root, prop, metric, agg, at);
        }
        if resolved.is_some_and(|p| {
            matches!(
                &p.kind,
                EK::Base(PT::Decimal {
                    per_unit: Some(_),
                    ..
                })
            )
        }) {
            self.reject_at(codes::UNSUPPORTED_SEMANTICS, at, "measure");
            return None;
        }
        if property.is_some() && resolved.is_none() {
            self.reject_at(codes::UNKNOWN_PATH, at, "measure/property");
        }
        let valid = match agg {
            Agg::Count => property.is_none() || resolved.is_some_and(is_scalar),
            Agg::CountDistinct => resolved.is_some_and(is_scalar),
            Agg::Sum | Agg::Min | Agg::Max | Agg::Avg => resolved.is_some_and(is_numeric),
        };
        if !valid {
            self.reject_at(codes::INVALID_MEASURE, at, "measure");
        }
        let add = &metric.def.norn.additivity;
        if !matches!(agg, Agg::Sum | Agg::Count) && *add != Add::NonAdditive {
            self.reject_at(codes::INVALID_ADDITIVITY, at, "additivity");
        }
        if matches!(
            add,
            Add::SemiAdditive {
                aggregate: Reaggregate::Sum,
                ..
            }
        ) {
            self.reject_at(codes::INVALID_ADDITIVITY, at, "additivity/aggregate");
        }
        self.time_and_filters(metric, root, at);
        let unit = (!is_count(agg))
            .then(|| {
                resolved.and_then(|p| {
                    if let EK::Base(PT::Decimal { unit, .. }) = &p.kind {
                        unit.clone()
                    } else {
                        None
                    }
                })
            })
            .flatten();
        let currency = self.measure_currency(metric, root, agg, resolved, at);
        Some(Signature {
            object_type: root,
            unit,
            currency,
            depth: 1,
        })
    }

    fn measure_currency(
        &mut self,
        metric: &BoundMetric<'_>,
        root: &str,
        agg: Agg,
        prop: Option<&EffectiveProperty>,
        at: &str,
    ) -> Option<SignatureCurrency> {
        let source = prop.and_then(|p| {
            if let EK::Base(PT::Decimal {
                currency_source, ..
            }) = &p.kind
            {
                currency_source.as_ref()
            } else {
                None
            }
        });
        let declared = &metric.def.norn.currency;
        if is_count(agg) {
            if declared.is_some() {
                self.reject_at(codes::INVALID_CURRENCY, at, "currency");
            }
            return None;
        }
        let Some(source) = source else {
            if declared.is_some() {
                self.reject_at(codes::CURRENCY_SOURCE_MISMATCH, at, "currency");
            }
            return None;
        };
        if prop.is_some_and(|p| matches!(p.kind, EK::Base(PT::Decimal { unit: Some(_), .. }))) {
            self.reject_at(codes::INVALID_CURRENCY, at, "measure/property");
        }
        let inferred = MetricCurrency {
            property: source.clone(),
            conversion: None,
        };
        let binding = declared.as_ref().unwrap_or(&inferred);
        let cur_at = format!("{at}/currency");
        if &binding.property != source {
            self.reject_at(codes::CURRENCY_SOURCE_MISMATCH, at, "currency/property");
            drop(self.currency(root, binding, &cur_at));
        }
        let verified = MetricCurrency {
            property: source.clone(),
            conversion: binding.conversion.clone(),
        };
        self.currency(root, &verified, &cur_at)
    }

    fn time_and_filters(&mut self, metric: &BoundMetric<'_>, root: &str, at: &str) {
        if let Some(p) = self.path(root, &metric.time_dimension, &format!("{at}/timeDimension"))
            && (p.mult == PathMult::FanOut || any_invalid_time(&p.properties))
        {
            self.reject_at(codes::INVALID_TIME, at, "timeDimension");
        }
        let wg_pfx =
            "type_params/metric_aggregation_params/non_additive_dimension/window_groupings";
        for (i, g) in metric.snapshot_groupings.iter().enumerate() {
            let g_at = format!("{at}/{wg_pfx}/{i}");
            if let Some(p) = self.path(root, g, &g_at)
                && (p.mult == PathMult::FanOut || p.partial || any_invalid_grouping(&p.properties))
            {
                self.reject(codes::INVALID_DIMENSION, &g_at);
            }
        }
        for (i, f) in metric.def.norn.default_filters.iter().enumerate() {
            self.filter(root, f, &format!("{at}/defaultFilters/{i}"));
        }
    }

    fn currency(
        &mut self,
        root: &str,
        binding: &MetricCurrency,
        at: &str,
    ) -> Option<SignatureCurrency> {
        let path = self.path(root, &binding.property, &format!("{at}/property"))?;
        if path.partial {
            self.reject_at(codes::PARTIAL_PATH, at, "property");
        }
        let (mut singleton, mut nullable) = (None, false);
        for prop in &path.properties {
            let valid = if matches!(prop.kind, EK::Registry(_)) {
                is_iso_currency(prop)
            } else if let EK::Base(PT::Enum { values }) = &prop.kind {
                if let [v] = values.as_slice() {
                    singleton = Some(v.value.clone());
                }
                all_currency_codes(values)
            } else {
                false
            };
            if !valid || path.mult == PathMult::FanOut {
                self.reject(codes::INVALID_CURRENCY, at);
            }
            nullable |= prop.nullable;
        }
        if let Some(conv) = &binding.conversion {
            if nullable {
                self.reject(codes::INVALID_CURRENCY, at);
            }
            if !currency_code(&conv.target) {
                self.reject_at(codes::INVALID_CONVERSION, at, "conversion/target");
            }
            if let Some(rate) = self.path(root, &conv.rate, &format!("{at}/conversion/rate")) {
                if rate.mult == PathMult::FanOut || any_invalid_rate(&rate.properties) {
                    self.reject_at(codes::INVALID_CONVERSION, at, "conversion/rate");
                }
                if rate.partial {
                    self.reject_at(codes::PARTIAL_PATH, at, "conversion/rate");
                }
            }
            Some(SignatureCurrency::Code(conv.target.clone()))
        } else if let Some(code) = singleton.filter(|_| !nullable) {
            Some(SignatureCurrency::Code(code))
        } else {
            Some(SignatureCurrency::Per(binding.property.clone()))
        }
    }

    fn filter(&mut self, root: &str, filter: &MetricFilter, at: &str) {
        let Some(path) = self.path(root, &filter.path, &format!("{at}/path")) else {
            return;
        };
        for prop in path.properties {
            let ordered =
                is_numeric(prop) || is_time(prop) || matches!(prop.kind, EK::Base(PT::Text { .. }));
            let nullable = path.partial || prop.nullable;
            let literal = if is_iso_currency(prop) {
                if let RuntimeValue::String(code) = &filter.value {
                    currency_code(code)
                } else {
                    matches!(filter.value, RuntimeValue::Null) && nullable
                }
            } else {
                prop.check_predicate_literal(&filter.value, nullable)
                    .is_ok()
            };
            if !is_scalar(prop)
                || !literal
                || (!matches!(filter.operator, FilterOperator::Eq | FilterOperator::Ne)
                    && (!ordered || filter.value == RuntimeValue::Null))
            {
                self.reject(codes::INVALID_FILTER, at);
            }
        }
    }
}

/// Canonical field identifier for a directional ontology path.
#[must_use]
pub fn field_name(path: &DimensionPath) -> String {
    let p = &path.property.0;
    if path.links.is_empty() && p.len() >= 2 && !p.ends_with('_') && !p.contains("__") {
        return p.clone();
    }
    let encoded = path
        .links
        .iter()
        .map(norn_ir::LinkId::as_str)
        .chain(std::iter::once(path.property.as_str()))
        .map(|c| format!("{}_{}", c.len(), c.replace('_', "_u")))
        .collect::<Vec<_>>()
        .join("_");
    format!("norn_path_{encoded}_value")
}

pub(crate) fn dimension_path(name: &str) -> DimensionPath {
    DimensionPath {
        links: Vec::new(),
        property: PropertyId(name.into()),
    }
}

fn bind_simple<'a>(
    p: &'a MetricTypeParams,
    n: &'a norn_ir::metric::MetricNorn,
) -> Result<(BoundMeasure<'a>, DimensionPath), (&'static str, &'static str)> {
    if p.numerator.is_some()
        || p.denominator.is_some()
        || !p.metrics.is_empty()
        || p.cumulative_type_params.is_some()
        || p.conversion_type_params.is_some()
    {
        return Err((codes::INVALID_MEASURE, "type_params"));
    }
    let agg = p.metric_aggregation_params.as_ref().ok_or((
        codes::INVALID_MEASURE,
        "type_params/metric_aggregation_params",
    ))?;
    let time = n
        .time_dimension
        .clone()
        .unwrap_or_else(|| dimension_path(&agg.agg_time_dimension));
    if field_name(&time) != agg.agg_time_dimension {
        return Err((
            codes::GRAIN_MISMATCH,
            "type_params/metric_aggregation_params/agg_time_dimension",
        ));
    }
    if let Some(snap) = &agg.non_additive_dimension {
        if snap.name != agg.agg_time_dimension {
            return Err((
                codes::GRAIN_MISMATCH,
                "type_params/metric_aggregation_params/non_additive_dimension/name",
            ));
        }
        if snap.window_groupings.iter().collect::<BTreeSet<_>>().len()
            != snap.window_groupings.len()
        {
            return Err((
                codes::INVALID_DIMENSION,
                "type_params/metric_aggregation_params/non_additive_dimension/window_groupings",
            ));
        }
        let expected = Add::SemiAdditive {
            over: AdditivityAxis::Time,
            aggregate: match snap.window_choice {
                WindowChoice::Min => Reaggregate::First,
                WindowChoice::Max => Reaggregate::Last,
            },
        };
        if n.additivity != expected {
            return Err((codes::INVALID_ADDITIVITY, "x-norn/additivity"));
        }
    }
    Ok((
        BoundMeasure::Property {
            object_type: agg.semantic_model.as_str(),
            aggregate: agg.agg,
            property: p.expr.as_deref().filter(|&e| e != "*"),
        },
        time,
    ))
}

fn bind_metric(
    source_index: usize,
    def: &MetricDefinition,
) -> Result<BoundMetric<'_>, (&'static str, &'static str)> {
    let (p, n) = (&def.type_params, &def.norn);
    if n.derived.is_some() {
        return Err((codes::INVALID_POLICY, "x-norn/derived"));
    }
    if n.authz.as_ref().is_some_and(|a| {
        a.action.trim().is_empty() || a.action.trim() != a.action || a.min_group_size.0 == 0
    }) {
        return Err((codes::INVALID_POLICY, "x-norn/authz"));
    }
    if n.freshness.as_ref().is_some_and(|f| !valid_freshness(f)) {
        return Err((codes::INVALID_POLICY, "x-norn/freshness"));
    }
    if def.label.trim().is_empty() {
        return Err((codes::INVALID_MEASURE, "label"));
    }
    let (measure, time_dimension) = match def.metric_type {
        MetricType::Simple => bind_simple(p, n)?,
        MetricType::Ratio => {
            if p.expr.is_some()
                || p.metric_aggregation_params.is_some()
                || !p.metrics.is_empty()
                || p.cumulative_type_params.is_some()
                || p.conversion_type_params.is_some()
            {
                return Err((codes::INVALID_MEASURE, "type_params"));
            }
            (
                BoundMeasure::Ratio {
                    numerator: p
                        .numerator
                        .as_deref()
                        .ok_or((codes::INVALID_MEASURE, "type_params/numerator"))?,
                    denominator: p
                        .denominator
                        .as_deref()
                        .ok_or((codes::INVALID_MEASURE, "type_params/denominator"))?,
                },
                n.time_dimension
                    .clone()
                    .ok_or((codes::INVALID_TIME, "x-norn/timeDimension"))?,
            )
        }
        MetricType::Cumulative => {
            return Err((
                codes::UNSUPPORTED_SEMANTICS,
                "type_params/cumulative_type_params",
            ));
        }
        MetricType::Derived => return Err((codes::UNSUPPORTED_SEMANTICS, "type_params/expr")),
        MetricType::Conversion => {
            return Err((
                codes::UNSUPPORTED_SEMANTICS,
                "type_params/conversion_type_params",
            ));
        }
    };
    let non_add = p
        .metric_aggregation_params
        .as_ref()
        .and_then(|params| params.non_additive_dimension.as_ref());
    Ok(BoundMetric {
        source_index,
        def,
        measure,
        time_dimension,
        snapshot: non_add.is_some(),
        snapshot_groupings: non_add.map_or_else(Vec::new, |s| {
            s.window_groupings
                .iter()
                .map(|nm| dimension_path(nm))
                .collect()
        }),
    })
}

pub(crate) fn projection_path(
    root: &str,
    path: &DimensionPath,
    catalog: &EffectiveCatalog,
) -> Result<(bool, bool), Vec<Diagnostic>> {
    let mut checker = Checker::new(catalog);
    checker
        .path(root, path, "/path")
        .map(|p| {
            (
                p.mult == PathMult::FanOut,
                p.properties.iter().all(|p| is_time(p)),
            )
        })
        .ok_or(checker.out)
}
