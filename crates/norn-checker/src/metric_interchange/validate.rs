#![doc = " Pure metric definition validation against an admitted [`EffectiveCatalog`]."]
#![doc = ""]
#![doc = " Self-contained v2 metric validation used by [`super`] for OSI 0.1.1,"]
#![doc = " Apache Ossie 0.2.0, and `MetricFlow` interchange."]

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::metric::{
    DimensionPath, FilterOperator, FreshnessPolicy, MeasureAggregate, MetricAdditivity,
    MetricCurrency, MetricDefinition, MetricFilter, MetricType, Reaggregate,
};
use norn_ir::{Multiplicity, PropertyType, RuntimeValue, TextFormat, TimezonePolicy, UnitRef};

use crate::entity_instance::{EffectiveCatalog, EffectiveKind, EffectiveProperty};
use crate::property_types::error;
use crate::{Diagnostic, Span};

#[doc = " Stable diagnostic codes for metric interchange and validation."]
pub mod codes {
    #[doc = " Numeric types without an explicit aggregation contract fail closed."]
    pub const UNDECLARED_ADDITIVITY: &str = "metric.validation.undeclared_additivity";
    #[doc = " Ratios must be recomputed from operand sums, never aggregated as scalars."]
    pub const RATIO_AGGREGATION: &str = "metric.validation.ratio_aggregation";
    #[doc = " Calculation semantics outside the admitted pure checker profile."]
    pub const UNSUPPORTED_SEMANTICS: &str = "metric.validation.unsupported_semantics";
    #[doc = " Norn policy values must be explicit and valid."]
    pub const INVALID_POLICY: &str = "metric.validation.invalid_policy";
    #[doc = " Generated datasets and relationships must match the effective ontology."]
    pub const ONTOLOGY_PROJECTION: &str = "metric.validation.ontology_projection";
    #[doc = " OSI imports need a checked calculation and ontology binding."]
    pub const IMPORT_GAP: &str = "metric.validation.import_gap";
    #[doc = " Metric currency must match the amount type's authoritative currency source."]
    pub const CURRENCY_SOURCE_MISMATCH: &str = "metric.validation.currency_source_mismatch";
    #[doc = " Currency and rate inputs require total paths."]
    pub const PARTIAL_PATH: &str = "metric.validation.partial_path";
    #[doc = " Metric names must be dotted lower-case identifiers."]
    pub const INVALID_NAME: &str = "metric.validation.invalid_name";
    #[doc = " Metric names must be unique."]
    pub const DUPLICATE_METRIC: &str = "metric.validation.duplicate_metric";
    #[doc = " Metrics require an explicit non-blank owner."]
    pub const INVALID_OWNER: &str = "metric.validation.invalid_owner";
    #[doc = " The referenced metric does not exist."]
    pub const UNKNOWN_METRIC: &str = "metric.validation.unknown_metric";
    #[doc = " Ratio dependencies must be acyclic."]
    pub const METRIC_CYCLE: &str = "metric.validation.cycle";
    #[doc = " The aggregate requires a compatible property."]
    pub const INVALID_MEASURE: &str = "metric.validation.invalid_measure";
    #[doc = " The measure object type is unavailable."]
    pub const UNKNOWN_OBJECT: &str = "metric.validation.unknown_object";
    #[doc = " Every path role and terminal property must resolve."]
    pub const UNKNOWN_PATH: &str = "metric.validation.unknown_path";
    #[doc = " The time axis must be a single-valued date or timestamp."]
    pub const INVALID_TIME: &str = "metric.validation.invalid_time";
    #[doc = " Dimensions require a scalar property and compatible grain."]
    pub const INVALID_DIMENSION: &str = "metric.validation.invalid_dimension";
    #[doc = " The filter literal and operator must match the property contract."]
    pub const INVALID_FILTER: &str = "metric.validation.invalid_filter";
    #[doc = " Additivity must match the measure algebra."]
    pub const INVALID_ADDITIVITY: &str = "metric.validation.invalid_additivity";
    #[doc = " Ratio operand units and currencies must agree."]
    pub const UNIT_MISMATCH: &str = "metric.validation.unit_mismatch";
    #[doc = " Ratio operands must share their object and time grain."]
    pub const GRAIN_MISMATCH: &str = "metric.validation.grain_mismatch";
    #[doc = " Currency must bind a single-valued currency property."]
    pub const INVALID_CURRENCY: &str = "metric.validation.invalid_currency";
    #[doc = " Conversion requires a target currency and a dimensionless decimal rate."]
    pub const INVALID_CONVERSION: &str = "metric.validation.invalid_conversion";
    #[doc = " Metric dependencies and link paths are bounded to 64 levels."]
    pub const COMPLEXITY_LIMIT: &str = "metric.validation.complexity_limit";
    #[doc = " Semi-additive metrics require their declared time reduction."]
    pub const SEMI_ADDITIVE_TIME: &str = "question.validation.semi_additive_time";
}

