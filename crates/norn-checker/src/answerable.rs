#![doc = " Deterministic pre-flight epistemic answerability and coverage grader"]
#![doc = " (`norn_check_answerable`)."]
#![doc = ""]
#![doc = " Grades requested object types, metrics, and dimensions against:"]
#![doc = " - the admitted [`EffectiveCatalog`],"]
#![doc = " - declared [`MetricDefinition`]s,"]
#![doc = " - LCWA closure modes bridged with an optional [`OwaClaimGraph`] (unresolved"]
#![doc = "   `Contradicts` edges automatically downgrade `Closed` slices to `Partial`),"]
#![doc = " - `PRIVACY-4` classification markings against `caller_clearance`, and"]
#![doc = " - `METRIC-UNIT-PARTITION-1` currency and dynamic-unit partitioning rules."]

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::metric::{
    DimensionPath, FilterOperator, MeasureAggregate, MetricAggregationParams, MetricDefinition,
    MetricType,
};
use norn_ir::v2::closure::{ClosureMode, LcwaPolicySpec, QueryClosurePolicy, UnknownReason};
use norn_ir::v2::owa::OwaClaimGraph;
use norn_ir::{LinkId, PropertyId, PropertyType, UnitRef};
use serde_json::{Value, json};

use crate::entity_instance::{
    EffectiveCatalog, EffectiveKind, EffectiveObjectType, EffectiveProperty,
};
use crate::lcwa::slice_closure_status_at;

#[doc = " Format tag of [`AnswerabilityReport::to_json_value`]."]
pub const ANSWERABLE_FORMAT: &str = "norn-checker/answerable@1";

const MAX_LINK_DEPTH: usize = 64;
const MAX_RATIO_DEPTH: usize = 64;
const MAX_METRIC_VISITS: usize = 4_096;
const MAX_UNIT_EXPR_DEPTH: usize = 16;
const MAX_UNIT_PARSE_DEPTH: usize = 64;

#[doc = " Pre-flight request asking whether a set of object types, metrics, and"]
#[doc = " grouping/filter dimensions can be answered truthfully."]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AnswerabilityRequest {
    #[doc = " Requested object type names (e.g. `commerce.SalesOrder`)."]
    pub object_types: Vec<String>,
    #[doc = " Requested metric identifiers from declared [`MetricDefinition`]s."]
    pub metrics: Vec<String>,
    #[doc = " Requested **grouping** dimensions (`property`, `link.property`, or"]
    #[doc = " `ObjectType.property`). Grouping by a currency or unit source satisfies"]
    #[doc = " `METRIC-UNIT-PARTITION-1`."]
    pub dimensions: Vec<String>,
    #[doc = " Dimensions pinned to a single exact value via equality (`Eq`). Like"]
    #[doc = " grouping dimensions, equality-pinned filters satisfy"]
    #[doc = " `METRIC-UNIT-PARTITION-1` and are checked for existence, privacy"]
    #[doc = " markings, and closure."]
    pub equality_filters: Vec<String>,
    #[doc = " Dimensions referenced by non-equality filters (e.g. `!=`, `IN`,"]
    #[doc = " ranges). Checked for existence, privacy markings, and closure, but do"]
    #[doc = " **not** satisfy `METRIC-UNIT-PARTITION-1` currency/unit partitioning."]
    pub filter_dimensions: Vec<String>,
    #[doc = " When `true`, open/partial/stale LCWA slices and unresolved OWA"]
    #[doc = " contradictions block answerability with [`AnswerabilityBlocker::EpistemicIncomplete`]."]
    pub require_closed_world: bool,
    #[doc = " Classification marking ids the caller is cleared to reveal."]
    pub caller_clearance: BTreeSet<String>,
}

#[doc = " Governed workspace context against which an [`AnswerabilityRequest`] is graded."]
#[derive(Debug, Clone)]
pub struct AnswerabilityContext<'a> {
    #[doc = " Admitted effective ontology catalog."]
    pub catalog: &'a EffectiveCatalog,
    #[doc = " Declared standalone metric definitions."]
    pub metrics: &'a [MetricDefinition],
    #[doc = " Local closed-world assumption policy for connectors, properties, and queries."]
    pub lcwa: &'a LcwaPolicySpec,
    #[doc = " Optional open-world claim graph; unresolved `Contradicts` edges lower"]
    #[doc = " `ClosureMode::Closed` to `ClosureMode::Partial`."]
    pub owa: Option<&'a OwaClaimGraph>,
    #[doc = " Optional evaluation timestamp (epoch milliseconds) used to verify"]
    #[doc = " connector watermark freshness against `max_lag_ms`."]
    pub now_ms: Option<u64>,
    #[doc = " Observed connector or slice watermarks (epoch milliseconds), looked up"]
    #[doc = " by `connector_id` first and falling back to `object_type`."]
    pub observed_watermarks_ms: BTreeMap<String, u64>,
}

#[doc = " Classification of one resolved item in an [`AnswerabilityReport`]."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ResolvedItemKind {
    #[doc = " An admitted object type in [`EffectiveCatalog`]."]
    ObjectType,
    #[doc = " A declared metric in `metrics`."]
    Metric,
    #[doc = " A resolved grouping or filter dimension."]
    Dimension,
}

impl ResolvedItemKind {
    #[doc = " Stable wire tag for this resolved item kind."]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ObjectType => "object_type",
            Self::Metric => "metric",
            Self::Dimension => "dimension",
        }
    }
}

#[doc = " One requested object type, metric, or dimension that resolved with zero blockers."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ResolvedItem {
    #[doc = " Kind of resolved concept."]
    pub kind: ResolvedItemKind,
    #[doc = " Requested name of the resolved concept."]
    pub name: String,
    #[doc = " Backing concrete object type."]
    pub object_type: String,
    #[doc = " Effective closure mode after applying LCWA policy and OWA contradictions."]
    pub effective_closure: ClosureMode,
}

#[doc = " A deterministic blocker preventing a truthful answer."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AnswerabilityBlocker {
    #[doc = " A requested object type is absent or unavailable in [`EffectiveCatalog`]."]
    MissingObjectType {
        #[doc = " Missing object type name."]
        object_type: String,
    },
    #[doc = " A requested metric is not declared in `metrics`."]
    MissingMetric {
        #[doc = " Missing metric name."]
        metric: String,
    },
    #[doc = " A requested dimension could not be resolved on the touched object types."]
    MissingDimension {
        #[doc = " Missing dimension specification."]
        dimension: String,
        #[doc = " Target object type when uniquely identified."]
        object_type: Option<String>,
    },
    #[doc = " An open/partial/stale LCWA slice or unresolved OWA contradiction prevents"]
    #[doc = " closed-world completeness."]
    EpistemicIncomplete {
        #[doc = " Affected object type."]
        object_type: String,
        #[doc = " Affected property, when scoped to a property or dimension."]
        property: Option<String>,
        #[doc = " Effective closure mode after OWA bridging."]
        effective_closure: ClosureMode,
        #[doc = " Underlying LCWA unknown reason."]
        reason: UnknownReason,
        #[doc = " Count of unresolved OWA `Contradicts` edges touching `object_type`."]
        unresolved_contradictions: u64,
    },
    #[doc = " `PRIVACY-4`: a requested concept, metric measure, or dimension reads a"]
    #[doc = " property carrying markings not present in `caller_clearance`."]
    PolicyMarkedField {
        #[doc = " Affected object type."]
        object_type: String,
        #[doc = " Affected property, or `None` for type-level markings."]
        property: Option<String>,
        #[doc = " Sorted marking ids missing from `caller_clearance`."]
        markings: Vec<String>,
    },
    #[doc = " `METRIC-UNIT-PARTITION-1`: an aggregated metric would mix currencies or"]
    #[doc = " units without partitioning, fixing, or converting them, or a ratio mixes"]
    #[doc = " incompatible operand units/currencies."]
    UnitConflict {
        #[doc = " Affected metric name."]
        metric: String,
        #[doc = " Backing object type."]
        object_type: String,
        #[doc = " Required currency/unit partition paths not present in the request."]
        required_partition_paths: Vec<String>,
        #[doc = " Human-readable explanation of the conflict."]
        detail: String,
    },
}

#[doc = " Deterministic pre-flight answerability and epistemic coverage grade."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnswerabilityReport {
    #[doc = " `true` iff zero blockers were emitted."]
    pub answerable: bool,
    #[doc = " Exact coverage score in basis points (`0..=10_000`)."]
    pub coverage_bps: u16,
    #[doc = " Requested items that resolved cleanly without blockers."]
    pub resolved: Vec<ResolvedItem>,
    #[doc = " Sorted, deduplicated blockers preventing a truthful answer."]
    pub blockers: Vec<AnswerabilityBlocker>,
}

impl AnswerabilityReport {
    #[doc = " Render the report in the stable `norn-checker/answerable@1` JSON shape."]
    #[must_use]
    pub fn to_json_value(&self) -> Value {
        let resolved: Vec<Value> = self
            .resolved
            .iter()
            .map(|item| {
                json!({
                    "kind": item.kind.as_str(),
                    "name": item.name,
                    "objectType": item.object_type,
                    "effectiveClosure": closure_mode_str(item.effective_closure),
                })
            })
            .collect();
        let blockers: Vec<Value> = self.blockers.iter().map(blocker_to_json).collect();
        json!({
            "format": ANSWERABLE_FORMAT,
            "answerable": self.answerable,
            "coverageBps": self.coverage_bps,
            "resolved": resolved,
            "blockers": blockers,
        })
    }
}

#[doc = " Grade `request` deterministically against `ctx`."]
#[must_use]
pub fn check_answerable(
    request: &AnswerabilityRequest,
    ctx: &AnswerabilityContext<'_>,
) -> AnswerabilityReport {
    let metric_index = collect_metrics(ctx.metrics);
    let req_objects: BTreeSet<&str> = request.object_types.iter().map(String::as_str).collect();
    let req_metrics: BTreeSet<&str> = request.metrics.iter().map(String::as_str).collect();
    let partition_dims: BTreeSet<&str> = request
        .dimensions
        .iter()
        .chain(&request.equality_filters)
        .map(String::as_str)
        .collect();
    let all_dims: BTreeSet<&str> = partition_dims
        .iter()
        .copied()
        .chain(request.filter_dimensions.iter().map(String::as_str))
        .collect();
    let total_requested = req_objects
        .len()
        .saturating_add(req_metrics.len())
        .saturating_add(all_dims.len());

    let mut resolved = Vec::new();
    let mut blockers = BTreeSet::new();
    let mut touched_types = BTreeSet::new();
    let mut walk_state = MetricWalkState::default();

    for &object_type in &req_objects {
        if matches!(ctx.catalog.object_type_named(object_type), Some(Ok(_))) {
            touched_types.insert(object_type.to_owned());
        }
    }
    for &metric_name in &req_metrics {
        if let Some(metric) = metric_index.get(metric_name) {
            for root in metric_root_object_types(metric, &metric_index, &mut walk_state) {
                if matches!(ctx.catalog.object_type_named(&root), Some(Ok(_))) {
                    touched_types.insert(root);
                }
            }
        }
    }

    for &object_type in &req_objects {
        if let Some(item) = grade_object_type(object_type, request, ctx, &mut blockers) {
            resolved.push(item);
        }
    }

    let env = MetricGradeEnv {
        metric_index: &metric_index,
        partition_dims: &partition_dims,
        request,
        ctx,
    };

    for &metric_name in &req_metrics {
        if let Some(item) = grade_metric(metric_name, &env, &mut walk_state, &mut blockers) {
            resolved.push(item);
        }
    }

    for &dimension in &all_dims {
        if let Some(item) = grade_dimension(dimension, &touched_types, request, ctx, &mut blockers)
        {
            resolved.push(item);
        }
    }

    resolved.sort();
    resolved.dedup();
    let blockers: Vec<AnswerabilityBlocker> = blockers.into_iter().collect();
    let answerable = blockers.is_empty();
    let coverage_bps = if total_requested == 0 {
        if answerable { 10_000 } else { 0 }
    } else {
        compute_coverage_bps(resolved.len(), total_requested)
    };

    AnswerabilityReport {
        answerable,
        coverage_bps,
        resolved,
        blockers,
    }
}

fn collect_metrics(metrics: &[MetricDefinition]) -> BTreeMap<String, MetricDefinition> {
    let mut index = BTreeMap::new();
    for definition in metrics {
        index
            .entry(definition.name.clone())
            .or_insert_with(|| definition.clone());
    }
    index
}

#[derive(Debug, Clone)]
struct CachedMetricResult {
    graded: Option<GradedMetric>,
    blockers: Vec<AnswerabilityBlocker>,
}

#[derive(Default)]
struct MetricWalkState {
    active_path: BTreeSet<String>,
    memo: BTreeMap<(String, bool), CachedMetricResult>,
    visits: usize,
    guard_hits: usize,
    root_active_path: BTreeSet<String>,
    root_memo: BTreeMap<String, BTreeSet<String>>,
    root_visits: usize,
    root_guard_hits: usize,
}

