//! The visible metric and question catalog response types.
use norn_ir::MetricDefinition;
use serde::Serialize;
/// One metric an ad-hoc question may name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornMetricSummary {
    /// The metric's name, as a question's `aggregate` names it.
    pub name: String,
    /// Its label.
    pub label: String,
    /// Plain-word display name for business views, when declared or derived.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(required = false, nullable = false)]
    pub display: Option<String>,
    /// `simple`, `ratio`, `cumulative`, `derived` or `conversion`.
    pub kind: String,
    /// The concept it aggregates, for a simple metric.
    #[schema(required = true, nullable = true)]
    pub object_type: Option<String>,
    /// The aggregated expression (a property), for a simple metric.
    #[schema(required = true, nullable = true)]
    pub expression: Option<String>,
    /// The time property its buckets use, for a simple metric.
    #[schema(required = true, nullable = true)]
    pub time_property: Option<String>,
    /// To-one links to the object holding [`Self::time_property`]; empty when local.
    pub time_links: Vec<String>,
    /// The numerator metric, for a ratio.
    #[schema(required = true, nullable = true)]
    pub numerator: Option<String>,
    /// The denominator metric, for a ratio.
    #[schema(required = true, nullable = true)]
    pub denominator: Option<String>,
    /// Unit-source properties a question over this metric must partition or fix (`eq`).
    pub unit_partition: Vec<String>,
    /// Declared additivity (`additive`, `semi_additive` with `over`/`aggregate`, or `non_additive`).
    #[schema(schema_with = metric_additivity_schema)]
    pub additivity: norn_ir::metric::MetricAdditivity,
}

/// One listed metric, named from its definition: the time is the definition's
/// own path (a property and the links to it), never the semantic model's
/// encoded field name.
#[must_use]
pub fn metric_summary(
    definition: &MetricDefinition,
    unit_partition: Vec<String>,
) -> NornMetricSummary {
    let aggregation = definition.type_params.metric_aggregation_params.as_ref();
    let time = definition.norn.time_dimension.as_ref();
    NornMetricSummary {
        name: definition.name.clone(),
        label: definition.label.clone(),
        display: definition.display.clone(),
        kind: serde_json::to_value(definition.metric_type)
            .ok()
            .and_then(|kind| kind.as_str().map(str::to_owned))
            .unwrap_or_default(),
        object_type: aggregation.map(|params| params.semantic_model.0.clone()),
        expression: definition.type_params.expr.clone(),
        time_property: aggregation.map(|params| {
            time.map_or_else(
                || params.agg_time_dimension.clone(),
                |path| path.property.0.clone(),
            )
        }),
        time_links: time.map_or_default(|path| {
            path.links
                .iter()
                .map(|link| link.as_str().to_owned())
                .collect()
        }),
        numerator: definition.type_params.numerator.clone(),
        denominator: definition.type_params.denominator.clone(),
        unit_partition,
        additivity: definition.norn.additivity.clone(),
    }
}

fn metric_additivity_schema() -> utoipa::openapi::Ref {
    utoipa::openapi::Ref::from_schema_name("NornIrMetricAdditivity")
}

/// The metrics ad-hoc questions may name, among those the caller may read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornMetricList {
    /// In name order.
    pub metrics: Vec<NornMetricSummary>,
}

/// One object type an ad-hoc question may range over, with every effective
/// property and its resolved type (`null` for a registry or unresolved type).
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CatalogObjectType {
    /// The object type's name: a question's `objectSet`.
    pub name: String,
    /// Its effective properties, in declaration order.
    pub properties: Vec<CatalogProperty>,
    /// Its one-hop links to object types the caller may read, so a client can
    /// say what a question cannot group by yet (a question groups across a link
    /// only by the linked time). A link to a type the caller may not read is
    /// left out.
    pub links: Vec<CatalogLink>,
}

/// One link of a listed object type, to a readable target.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CatalogLink {
    /// The link role, as a path's `links` names it.
    pub id: String,
    /// The object type it reaches.
    pub target: String,
}

/// One effective property: its id and its resolved type, as declared.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CatalogProperty {
    /// The property id: what a group-by or filter path names.
    pub id: String,
    /// The resolved type (kind, unit, scale, additivity), or `null`.
    #[serde(rename = "type")]
    #[schema(schema_with = property_type_schema)]
    pub property_type: Option<norn_ir::PropertyType>,
}

/// `GET /v1/questions:catalog`: what this caller may build an ad-hoc question
/// from, and what this cell's engine admits. Every metric and object type
/// listed is one the caller may read the population of: a ratio only
/// when both its operands are, a type only when it is a readable metric's
/// population. Nothing listed is a promise: `:evaluate` still admits.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct QuestionCatalog {
    /// The object types the listed metrics range over.
    pub object_types: Vec<CatalogObjectType>,
    /// The listed metrics, as declared, in name order.
    #[schema(schema_with = metrics_schema)]
    pub metrics: Vec<MetricDefinition>,
    /// Calendar grains a group-by may bucket a time property by; a group-by
    /// without a grain groups by the property's values.
    #[schema(value_type = Vec<String>)]
    pub grains: Vec<norn_ir::metric::TimeGrain>,
    /// Filter operators the engine admits.
    #[schema(value_type = Vec<String>)]
    pub operators: Vec<norn_ir::metric::FilterOperator>,
    /// Most group-bys one question may have.
    pub max_group_by: usize,
    /// Most buckets one answer may have (above it, 413).
    pub max_buckets: usize,
}

fn property_type_schema() -> utoipa::openapi::schema::Object {
    crate::objects::free_form(
        "The resolved type (kind, unit, scale, additivity), or null for a registry or unresolved type.",
        true,
    )
}

fn metrics_schema() -> utoipa::openapi::schema::Array {
    let mut array = utoipa::openapi::schema::Array::new(crate::objects::free_form(
        "A declared metric definition: MetricFlow fields with Norn policy under `x-norn`.",
        false,
    ));
    array.description = Some("The listed metrics, as declared, in name order.".to_owned());
    array
}