const MAX_DEPTH: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq)]
enum PathMultiplicity {
    Single,
    FanOut,
}

impl PathMultiplicity {
    const fn from_fan_out(fan_out: bool) -> Self {
        if fan_out { Self::FanOut } else { Self::Single }
    }

    const fn is_fan_out(self) -> bool {
        matches!(self, Self::FanOut)
    }
}

struct ResolvedPath<'a> {
    properties: Vec<&'a EffectiveProperty>,
    multiplicity: PathMultiplicity,
    partial: bool,
}

impl ResolvedPath<'_> {
    const fn is_fan_out(&self) -> bool {
        self.multiplicity.is_fan_out()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Signature {
    object_type: String,
    unit: Option<UnitRef>,
    currency: Option<SignatureCurrency>,
    depth: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SignatureCurrency {
    Code(String),
    Per(DimensionPath),
}

#[derive(Debug, Clone)]
struct BoundMetric {
    source_index: usize,
    name: String,
    measure: BoundMeasure,
    additivity: MetricAdditivity,
    time_dimension: DimensionPath,
    default_filters: Vec<MetricFilter>,
    snapshot_groupings: Vec<DimensionPath>,
    currency: Option<MetricCurrency>,
    owner: String,
}

#[derive(Debug, Clone)]
enum BoundMeasure {
    Property {
        object_type: norn_ir::ObjectTypeName,
        aggregate: MeasureAggregate,
        property: Option<norn_ir::PropertyId>,
    },
    Ratio {
        numerator: String,
        denominator: String,
    },
}

struct Checker<'a> {
    catalog: &'a EffectiveCatalog,
    metrics: BTreeMap<&'a str, (usize, &'a BoundMetric)>,
    signatures: BTreeMap<&'a str, Option<Signature>>,
    active: BTreeSet<&'a str>,
    out: Vec<Diagnostic>,
}

#[doc = " Canonical field identifier for a directional ontology path."]
#[must_use]
pub fn field_name(path: &DimensionPath) -> String {
    if path.links.is_empty()
        && path.property.0.len() >= 2
        && !path.property.0.ends_with('_')
        && !path.property.0.contains("__")
    {
        return path.property.0.clone();
    }
    let components = path
        .links
        .iter()
        .map(norn_ir::LinkId::as_str)
        .chain(std::iter::once(path.property.as_str()));
    let encoded = components
        .map(|component| format!("{}_{}", component.len(), component.replace('_', "_u")))
        .collect::<Vec<_>>()
        .join("_");
    format!("norn_path_{encoded}_value")
}

pub(super) fn dimension_path(name: &str) -> DimensionPath {
    DimensionPath {
        links: Vec::new(),
        property: norn_ir::PropertyId(name.into()),
    }
}

pub(super) fn projection_path(
    root: &str,
    path: &DimensionPath,
    catalog: &EffectiveCatalog,
) -> Result<(bool, bool), Vec<Diagnostic>> {
    let mut checker = Checker {
        catalog,
        metrics: BTreeMap::new(),
        signatures: BTreeMap::new(),
        active: BTreeSet::new(),
        out: Vec::new(),
    };
    let resolved = checker.path(root, path, "/path");
    let result = resolved.map(|p| (p.is_fan_out(), p.properties.iter().all(|p| is_time(p))));
    result.ok_or(checker.out)
}

#[doc = " Check metric definitions against an admitted ontology."]
#[must_use]
pub(super) fn check_metrics(
    definitions: &[MetricDefinition],
    catalog: &EffectiveCatalog,
) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let mut bound = Vec::new();
    for (index, definition) in definitions.iter().enumerate() {
        match bind_metric(definition) {
            Ok(mut metric) => {
                metric.source_index = index;
                bound.push(metric);
            }
            Err((code, field)) => out.push(error(
                code,
                format!("Cannot admit {}: {field}", definition.name),
                Span::pointer(format!("/metrics/{index}/{field}")),
            )),
        }
    }
    out.extend(check_bound_metrics(&bound, catalog));
    out
}