fn metric_root_object_types(
    metric: &MetricDefinition,
    index: &BTreeMap<String, MetricDefinition>,
    state: &mut MetricWalkState,
) -> BTreeSet<String> {
    if let Some(cached) = state.root_memo.get(&metric.name) {
        return cached.clone();
    }
    if state.root_visits >= MAX_METRIC_VISITS
        || state.root_active_path.len() >= MAX_RATIO_DEPTH
        || !state.root_active_path.insert(metric.name.clone())
    {
        state.root_guard_hits = state.root_guard_hits.saturating_add(1);
        return BTreeSet::new();
    }
    state.root_visits = state.root_visits.saturating_add(1);
    let guards_before = state.root_guard_hits;
    let mut roots = BTreeSet::new();
    match metric.metric_type {
        MetricType::Simple => {
            if let Some(agg) = &metric.type_params.metric_aggregation_params {
                roots.insert(agg.semantic_model.as_str().to_owned());
            }
        }
        MetricType::Ratio => {
            for operand in [
                metric.type_params.numerator.as_deref(),
                metric.type_params.denominator.as_deref(),
            ]
            .into_iter()
            .flatten()
            {
                if let Some(target) = index.get(operand) {
                    roots.extend(metric_root_object_types(target, index, state));
                }
            }
        }
        MetricType::Cumulative => {
            if let Some(params) = &metric.type_params.cumulative_type_params
                && let Some(target) = index.get(&params.metric)
            {
                roots.extend(metric_root_object_types(target, index, state));
            }
        }
        MetricType::Derived => {
            for input in &metric.type_params.metrics {
                if let Some(target) = index.get(&input.name) {
                    roots.extend(metric_root_object_types(target, index, state));
                }
            }
        }
        MetricType::Conversion => {
            if let Some(params) = &metric.type_params.conversion_type_params {
                for name in [&params.base_metric, &params.conversion_metric] {
                    if let Some(target) = index.get(name) {
                        roots.extend(metric_root_object_types(target, index, state));
                    }
                }
            }
        }
    }
    state.root_active_path.remove(&metric.name);
    if state.root_guard_hits == guards_before {
        state.root_memo.insert(metric.name.clone(), roots.clone());
    }
    roots
}

fn grade_object_type(
    object_type: &str,
    request: &AnswerabilityRequest,
    ctx: &AnswerabilityContext<'_>,
    blockers: &mut BTreeSet<AnswerabilityBlocker>,
) -> Option<ResolvedItem> {
    let Some(Ok(effective)) = ctx.catalog.object_type_named(object_type) else {
        blockers.insert(AnswerabilityBlocker::MissingObjectType {
            object_type: object_type.to_owned(),
        });
        return None;
    };

    let mut blocked = false;
    let type_markings = uncovered_markings(&effective.markings, &request.caller_clearance);
    if !type_markings.is_empty() {
        blockers.insert(AnswerabilityBlocker::PolicyMarkedField {
            object_type: object_type.to_owned(),
            property: None,
            markings: type_markings,
        });
        blocked = true;
    }

    let (effective_closure, open_reason) = slice_closure_status_at(
        ctx.lcwa,
        ctx.owa,
        object_type,
        ctx.now_ms,
        Some(&ctx.observed_watermarks_ms),
    );
    let contradictions = unresolved_contradiction_count(ctx.owa, object_type);
    if request.require_closed_world
        && (effective_closure != ClosureMode::Closed || open_reason.is_some())
    {
        blockers.insert(AnswerabilityBlocker::EpistemicIncomplete {
            object_type: object_type.to_owned(),
            property: None,
            effective_closure,
            reason: open_reason.unwrap_or(UnknownReason::IncompleteScope),
            unresolved_contradictions: contradictions,
        });
        blocked = true;
    }

    (!blocked).then(|| ResolvedItem {
        kind: ResolvedItemKind::ObjectType,
        name: object_type.to_owned(),
        object_type: object_type.to_owned(),
        effective_closure,
    })
}

struct MetricGradeEnv<'a> {
    metric_index: &'a BTreeMap<String, MetricDefinition>,
    partition_dims: &'a BTreeSet<&'a str>,
    request: &'a AnswerabilityRequest,
    ctx: &'a AnswerabilityContext<'a>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MetricUnitSignature {
    unit: Option<UnitRef>,
    per_unit: Option<UnitRef>,
    unit_source: Vec<String>,
    currency: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum MetricUnitExpr {
    Dimensionless,
    Count(String),
    Simple(Box<MetricUnitSignature>),
    Ratio { num: Box<Self>, den: Box<Self> },
    Unknown,
}

fn unit_expr_depth(expr: &MetricUnitExpr) -> usize {
    match expr {
        MetricUnitExpr::Dimensionless
        | MetricUnitExpr::Count(_)
        | MetricUnitExpr::Simple(_)
        | MetricUnitExpr::Unknown => 1,
        MetricUnitExpr::Ratio { num, den } => {
            1_usize.saturating_add(unit_expr_depth(num).max(unit_expr_depth(den)))
        }
    }
}

#[derive(Debug, Clone)]
struct GradedMetric {
    roots: BTreeSet<String>,
    effective_closure: ClosureMode,
    unit_expr: MetricUnitExpr,
}

#[derive(Debug, Clone)]
struct ResolvedPath<'a> {
    traversed_types: BTreeSet<String>,
    terminals: Vec<(String, &'a EffectiveProperty)>,
}

fn grade_metric(
    metric_name: &str,
    env: &MetricGradeEnv<'_>,
    state: &mut MetricWalkState,
    blockers: &mut BTreeSet<AnswerabilityBlocker>,
) -> Option<ResolvedItem> {
    let graded = grade_metric_inner(
        metric_name,
        env.request.require_closed_world,
        env,
        state,
        blockers,
    )?;
    let primary_object = graded.roots.iter().next().cloned()?;
    Some(ResolvedItem {
        kind: ResolvedItemKind::Metric,
        name: metric_name.to_owned(),
        object_type: primary_object,
        effective_closure: graded.effective_closure,
    })
}

fn grade_metric_inner(
    metric_name: &str,
    require_closed: bool,
    env: &MetricGradeEnv<'_>,
    state: &mut MetricWalkState,
    blockers: &mut BTreeSet<AnswerabilityBlocker>,
) -> Option<GradedMetric> {
    let effective_closed = require_closed
        || env.ctx.lcwa.query_policies.get(metric_name) == Some(&QueryClosurePolicy::Strict);
    let cache_key = (metric_name.to_owned(), effective_closed);
    if let Some(cached) = state.memo.get(&cache_key) {
        blockers.extend(cached.blockers.iter().cloned());
        return cached.graded.clone();
    }
    if state.visits >= MAX_METRIC_VISITS
        || state.active_path.len() >= MAX_RATIO_DEPTH
        || !state.active_path.insert(metric_name.to_owned())
    {
        state.guard_hits = state.guard_hits.saturating_add(1);
        blockers.insert(AnswerabilityBlocker::MissingMetric {
            metric: metric_name.to_owned(),
        });
        return None;
    }
    state.visits = state.visits.saturating_add(1);
    let guards_before = state.guard_hits;

    let mut local_blockers = BTreeSet::new();
    let result = grade_metric_dispatch(
        metric_name,
        effective_closed,
        env,
        state,
        &mut local_blockers,
    );
    state.active_path.remove(metric_name);

    if state.guard_hits == guards_before {
        let blocker_vec: Vec<AnswerabilityBlocker> = local_blockers.iter().cloned().collect();
        state.memo.insert(
            cache_key,
            CachedMetricResult {
                graded: result.clone(),
                blockers: blocker_vec,
            },
        );
    }
    blockers.extend(local_blockers);
    result
}

fn grade_metric_dispatch(
    metric_name: &str,
    effective_closed: bool,
    env: &MetricGradeEnv<'_>,
    state: &mut MetricWalkState,
    blockers: &mut BTreeSet<AnswerabilityBlocker>,
) -> Option<GradedMetric> {
    let Some(metric) = env.metric_index.get(metric_name) else {
        blockers.insert(AnswerabilityBlocker::MissingMetric {
            metric: metric_name.to_owned(),
        });
        return None;
    };

    match metric.metric_type {
        MetricType::Simple => grade_simple_metric(metric, effective_closed, env, blockers),
        MetricType::Ratio => grade_ratio_metric(metric, effective_closed, env, state, blockers),
        MetricType::Cumulative => {
            grade_cumulative_metric(metric, effective_closed, env, state, blockers)
        }
        MetricType::Derived => grade_derived_metric(metric, effective_closed, env, state, blockers),
        MetricType::Conversion => {
            grade_conversion_metric(metric, effective_closed, env, state, blockers)
        }
    }
}

fn grade_simple_metric(
    metric: &MetricDefinition,
    require_closed: bool,
    env: &MetricGradeEnv<'_>,
    blockers: &mut BTreeSet<AnswerabilityBlocker>,
) -> Option<GradedMetric> {
    let Some(agg) = &metric.type_params.metric_aggregation_params else {
        blockers.insert(AnswerabilityBlocker::MissingMetric {
            metric: metric.name.clone(),
        });
        return None;
    };
    let root = agg.semantic_model.as_str();
    let Some(Ok(effective_obj)) = env.ctx.catalog.object_type_named(root) else {
        blockers.insert(AnswerabilityBlocker::MissingObjectType {
            object_type: root.to_owned(),
        });
        return None;
    };

    let (mut effective_closure, mut blocked) = check_metric_root_gate(
        root,
        effective_obj,
        require_closed,
        env.request,
        env.ctx,
        blockers,
    );

    let (measure_prop, measure_blocked, measure_closure) = resolve_simple_measure_property(
        metric,
        agg.agg,
        root,
        effective_obj,
        require_closed,
        env,
        blockers,
    );
    blocked |= measure_blocked;
    effective_closure = weaker_closure(effective_closure, measure_closure);
    let measure_prop = match measure_prop {
        MeasureProperty::Missing => {
            blocked = true;
            None
        }
        MeasureProperty::None => None,
        MeasureProperty::Resolved(prop) => Some(prop),
    };

    let (paths_closure, paths_blocked) = check_simple_metric_paths(
        metric,
        agg,
        root,
        measure_prop,
        require_closed,
        env,
        blockers,
    );
    blocked |= paths_blocked;
    effective_closure = weaker_closure(effective_closure, paths_closure);

    if let Some(prop) = measure_prop
        && !matches!(
            agg.agg,
            MeasureAggregate::Count | MeasureAggregate::CountDistinct
        )
        && check_unit_and_currency_partition(
            metric,
            root,
            prop,
            env.partition_dims,
            env.ctx.catalog,
            blockers,
        )
    {
        blocked = true;
    }

    (!blocked).then(|| GradedMetric {
        roots: BTreeSet::from([root.to_owned()]),
        effective_closure,
        unit_expr: simple_unit_expr(metric, env.ctx.catalog),
    })
}

fn check_simple_metric_paths(
    metric: &MetricDefinition,
    agg: &MetricAggregationParams,
    root: &str,
    measure_prop: Option<&EffectiveProperty>,
    require_closed: bool,
    env: &MetricGradeEnv<'_>,
    blockers: &mut BTreeSet<AnswerabilityBlocker>,
) -> (ClosureMode, bool) {
    let mut closure = ClosureMode::Closed;
    let mut blocked = false;
    let mut check = |path: &DimensionPath| {
        let (path_closure, path_blocked) =
            check_required_metric_path(root, path, require_closed, env.request, env.ctx, blockers);
        closure = weaker_closure(closure, path_closure);
        blocked |= path_blocked;
    };

    let fallback_time = parse_dimension_path(&agg.agg_time_dimension);
    let time_path = metric
        .norn
        .time_dimension
        .as_ref()
        .unwrap_or(&fallback_time);
    check(time_path);

    for filter in &metric.norn.default_filters {
        check(&filter.path);
    }

    if let Some(snapshot) = &agg.non_additive_dimension {
        if !snapshot.name.trim().is_empty() {
            let snap_time = parse_dimension_path(&snapshot.name);
            check(&snap_time);
        }
        for grouping in &snapshot.window_groupings {
            let group_path = parse_dimension_path(grouping);
            check(&group_path);
        }
    }

    if let Some(prop) = measure_prop
        && let EffectiveKind::Base(PropertyType::Decimal {
            currency_source,
            unit_source,
            ..
        }) = &prop.kind
    {
        if let Some(curr_path) = currency_source {
            check(curr_path);
        }
        for unit_prop in unit_source {
            let unit_path = DimensionPath {
                links: Vec::new(),
                property: unit_prop.clone(),
            };
            check(&unit_path);
        }
    }

    if let Some(binding) = &metric.norn.currency {
        check(&binding.property);
        if let Some(conversion) = &binding.conversion {
            check(&conversion.rate);
        }
    }

    (closure, blocked)
}

fn check_required_metric_path(
    root: &str,
    path: &DimensionPath,
    require_closed: bool,
    request: &AnswerabilityRequest,
    ctx: &AnswerabilityContext<'_>,
    blockers: &mut BTreeSet<AnswerabilityBlocker>,
) -> (ClosureMode, bool) {
    let Some(resolved) = resolve_dimension_path(ctx.catalog, root, path) else {
        blockers.insert(AnswerabilityBlocker::MissingDimension {
            dimension: format_dimension_path(path),
            object_type: Some(root.to_owned()),
        });
        return (ClosureMode::Partial, true);
    };
    check_resolved_path(&resolved, require_closed, request, ctx, blockers)
}

fn check_metric_root_gate(
    root: &str,
    effective_obj: &EffectiveObjectType,
    require_closed: bool,
    request: &AnswerabilityRequest,
    ctx: &AnswerabilityContext<'_>,
    blockers: &mut BTreeSet<AnswerabilityBlocker>,
) -> (ClosureMode, bool) {
    let mut blocked = false;
    let (effective_closure, open_reason) = slice_closure_status_at(
        ctx.lcwa,
        ctx.owa,
        root,
        ctx.now_ms,
        Some(&ctx.observed_watermarks_ms),
    );
    let contradictions = unresolved_contradiction_count(ctx.owa, root);
    if require_closed && (effective_closure != ClosureMode::Closed || open_reason.is_some()) {
        blockers.insert(AnswerabilityBlocker::EpistemicIncomplete {
            object_type: root.to_owned(),
            property: None,
            effective_closure,
            reason: open_reason.unwrap_or(UnknownReason::IncompleteScope),
            unresolved_contradictions: contradictions,
        });
        blocked = true;
    }

    let type_markings = uncovered_markings(&effective_obj.markings, &request.caller_clearance);
    if !type_markings.is_empty() {
        blockers.insert(AnswerabilityBlocker::PolicyMarkedField {
            object_type: root.to_owned(),
            property: None,
            markings: type_markings,
        });
        blocked = true;
    }

    (effective_closure, blocked)
}

enum MeasureProperty<'a> {
    None,
    Resolved(&'a EffectiveProperty),
    Missing,
}

fn is_numeric_measure(property: &EffectiveProperty) -> bool {
    matches!(
        property.kind,
        EffectiveKind::Base(PropertyType::Integer { .. } | PropertyType::Decimal { .. })
    )
}

fn is_scalar_measure(property: &EffectiveProperty) -> bool {
    matches!(&property.kind, EffectiveKind::Registry(name) if name.as_str() == "iso4217.currency_code")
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

fn missing_measure_blocker(
    metric_name: &str,
    root: &str,
    agg: MeasureAggregate,
) -> Option<AnswerabilityBlocker> {
    let detail = match agg {
        MeasureAggregate::Count => return None,
        MeasureAggregate::CountDistinct => {
            "count_distinct metric requires an explicit scalar measure property"
        }
        MeasureAggregate::Sum
        | MeasureAggregate::Min
        | MeasureAggregate::Max
        | MeasureAggregate::Avg => {
            "numeric aggregate metric requires an explicit numeric measure property"
        }
    };
    Some(AnswerabilityBlocker::UnitConflict {
        metric: metric_name.to_owned(),
        object_type: root.to_owned(),
        required_partition_paths: Vec::new(),
        detail: detail.to_owned(),
    })
}

fn invalid_measure_kind_blocker(
    metric_name: &str,
    root: &str,
    prop_name: &str,
    prop: &EffectiveProperty,
    agg: MeasureAggregate,
) -> Option<AnswerabilityBlocker> {
    let detail = match agg {
        MeasureAggregate::Count | MeasureAggregate::CountDistinct if !is_scalar_measure(prop) => {
            format!(
                "count aggregate requires a scalar measure property, but `{prop_name}` is not scalar"
            )
        }
        MeasureAggregate::Sum
        | MeasureAggregate::Min
        | MeasureAggregate::Max
        | MeasureAggregate::Avg
            if !is_numeric_measure(prop) =>
        {
            format!(
                "numeric aggregate requires a numeric measure property, but `{prop_name}` is not numeric"
            )
        }
        MeasureAggregate::Count
        | MeasureAggregate::CountDistinct
        | MeasureAggregate::Sum
        | MeasureAggregate::Min
        | MeasureAggregate::Max
        | MeasureAggregate::Avg => return None,
    };
    Some(AnswerabilityBlocker::UnitConflict {
        metric: metric_name.to_owned(),
        object_type: root.to_owned(),
        required_partition_paths: Vec::new(),
        detail,
    })
}

fn resolve_simple_measure_property<'a>(
    metric: &MetricDefinition,
    agg: MeasureAggregate,
    root: &str,
    effective_obj: &'a EffectiveObjectType,
    require_closed: bool,
    env: &MetricGradeEnv<'_>,
    blockers: &mut BTreeSet<AnswerabilityBlocker>,
) -> (MeasureProperty<'a>, bool, ClosureMode) {
    let Some(prop_name) = metric
        .type_params
        .expr
        .as_deref()
        .filter(|expr| *expr != "*")
    else {
        return match missing_measure_blocker(&metric.name, root, agg) {
            Some(blocker) => {
                blockers.insert(blocker);
                (MeasureProperty::Missing, true, ClosureMode::Partial)
            }
            None => (MeasureProperty::None, false, ClosureMode::Closed),
        };
    };
    let Some(prop) = effective_obj.property(prop_name) else {
        blockers.insert(AnswerabilityBlocker::MissingDimension {
            dimension: prop_name.to_owned(),
            object_type: Some(root.to_owned()),
        });
        return (MeasureProperty::Missing, true, ClosureMode::Partial);
    };
    let mut blocked = check_property_privacy_and_closure(
        root,
        prop,
        require_closed,
        &env.request.caller_clearance,
        env.ctx.lcwa,
        blockers,
    );
    if let Some(blocker) = invalid_measure_kind_blocker(&metric.name, root, prop_name, prop, agg) {
        blockers.insert(blocker);
        blocked = true;
    }
    let prop_mode = property_closure_mode(env.ctx.lcwa, root, prop.id.as_str());
    (MeasureProperty::Resolved(prop), blocked, prop_mode)
}

fn simple_unit_expr(metric: &MetricDefinition, catalog: &EffectiveCatalog) -> MetricUnitExpr {
    let Some(agg) = metric.type_params.metric_aggregation_params.as_ref() else {
        return MetricUnitExpr::Unknown;
    };
    let root = agg.semantic_model.as_str();
    let Some(Ok(effective_obj)) = catalog.object_type_named(root) else {
        return MetricUnitExpr::Unknown;
    };
    if matches!(
        agg.agg,
        MeasureAggregate::Count | MeasureAggregate::CountDistinct
    ) {
        return MetricUnitExpr::Count(root.to_owned());
    }
    let Some(prop_name) = metric
        .type_params
        .expr
        .as_deref()
        .filter(|expr| *expr != "*")
    else {
        return MetricUnitExpr::Unknown;
    };
    let Some(prop) = effective_obj.property(prop_name) else {
        return MetricUnitExpr::Unknown;
    };
    let (unit, per_unit, unit_source, currency_source) =
        if let EffectiveKind::Base(PropertyType::Decimal {
            unit,
            per_unit,
            unit_source,
            currency_source,
            ..
        }) = &prop.kind
        {
            (
                unit.clone(),
                per_unit.clone(),
                unit_source
                    .iter()
                    .map(|id| id.as_str().to_owned())
                    .collect(),
                currency_source.as_ref(),
            )
        } else {
            (None, None, Vec::new(), None)
        };
    let currency = if let Some(target) = metric
        .norn
        .currency
        .as_ref()
        .and_then(|binding| binding.conversion.as_ref())
        .map(|conversion| conversion.target.clone())
    {
        Some(target)
    } else if let Some(path) = currency_source {
        let resolved = resolve_dimension_path(catalog, root, path);
        resolved
            .as_ref()
            .and_then(|res| singleton_currency_code(&res.terminals))
            .map(str::to_owned)
            .or_else(|| Some(format!("per:{}", format_dimension_path(path))))
    } else {
        None
    };
    if unit.is_none() && per_unit.is_none() && unit_source.is_empty() && currency.is_none() {
        return MetricUnitExpr::Dimensionless;
    }
    MetricUnitExpr::Simple(Box::new(MetricUnitSignature {
        unit,
        per_unit,
        unit_source,
        currency,
    }))
}

fn collect_fallback_roots(
    metric_name: &str,
    index: &BTreeMap<String, MetricDefinition>,
    state: &mut MetricWalkState,
) -> BTreeSet<String> {
    let Some(target) = index.get(metric_name) else {
        return BTreeSet::new();
    };
    metric_root_object_types(target, index, state)
}

fn check_composite_roots_and_own_paths(
    metric: &MetricDefinition,
    roots: &BTreeSet<String>,
    require_closed: bool,
    env: &MetricGradeEnv<'_>,
    blockers: &mut BTreeSet<AnswerabilityBlocker>,
) -> (ClosureMode, bool) {
    let mut closure = ClosureMode::Closed;
    let mut blocked = false;

    for root in roots {
        let Some(Ok(effective_obj)) = env.ctx.catalog.object_type_named(root) else {
            blockers.insert(AnswerabilityBlocker::MissingObjectType {
                object_type: root.clone(),
            });
            blocked = true;
            closure = weaker_closure(closure, ClosureMode::Partial);
            continue;
        };
        let (root_closure, root_blocked) = check_metric_root_gate(
            root,
            effective_obj,
            require_closed,
            env.request,
            env.ctx,
            blockers,
        );
        closure = weaker_closure(closure, root_closure);
        blocked |= root_blocked;
    }

    let mut own_paths: Vec<&DimensionPath> = Vec::new();
    if let Some(time_path) = &metric.norn.time_dimension {
        own_paths.push(time_path);
    }
    for filter in &metric.norn.default_filters {
        own_paths.push(&filter.path);
    }
    if let Some(binding) = &metric.norn.currency {
        own_paths.push(&binding.property);
        if let Some(conversion) = &binding.conversion {
            own_paths.push(&conversion.rate);
        }
    }

    for path in own_paths {
        let mut matched_any = false;
        for root in roots {
            if let Some(resolved) = resolve_dimension_path(env.ctx.catalog, root, path) {
                matched_any = true;
                let (path_closure, path_blocked) =
                    check_resolved_path(&resolved, require_closed, env.request, env.ctx, blockers);
                closure = weaker_closure(closure, path_closure);
                blocked |= path_blocked;
            }
        }
        if !matched_any {
            blockers.insert(AnswerabilityBlocker::MissingDimension {
                dimension: format_dimension_path(path),
                object_type: (roots.len() == 1)
                    .then(|| roots.iter().next().cloned())
                    .flatten(),
            });
            blocked = true;
        }
    }

    (closure, blocked)
}

fn grade_ratio_metric(
    metric: &MetricDefinition,
    require_closed: bool,
    env: &MetricGradeEnv<'_>,
    state: &mut MetricWalkState,
    blockers: &mut BTreeSet<AnswerabilityBlocker>,
) -> Option<GradedMetric> {
    let (Some(num_name), Some(den_name)) = (
        metric.type_params.numerator.as_deref(),
        metric.type_params.denominator.as_deref(),
    ) else {
        blockers.insert(AnswerabilityBlocker::MissingMetric {
            metric: metric.name.clone(),
        });
        return None;
    };

    let num_res = grade_metric_inner(num_name, require_closed, env, state, blockers);
    let den_res = grade_metric_inner(den_name, require_closed, env, state, blockers);

    let mut blocked = num_res.is_none() || den_res.is_none();
    let mut roots = BTreeSet::new();
    let mut effective_closure = ClosureMode::Closed;
    for (name, res) in [(num_name, &num_res), (den_name, &den_res)] {
        if let Some(graded) = res {
            roots.extend(graded.roots.iter().cloned());
            effective_closure = weaker_closure(effective_closure, graded.effective_closure);
        } else {
            roots.extend(collect_fallback_roots(name, env.metric_index, state));
        }
    }

    if !roots.is_empty() {
        let (own_closure, own_blocked) =
            check_composite_roots_and_own_paths(metric, &roots, require_closed, env, blockers);
        effective_closure = weaker_closure(effective_closure, own_closure);
        blocked |= own_blocked;
    }

    let unit_expr = num_res
        .as_ref()
        .zip(den_res.as_ref())
        .map_or(MetricUnitExpr::Unknown, |(num, den)| {
            combine_div_units(num.unit_expr.clone(), den.unit_expr.clone())
        });

    (!blocked && !roots.is_empty()).then_some(GradedMetric {
        roots,
        effective_closure,
        unit_expr,
    })
}

fn grade_cumulative_metric(
    metric: &MetricDefinition,
    require_closed: bool,
    env: &MetricGradeEnv<'_>,
    state: &mut MetricWalkState,
    blockers: &mut BTreeSet<AnswerabilityBlocker>,
) -> Option<GradedMetric> {
    let Some(params) = &metric.type_params.cumulative_type_params else {
        blockers.insert(AnswerabilityBlocker::MissingMetric {
            metric: metric.name.clone(),
        });
        return None;
    };

    let base_res = grade_metric_inner(&params.metric, require_closed, env, state, blockers);
    let mut blocked = base_res.is_none();
    let mut effective_closure = base_res
        .as_ref()
        .map_or(ClosureMode::Partial, |res| res.effective_closure);
    let roots = if let Some(res) = &base_res {
        res.roots.clone()
    } else {
        collect_fallback_roots(&params.metric, env.metric_index, state)
    };

    if !roots.is_empty() {
        let (own_closure, own_blocked) =
            check_composite_roots_and_own_paths(metric, &roots, require_closed, env, blockers);
        effective_closure = weaker_closure(effective_closure, own_closure);
        blocked |= own_blocked;
    }

    let unit_expr = base_res.map_or(MetricUnitExpr::Unknown, |res| res.unit_expr);
    (!blocked && !roots.is_empty()).then_some(GradedMetric {
        roots,
        effective_closure,
        unit_expr,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum UnitToken {
    Plus,
    Minus,
    Star,
    Slash,
    LParen,
    RParen,
    Number,
    Ident(String),
}

enum UnitEvalError {
    AdditiveConflict(&'static str),
    Unparseable,
}

fn tokenize_unit_expr(expr: &str) -> Option<Vec<UnitToken>> {
    let mut tokens = Vec::new();
    let mut chars = expr.chars().peekable();
    while let Some(&ch) = chars.peek() {
        match ch {
            c if c.is_whitespace() => {
                chars.next();
            }
            '+' => {
                chars.next();
                tokens.push(UnitToken::Plus);
            }
            '-' => {
                chars.next();
                tokens.push(UnitToken::Minus);
            }
            '*' => {
                chars.next();
                tokens.push(UnitToken::Star);
            }
            '/' => {
                chars.next();
                tokens.push(UnitToken::Slash);
            }
            '(' => {
                chars.next();
                tokens.push(UnitToken::LParen);
            }
            ')' => {
                chars.next();
                tokens.push(UnitToken::RParen);
            }
            '0'..='9' => {
                let mut saw_dot = false;
                while let Some(&digit) = chars.peek() {
                    if digit.is_ascii_digit() {
                        chars.next();
                    } else if digit == '.' && !saw_dot {
                        saw_dot = true;
                        chars.next();
                    } else {
                        break;
                    }
                }
                tokens.push(UnitToken::Number);
            }
            c if c.is_ascii_alphabetic() || c == '_' => {
                let mut ident = String::new();
                while let Some(&part) = chars.peek() {
                    if part.is_ascii_alphanumeric() || part == '_' || part == '.' {
                        ident.push(part);
                        chars.next();
                    } else {
                        break;
                    }
                }
                tokens.push(UnitToken::Ident(ident));
            }
            _ => return None,
        }
    }
    Some(tokens)
}

fn combine_additive_units(
    left: &MetricUnitExpr,
    right: &MetricUnitExpr,
) -> Result<MetricUnitExpr, UnitEvalError> {
    if matches!(left, MetricUnitExpr::Unknown) || matches!(right, MetricUnitExpr::Unknown) {
        return Err(UnitEvalError::AdditiveConflict(
            "derived additive expression contains an operand with an unknown unit or currency",
        ));
    }
    if left != right {
        return Err(UnitEvalError::AdditiveConflict(
            "derived additive expression mixes incompatible units or currencies",
        ));
    }
    Ok(left.clone())
}

fn combine_mul_units(left: MetricUnitExpr, right: MetricUnitExpr) -> MetricUnitExpr {
    if matches!(left, MetricUnitExpr::Unknown) || matches!(right, MetricUnitExpr::Unknown) {
        return MetricUnitExpr::Unknown;
    }
    match (left, right) {
        (MetricUnitExpr::Dimensionless, other) | (other, MetricUnitExpr::Dimensionless) => other,
        (MetricUnitExpr::Ratio { num, den }, other)
        | (other, MetricUnitExpr::Ratio { num, den })
            if *den == other =>
        {
            *num
        }
        (
            MetricUnitExpr::Count(_)
            | MetricUnitExpr::Simple(_)
            | MetricUnitExpr::Ratio { .. }
            | MetricUnitExpr::Unknown,
            MetricUnitExpr::Count(_)
            | MetricUnitExpr::Simple(_)
            | MetricUnitExpr::Ratio { .. }
            | MetricUnitExpr::Unknown,
        ) => MetricUnitExpr::Unknown,
    }
}

fn combine_div_units(left: MetricUnitExpr, right: MetricUnitExpr) -> MetricUnitExpr {
    if matches!(left, MetricUnitExpr::Unknown) || matches!(right, MetricUnitExpr::Unknown) {
        return MetricUnitExpr::Unknown;
    }
    if matches!(right, MetricUnitExpr::Dimensionless) {
        return left;
    }
    if left == right {
        return MetricUnitExpr::Dimensionless;
    }
    let depth = unit_expr_depth(&left).max(unit_expr_depth(&right));
    if depth >= MAX_UNIT_EXPR_DEPTH {
        return MetricUnitExpr::Unknown;
    }
    MetricUnitExpr::Ratio {
        num: Box::new(left),
        den: Box::new(right),
    }
}

struct UnitExprParser<'a> {
    tokens: &'a [UnitToken],
    env: &'a BTreeMap<String, MetricUnitExpr>,
}

impl<'a> UnitExprParser<'a> {
    fn peek(&self) -> Option<&'a UnitToken> {
        self.tokens.first()
    }

    fn next_token(&mut self) -> Option<&'a UnitToken> {
        let (head, tail) = self.tokens.split_first()?;
        self.tokens = tail;
        Some(head)
    }

    fn parse_add(&mut self, depth: usize) -> Result<MetricUnitExpr, UnitEvalError> {
        let mut left = self.parse_mul(depth)?;
        while matches!(self.peek(), Some(UnitToken::Plus | UnitToken::Minus)) {
            self.next_token();
            let right = self.parse_mul(depth)?;
            left = combine_additive_units(&left, &right)?;
        }
        Ok(left)
    }

    fn parse_mul(&mut self, depth: usize) -> Result<MetricUnitExpr, UnitEvalError> {
        let mut left = self.parse_unary(depth)?;
        loop {
            match self.peek() {
                Some(UnitToken::Star) => {
                    self.next_token();
                    let right = self.parse_unary(depth)?;
                    left = combine_mul_units(left, right);
                }
                Some(UnitToken::Slash) => {
                    self.next_token();
                    let right = self.parse_unary(depth)?;
                    left = combine_div_units(left, right);
                }
                Some(
                    UnitToken::Plus
                    | UnitToken::Minus
                    | UnitToken::LParen
                    | UnitToken::RParen
                    | UnitToken::Number
                    | UnitToken::Ident(_),
                )
                | None => break,
            }
        }
        Ok(left)
    }

    fn parse_unary(&mut self, depth: usize) -> Result<MetricUnitExpr, UnitEvalError> {
        if depth >= MAX_UNIT_PARSE_DEPTH {
            return Err(UnitEvalError::Unparseable);
        }
        if matches!(self.peek(), Some(UnitToken::Plus | UnitToken::Minus)) {
            self.next_token();
            return self.parse_unary(depth.saturating_add(1));
        }
        self.parse_primary(depth)
    }

    fn parse_primary(&mut self, depth: usize) -> Result<MetricUnitExpr, UnitEvalError> {
        match self.next_token() {
            Some(UnitToken::Number) => Ok(MetricUnitExpr::Dimensionless),
            Some(UnitToken::Ident(name)) => Ok(self
                .env
                .get(name)
                .map_or(MetricUnitExpr::Unknown, Clone::clone)),
            Some(UnitToken::LParen) => {
                if depth >= MAX_UNIT_PARSE_DEPTH {
                    return Err(UnitEvalError::Unparseable);
                }
                let inner = self.parse_add(depth.saturating_add(1))?;
                if !matches!(self.next_token(), Some(UnitToken::RParen)) {
                    return Err(UnitEvalError::Unparseable);
                }
                Ok(inner)
            }
            Some(
                UnitToken::Plus
                | UnitToken::Minus
                | UnitToken::Star
                | UnitToken::Slash
                | UnitToken::RParen,
            )
            | None => Err(UnitEvalError::Unparseable),
        }
    }
}

fn evaluate_derived_metric_units(
    metric: &MetricDefinition,
    roots: &BTreeSet<String>,
    operand_units: &BTreeMap<String, MetricUnitExpr>,
    operands_blocked: bool,
    blockers: &mut BTreeSet<AnswerabilityBlocker>,
) -> (MetricUnitExpr, bool) {
    if operands_blocked {
        return (MetricUnitExpr::Unknown, false);
    }
    let Some(expr) = metric.type_params.expr.as_deref() else {
        return (MetricUnitExpr::Unknown, false);
    };
    let evaluated = tokenize_unit_expr(expr).map_or(Err(UnitEvalError::Unparseable), |tokens| {
        let mut parser = UnitExprParser {
            tokens: &tokens,
            env: operand_units,
        };
        let unit = parser.parse_add(0)?;
        if parser.peek().is_some() {
            return Err(UnitEvalError::Unparseable);
        }
        Ok(unit)
    });
    match evaluated {
        Ok(unit) => (unit, false),
        Err(UnitEvalError::AdditiveConflict(detail)) => {
            if let Some(primary) = roots.iter().next().cloned() {
                blockers.insert(AnswerabilityBlocker::UnitConflict {
                    metric: metric.name.clone(),
                    object_type: primary,
                    required_partition_paths: Vec::new(),
                    detail: detail.to_owned(),
                });
            }
            (MetricUnitExpr::Unknown, true)
        }
        Err(UnitEvalError::Unparseable) => {
            if expr.contains('+') || expr.contains('-') {
                if let Some(primary) = roots.iter().next().cloned() {
                    blockers.insert(AnswerabilityBlocker::UnitConflict {
                        metric: metric.name.clone(),
                        object_type: primary,
                        required_partition_paths: Vec::new(),
                        detail: "derived additive expression could not be verified for unit compatibility"
                            .to_owned(),
                    });
                }
                (MetricUnitExpr::Unknown, true)
            } else {
                (MetricUnitExpr::Unknown, false)
            }
        }
    }
}

fn grade_derived_metric(
    metric: &MetricDefinition,
    require_closed: bool,
    env: &MetricGradeEnv<'_>,
    state: &mut MetricWalkState,
    blockers: &mut BTreeSet<AnswerabilityBlocker>,
) -> Option<GradedMetric> {
    if metric.type_params.metrics.is_empty() {
        blockers.insert(AnswerabilityBlocker::MissingMetric {
            metric: metric.name.clone(),
        });
        return None;
    }

    let mut operands_blocked = false;
    let mut roots = BTreeSet::new();
    let mut effective_closure = ClosureMode::Closed;
    let mut operand_units: BTreeMap<String, MetricUnitExpr> = BTreeMap::new();

    for input in &metric.type_params.metrics {
        if let Some(graded) = grade_metric_inner(&input.name, require_closed, env, state, blockers)
        {
            roots.extend(graded.roots);
            effective_closure = weaker_closure(effective_closure, graded.effective_closure);
            if let Some(alias) = &input.alias {
                operand_units.insert(alias.clone(), graded.unit_expr.clone());
            }
            operand_units.insert(input.name.clone(), graded.unit_expr);
        } else {
            operands_blocked = true;
            roots.extend(collect_fallback_roots(&input.name, env.metric_index, state));
        }
    }

    let mut blocked = operands_blocked;
    if !roots.is_empty() {
        let (own_closure, own_blocked) =
            check_composite_roots_and_own_paths(metric, &roots, require_closed, env, blockers);
        effective_closure = weaker_closure(effective_closure, own_closure);
        blocked |= own_blocked;
    }

    let (unit_expr, unit_blocked) =
        evaluate_derived_metric_units(metric, &roots, &operand_units, operands_blocked, blockers);
    blocked |= unit_blocked;

    (!blocked && !roots.is_empty()).then_some(GradedMetric {
        roots,
        effective_closure,
        unit_expr,
    })
}

fn grade_conversion_metric(
    metric: &MetricDefinition,
    require_closed: bool,
    env: &MetricGradeEnv<'_>,
    state: &mut MetricWalkState,
    blockers: &mut BTreeSet<AnswerabilityBlocker>,
) -> Option<GradedMetric> {
    let Some(params) = &metric.type_params.conversion_type_params else {
        blockers.insert(AnswerabilityBlocker::MissingMetric {
            metric: metric.name.clone(),
        });
        return None;
    };

    let base_res = grade_metric_inner(&params.base_metric, require_closed, env, state, blockers);
    let conv_res = grade_metric_inner(
        &params.conversion_metric,
        require_closed,
        env,
        state,
        blockers,
    );

    let mut blocked = base_res.is_none() || conv_res.is_none();
    let mut roots = BTreeSet::new();
    let mut effective_closure = ClosureMode::Closed;
    for (name, res) in [
        (params.base_metric.as_str(), &base_res),
        (params.conversion_metric.as_str(), &conv_res),
    ] {
        if let Some(graded) = res {
            roots.extend(graded.roots.iter().cloned());
            effective_closure = weaker_closure(effective_closure, graded.effective_closure);
        } else {
            roots.extend(collect_fallback_roots(name, env.metric_index, state));
        }
    }

    if !roots.is_empty() {
        let (own_closure, own_blocked) =
            check_composite_roots_and_own_paths(metric, &roots, require_closed, env, blockers);
        effective_closure = weaker_closure(effective_closure, own_closure);
        blocked |= own_blocked;

        let (entity_closure, entity_blocked) =
            check_conversion_entity(&params.entity, &roots, require_closed, env, blockers);
        effective_closure = weaker_closure(effective_closure, entity_closure);
        blocked |= entity_blocked;
    }

    (!blocked && !roots.is_empty()).then_some(GradedMetric {
        roots,
        effective_closure,
        unit_expr: MetricUnitExpr::Dimensionless,
    })
}

fn check_conversion_entity(
    entity: &str,
    roots: &BTreeSet<String>,
    require_closed: bool,
    env: &MetricGradeEnv<'_>,
    blockers: &mut BTreeSet<AnswerabilityBlocker>,
) -> (ClosureMode, bool) {
    if entity.trim().is_empty() {
        blockers.insert(AnswerabilityBlocker::MissingDimension {
            dimension: entity.to_owned(),
            object_type: roots.iter().next().cloned(),
        });
        return (ClosureMode::Partial, true);
    }
    let entity_path = parse_dimension_path(entity);
    let mut closure = ClosureMode::Closed;
    let mut blocked = false;
    for root in roots {
        if let Some(resolved) = resolve_dimension_path(env.ctx.catalog, root, &entity_path) {
            let (path_closure, path_blocked) =
                check_resolved_path(&resolved, require_closed, env.request, env.ctx, blockers);
            closure = weaker_closure(closure, path_closure);
            blocked |= path_blocked;
            continue;
        }
        if let Some(targets) = resolve_direct_link_targets(env.ctx.catalog, root, entity) {
            for target in targets {
                let Some(Ok(effective_obj)) = env.ctx.catalog.object_type_named(&target) else {
                    blockers.insert(AnswerabilityBlocker::MissingObjectType {
                        object_type: target,
                    });
                    blocked = true;
                    closure = weaker_closure(closure, ClosureMode::Partial);
                    continue;
                };
                let (target_closure, target_blocked) = check_metric_root_gate(
                    &target,
                    effective_obj,
                    require_closed,
                    env.request,
                    env.ctx,
                    blockers,
                );
                closure = weaker_closure(closure, target_closure);
                blocked |= target_blocked;
            }
            continue;
        }
        blockers.insert(AnswerabilityBlocker::MissingDimension {
            dimension: entity.to_owned(),
            object_type: Some(root.clone()),
        });
        blocked = true;
    }
    (closure, blocked)
}

fn resolve_direct_link_targets(
    catalog: &EffectiveCatalog,
    root: &str,
    role_name: &str,
) -> Option<BTreeSet<String>> {
    let role = LinkId(role_name.to_owned());
    let mut targets = BTreeSet::new();
    let mut found = false;
    if let Some(links) = catalog.links_for_object_type(root) {
        for link in links.iter().filter(|link| link.id == role) {
            found = true;
            targets.extend(catalog.target_types(link.target.as_str())?);
        }
    }
    if !found {
        for candidate in catalog.object_type_names() {
            for link in catalog
                .links_for_object_type(candidate)
                .into_iter()
                .flatten()
            {
                if link.inverse.as_ref() == Some(&role)
                    && catalog
                        .target_types(link.target.as_str())
                        .is_some_and(|set| set.contains(root))
                {
                    found = true;
                    targets.insert(candidate.to_owned());
                }
            }
        }
    }
    (found && !targets.is_empty()).then_some(targets)
}

fn check_unit_and_currency_partition(
    metric: &MetricDefinition,
    root: &str,
    property: &EffectiveProperty,
    partition_dims: &BTreeSet<&str>,
    catalog: &EffectiveCatalog,
    blockers: &mut BTreeSet<AnswerabilityBlocker>,
) -> bool {
    let EffectiveKind::Base(PropertyType::Decimal {
        currency_source,
        unit_source,
        ..
    }) = &property.kind
    else {
        return false;
    };

    let mut conflict = false;
    if let Some(curr_path) = currency_source {
        let converted = metric
            .norn
            .currency
            .as_ref()
            .and_then(|binding| binding.conversion.as_ref())
            .is_some();
        let singleton = resolve_dimension_path(catalog, root, curr_path)
            .as_ref()
            .and_then(|res| singleton_currency_code(&res.terminals))
            .is_some();
        let fixed_by_filter = metric.norn.default_filters.iter().any(|filter| {
            matches!(filter.operator, FilterOperator::Eq) && &filter.path == curr_path
        });
        let partitioned_by_dim = partition_dims
            .iter()
            .any(|dim| dimension_matches_path(dim, root, curr_path));

        if !converted && !singleton && !fixed_by_filter && !partitioned_by_dim {
            blockers.insert(AnswerabilityBlocker::UnitConflict {
                metric: metric.name.clone(),
                object_type: root.to_owned(),
                required_partition_paths: vec![format_dimension_path(curr_path)],
                detail: "monetary metric requires grouping by, fixing, or converting its currency source".to_owned(),
            });
            conflict = true;
        }
    }

    if !unit_source.is_empty() {
        let missing_units: Vec<String> = unit_source
            .iter()
            .filter_map(|prop_id| {
                let path = DimensionPath {
                    links: Vec::new(),
                    property: prop_id.clone(),
                };
                let fixed_by_filter = metric.norn.default_filters.iter().any(|filter| {
                    matches!(filter.operator, FilterOperator::Eq) && filter.path == path
                });
                let partitioned_by_dim = partition_dims
                    .iter()
                    .any(|dim| dimension_matches_path(dim, root, &path));
                (!fixed_by_filter && !partitioned_by_dim).then(|| prop_id.as_str().to_owned())
            })
            .collect();
        if !missing_units.is_empty() {
            blockers.insert(AnswerabilityBlocker::UnitConflict {
                metric: metric.name.clone(),
                object_type: root.to_owned(),
                required_partition_paths: missing_units,
                detail: "quantity metric requires grouping by or fixing its unit source properties"
                    .to_owned(),
            });
            conflict = true;
        }
    }

    conflict
}

fn grade_dimension(
    dimension: &str,
    touched_types: &BTreeSet<String>,
    request: &AnswerabilityRequest,
    ctx: &AnswerabilityContext<'_>,
    blockers: &mut BTreeSet<AnswerabilityBlocker>,
) -> Option<ResolvedItem> {
    let resolved_paths = resolve_requested_dimension(dimension, touched_types, ctx.catalog);
    if resolved_paths.is_empty() {
        let single_target = dimension
            .rsplit_once('.')
            .and_then(|(prefix, _)| {
                (ctx.catalog.object_type_named(prefix).is_some() || touched_types.contains(prefix))
                    .then(|| prefix.to_owned())
            })
            .or_else(|| {
                (touched_types.len() == 1)
                    .then(|| touched_types.iter().next().cloned())
                    .flatten()
            });
        blockers.insert(AnswerabilityBlocker::MissingDimension {
            dimension: dimension.to_owned(),
            object_type: single_target,
        });
        return None;
    }

    let mut blocked = false;
    let mut effective_closure = ClosureMode::Closed;
    let mut primary_object = String::new();

    for resolved in &resolved_paths {
        if primary_object.is_empty()
            && let Some((target_type, _)) = resolved.terminals.first()
        {
            primary_object.clone_from(target_type);
        }
        let (path_closure, path_blocked) = check_resolved_path(
            resolved,
            request.require_closed_world,
            request,
            ctx,
            blockers,
        );
        effective_closure = weaker_closure(effective_closure, path_closure);
        blocked |= path_blocked;
    }

    (!blocked).then(|| ResolvedItem {
        kind: ResolvedItemKind::Dimension,
        name: dimension.to_owned(),
        object_type: primary_object,
        effective_closure,
    })
}

fn check_resolved_path(
    resolved: &ResolvedPath<'_>,
    require_closed: bool,
    request: &AnswerabilityRequest,
    ctx: &AnswerabilityContext<'_>,
    blockers: &mut BTreeSet<AnswerabilityBlocker>,
) -> (ClosureMode, bool) {
    let mut effective_closure = ClosureMode::Closed;
    let mut blocked = false;

    for obj_type in &resolved.traversed_types {
        let Some(Ok(effective_obj)) = ctx.catalog.object_type_named(obj_type) else {
            blockers.insert(AnswerabilityBlocker::MissingObjectType {
                object_type: obj_type.clone(),
            });
            blocked = true;
            effective_closure = weaker_closure(effective_closure, ClosureMode::Partial);
            continue;
        };
        let (slice_mode, slice_blocked) = check_metric_root_gate(
            obj_type,
            effective_obj,
            require_closed,
            request,
            ctx,
            blockers,
        );
        effective_closure = weaker_closure(effective_closure, slice_mode);
        blocked |= slice_blocked;
    }

    for (target_type, prop) in &resolved.terminals {
        if check_property_privacy_and_closure(
            target_type,
            prop,
            require_closed,
            &request.caller_clearance,
            ctx.lcwa,
            blockers,
        ) {
            blocked = true;
        }
        let prop_mode = property_closure_mode(ctx.lcwa, target_type, prop.id.as_str());
        effective_closure = weaker_closure(effective_closure, prop_mode);
    }

    (effective_closure, blocked)
}

fn resolve_requested_dimension<'a>(
    dimension: &str,
    touched_types: &BTreeSet<String>,
    catalog: &'a EffectiveCatalog,
) -> Vec<ResolvedPath<'a>> {
    if let Some((prefix, prop_name)) = dimension.rsplit_once('.')
        && let Some(Ok(obj)) = catalog.object_type_named(prefix)
        && let Some(prop) = obj.property(prop_name)
    {
        return vec![ResolvedPath {
            traversed_types: BTreeSet::from([prefix.to_owned()]),
            terminals: vec![(prefix.to_owned(), prop)],
        }];
    }

    let mut matches = Vec::new();
    if !dimension.contains('.') {
        for obj_name in touched_types {
            if let Some(Ok(obj)) = catalog.object_type_named(obj_name)
                && let Some(prop) = obj.property(dimension)
            {
                matches.push(ResolvedPath {
                    traversed_types: BTreeSet::from([obj_name.clone()]),
                    terminals: vec![(obj_name.clone(), prop)],
                });
            }
        }
        return matches;
    }

    let path = parse_dimension_path(dimension);
    for obj_name in touched_types {
        if let Some(resolved) = resolve_dimension_path(catalog, obj_name, &path) {
            matches.push(resolved);
        }
    }
    matches
}