fn check_bound_metrics(metrics: &[BoundMetric], catalog: &EffectiveCatalog) -> Vec<Diagnostic> {
    let mut checker = Checker {
        catalog,
        metrics: BTreeMap::new(),
        signatures: BTreeMap::new(),
        active: BTreeSet::new(),
        out: Vec::new(),
    };
    for metric in metrics {
        let index = metric.source_index;
        let at = format!("/metrics/{index}");
        if !valid_name(&metric.name) {
            checker.reject(codes::INVALID_NAME, &format!("{at}/name"));
        }
        if checker
            .metrics
            .insert(&metric.name, (index, metric))
            .is_some()
        {
            checker.reject(codes::DUPLICATE_METRIC, &format!("{at}/name"));
        }
        if metric.owner.trim().is_empty() || metric.owner.trim() != metric.owner {
            checker.reject(codes::INVALID_OWNER, &format!("{at}/owner"));
        }
    }
    for metric in metrics {
        drop(checker.metric(&metric.name));
    }
    checker.out
}

fn valid_name(name: &str) -> bool {
    name.split('.').all(|part| {
        part.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
            && part
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
    })
}

fn currency_code(code: &str) -> bool {
    code.len() == 3 && code.bytes().all(|c| c.is_ascii_uppercase())
}

const fn is_time(property: &EffectiveProperty) -> bool {
    matches!(
        property.kind,
        EffectiveKind::Base(PropertyType::Date {} | PropertyType::Timestamp { .. })
    )
}

const fn is_numeric(property: &EffectiveProperty) -> bool {
    matches!(
        property.kind,
        EffectiveKind::Base(PropertyType::Integer { .. } | PropertyType::Decimal { .. })
    )
}

fn is_iso_currency(property: &EffectiveProperty) -> bool {
    matches!(&property.kind, EffectiveKind::Registry(name) if name.as_str() == "iso4217.currency_code")
}

fn is_scalar(property: &EffectiveProperty) -> bool {
    is_iso_currency(property)
        || matches!(
            property.kind,
            EffectiveKind::Base(
                PropertyType::Text { .. }
                    | PropertyType::Integer { .. }
                    | PropertyType::Decimal { .. }
                    | PropertyType::Boolean {}
                    | PropertyType::Timestamp { .. }
                    | PropertyType::Date {}
                    | PropertyType::Duration {}
                    | PropertyType::Enum { .. }
            )
        )
}

fn valid_utc(text: &str) -> bool {
    text.ends_with('Z') && crate::object_types::valid_timestamp(text, TimezonePolicy::Utc)
}

fn is_uuid(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(idx, byte)| {
        if matches!(idx, 8 | 13 | 18 | 23) {
            *byte == b'-'
        } else {
            byte.is_ascii_hexdigit()
        }
    })
}

fn check_predicate_literal(
    property: &EffectiveProperty,
    value: &RuntimeValue,
    nullable: bool,
) -> bool {
    if value.is_null() {
        return nullable;
    }
    let EffectiveKind::Base(base) = &property.kind else {
        return false;
    };
    match base {
        PropertyType::Text { format } => value
            .as_str()
            .is_some_and(|text| *format != Some(TextFormat::Uuid) || is_uuid(text)),
        PropertyType::Enum { values } => value
            .as_str()
            .is_some_and(|text| values.iter().any(|entry| entry.value == text)),
        PropertyType::Integer { .. } => value.as_i64().is_some(),
        PropertyType::Decimal { scale, .. } => value
            .as_decimal()
            .is_some_and(|dec| u64::from(dec.scale()) <= scale.0),
        PropertyType::Boolean {} => value.as_bool().is_some(),
        PropertyType::Date {} => value.as_str().is_some_and(crate::object_types::valid_date),
        PropertyType::Timestamp { timezone } => value
            .as_str()
            .is_some_and(|text| crate::object_types::valid_timestamp(text, *timezone)),
        PropertyType::Duration {}
        | PropertyType::Record { .. }
        | PropertyType::JsonExt { .. }
        | PropertyType::DecimalBinding { .. }
        | PropertyType::Ref { .. } => false,
    }
}