fn parse_dimension_path(raw: &str) -> DimensionPath {
    let parts: Vec<&str> = raw.split('.').collect();
    if let Some((&terminal, link_parts)) = parts.split_last() {
        DimensionPath {
            links: link_parts
                .iter()
                .map(|role| LinkId((*role).to_owned()))
                .collect(),
            property: PropertyId(terminal.to_owned()),
        }
    } else {
        DimensionPath {
            links: Vec::new(),
            property: PropertyId(raw.to_owned()),
        }
    }
}

fn resolve_dimension_path<'a>(
    catalog: &'a EffectiveCatalog,
    root: &str,
    path: &DimensionPath,
) -> Option<ResolvedPath<'a>> {
    if path.links.len() > MAX_LINK_DEPTH {
        return None;
    }
    let mut current = BTreeSet::from([root.to_owned()]);
    let mut traversed_types = BTreeSet::from([root.to_owned()]);
    for role in &path.links {
        let mut next = BTreeSet::new();
        for source in &current {
            let mut found = false;
            if let Some(links) = catalog.links_for_object_type(source) {
                for link in links.iter().filter(|link| &link.id == role) {
                    found = true;
                    let targets = catalog.target_types(link.target.as_str())?;
                    next.extend(targets);
                }
            }
            if !found {
                for candidate in catalog.object_type_names() {
                    for link in catalog
                        .links_for_object_type(candidate)
                        .into_iter()
                        .flatten()
                    {
                        if link.inverse.as_ref() == Some(role)
                            && catalog
                                .target_types(link.target.as_str())
                                .is_some_and(|targets| targets.contains(source))
                        {
                            found = true;
                            next.insert(candidate.to_owned());
                        }
                    }
                }
            }
            if !found {
                return None;
            }
        }
        if next.is_empty() {
            return None;
        }
        traversed_types.extend(next.iter().cloned());
        current = next;
    }
    let mut terminals = Vec::new();
    for type_name in &current {
        let obj: &EffectiveObjectType = catalog.object_type_named(type_name)?.ok()?;
        terminals.push((type_name.clone(), obj.property(path.property.as_str())?));
    }
    Some(ResolvedPath {
        traversed_types,
        terminals,
    })
}

fn check_property_privacy_and_closure(
    object_type: &str,
    property: &EffectiveProperty,
    require_closed: bool,
    caller_clearance: &BTreeSet<String>,
    lcwa: &LcwaPolicySpec,
    blockers: &mut BTreeSet<AnswerabilityBlocker>,
) -> bool {
    let mut blocked = false;
    let missing_markings = property_uncovered_markings(property, caller_clearance);
    if !missing_markings.is_empty() {
        blockers.insert(AnswerabilityBlocker::PolicyMarkedField {
            object_type: object_type.to_owned(),
            property: Some(property.id.as_str().to_owned()),
            markings: missing_markings,
        });
        blocked = true;
    }
    let prop_mode = property_closure_mode(lcwa, object_type, property.id.as_str());
    if require_closed && matches!(prop_mode, ClosureMode::Open | ClosureMode::Partial) {
        blockers.insert(AnswerabilityBlocker::EpistemicIncomplete {
            object_type: object_type.to_owned(),
            property: Some(property.id.as_str().to_owned()),
            effective_closure: prop_mode,
            reason: UnknownReason::OpenProperty,
            unresolved_contradictions: 0,
        });
        blocked = true;
    }
    blocked
}

fn property_closure_mode(lcwa: &LcwaPolicySpec, object_type: &str, property: &str) -> ClosureMode {
    let mut mode = ClosureMode::Closed;
    for entry in &lcwa.properties {
        if entry.object_type == object_type && entry.property == property {
            mode = weaker_closure(mode, entry.mode);
        }
    }
    mode
}

fn weaker_closure(left: ClosureMode, right: ClosureMode) -> ClosureMode {
    match (left, right) {
        (ClosureMode::Open, _) | (_, ClosureMode::Open) => ClosureMode::Open,
        (ClosureMode::Partial, _) | (_, ClosureMode::Partial) => ClosureMode::Partial,
        (ClosureMode::Closed, ClosureMode::Closed) => ClosureMode::Closed,
    }
}

fn uncovered_markings(
    markings: &[norn_ir::MarkingId],
    clearance: &BTreeSet<String>,
) -> Vec<String> {
    let missing: BTreeSet<String> = markings
        .iter()
        .map(norn_ir::MarkingId::as_str)
        .filter(|marking| !clearance.contains(*marking))
        .map(str::to_owned)
        .collect();
    missing.into_iter().collect()
}

fn property_uncovered_markings(
    property: &EffectiveProperty,
    clearance: &BTreeSet<String>,
) -> Vec<String> {
    let markings: BTreeSet<String> = crate::path_markings(std::iter::once(property))
        .unwrap_or_else(|_| {
            property
                .markings
                .iter()
                .map(|marking| marking.as_str().to_owned())
                .collect()
        });
    markings
        .into_iter()
        .filter(|marking| !clearance.contains(marking))
        .collect()
}

fn singleton_currency_code<'a>(properties: &[(String, &'a EffectiveProperty)]) -> Option<&'a str> {
    let mut code: Option<&'a str> = None;
    for (_, property) in properties {
        if property.nullable {
            return None;
        }
        let EffectiveKind::Base(PropertyType::Enum { values }) = &property.kind else {
            return None;
        };
        let [only] = values.as_slice() else {
            return None;
        };
        match code {
            Some(prev) if prev != only.value.as_str() => return None,
            Some(_) => {}
            None => code = Some(only.value.as_str()),
        }
    }
    code
}

fn format_dimension_path(path: &DimensionPath) -> String {
    if path.links.is_empty() {
        path.property.as_str().to_owned()
    } else {
        let links: Vec<&str> = path.links.iter().map(LinkId::as_str).collect();
        format!("{}.{}", links.join("."), path.property.as_str())
    }
}

fn dimension_matches_path(dim: &str, root: &str, path: &DimensionPath) -> bool {
    let rendered = format_dimension_path(path);
    dim == rendered || dim == format!("{root}.{rendered}")
}

fn unresolved_contradiction_count(owa: Option<&OwaClaimGraph>, object_type: &str) -> u64 {
    owa.map_or(0, |graph| {
        u64::try_from(
            graph
                .unresolved_contradictions_for_subject_type(object_type)
                .len(),
        )
        .unwrap_or(u64::MAX)
    })
}

fn compute_coverage_bps(resolved: usize, total: usize) -> u16 {
    if total == 0 {
        return 10_000;
    }
    let resolved_u64 = u64::try_from(resolved.min(total)).unwrap_or(0);
    let total_u64 = u64::try_from(total).unwrap_or(1);
    let bps = resolved_u64
        .saturating_mul(10_000)
        .checked_div(total_u64)
        .unwrap_or(0);
    u16::try_from(bps.min(10_000)).unwrap_or(10_000)
}