impl<'a> Checker<'a> {
    fn reject(&mut self, code: &str, at: &str) {
        let message = crate::codes::lookup(code).map_or(code, |entry| entry.message);
        let at = if at.starts_with("/metrics/") {
            at.replace(
                "/measure/objectType",
                "/type_params/metric_aggregation_params/semantic_model",
            )
            .replace("/measure/property", "/type_params/expr")
            .replace("/measure/", "/type_params/")
            .replace("/measure", "/type_params")
            .replace("/additivity", "/x-norn/additivity")
            .replace("/owner", "/x-norn/owner")
            .replace("/currency", "/x-norn/currency")
            .replace("/timeDimension", "/x-norn/timeDimension")
            .replace("/defaultFilters", "/x-norn/defaultFilters")
        } else {
            at.to_owned()
        };
        let mut finding = error(code, message.to_owned(), Span::pointer(at));
        if matches!(
            code,
            codes::UNDECLARED_ADDITIVITY | codes::RATIO_AGGREGATION
        ) {
            finding.remediation =
                crate::RemediationHint::Suggested(crate::DiagnosticRemediation::FixDefinition);
        }
        self.out.push(finding);
    }

    fn path(&mut self, root: &str, path: &DimensionPath, at: &str) -> Option<ResolvedPath<'a>> {
        if path.links.len() > MAX_DEPTH {
            self.reject(codes::COMPLEXITY_LIMIT, at);
            return None;
        }
        let mut current = BTreeSet::from([root.to_owned()]);
        let mut fan_out = false;
        let mut partial = false;
        for (index, role) in path.links.iter().enumerate() {
            let mut next = BTreeSet::new();
            for source in &current {
                let mut found = false;
                if let Some(links) = self.catalog.links_for_object_type(source) {
                    for link in links.iter().filter(|link| &link.id == role) {
                        found = true;
                        fan_out |= link.cardinality.to == Multiplicity::Many;
                        partial |= !link.cardinality.required;
                        if let Some(targets) = self.catalog.target_types(link.target.as_str()) {
                            next.extend(targets);
                        } else {
                            self.reject(codes::UNKNOWN_PATH, &format!("{at}/links/{index}"));
                            return None;
                        }
                    }
                }
                if !found {
                    for candidate in self.catalog.object_type_names() {
                        for link in self
                            .catalog
                            .links_for_object_type(candidate)
                            .into_iter()
                            .flatten()
                        {
                            if link.inverse.as_ref() == Some(role)
                                && self
                                    .catalog
                                    .target_types(link.target.as_str())
                                    .is_some_and(|targets| targets.contains(source))
                            {
                                found = true;
                                fan_out |= link.cardinality.from == Multiplicity::Many;
                                partial = true;
                                next.insert(candidate.to_owned());
                            }
                        }
                    }
                }
                if !found {
                    self.reject(codes::UNKNOWN_PATH, &format!("{at}/links/{index}"));
                    return None;
                }
            }
            if next.is_empty() {
                self.reject(codes::UNKNOWN_PATH, &format!("{at}/links/{index}"));
                return None;
            }
            current = next;
        }
        let mut properties = Vec::new();
        for name in &current {
            let property = self
                .catalog
                .object_type_named(name)
                .and_then(Result::ok)
                .and_then(|object| object.property(path.property.as_str()));
            let Some(property) = property else {
                self.reject(codes::UNKNOWN_PATH, &format!("{at}/property"));
                return None;
            };
            if properties
                .first()
                .is_some_and(|first: &&EffectiveProperty| !first.same_contract(property))
            {
                self.reject(codes::UNKNOWN_PATH, at);
                return None;
            }
            properties.push(property);
        }
        Some(ResolvedPath {
            properties,
            multiplicity: PathMultiplicity::from_fan_out(fan_out),
            partial,
        })
    }

    fn metric(&mut self, name: &'a str) -> Option<Signature> {
        if let Some(signature) = self.signatures.get(name) {
            return signature.clone();
        }
        let &(index, metric) = self.metrics.get(name)?;
        let at = format!("/metrics/{index}");
        if self.active.contains(name) {
            self.reject(codes::METRIC_CYCLE, &format!("{at}/measure"));
            return None;
        }
        if self.active.len() >= MAX_DEPTH {
            self.reject(codes::COMPLEXITY_LIMIT, &format!("{at}/measure"));
            return None;
        }
        self.active.insert(name);
        let before = self.out.len();
        let signature = match &metric.measure {
            BoundMeasure::Property {
                object_type,
                aggregate,
                property,
            } => self.property_metric(
                metric,
                object_type.as_str(),
                *aggregate,
                property.as_ref().map(norn_ir::PropertyId::as_str),
                &at,
            ),
            BoundMeasure::Ratio {
                numerator,
                denominator,
            } => self.ratio_metric(metric, numerator, denominator, &at),
        };
        if signature.as_ref().is_some_and(|s| s.depth > MAX_DEPTH) {
            self.reject(codes::COMPLEXITY_LIMIT, &format!("{at}/measure"));
        }
        self.active.remove(name);
        let signature = if self.out.len() == before {
            signature
        } else {
            None
        };
        self.signatures.insert(name, signature.clone());
        signature
    }

    fn ratio_metric(
        &mut self,
        metric: &BoundMetric,
        numerator: &str,
        denominator: &str,
        at: &str,
    ) -> Option<Signature> {
        if metric.additivity != MetricAdditivity::NonAdditive || metric.currency.is_some() {
            self.reject(codes::INVALID_ADDITIVITY, &format!("{at}/additivity"));
        }
        let mut operands = Vec::new();
        for (field, operand) in [("numerator", numerator), ("denominator", denominator)] {
            if let Some(&(_, referenced)) = self.metrics.get(operand) {
                if matches!(
                    referenced.measure,
                    BoundMeasure::Property {
                        aggregate: MeasureAggregate::Avg
                            | MeasureAggregate::Min
                            | MeasureAggregate::Max
                            | MeasureAggregate::CountDistinct,
                        ..
                    }
                ) {
                    self.reject(codes::RATIO_AGGREGATION, &format!("{at}/measure/{field}"));
                }
                if referenced.time_dimension != metric.time_dimension {
                    self.reject(codes::GRAIN_MISMATCH, &format!("{at}/measure/{field}"));
                }
                operands.push(self.metric(referenced.name.as_str()));
            } else {
                self.reject(codes::UNKNOWN_METRIC, &format!("{at}/measure/{field}"));
                operands.push(None);
            }
        }
        match operands.as_slice() {
            [Some(left), Some(right)] => {
                if left.unit != right.unit || left.currency != right.currency {
                    self.reject(codes::UNIT_MISMATCH, &format!("{at}/measure"));
                }
                if left.object_type != right.object_type {
                    self.reject(codes::GRAIN_MISMATCH, &format!("{at}/measure"));
                }
                self.time_and_filters(metric, &left.object_type, at);
                Some(Signature {
                    object_type: left.object_type.clone(),
                    unit: None,
                    currency: None,
                    depth: left.depth.max(right.depth).saturating_add(1),
                })
            }
            _ => None,
        }
    }

    fn numeric_additivity(
        &mut self,
        property: &EffectiveProperty,
        metric: &BoundMetric,
        aggregate: MeasureAggregate,
        at: &str,
    ) {
        let EffectiveKind::Base(kind) = &property.kind else {
            return;
        };
        let refusal = match kind.additivity() {
            norn_ir::PropertyAdditivity::Undeclared {} => Some(codes::UNDECLARED_ADDITIVITY),
            norn_ir::PropertyAdditivity::Ratio { .. } => Some(codes::RATIO_AGGREGATION),
            norn_ir::PropertyAdditivity::NonAdditive {} => Some(codes::INVALID_ADDITIVITY),
            norn_ir::PropertyAdditivity::SemiAdditive {}
                if !matches!(metric.additivity, MetricAdditivity::SemiAdditive { .. })
                    || aggregate != MeasureAggregate::Sum =>
            {
                Some(codes::SEMI_ADDITIVE_TIME)
            }
            norn_ir::PropertyAdditivity::SemiAdditive {}
            | norn_ir::PropertyAdditivity::Additive {} => None,
        };
        if let Some(code) = refusal {
            self.reject(code, &format!("{at}/measure/property"));
            if let Some(finding) = self.out.last_mut() {
                finding.remediation =
                    crate::RemediationHint::Suggested(crate::DiagnosticRemediation::FixDefinition);
            }
        }
    }

    fn property_metric(
        &mut self,
        metric: &BoundMetric,
        root: &str,
        aggregate: MeasureAggregate,
        property: Option<&str>,
        at: &str,
    ) -> Option<Signature> {
        let Some(Ok(object)) = self.catalog.object_type_named(root) else {
            self.reject(codes::UNKNOWN_OBJECT, &format!("{at}/measure/objectType"));
            return None;
        };
        let resolved = property.and_then(|id| object.property(id));
        if let Some(prop) = resolved.filter(|prop| is_numeric(prop)) {
            self.numeric_additivity(prop, metric, aggregate, at);
        }
        if resolved.is_some_and(|prop| {
            matches!(
                &prop.kind,
                EffectiveKind::Base(PropertyType::Decimal {
                    per_unit: Some(_),
                    ..
                })
            )
        }) {
            self.reject(codes::UNSUPPORTED_SEMANTICS, &format!("{at}/measure"));
            return None;
        }
        if property.is_some() && resolved.is_none() {
            self.reject(codes::UNKNOWN_PATH, &format!("{at}/measure/property"));
        }
        let valid = match aggregate {
            MeasureAggregate::Count => property.is_none() || resolved.is_some_and(is_scalar),
            MeasureAggregate::CountDistinct => resolved.is_some_and(is_scalar),
            MeasureAggregate::Sum
            | MeasureAggregate::Min
            | MeasureAggregate::Max
            | MeasureAggregate::Avg => resolved.is_some_and(is_numeric),
        };
        if !valid {
            self.reject(codes::INVALID_MEASURE, &format!("{at}/measure"));
        }
        match aggregate {
            MeasureAggregate::Avg
            | MeasureAggregate::CountDistinct
            | MeasureAggregate::Min
            | MeasureAggregate::Max => {
                if metric.additivity != MetricAdditivity::NonAdditive {
                    self.reject(codes::INVALID_ADDITIVITY, &format!("{at}/additivity"));
                }
            }
            MeasureAggregate::Sum | MeasureAggregate::Count => {}
        }
        if matches!(
            metric.additivity,
            MetricAdditivity::SemiAdditive {
                aggregate: Reaggregate::Sum,
                ..
            }
        ) {
            self.reject(
                codes::INVALID_ADDITIVITY,
                &format!("{at}/additivity/aggregate"),
            );
        }
        self.time_and_filters(metric, root, at);
        let is_count = matches!(
            aggregate,
            MeasureAggregate::Count | MeasureAggregate::CountDistinct
        );
        let unit = if is_count {
            None
        } else {
            resolved.and_then(|prop| {
                if let EffectiveKind::Base(PropertyType::Decimal { unit, .. }) = &prop.kind {
                    unit.clone()
                } else {
                    None
                }
            })
        };
        let currency = self.measure_currency(metric, root, aggregate, resolved, at);
        Some(Signature {
            object_type: root.to_owned(),
            unit,
            currency,
            depth: 1,
        })
    }

    fn measure_currency(
        &mut self,
        metric: &BoundMetric,
        root: &str,
        aggregate: MeasureAggregate,
        property: Option<&EffectiveProperty>,
        at: &str,
    ) -> Option<SignatureCurrency> {
        let source = property.and_then(|prop| {
            if let EffectiveKind::Base(PropertyType::Decimal {
                currency_source, ..
            }) = &prop.kind
            {
                currency_source.as_ref()
            } else {
                None
            }
        });
        if matches!(
            aggregate,
            MeasureAggregate::Count | MeasureAggregate::CountDistinct
        ) {
            if metric.currency.is_some() {
                self.reject(codes::INVALID_CURRENCY, &format!("{at}/currency"));
            }
            None
        } else if let Some(source) = source {
            if property.is_some_and(|p| {
                matches!(
                    p.kind,
                    EffectiveKind::Base(PropertyType::Decimal { unit: Some(_), .. })
                )
            }) {
                self.reject(codes::INVALID_CURRENCY, &format!("{at}/measure/property"));
            }
            let inferred = MetricCurrency {
                property: source.clone(),
                conversion: None,
            };
            let binding = metric.currency.as_ref().unwrap_or(&inferred);
            if &binding.property != source {
                self.reject(
                    codes::CURRENCY_SOURCE_MISMATCH,
                    &format!("{at}/currency/property"),
                );
                drop(self.currency(root, binding, &format!("{at}/currency")));
            }
            let verified = MetricCurrency {
                property: source.clone(),
                conversion: binding.conversion.clone(),
            };
            self.currency(root, &verified, &format!("{at}/currency"))
        } else {
            if metric.currency.is_some() {
                self.reject(codes::CURRENCY_SOURCE_MISMATCH, &format!("{at}/currency"));
            }
            None
        }
    }

    fn time_and_filters(&mut self, metric: &BoundMetric, root: &str, at: &str) {
        if let Some(path) = self.path(root, &metric.time_dimension, &format!("{at}/timeDimension"))
            && (path.multiplicity.is_fan_out()
                || path.properties.iter().any(|p| !is_time(p) || p.nullable))
        {
            self.reject(codes::INVALID_TIME, &format!("{at}/timeDimension"));
        }
        for (index, grouping) in metric.snapshot_groupings.iter().enumerate() {
            let grouping_at = format!(
                "{at}/type_params/metric_aggregation_params/non_additive_dimension/window_groupings/{index}"
            );
            if let Some(path) = self.path(root, grouping, &grouping_at)
                && (path.multiplicity.is_fan_out()
                    || path.partial
                    || path.properties.iter().any(|p| !is_scalar(p) || p.nullable))
            {
                self.reject(codes::INVALID_DIMENSION, &grouping_at);
            }
        }
        for (index, filter) in metric.default_filters.iter().enumerate() {
            self.filter(root, filter, &format!("{at}/defaultFilters/{index}"));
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
            self.reject(codes::PARTIAL_PATH, &format!("{at}/property"));
        }
        let mut singleton = None;
        let mut nullable = false;
        for property in &path.properties {
            let valid = match &property.kind {
                EffectiveKind::Registry(_) => is_iso_currency(property),
                EffectiveKind::Base(PropertyType::Enum { values }) => {
                    if let [value] = values.as_slice() {
                        singleton = Some(value.value.clone());
                    }
                    !values.is_empty() && values.iter().all(|v| currency_code(&v.value))
                }
                EffectiveKind::Base(
                    PropertyType::Text { .. }
                    | PropertyType::Integer { .. }
                    | PropertyType::Decimal { .. }
                    | PropertyType::Boolean {}
                    | PropertyType::Timestamp { .. }
                    | PropertyType::Date {}
                    | PropertyType::Duration {}
                    | PropertyType::Record { .. }
                    | PropertyType::JsonExt { .. }
                    | PropertyType::DecimalBinding { .. }
                    | PropertyType::Ref { .. },
                )
                | EffectiveKind::Unresolved => false,
            };
            if !valid || path.multiplicity.is_fan_out() {
                self.reject(codes::INVALID_CURRENCY, at);
            }
            nullable |= property.nullable;
        }
        if let Some(conversion) = &binding.conversion {
            if nullable {
                self.reject(codes::INVALID_CURRENCY, at);
            }
            if !currency_code(&conversion.target) {
                self.reject(
                    codes::INVALID_CONVERSION,
                    &format!("{at}/conversion/target"),
                );
            }
            if let Some(rate) = self.path(root, &conversion.rate, &format!("{at}/conversion/rate"))
            {
                if rate.multiplicity.is_fan_out()
                    || rate.properties.iter().any(|p| {
                        p.nullable
                            || !matches!(
                                p.kind,
                                EffectiveKind::Base(PropertyType::Decimal {
                                    unit: None,
                                    currency_source: None,
                                    ..
                                })
                            )
                    })
                {
                    self.reject(codes::INVALID_CONVERSION, &format!("{at}/conversion/rate"));
                }
                if rate.partial {
                    self.reject(codes::PARTIAL_PATH, &format!("{at}/conversion/rate"));
                }
            }
            Some(SignatureCurrency::Code(conversion.target.clone()))
        } else if let Some(singleton) = singleton.filter(|_| !nullable) {
            Some(SignatureCurrency::Code(singleton))
        } else {
            Some(SignatureCurrency::Per(binding.property.clone()))
        }
    }

    fn filter(&mut self, root: &str, filter: &MetricFilter, at: &str) {
        let Some(path) = self.path(root, &filter.path, &format!("{at}/path")) else {
            return;
        };
        for property in path.properties {
            let ordered = is_numeric(property)
                || is_time(property)
                || matches!(
                    property.kind,
                    EffectiveKind::Base(PropertyType::Text { .. })
                );
            let nullable = path.partial || property.nullable;
            let literal = if is_iso_currency(property) {
                match &filter.value {
                    RuntimeValue::String(code) => currency_code(code),
                    RuntimeValue::Null => nullable,
                    RuntimeValue::Bool(_)
                    | RuntimeValue::Number(_)
                    | RuntimeValue::Array(_)
                    | RuntimeValue::Object(_) => false,
                }
            } else {
                check_predicate_literal(property, &filter.value, nullable)
            };
            if !is_scalar(property)
                || !literal
                || (!matches!(filter.operator, FilterOperator::Eq | FilterOperator::Ne)
                    && (!ordered || filter.value == RuntimeValue::Null))
            {
                self.reject(codes::INVALID_FILTER, at);
            }
        }
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "one closed MetricFlow-to-ontology binding pass with fail-closed parameter checks"
)]
fn bind_metric(definition: &MetricDefinition) -> Result<BoundMetric, (&'static str, &'static str)> {
    let params = &definition.type_params;
    let norn = &definition.norn;
    if norn.derived.is_some() {
        return Err((codes::INVALID_POLICY, "x-norn/derived"));
    }
    if norn.authz.as_ref().is_some_and(|a| {
        a.action.trim().is_empty() || a.action.trim() != a.action || a.min_group_size.0 == 0
    }) {
        return Err((codes::INVALID_POLICY, "x-norn/authz"));
    }
    if norn.freshness.as_ref().is_some_and(|f| match f {
        FreshnessPolicy::Live { max_age_ms } | FreshnessPolicy::Delayed { max_age_ms } => {
            max_age_ms.0 == 0
        }
        FreshnessPolicy::AsOf { at } => !valid_utc(at.as_str()),
    }) {
        return Err((codes::INVALID_POLICY, "x-norn/freshness"));
    }
    if definition.label.trim().is_empty() {
        return Err((codes::INVALID_MEASURE, "label"));
    }
    let mut additivity = norn.additivity.clone();
    let (measure, time_dimension) = match definition.metric_type {
        MetricType::Simple => {
            if params.numerator.is_some()
                || params.denominator.is_some()
                || !params.metrics.is_empty()
                || params.cumulative_type_params.is_some()
                || params.conversion_type_params.is_some()
            {
                return Err((codes::INVALID_MEASURE, "type_params"));
            }
            let agg = params.metric_aggregation_params.as_ref().ok_or((
                codes::INVALID_MEASURE,
                "type_params/metric_aggregation_params",
            ))?;
            let time = norn
                .time_dimension
                .clone()
                .unwrap_or_else(|| dimension_path(&agg.agg_time_dimension));
            if field_name(&time) != agg.agg_time_dimension {
                return Err((
                    codes::GRAIN_MISMATCH,
                    "type_params/metric_aggregation_params/agg_time_dimension",
                ));
            }
            if let Some(snapshot) = &agg.non_additive_dimension {
                if snapshot.name != agg.agg_time_dimension {
                    return Err((
                        codes::GRAIN_MISMATCH,
                        "type_params/metric_aggregation_params/non_additive_dimension/name",
                    ));
                }
                if snapshot
                    .window_groupings
                    .iter()
                    .collect::<BTreeSet<_>>()
                    .len()
                    != snapshot.window_groupings.len()
                {
                    return Err((
                        codes::INVALID_DIMENSION,
                        "type_params/metric_aggregation_params/non_additive_dimension/window_groupings",
                    ));
                }
                let expected = MetricAdditivity::SemiAdditive {
                    over: norn_ir::metric::AdditivityAxis::Time,
                    aggregate: match snapshot.window_choice {
                        norn_ir::metric::WindowChoice::Min => Reaggregate::First,
                        norn_ir::metric::WindowChoice::Max => Reaggregate::Last,
                    },
                };
                if additivity != expected {
                    return Err((codes::INVALID_ADDITIVITY, "x-norn/additivity"));
                }
                additivity = expected;
            }
            (
                BoundMeasure::Property {
                    object_type: agg.semantic_model.clone(),
                    aggregate: agg.agg,
                    property: params
                        .expr
                        .as_ref()
                        .filter(|p| p.as_str() != "*")
                        .map(|id| norn_ir::PropertyId(id.clone())),
                },
                time,
            )
        }
        MetricType::Ratio => {
            if params.expr.is_some()
                || params.metric_aggregation_params.is_some()
                || !params.metrics.is_empty()
                || params.cumulative_type_params.is_some()
                || params.conversion_type_params.is_some()
            {
                return Err((codes::INVALID_MEASURE, "type_params"));
            }
            (
                BoundMeasure::Ratio {
                    numerator: params
                        .numerator
                        .clone()
                        .ok_or((codes::INVALID_MEASURE, "type_params/numerator"))?,
                    denominator: params
                        .denominator
                        .clone()
                        .ok_or((codes::INVALID_MEASURE, "type_params/denominator"))?,
                },
                norn.time_dimension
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
    Ok(BoundMetric {
        source_index: 0,
        name: definition.name.clone(),
        measure,
        additivity,
        time_dimension,
        default_filters: norn.default_filters.clone(),
        snapshot_groupings: params
            .metric_aggregation_params
            .as_ref()
            .and_then(|p| p.non_additive_dimension.as_ref())
            .map_or_else(Vec::new, |snapshot| {
                snapshot
                    .window_groupings
                    .iter()
                    .map(|name| dimension_path(name))
                    .collect()
            }),
        currency: norn.currency.clone(),
        owner: norn.owner.clone(),
    })
}