const fn closure_mode_str(mode: ClosureMode) -> &'static str {
    match mode {
        ClosureMode::Closed => "closed",
        ClosureMode::Partial => "partial",
        ClosureMode::Open => "open",
    }
}

const fn unknown_reason_str(reason: UnknownReason) -> &'static str {
    match reason {
        UnknownReason::IncompleteScope => "incomplete_scope",
        UnknownReason::StaleWatermark => "stale_watermark",
        UnknownReason::OpenProperty => "open_property",
        UnknownReason::RedactedSlice => "redacted_slice",
    }
}

fn blocker_to_json(blocker: &AnswerabilityBlocker) -> Value {
    match blocker {
        AnswerabilityBlocker::MissingObjectType { object_type } => json!({
            "kind": "missing_object_type",
            "objectType": object_type,
        }),
        AnswerabilityBlocker::MissingMetric { metric } => json!({
            "kind": "missing_metric",
            "metric": metric,
        }),
        AnswerabilityBlocker::MissingDimension {
            dimension,
            object_type,
        } => json!({
            "kind": "missing_dimension",
            "dimension": dimension,
            "objectType": object_type,
        }),
        AnswerabilityBlocker::EpistemicIncomplete {
            object_type,
            property,
            effective_closure,
            reason,
            unresolved_contradictions,
        } => json!({
            "kind": "epistemic_incomplete",
            "objectType": object_type,
            "property": property,
            "effectiveClosure": closure_mode_str(*effective_closure),
            "reason": unknown_reason_str(*reason),
            "unresolvedContradictions": unresolved_contradictions,
        }),
        AnswerabilityBlocker::PolicyMarkedField {
            object_type,
            property,
            markings,
        } => json!({
            "kind": "policy_marked_field",
            "objectType": object_type,
            "property": property,
            "markings": markings,
        }),
        AnswerabilityBlocker::UnitConflict {
            metric,
            object_type,
            required_partition_paths,
            detail,
        } => json!({
            "kind": "unit_conflict",
            "metric": metric,
            "objectType": object_type,
            "requiredPartitionPaths": required_partition_paths,
            "detail": detail,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity_scopes::ScopedView;
    use norn_ir::v2::closure::{CompletenessEnvelope, ConnectorCoverage};
    use norn_ir::v2::owa::{OwaClaim, OwaEdge, OwaEdgeKind};
    use norn_ir::{
        ArtifactEnvelope, PropertyTypeName, RuntimeValue, SourceRecordRef, UtcTimestamp,
    };

    fn sample_catalog() -> EffectiveCatalog {
        let markings_artifact = json!({
            "irVersion": "0.1", "artifactId": "commerce.markings.v2", "kind": "entity",
            "namespace": "commerce", "name": "commerce.markings", "version": "0.1.0",
            "lifecycle": "draft", "scope": {}, "dependencies": [],
            "provenance": { "source": "authoring_sdk" },
            "payload": {
                "entityVersion": "2.0",
                "markings": [{
                    "id": "pii.contact", "label": "Contact PII", "severity": "high",
                    "category": "pii", "mask": { "kind": "redacted" }
                }]
            }
        });
        let order_artifact = json!({
            "irVersion": "0.1", "artifactId": "commerce.Order.entity.v2", "kind": "entity",
            "namespace": "commerce", "name": "commerce.Order", "version": "0.1.0",
            "lifecycle": "draft", "scope": {}, "dependencies": [],
            "provenance": { "source": "authoring_sdk" },
            "payload": {
                "entityVersion": "2.0",
                "objectType": {
                    "name": "commerce.Order",
                    "properties": [
                        { "id": "order_id", "type": { "kind": "text" } },
                        { "id": "region", "type": { "kind": "text" } },
                        { "id": "customer_email", "type": { "kind": "text" }, "markings": ["pii.contact"] },
                        { "id": "order_date", "type": { "kind": "timestamp", "timezone": "utc" } },
                        { "id": "currency", "type": { "kind": "ref", "name": "iso4217.currency_code" } },
                        { "id": "unit_code", "type": { "kind": "text" } },
                        {
                            "id": "net_amount",
                            "type": { "kind": "decimal", "scale": 2, "additivity": { "kind": "additive" }, "currencySource": { "property": "currency" } }
                        },
                        {
                            "id": "quantity",
                            "type": { "kind": "decimal", "scale": 3, "additivity": { "kind": "additive" }, "unitSource": ["unit_code"] }
                        },
                        {
                            "id": "weight_kg",
                            "type": { "kind": "decimal", "scale": 3, "unit": { "system": "ucum", "code": "kg" }, "additivity": { "kind": "additive" } }
                        }
                    ]
                }
            }
        });
        let artifacts: Vec<ArtifactEnvelope> =
            serde_json::from_value(json!([markings_artifact, order_artifact]))
                .expect("sample ontology artifacts");
        ScopedView::uniform(
            &artifacts,
            &BTreeSet::from([PropertyTypeName("iso4217.currency_code".to_owned())]),
        )
        .into_catalog()
    }

    fn metric_def(name: &str, expr: &str) -> MetricDefinition {
        serde_json::from_value(json!({
            "name": name,
            "label": name,
            "type": "simple",
            "type_params": {
                "expr": expr,
                "metric_aggregation_params": {
                    "semantic_model": "commerce.Order",
                    "agg": "sum",
                    "agg_time_dimension": "order_date"
                }
            },
            "x-norn": {
                "irVersion": "0.1",
                "additivity": { "kind": "additive" },
                "timeDimension": { "property": "order_date" },
                "owner": "analytics",
                "certified": true
            }
        }))
        .expect("metric definition")
    }

    fn closed_lcwa() -> LcwaPolicySpec {
        LcwaPolicySpec {
            connectors: vec![ConnectorCoverage {
                connector_id: "erp".to_owned(),
                object_type: "commerce.Order".to_owned(),
                mode: ClosureMode::Closed,
                envelope: Some(CompletenessEnvelope {
                    filter_expr: None,
                    max_lag_ms: 5_000,
                }),
            }],
            ..LcwaPolicySpec::default()
        }
    }

    fn contradiction_graph() -> OwaClaimGraph {
        OwaClaimGraph {
            claims: vec![
                OwaClaim {
                    claim_id: "c1".to_owned(),
                    subject_type: "commerce.Order".to_owned(),
                    subject_id: "ORD-1".to_owned(),
                    predicate: "region".to_owned(),
                    value: RuntimeValue::String("EU".to_owned()),
                    occurred_on: UtcTimestamp("2026-10-01T08:00:00Z".to_owned()),
                    recorded_at: UtcTimestamp("2026-10-01T09:00:00Z".to_owned()),
                    evidence_digest: "sha256:c1".to_owned(),
                    source_ref: SourceRecordRef::new("erp", "Order/ORD-1"),
                    confidence_bps: 9_000,
                },
                OwaClaim {
                    claim_id: "c2".to_owned(),
                    subject_type: "commerce.Order".to_owned(),
                    subject_id: "ORD-1".to_owned(),
                    predicate: "region".to_owned(),
                    value: RuntimeValue::String("US".to_owned()),
                    occurred_on: UtcTimestamp("2026-10-01T08:00:00Z".to_owned()),
                    recorded_at: UtcTimestamp("2026-10-01T09:05:00Z".to_owned()),
                    evidence_digest: "sha256:c2".to_owned(),
                    source_ref: SourceRecordRef::new("crm", "Order/ORD-1"),
                    confidence_bps: 9_000,
                },
            ],
            edges: vec![OwaEdge {
                from_claim_id: "c1".to_owned(),
                to_claim_id: "c2".to_owned(),
                kind: OwaEdgeKind::Contradicts,
                rationale: None,
                recorded_at: None,
            }],
        }
    }

    fn test_ctx<'a>(
        catalog: &'a EffectiveCatalog,
        metrics: &'a [MetricDefinition],
        lcwa: &'a LcwaPolicySpec,
        owa: Option<&'a OwaClaimGraph>,
    ) -> AnswerabilityContext<'a> {
        AnswerabilityContext {
            catalog,
            metrics,
            lcwa,
            owa,
            now_ms: None,
            observed_watermarks_ms: BTreeMap::new(),
        }
    }

    #[test]
    fn grades_fully_answerable_request() {
        let catalog = sample_catalog();
        let metrics = vec![metric_def("commerce.total_weight", "weight_kg")];
        let lcwa = closed_lcwa();
        let ctx = test_ctx(&catalog, &metrics, &lcwa, None);
        let req = AnswerabilityRequest {
            object_types: vec!["commerce.Order".to_owned()],
            metrics: vec!["commerce.total_weight".to_owned()],
            dimensions: vec!["region".to_owned()],
            require_closed_world: true,
            ..AnswerabilityRequest::default()
        };

        let report = check_answerable(&req, &ctx);
        assert!(report.answerable);
        assert_eq!(report.coverage_bps, 10_000);
        assert_eq!(report.resolved.len(), 3);
        assert_eq!(report.blockers, Vec::new());
        assert_eq!(report.to_json_value()["answerable"], json!(true));
    }

    #[test]
    fn reports_missing_object_metric_and_dimension() {
        let catalog = sample_catalog();
        let lcwa = closed_lcwa();
        let ctx = test_ctx(&catalog, &[], &lcwa, None);
        let req = AnswerabilityRequest {
            object_types: vec!["commerce.Order".to_owned(), "commerce.Unknown".to_owned()],
            metrics: vec!["commerce.missing_metric".to_owned()],
            dimensions: vec!["ghost_field".to_owned()],
            require_closed_world: true,
            ..AnswerabilityRequest::default()
        };

        let report = check_answerable(&req, &ctx);
        assert!(!report.answerable);
        assert_eq!(report.coverage_bps, 2_500);
        assert!(
            report
                .blockers
                .contains(&AnswerabilityBlocker::MissingObjectType {
                    object_type: "commerce.Unknown".to_owned(),
                })
        );
        assert!(
            report
                .blockers
                .contains(&AnswerabilityBlocker::MissingMetric {
                    metric: "commerce.missing_metric".to_owned(),
                })
        );
        assert!(
            report
                .blockers
                .contains(&AnswerabilityBlocker::MissingDimension {
                    dimension: "ghost_field".to_owned(),
                    object_type: Some("commerce.Order".to_owned()),
                })
        );
    }

    #[test]
    fn owa_contradiction_blocks_closed_world_until_superseded() {
        let catalog = sample_catalog();
        let metrics = vec![metric_def("commerce.total_weight", "weight_kg")];
        let lcwa = closed_lcwa();
        let mut graph = contradiction_graph();

        let req = AnswerabilityRequest {
            object_types: vec!["commerce.Order".to_owned()],
            metrics: vec!["commerce.total_weight".to_owned()],
            dimensions: vec!["region".to_owned()],
            require_closed_world: true,
            ..AnswerabilityRequest::default()
        };

        let ctx_blocked = test_ctx(&catalog, &metrics, &lcwa, Some(&graph));
        let blocked = check_answerable(&req, &ctx_blocked);
        assert!(!blocked.answerable);
        assert!(blocked.blockers.iter().any(|blocker| matches!(
            blocker,
            AnswerabilityBlocker::EpistemicIncomplete {
                object_type,
                effective_closure: ClosureMode::Partial,
                reason: UnknownReason::IncompleteScope,
                unresolved_contradictions: 1,
                ..
            } if object_type == "commerce.Order"
        )));

        let open_req = AnswerabilityRequest {
            require_closed_world: false,
            ..req.clone()
        };
        let known_only = check_answerable(&open_req, &ctx_blocked);
        assert!(known_only.answerable);
        assert!(
            known_only
                .resolved
                .iter()
                .all(|item| item.effective_closure == ClosureMode::Partial)
        );

        graph.claims.push(OwaClaim {
            claim_id: "c3".to_owned(),
            subject_type: "commerce.Order".to_owned(),
            subject_id: "ORD-1".to_owned(),
            predicate: "region".to_owned(),
            value: RuntimeValue::String("EU".to_owned()),
            occurred_on: UtcTimestamp("2026-10-01T08:00:00Z".to_owned()),
            recorded_at: UtcTimestamp("2026-10-01T10:00:00Z".to_owned()),
            evidence_digest: "sha256:c3".to_owned(),
            source_ref: SourceRecordRef::new("steward", "Resolution/1"),
            confidence_bps: 10_000,
        });
        graph.edges.push(OwaEdge {
            from_claim_id: "c3".to_owned(),
            to_claim_id: "c2".to_owned(),
            kind: OwaEdgeKind::Supersedes,
            rationale: Some("verified against customs invoice".to_owned()),
            recorded_at: None,
        });

        let ctx_resolved = test_ctx(&catalog, &metrics, &lcwa, Some(&graph));
        let resolved = check_answerable(&req, &ctx_resolved);
        assert!(resolved.answerable);
        assert_eq!(resolved.coverage_bps, 10_000);
    }

    #[test]
    fn privacy_marked_dimension_blocks_without_clearance() {
        let catalog = sample_catalog();
        let metrics = vec![metric_def("commerce.total_weight", "weight_kg")];
        let lcwa = closed_lcwa();
        let ctx = test_ctx(&catalog, &metrics, &lcwa, None);

        let blocked_req = AnswerabilityRequest {
            object_types: vec!["commerce.Order".to_owned()],
            metrics: vec!["commerce.total_weight".to_owned()],
            dimensions: vec!["customer_email".to_owned()],
            require_closed_world: true,
            ..AnswerabilityRequest::default()
        };
        let blocked = check_answerable(&blocked_req, &ctx);
        assert!(!blocked.answerable);
        assert!(
            blocked
                .blockers
                .contains(&AnswerabilityBlocker::PolicyMarkedField {
                    object_type: "commerce.Order".to_owned(),
                    property: Some("customer_email".to_owned()),
                    markings: vec!["pii.contact".to_owned()],
                })
        );

        let cleared_req = AnswerabilityRequest {
            caller_clearance: BTreeSet::from(["pii.contact".to_owned()]),
            ..blocked_req
        };
        let cleared = check_answerable(&cleared_req, &ctx);
        assert!(cleared.answerable);
        assert_eq!(cleared.coverage_bps, 10_000);
    }

    #[test]
    fn unpartitioned_mixed_currency_and_unit_block_until_partitioned() {
        let catalog = sample_catalog();
        let metrics = vec![
            metric_def("commerce.net_sales", "net_amount"),
            metric_def("commerce.total_qty", "quantity"),
        ];
        let lcwa = closed_lcwa();
        let ctx = test_ctx(&catalog, &metrics, &lcwa, None);

        let unpartitioned = AnswerabilityRequest {
            object_types: vec!["commerce.Order".to_owned()],
            metrics: vec![
                "commerce.net_sales".to_owned(),
                "commerce.total_qty".to_owned(),
            ],
            dimensions: vec!["region".to_owned()],
            require_closed_world: true,
            ..AnswerabilityRequest::default()
        };
        let report = check_answerable(&unpartitioned, &ctx);
        assert!(!report.answerable);
        assert!(report.blockers.iter().any(|blocker| matches!(
            blocker,
            AnswerabilityBlocker::UnitConflict {
                metric,
                required_partition_paths,
                ..
            } if metric == "commerce.net_sales" && required_partition_paths.as_slice() == ["currency"]
        )));
        assert!(report.blockers.iter().any(|blocker| matches!(
            blocker,
            AnswerabilityBlocker::UnitConflict {
                metric,
                required_partition_paths,
                ..
            } if metric == "commerce.total_qty" && required_partition_paths.as_slice() == ["unit_code"]
        )));

        let partitioned = AnswerabilityRequest {
            dimensions: vec![
                "region".to_owned(),
                "currency".to_owned(),
                "unit_code".to_owned(),
            ],
            ..unpartitioned
        };
        let ok = check_answerable(&partitioned, &ctx);
        assert!(ok.answerable);
        assert_eq!(ok.coverage_bps, 10_000);
    }

    fn entity_artifact(name: &str, payload: &Value) -> Value {
        json!({
            "irVersion": "0.1", "artifactId": format!("{name}.entity.v2"), "kind": "entity",
            "namespace": "commerce", "name": name, "version": "0.1.0",
            "lifecycle": "draft", "scope": {}, "dependencies": [],
            "provenance": { "source": "authoring_sdk" },
            "payload": payload
        })
    }

    fn linked_catalog() -> EffectiveCatalog {
        let markings = entity_artifact(
            "commerce.markings",
            &json!({
                "entityVersion": "2.0",
                "markings": [
                    { "id": "pii.contact", "label": "Contact PII", "severity": "high", "category": "pii", "mask": { "kind": "redacted" } },
                    { "id": "fin.restricted", "label": "Restricted Finance", "severity": "high", "category": "confidential", "mask": { "kind": "redacted" } }
                ]
            }),
        );
        let customer = entity_artifact(
            "commerce.Customer",
            &json!({
                "entityVersion": "2.0",
                "objectType": {
                    "name": "commerce.Customer",
                    "properties": [
                        { "id": "customer_id", "type": { "kind": "text" } },
                        { "id": "tier", "type": { "kind": "text" } },
                        { "id": "email", "type": { "kind": "text" }, "markings": ["pii.contact"] }
                    ]
                }
            }),
        );
        let order = entity_artifact(
            "commerce.Order",
            &json!({
                "entityVersion": "2.0",
                "objectType": {
                    "name": "commerce.Order",
                    "properties": [
                        { "id": "order_id", "type": { "kind": "text" } },
                        { "id": "region", "type": { "kind": "text" } },
                        { "id": "customer_email", "type": { "kind": "text" }, "markings": ["pii.contact"] },
                        { "id": "order_date", "type": { "kind": "timestamp", "timezone": "utc" } },
                        { "id": "currency", "type": { "kind": "ref", "name": "iso4217.currency_code" } },
                        { "id": "marked_currency", "type": { "kind": "ref", "name": "iso4217.currency_code" }, "markings": ["fin.restricted"] },
                        { "id": "net_amount", "type": { "kind": "decimal", "scale": 2, "additivity": { "kind": "additive" }, "currencySource": { "property": "currency" } } },
                        { "id": "restricted_amount", "type": { "kind": "decimal", "scale": 2, "additivity": { "kind": "additive" }, "currencySource": { "property": "marked_currency" } } },
                        { "id": "weight_kg", "type": { "kind": "decimal", "scale": 3, "unit": { "system": "ucum", "code": "kg" }, "additivity": { "kind": "additive" } } }
                    ],
                    "links": [{ "id": "customer", "target": "commerce.Customer", "cardinality": { "to": "one", "from": "many" } }]
                }
            }),
        );
        let shipment = entity_artifact(
            "commerce.Shipment",
            &json!({
                "entityVersion": "2.0",
                "objectType": {
                    "name": "commerce.Shipment",
                    "properties": [
                        { "id": "order_id", "type": { "kind": "text" } },
                        { "id": "shipped_at", "type": { "kind": "timestamp", "timezone": "utc" } },
                        { "id": "weight_kg", "type": { "kind": "decimal", "scale": 3, "unit": { "system": "ucum", "code": "kg" }, "additivity": { "kind": "additive" } } }
                    ],
                    "links": [{ "id": "order", "target": "commerce.Order", "cardinality": { "to": "one", "from": "many" } }]
                }
            }),
        );
        let artifacts: Vec<ArtifactEnvelope> =
            serde_json::from_value(json!([markings, customer, order, shipment]))
                .expect("linked ontology artifacts");
        ScopedView::uniform(
            &artifacts,
            &BTreeSet::from([PropertyTypeName("iso4217.currency_code".to_owned())]),
        )
        .into_catalog()
    }

    fn simple_metric(
        name: &str,
        model: &str,
        expr: &str,
        agg: &str,
        time: &str,
    ) -> MetricDefinition {
        serde_json::from_value(json!({
            "name": name, "label": name, "type": "simple",
            "type_params": {
                "expr": expr,
                "metric_aggregation_params": { "semantic_model": model, "agg": agg, "agg_time_dimension": time }
            },
            "x-norn": {
                "irVersion": "0.1", "additivity": { "kind": "additive" },
                "timeDimension": { "property": time }, "owner": "analytics", "certified": true
            }
        }))
        .expect("simple metric")
    }

    fn composite_metric(name: &str, metric_type: &str, type_params: &Value) -> MetricDefinition {
        serde_json::from_value(json!({
            "name": name, "label": name, "type": metric_type, "type_params": type_params,
            "x-norn": { "irVersion": "0.1", "additivity": { "kind": "non_additive" }, "owner": "analytics", "certified": true }
        }))
        .expect("composite metric")
    }

    fn connector(id: &str, object_type: &str, mode: ClosureMode) -> ConnectorCoverage {
        let envelope = (mode == ClosureMode::Closed).then_some(CompletenessEnvelope {
            filter_expr: None,
            max_lag_ms: 5_000,
        });
        ConnectorCoverage {
            connector_id: id.to_owned(),
            object_type: object_type.to_owned(),
            mode,
            envelope,
        }
    }

    #[test]
    fn cumulative_metric_propagates_markings_from_base_metric() {
        let catalog = linked_catalog();
        let metrics = vec![
            simple_metric(
                "commerce.marked_email_count",
                "commerce.Order",
                "customer_email",
                "count_distinct",
                "order_date",
            ),
            composite_metric(
                "commerce.rolling_email_count",
                "cumulative",
                &json!({ "cumulative_type_params": { "metric": "commerce.marked_email_count", "window": "7 days" } }),
            ),
        ];
        let lcwa = closed_lcwa();
        let ctx = test_ctx(&catalog, &metrics, &lcwa, None);

        let cum_blocked = check_answerable(
            &AnswerabilityRequest {
                metrics: vec!["commerce.rolling_email_count".to_owned()],
                require_closed_world: true,
                ..AnswerabilityRequest::default()
            },
            &ctx,
        );
        assert!(!cum_blocked.answerable);
        assert!(
            cum_blocked
                .blockers
                .contains(&AnswerabilityBlocker::PolicyMarkedField {
                    object_type: "commerce.Order".to_owned(),
                    property: Some("customer_email".to_owned()),
                    markings: vec!["pii.contact".to_owned()],
                })
        );

        let cum_cleared = check_answerable(
            &AnswerabilityRequest {
                metrics: vec!["commerce.rolling_email_count".to_owned()],
                require_closed_world: true,
                caller_clearance: BTreeSet::from(["pii.contact".to_owned()]),
                ..AnswerabilityRequest::default()
            },
            &ctx,
        );
        assert!(cum_cleared.answerable);
    }

    #[test]
    fn derived_and_conversion_metrics_check_all_roots() {
        let catalog = linked_catalog();
        let metrics = vec![
            metric_def("commerce.order_weight", "weight_kg"),
            simple_metric(
                "commerce.shipment_weight",
                "commerce.Shipment",
                "weight_kg",
                "sum",
                "shipped_at",
            ),
            composite_metric(
                "commerce.combined_weight",
                "derived",
                &json!({ "expr": "a + b", "metrics": [{ "name": "commerce.order_weight", "alias": "a" }, { "name": "commerce.shipment_weight", "alias": "b" }] }),
            ),
            composite_metric(
                "commerce.order_to_shipment",
                "conversion",
                &json!({ "conversion_type_params": { "base_metric": "commerce.order_weight", "conversion_metric": "commerce.shipment_weight", "entity": "order_id", "window": "7 days", "calculation": "conversion_rate" } }),
            ),
        ];
        let lcwa = LcwaPolicySpec {
            connectors: vec![
                connector("erp", "commerce.Order", ClosureMode::Closed),
                connector("wms", "commerce.Shipment", ClosureMode::Open),
            ],
            ..LcwaPolicySpec::default()
        };
        let ctx = test_ctx(&catalog, &metrics, &lcwa, None);

        for name in ["commerce.combined_weight", "commerce.order_to_shipment"] {
            let report = check_answerable(
                &AnswerabilityRequest {
                    metrics: vec![name.to_owned()],
                    require_closed_world: true,
                    ..AnswerabilityRequest::default()
                },
                &ctx,
            );
            assert!(!report.answerable, "{name} must check all roots");
            assert!(report.blockers.iter().any(|blocker| matches!(
                blocker,
                AnswerabilityBlocker::EpistemicIncomplete {
                    object_type,
                    effective_closure: ClosureMode::Open,
                    ..
                } if object_type == "commerce.Shipment"
            )));
        }
    }

    #[test]
    fn linked_dimension_checks_target_and_intermediate_hops_for_markings_and_closure() {
        let catalog = linked_catalog();
        let lcwa = LcwaPolicySpec {
            connectors: vec![
                connector("erp", "commerce.Order", ClosureMode::Closed),
                connector("crm", "commerce.Customer", ClosureMode::Open),
            ],
            ..LcwaPolicySpec::default()
        };
        let ctx = test_ctx(&catalog, &[], &lcwa, None);

        let report = check_answerable(
            &AnswerabilityRequest {
                object_types: vec!["commerce.Order".to_owned()],
                dimensions: vec!["customer.email".to_owned()],
                require_closed_world: true,
                ..AnswerabilityRequest::default()
            },
            &ctx,
        );
        assert!(!report.answerable);
        assert!(
            report
                .blockers
                .contains(&AnswerabilityBlocker::PolicyMarkedField {
                    object_type: "commerce.Customer".to_owned(),
                    property: Some("email".to_owned()),
                    markings: vec!["pii.contact".to_owned()],
                })
        );
        assert!(report.blockers.iter().any(|blocker| matches!(
            blocker,
            AnswerabilityBlocker::EpistemicIncomplete {
                object_type,
                effective_closure: ClosureMode::Open,
                ..
            } if object_type == "commerce.Customer"
        )));

        let closed_all = LcwaPolicySpec {
            connectors: vec![
                connector("erp", "commerce.Order", ClosureMode::Closed),
                connector("crm", "commerce.Customer", ClosureMode::Closed),
                connector("wms", "commerce.Shipment", ClosureMode::Closed),
            ],
            ..LcwaPolicySpec::default()
        };
        let order_contradiction = contradiction_graph();
        let hop_ctx = test_ctx(&catalog, &[], &closed_all, Some(&order_contradiction));
        let hop_report = check_answerable(
            &AnswerabilityRequest {
                object_types: vec!["commerce.Shipment".to_owned()],
                dimensions: vec!["order.customer.tier".to_owned()],
                require_closed_world: true,
                ..AnswerabilityRequest::default()
            },
            &hop_ctx,
        );
        assert!(!hop_report.answerable);
        assert!(hop_report.blockers.iter().any(|blocker| matches!(
            blocker,
            AnswerabilityBlocker::EpistemicIncomplete {
                object_type,
                effective_closure: ClosureMode::Partial,
                unresolved_contradictions: 1,
                ..
            } if object_type == "commerce.Order"
        )));
    }

    #[test]
    fn missing_time_dimension_and_marked_filters_or_currency_source_fail_closed() {
        let catalog = linked_catalog();
        let lcwa = closed_lcwa();
        let mut marked_filter = metric_def("commerce.filtered_weight", "weight_kg");
        marked_filter.norn.default_filters = serde_json::from_value(json!([{
            "path": { "property": "customer_email" }, "operator": "ne", "value": ""
        }]))
        .expect("default filter");
        let metrics = vec![
            simple_metric(
                "commerce.bad_time",
                "commerce.Order",
                "weight_kg",
                "sum",
                "nonexistent_ts",
            ),
            marked_filter,
            metric_def("commerce.restricted_sales", "restricted_amount"),
        ];
        let ctx = test_ctx(&catalog, &metrics, &lcwa, None);

        let time_report = check_answerable(
            &AnswerabilityRequest {
                metrics: vec!["commerce.bad_time".to_owned()],
                require_closed_world: true,
                ..AnswerabilityRequest::default()
            },
            &ctx,
        );
        assert!(
            time_report
                .blockers
                .contains(&AnswerabilityBlocker::MissingDimension {
                    dimension: "nonexistent_ts".to_owned(),
                    object_type: Some("commerce.Order".to_owned()),
                })
        );

        let filter_report = check_answerable(
            &AnswerabilityRequest {
                metrics: vec!["commerce.filtered_weight".to_owned()],
                require_closed_world: true,
                ..AnswerabilityRequest::default()
            },
            &ctx,
        );
        assert!(
            filter_report
                .blockers
                .contains(&AnswerabilityBlocker::PolicyMarkedField {
                    object_type: "commerce.Order".to_owned(),
                    property: Some("customer_email".to_owned()),
                    markings: vec!["pii.contact".to_owned()],
                })
        );

        let currency_report = check_answerable(
            &AnswerabilityRequest {
                metrics: vec!["commerce.restricted_sales".to_owned()],
                dimensions: vec!["marked_currency".to_owned()],
                require_closed_world: true,
                ..AnswerabilityRequest::default()
            },
            &ctx,
        );
        assert!(
            currency_report
                .blockers
                .contains(&AnswerabilityBlocker::PolicyMarkedField {
                    object_type: "commerce.Order".to_owned(),
                    property: Some("marked_currency".to_owned()),
                    markings: vec!["fin.restricted".to_owned()],
                })
        );
    }

    #[test]
    fn ratio_allows_cross_unit_rates_and_nested_composites_while_derived_add_rejects_mismatch() {
        let catalog = linked_catalog();
        let lcwa = closed_lcwa();
        let metrics = vec![
            metric_def("commerce.net_sales", "net_amount"),
            metric_def("commerce.total_weight", "weight_kg"),
            simple_metric(
                "commerce.order_count",
                "commerce.Order",
                "*",
                "count",
                "order_date",
            ),
            composite_metric(
                "commerce.rolling_weight",
                "cumulative",
                &json!({ "cumulative_type_params": { "metric": "commerce.total_weight", "window": "7 days" } }),
            ),
            composite_metric(
                "commerce.avg_order_value",
                "ratio",
                &json!({ "numerator": "commerce.net_sales", "denominator": "commerce.order_count" }),
            ),
            composite_metric(
                "commerce.rolling_weight_per_order",
                "ratio",
                &json!({ "numerator": "commerce.rolling_weight", "denominator": "commerce.order_count" }),
            ),
            composite_metric(
                "commerce.weight_plus_money",
                "derived",
                &json!({ "expr": "a + b", "metrics": [{ "name": "commerce.total_weight", "alias": "a" }, { "name": "commerce.net_sales", "alias": "b" }] }),
            ),
        ];
        let ctx = test_ctx(&catalog, &metrics, &lcwa, None);

        let valid_ratios = check_answerable(
            &AnswerabilityRequest {
                metrics: vec![
                    "commerce.avg_order_value".to_owned(),
                    "commerce.rolling_weight_per_order".to_owned(),
                ],
                dimensions: vec!["currency".to_owned()],
                require_closed_world: true,
                ..AnswerabilityRequest::default()
            },
            &ctx,
        );
        assert!(valid_ratios.answerable, "{:?}", valid_ratios.blockers);

        let bad_derived = check_answerable(
            &AnswerabilityRequest {
                metrics: vec!["commerce.weight_plus_money".to_owned()],
                dimensions: vec!["currency".to_owned()],
                require_closed_world: true,
                ..AnswerabilityRequest::default()
            },
            &ctx,
        );
        assert!(!bad_derived.answerable);
        assert!(bad_derived.blockers.iter().any(|blocker| matches!(
            blocker,
            AnswerabilityBlocker::UnitConflict { metric, .. }
                if metric == "commerce.weight_plus_money"
        )));
    }

    #[test]
    fn diamond_dag_metric_dependencies_memoize_in_linear_time() {
        let catalog = sample_catalog();
        let lcwa = closed_lcwa();
        let mut metrics = vec![metric_def("commerce.r_0", "weight_kg")];
        for level in 1_u32..=30 {
            let prev = format!("commerce.r_{}", level.saturating_sub(1));
            metrics.push(composite_metric(
                &format!("commerce.r_{level}"),
                "ratio",
                &json!({ "numerator": prev, "denominator": prev }),
            ));
        }
        let ctx = test_ctx(&catalog, &metrics, &lcwa, None);
        let report = check_answerable(
            &AnswerabilityRequest {
                metrics: vec!["commerce.r_30".to_owned()],
                require_closed_world: true,
                ..AnswerabilityRequest::default()
            },
            &ctx,
        );
        assert!(report.answerable, "{:?}", report.blockers);
        assert_eq!(report.coverage_bps, 10_000);
        assert_eq!(report.resolved.len(), 1);
    }

    #[test]
    fn measure_validation_blocks_wildcard_and_non_numeric_aggregates() {
        let catalog = sample_catalog();
        let lcwa = closed_lcwa();
        let sum_omitted: MetricDefinition = serde_json::from_value(json!({
            "name": "commerce.sum_omitted", "label": "sum_omitted", "type": "simple",
            "type_params": {
                "metric_aggregation_params": { "semantic_model": "commerce.Order", "agg": "sum", "agg_time_dimension": "order_date" }
            },
            "x-norn": {
                "irVersion": "0.1", "additivity": { "kind": "additive" },
                "timeDimension": { "property": "order_date" }, "owner": "analytics", "certified": true
            }
        }))
        .expect("sum_omitted metric");
        let metrics = vec![
            simple_metric(
                "commerce.sum_star",
                "commerce.Order",
                "*",
                "sum",
                "order_date",
            ),
            sum_omitted,
            simple_metric(
                "commerce.sum_region",
                "commerce.Order",
                "region",
                "sum",
                "order_date",
            ),
            simple_metric(
                "commerce.distinct_star",
                "commerce.Order",
                "*",
                "count_distinct",
                "order_date",
            ),
            simple_metric(
                "commerce.order_count",
                "commerce.Order",
                "*",
                "count",
                "order_date",
            ),
            metric_def("commerce.total_weight", "weight_kg"),
        ];
        let ctx = test_ctx(&catalog, &metrics, &lcwa, None);

        for invalid in [
            "commerce.sum_star",
            "commerce.sum_omitted",
            "commerce.sum_region",
            "commerce.distinct_star",
        ] {
            let report = check_answerable(
                &AnswerabilityRequest {
                    metrics: vec![invalid.to_owned()],
                    require_closed_world: true,
                    ..AnswerabilityRequest::default()
                },
                &ctx,
            );
            assert!(!report.answerable, "{invalid} must be blocked");
            assert!(report.blockers.iter().any(|blocker| matches!(
                blocker,
                AnswerabilityBlocker::UnitConflict { metric, .. } if metric == invalid
            )));
        }

        let valid = check_answerable(
            &AnswerabilityRequest {
                metrics: vec![
                    "commerce.order_count".to_owned(),
                    "commerce.total_weight".to_owned(),
                ],
                require_closed_world: true,
                ..AnswerabilityRequest::default()
            },
            &ctx,
        );
        assert!(valid.answerable, "{:?}", valid.blockers);
        assert_eq!(valid.coverage_bps, 10_000);
    }

    #[test]
    fn derived_recursive_unit_checks_reject_scaled_and_ratio_mismatches() {
        let catalog = sample_catalog();
        let lcwa = closed_lcwa();
        let metrics = vec![
            metric_def("commerce.net_sales", "net_amount"),
            metric_def("commerce.total_weight", "weight_kg"),
            simple_metric(
                "commerce.order_count",
                "commerce.Order",
                "*",
                "count",
                "order_date",
            ),
            composite_metric(
                "commerce.kg_per_order",
                "ratio",
                &json!({ "numerator": "commerce.total_weight", "denominator": "commerce.order_count" }),
            ),
            composite_metric(
                "commerce.money_plus_scaled_weight",
                "derived",
                &json!({ "expr": "money + weight * 2", "metrics": [
                    { "name": "commerce.net_sales", "alias": "money" },
                    { "name": "commerce.total_weight", "alias": "weight" }
                ] }),
            ),
            composite_metric(
                "commerce.money_plus_kg_per_order",
                "derived",
                &json!({ "expr": "money + kg_per_order", "metrics": [
                    { "name": "commerce.net_sales", "alias": "money" },
                    { "name": "commerce.kg_per_order", "alias": "kg_per_order" }
                ] }),
            ),
            composite_metric(
                "commerce.money_plus_scaled_money",
                "derived",
                &json!({ "expr": "money + money * 2", "metrics": [
                    { "name": "commerce.net_sales", "alias": "money" }
                ] }),
            ),
        ];
        let ctx = test_ctx(&catalog, &metrics, &lcwa, None);
        for invalid in [
            "commerce.money_plus_scaled_weight",
            "commerce.money_plus_kg_per_order",
        ] {
            let report = check_answerable(
                &AnswerabilityRequest {
                    metrics: vec![invalid.to_owned()],
                    dimensions: vec!["currency".to_owned()],
                    require_closed_world: true,
                    ..AnswerabilityRequest::default()
                },
                &ctx,
            );
            assert!(!report.answerable, "{invalid} must fail closed");
            assert!(report.blockers.iter().any(|blocker| matches!(
                blocker,
                AnswerabilityBlocker::UnitConflict { metric, .. } if metric == invalid
            )));
        }
        let admitted = check_answerable(
            &AnswerabilityRequest {
                metrics: vec![
                    "commerce.money_plus_scaled_money".to_owned(),
                    "commerce.kg_per_order".to_owned(),
                ],
                dimensions: vec!["currency".to_owned()],
                require_closed_world: true,
                ..AnswerabilityRequest::default()
            },
            &ctx,
        );
        assert!(admitted.answerable, "{:?}", admitted.blockers);
        assert_eq!(admitted.coverage_bps, 10_000);
    }

    #[test]
    fn non_equality_filter_dimensions_do_not_satisfy_unit_partitioning() {
        let catalog = sample_catalog();
        let metrics = vec![metric_def("commerce.net_sales", "net_amount")];
        let lcwa = closed_lcwa();
        let ctx = test_ctx(&catalog, &metrics, &lcwa, None);

        let non_eq_report = check_answerable(
            &AnswerabilityRequest {
                metrics: vec!["commerce.net_sales".to_owned()],
                filter_dimensions: vec!["currency".to_owned()],
                require_closed_world: true,
                ..AnswerabilityRequest::default()
            },
            &ctx,
        );
        assert!(!non_eq_report.answerable);
        assert!(non_eq_report.blockers.iter().any(|blocker| matches!(
            blocker,
            AnswerabilityBlocker::UnitConflict {
                metric,
                required_partition_paths,
                ..
            } if metric == "commerce.net_sales" && required_partition_paths.as_slice() == ["currency"]
        )));

        let grouped_report = check_answerable(
            &AnswerabilityRequest {
                metrics: vec!["commerce.net_sales".to_owned()],
                dimensions: vec!["currency".to_owned()],
                require_closed_world: true,
                ..AnswerabilityRequest::default()
            },
            &ctx,
        );
        assert!(grouped_report.answerable, "{:?}", grouped_report.blockers);

        let pinned_report = check_answerable(
            &AnswerabilityRequest {
                metrics: vec!["commerce.net_sales".to_owned()],
                equality_filters: vec!["currency".to_owned()],
                require_closed_world: true,
                ..AnswerabilityRequest::default()
            },
            &ctx,
        );
        assert!(pinned_report.answerable, "{:?}", pinned_report.blockers);
    }

    #[test]
    fn watermark_freshness_blocks_stale_and_unverified_connectors() {
        let catalog = sample_catalog();
        let metrics = vec![metric_def("commerce.total_weight", "weight_kg")];
        let lcwa = closed_lcwa();
        let req = AnswerabilityRequest {
            object_types: vec!["commerce.Order".to_owned()],
            metrics: vec!["commerce.total_weight".to_owned()],
            require_closed_world: true,
            ..AnswerabilityRequest::default()
        };

        let fresh_ctx = AnswerabilityContext {
            catalog: &catalog,
            metrics: &metrics,
            lcwa: &lcwa,
            owa: None,
            now_ms: Some(6_000),
            observed_watermarks_ms: BTreeMap::from([("erp".to_owned(), 1_000)]),
        };
        let fresh = check_answerable(&req, &fresh_ctx);
        assert!(fresh.answerable, "{:?}", fresh.blockers);

        let stale_ctx = AnswerabilityContext {
            now_ms: Some(6_001),
            ..fresh_ctx.clone()
        };
        let stale = check_answerable(&req, &stale_ctx);
        assert!(!stale.answerable);
        assert!(stale.blockers.iter().any(|blocker| matches!(
            blocker,
            AnswerabilityBlocker::EpistemicIncomplete {
                object_type,
                effective_closure: ClosureMode::Partial,
                reason: UnknownReason::StaleWatermark,
                ..
            } if object_type == "commerce.Order"
        )));

        let unverified_ctx = AnswerabilityContext {
            now_ms: Some(6_000),
            observed_watermarks_ms: BTreeMap::new(),
            ..fresh_ctx
        };
        let unverified = check_answerable(&req, &unverified_ctx);
        assert!(!unverified.answerable);
        assert!(unverified.blockers.iter().any(|blocker| matches!(
            blocker,
            AnswerabilityBlocker::EpistemicIncomplete {
                object_type,
                effective_closure: ClosureMode::Partial,
                reason: UnknownReason::StaleWatermark,
                ..
            } if object_type == "commerce.Order"
        )));
    }
}
