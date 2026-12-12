#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    dead_code,
    missing_docs,
    reason = "shared synthetic query fixture"
)]
use norn_cell::compute::{QueryContext, Watermark};
use norn_cell::{CellStore, CommitBatch, FactWriteRow, Model};
use norn_checker::entity_scopes::ScopedView;
use norn_checker::{
    EffectiveCatalog,
    metric::compute::{QuestionPlan, admit},
};
use norn_ir::metric::{MetricAdditivity, MetricType, MetricTypeParams};
use norn_ir::{
    ArtifactEnvelope, Decimal, MetricDefinition, ObjectTypeDef, QuestionIR, RuntimeValue as V,
};
use norn_kernel::{FactKey, FactMutation, FactVersion, FactWrite};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};

#[path = "../support/governed.rs"]
pub(crate) mod governed;

pub(crate) const TYPE: &str = "demo.Conversion";
pub(crate) const WORLD: &str = "synthetic-k1";
pub(crate) const CLOCK: u64 = 1_792_972_800_000;
/// The object type the cell is opened with, measured in grams.
pub(crate) fn object_type() -> ObjectTypeDef {
    serde_json::from_value(json!({"name":TYPE,"properties":[
        {"id":"input","type":{"kind":"decimal","additivity":{"kind":"additive"},"scale":3,"unit":{"system":"ucum","code":"g"}}},
        {"id":"recovered","type":{"kind":"decimal","additivity":{"kind":"additive"},"scale":3,"unit":{"system":"ucum","code":"g"}}},
        {"id":"loss","type":{"kind":"decimal","additivity":{"kind":"additive"},"scale":3,"unit":{"system":"ucum","code":"g"}}},
        {"id":"occurred_at","type":{"kind":"timestamp","timezone":"utc"}},
        {"id":"metal","type":{"kind":"text"}}
    ]}))
    .expect("typed model")
}

fn conversion_artifact(object: &ObjectTypeDef) -> ArtifactEnvelope {
    conversion_artifact_from(object, "synthetic:scrap-yield-k1.csv")
}

fn conversion_artifact_from(object: &ObjectTypeDef, source: &str) -> ArtifactEnvelope {
    let ontology: Vec<Value> = serde_json::from_str(include_str!(
        "../../../../fixtures/ir/metrics/ontology.json"
    ))
    .expect("ontology fixture");
    let mut artifact = ontology.into_iter().next().expect("conversion artifact");
    let fields = artifact.as_object_mut().expect("artifact fields");
    fields.extend([
        ("artifactId".into(), json!("demo.Conversion.entity.v2")),
        ("name".into(), json!(TYPE)),
        ("namespace".into(), json!("demo")),
        (
            "provenance".into(),
            json!({"source":"import","sourcePath":source}),
        ),
        (
            "payload".into(),
            json!({"entityVersion":"2.0","objectType":object}),
        ),
    ]);
    serde_json::from_value(artifact).expect("typed artifact")
}

pub(crate) fn fork_catalog(object: &ObjectTypeDef, source: &str) -> EffectiveCatalog {
    ScopedView::uniform(
        &[conversion_artifact_from(object, source)],
        &BTreeSet::new(),
    )
    .into_catalog()
}

pub(crate) fn fork_measurement_question(
    metric_name: &str,
    expression: &str,
    window_start: &str,
) -> Result<(MetricDefinition, QuestionIR), Box<dyn std::error::Error>> {
    let mut metric: MetricDefinition = serde_json::from_str(include_str!(
        "../../../../fixtures/ir/metrics/net-sales.definition.json"
    ))?;
    metric.name = metric_name.into();
    metric.label = format!("Sum of {expression}");
    metric.type_params.expr = Some(expression.into());
    if let Some(aggregate) = metric.type_params.metric_aggregation_params.as_mut() {
        aggregate.semantic_model = norn_ir::ObjectTypeName(TYPE.into());
        aggregate.agg_time_dimension = "occurred_at".into();
    }
    metric.norn.currency = None;
    metric.norn.default_filters.clear();
    metric.norn.time_dimension = Some(serde_json::from_value(json!({"property":"occurred_at"}))?);

    let mut question: QuestionIR = serde_json::from_str(include_str!(
        "../../../../fixtures/ir/metrics/sales-by-store-day.question.json"
    ))?;
    question.name = format!("{metric_name}_weekly");
    question.object_set = norn_ir::ObjectTypeName(TYPE.into());
    question.comparison = None;
    question.metrics = serde_json::from_value(json!([{"metric":metric_name}]))?;
    question.dimensions =
        serde_json::from_value(json!([{"path":{"property":"occurred_at"},"grain":"week"}]))?;
    question.filters = serde_json::from_value(
        json!([{"path":{"property":"metal"},"operator":"eq","value":"gold"}]),
    )?;
    question.time_window.start = norn_ir::UtcTimestamp(window_start.into());
    question.time_window.end = norn_ir::UtcTimestamp("2026-10-26T00:00:00Z".into());
    question.freshness = norn_ir::metric::FreshnessPolicy::Live {
        max_age_ms: norn_ir::WholeNumber(5_000),
    };
    Ok((metric, question))
}

pub(crate) fn fork_query_context(
    scope: &str,
    population: &str,
    mapping: &str,
    cursor: &str,
    heartbeat_ms: u64,
) -> QueryContext {
    QueryContext {
        world: norn_cell::MAIN_WORLD.into(),
        scope: scope.into(),
        population_pin: population.into(),
        authorization_epoch: 1,
        mapping_pin: mapping.into(),
        now_ms: heartbeat_ms,
        source_cursors: BTreeMap::from([(
            "erp".into(),
            BTreeMap::from([("lots".into(), cursor.into())]),
        )]),
        watermarks: BTreeMap::from([(
            "erp".into(),
            BTreeMap::from([(
                "lots".into(),
                Watermark {
                    observed: cursor.into(),
                    heartbeat_ms: Some(heartbeat_ms),
                    complete: true,
                },
            )]),
        )]),
    }
}

fn fixture_definition() -> &'static (Model, QuestionPlan) {
    static FIXTURE: OnceLock<(Model, QuestionPlan)> = OnceLock::new();
    FIXTURE.get_or_init(admit_fixture)
}

fn admit_fixture() -> (Model, QuestionPlan) {
    let object = object_type();
    let catalog =
        ScopedView::uniform(&[conversion_artifact(&object)], &BTreeSet::new()).into_catalog();
    let model = Model::from_definitions(&[object], &[]).expect("model");
    let mut out: MetricDefinition = serde_json::from_str(include_str!(
        "../../../../fixtures/ir/metrics/net-sales.definition.json"
    ))
    .expect("metric");
    out.name = "demo.recovered".into();
    out.label = "Recovered".into();
    out.type_params.expr = Some("recovered".into());
    let aggregate = out
        .type_params
        .metric_aggregation_params
        .as_mut()
        .expect("aggregate");
    aggregate.semantic_model = norn_ir::ObjectTypeName(TYPE.into());
    aggregate.agg_time_dimension = "occurred_at".into();
    out.norn.currency = None;
    out.norn.default_filters.clear();
    out.norn.time_dimension =
        Some(serde_json::from_value(json!({"property":"occurred_at"})).expect("path"));
    let mut input = out.clone();
    input.name = "demo.input".into();
    input.label = "Input".into();
    input.type_params.expr = Some("input".into());
    let mut ratio = out.clone();
    ratio.name = "demo.yield".into();
    ratio.label = "Yield".into();
    ratio.metric_type = MetricType::Ratio;
    ratio.type_params = MetricTypeParams {
        numerator: Some(out.name.clone()),
        denominator: Some(input.name.clone()),
        ..MetricTypeParams::default()
    };
    ratio.norn.additivity = MetricAdditivity::NonAdditive;
    let mut question: QuestionIR = serde_json::from_str(include_str!(
        "../../../../fixtures/ir/metrics/sales-by-store-day.question.json"
    ))
    .expect("question");
    question.name = "demo.yield_week".into();
    question.object_set = norn_ir::ObjectTypeName(TYPE.into());
    question.comparison = None;
    question.metrics = serde_json::from_value(json!([{"metric":"demo.yield"}])).expect("selection");
    question.dimensions =
        serde_json::from_value(json!([{"path":{"property":"occurred_at"},"grain":"week"}]))
            .expect("grain");
    question.filters = serde_json::from_value(
        json!([{"path":{"property":"metal"},"operator":"eq","value":"gold"}]),
    )
    .expect("predicate");
    question.time_window.start = norn_ir::UtcTimestamp("2026-07-06T00:00:00Z".into());
    question.time_window.end = norn_ir::UtcTimestamp("2026-10-26T00:00:00Z".into());
    question.freshness = norn_ir::metric::FreshnessPolicy::Live {
        max_age_ms: norn_ir::WholeNumber(5_000),
    };
    let plan = admit(&[out, input, ratio], &question, &catalog, 100).expect("admitted question");
    (model, plan)
}

pub(crate) fn fixture_model() -> (Model, QuestionPlan, QueryContext) {
    let (model, plan) = fixture_definition();
    (model.clone(), plan.clone(), context())
}

pub(crate) fn fixture() -> (CellStore, QuestionPlan, QueryContext) {
    let (model, plan, context) = fixture_model();
    (
        CellStore::open_in_memory(model).expect("cell"),
        plan,
        context,
    )
}

fn context() -> QueryContext {
    QueryContext {
        world: WORLD.into(),
        scope: "synthetic".into(),
        population_pin: "all-fixture-conversions".into(),
        authorization_epoch: 1,
        mapping_pin: "fixture:22cee20298906d6f1ecb8bd3eabc3d405409d7c3091c275cbfe0a8932694c28d"
            .into(),
        now_ms: CLOCK,
        source_cursors: BTreeMap::from([(
            "erp".into(),
            BTreeMap::from([("measurements".into(), "k1/80".into())]),
        )]),
        watermarks: BTreeMap::from([(
            "erp".into(),
            BTreeMap::from([(
                "measurements".into(),
                Watermark {
                    observed: "k1/80".into(),
                    heartbeat_ms: Some(CLOCK),
                    complete: true,
                },
            )]),
        )]),
    }
}

fn conversion_values(
    input: i64,
    recovered: i64,
    loss: i64,
    at: &str,
    metal: &str,
) -> Result<BTreeMap<String, V>, Box<dyn std::error::Error>> {
    let mass = |grams: i64| Decimal::parse(&format!("{grams}e-3")).map(V::from);
    Ok(BTreeMap::from([
        ("input".into(), mass(input)?),
        ("recovered".into(), mass(recovered)?),
        ("loss".into(), mass(loss)?),
        ("occurred_at".into(), V::from(at)),
        ("metal".into(), V::from(metal)),
    ]))
}

pub(crate) fn fork_conversion(
    key: &str,
    input: i64,
    recovered: i64,
    at: &str,
) -> Result<FactWrite, Box<dyn std::error::Error>> {
    let loss = input.saturating_sub(recovered);
    let values = conversion_values(input, recovered, loss, at, "gold")?;
    Ok(FactWrite {
        key: FactKey::new(TYPE, key),
        expected: FactVersion::ABSENT,
        mutation: FactMutation::Put { values },
    })
}

pub(crate) fn put(key: &str, input: i64, recovered: i64, at: &str, metal: &str) -> FactWriteRow {
    let loss = input.checked_sub(recovered).expect("bounded loss");
    FactWriteRow::Put {
        object_type: TYPE.into(),
        key: key.into(),
        values: conversion_values(input, recovered, loss, at, metal).expect("exact mass"),
    }
}
/// the `created` ledger event of `write`, carrying its values.
pub(crate) fn created_event(write: &FactWriteRow) -> Option<V> {
    let FactWriteRow::Put {
        object_type,
        key,
        values,
    } = write
    else {
        return None;
    };
    Some(V::Object(BTreeMap::from([
        ("op".to_owned(), V::from("created")),
        ("key".to_owned(), event_key(object_type, key)),
        ("values".to_owned(), V::Object(values.clone())),
    ])))
}
/// the `set` ledger event of `write`'s `property`, carrying its value.
pub(crate) fn set_event(write: &FactWriteRow, property: &str) -> Option<V> {
    let FactWriteRow::Put {
        object_type,
        key,
        values,
    } = write
    else {
        return None;
    };
    Some(V::Object(BTreeMap::from([
        ("op".to_owned(), V::from("set")),
        ("key".to_owned(), event_key(object_type, key)),
        ("property".to_owned(), V::from(property)),
        ("value".to_owned(), values.get(property)?.clone()),
    ])))
}
fn event_key(object_type: &str, key: &str) -> V {
    V::Object(BTreeMap::from([
        ("objectType".to_owned(), V::from(object_type)),
        ("key".to_owned(), V::from(key)),
    ]))
}
/// `writes` with a `created` event each: the ledger chains their values.
pub(crate) fn created_events(writes: &[FactWriteRow]) -> Vec<V> {
    writes.iter().filter_map(created_event).collect()
}
pub(crate) fn fixture_writes() -> Vec<FactWriteRow> {
    include_str!("../../../../fixtures/demo/scrap-yield-k1.csv")
        .lines()
        .skip(1)
        .map(|line| {
            let fields: Vec<_> = line.split(',').collect();
            put(
                fields[2],
                fields[4].parse().expect("input"),
                fields[5].parse().expect("recovered"),
                fields[8],
                fields[3],
            )
        })
        .collect()
}
pub(crate) fn signed_delta(before: &Decimal, after: &Decimal) -> Decimal {
    use norn_checker::metric::compute::contribution::coefficient;
    let difference = coefficient(after)
        .expect("bounded coefficient")
        .checked_sub(coefficient(before).expect("bounded coefficient"))
        .expect("bounded difference");
    Decimal::parse(&format!("{difference}e-6")).expect("exact signed difference")
}
/// The fixture rows in [`WORLD`]: a raw batch, which only `norn-cell`'s own
/// suites can commit.
pub(crate) fn load_batch() -> CommitBatch {
    CommitBatch {
        world: WORLD.into(),
        scope: "synthetic".into(),
        logical_time: CLOCK,
        writes: fixture_writes(),
        ..CommitBatch::default()
    }
}

pub(crate) fn loss_plan() -> QuestionPlan {
    static LOSS: OnceLock<QuestionPlan> = OnceLock::new();
    LOSS.get_or_init(admit_loss).clone()
}

fn admit_loss() -> QuestionPlan {
    let (model, base) = fixture_definition();
    let object = model.object_types().next().expect("conversion");
    let catalog =
        ScopedView::uniform(&[conversion_artifact(object)], &BTreeSet::new()).into_catalog();
    let mut metric = base
        .definitions()
        .iter()
        .find(|d| d.name == "demo.recovered")
        .expect("sum")
        .clone();
    metric.name = "demo.loss".into();
    metric.type_params.expr = Some("loss".into());
    let mut question = base.question().clone();
    question.name = "demo.loss_week".into();
    question.metrics = serde_json::from_value(json!([{"metric":"demo.loss"}])).expect("selection");
    admit(&[metric], &question, &catalog, 100).expect("admitted exact loss")
}

pub(crate) fn asof_plan(
    store: &norn_cell::CellStore,
    base: &norn_checker::metric::compute::QuestionPlan,
    at: &str,
) -> norn_checker::metric::compute::QuestionPlan {
    let mut question = base.question().clone();
    question.freshness = norn_ir::metric::FreshnessPolicy::AsOf {
        at: norn_ir::UtcTimestamp(at.into()),
    };
    admit_on(store, base.definitions(), &question)
}
/// Admit `question` over `definitions` against the cell's own object type.
pub(crate) fn admit_on(
    store: &norn_cell::CellStore,
    definitions: &[MetricDefinition],
    question: &QuestionIR,
) -> norn_checker::metric::compute::QuestionPlan {
    use norn_ir::{ArtifactEnvelope, ArtifactKind, ArtifactPayload, EntityIrVersion, EntityRootV2};
    let mut artifacts: Vec<ArtifactEnvelope> = serde_json::from_str(include_str!(
        "../../../../fixtures/ir/metrics/ontology.json"
    ))
    .expect("template");
    let object = store.model().object_types().next().expect("type").clone();
    artifacts[0].artifact_id = "demo.Conversion.entity.v2".into();
    artifacts[0].name = TYPE.into();
    artifacts[0].namespace = "demo".into();
    artifacts[0].payload = ArtifactPayload::from_kind_json(
        &ArtifactKind::Entity,
        norn_ir::json_tree_from_value(
            serde_json::to_value(EntityRootV2 {
                entity_version: EntityIrVersion::V2_0,
                object_type: object,
                mutation_authority: None,
                extensions: None,
            })
            .expect("typed entity"),
        )
        .expect("tree"),
    )
    .expect("payload");
    let catalog =
        ScopedView::uniform(&artifacts[..1], &std::collections::BTreeSet::new()).into_catalog();
    norn_checker::metric::compute::admit(definitions, question, &catalog, 100).expect("admitted")
}
pub(crate) type QualityHost = norn_cell::SqliteCell<
    norn_kernel::ObservationEvent,
    norn_kernel::cell_host::JsonObject,
    norn_kernel::cell_host::JsonObject,
>;
pub(crate) fn quality_fixture() -> (QualityHost, QuestionPlan, QueryContext) {
    let (base, plan, mut context) = fixture();
    let mut object = base
        .model()
        .object_types()
        .find(|o| o.name.as_str() == TYPE)
        .expect("conversion")
        .clone();
    let mut encoded = serde_json::to_value(&object).expect("object");
    encoded["invariants"] = json!([{"id":"recovery_bound","expression":"self.recovered <= self.input","message":"Recovered mass exceeds source input"}]);
    object = serde_json::from_value(encoded).expect("invariant");
    let model = Model::from_definitions(&[object.clone()], &[]).expect("model");
    let artifact = json!({"irVersion":"0.1","artifactId":"demo.Conversion.entity","kind":"entity","namespace":"demo","name":"Conversion","version":"0.1.0","lifecycle":"draft","scope":{},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","objectType":object}});
    let mut store = CellStore::open_in_memory(model.clone()).expect("store");
    store
        .install_definitions(
            model,
            norn_cell::InstalledDefinitionInput {
                canonical_set: serde_json::to_string(&vec![artifact]).expect("set"),
                registry: vec![],
                receipt_sha256: "synthetic-quality-v1".into(),
                admission_receipt: None,
                readmission: None,
                diff: json!({"added":{"count":1,"ids":["demo.Conversion.entity"]}}),
                installed_at: CLOCK,
                layout: None,
            },
            Some(0),
            "synthetic",
        )
        .expect("install");
    context.world = norn_cell::MAIN_WORLD.into();
    let mut host: QualityHost =
        norn_cell::SqliteCell::new(store, context.scope.clone(), |_| BTreeMap::new())
            .expect("host");
    host.advance_to(norn_kernel::LogicalTime::from_millis(CLOCK));
    let writes = governed::fact_writes(&host, &fixture_writes()).expect("writes");
    norn_kernel::CellHost::commit(
        &mut host,
        norn_kernel::CellCommit {
            writes,
            ..norn_kernel::CellCommit::empty()
        },
    )
    .expect("load");
    (host, plan, context)
}
pub(crate) fn capture_quality(host: &mut QualityHost, recovered: i64, delivery: &str) {
    use norn_kernel::snapshot_observe::{ObservedSnapshot, commit_observed_snapshot};
    use norn_kernel::{
        CellHost, DecisionTurn, FactKey, ObservationId, Observed, Provenance, TypeCatalog, World,
        load_slice,
    };
    let FactWriteRow::Put { values, .. } = put(
        "SYN-MELT-15-1",
        75_000,
        recovered,
        "2026-10-23T12:01:00Z",
        "gold",
    ) else {
        unreachable!()
    };
    let provenance: norn_ir::InstanceProvenance = serde_json::from_value(json!({"source":{"system":"synthetic-erpnext","record":"SYN-MELT-15-1"},"mappingVersion":"synthetic.measurements@1","recordedAt":"2026-10-26T00:00:00Z","sourceFields":["input","recovered"]})).expect("provenance");
    let observation = Observed {
        id: ObservationId(delivery.into()),
        provenance: Provenance {
            source: "synthetic-erpnext".into(),
            source_id: "SYN-MELT-15-1".into(),
            observed_at: host.now(),
            mapping_version: "synthetic.measurements@1".into(),
        },
        input: BTreeMap::from([
            ("values".into(), V::Object(values.clone())),
            (
                "provenance".into(),
                norn_ir::runtime::encode(&provenance).expect("encode"),
            ),
        ]),
    };
    host.inject(&observation).expect("inject");
    let pending = host.observe().expect("observe").expect("pending");
    let model = host.store().model().clone();
    let catalog = TypeCatalog::new(model.object_types());
    let key = FactKey::new(TYPE, "SYN-MELT-15-1");
    let slice = load_slice(host, [key.clone()]).expect("slice");
    let turn = DecisionTurn {
        id: delivery.into(),
        now: host.now(),
        world: World::Main,
        consumes: Some(pending.consumed()),
    };
    commit_observed_snapshot(
        host,
        &catalog,
        &slice,
        &turn,
        ObservedSnapshot {
            key: &key,
            values: &values,
            lifecycles: &[],
            provenance: &provenance,
        },
    )
    .expect("capture");
}

/// QUERY-FANOUT: a Holding with many-to-many Tag links, for holding-grain sums.
pub(crate) mod fanout {
    use super::*;
    use norn_cell::LinkChange;
    use norn_ir::metric::QuestionMetric;
    use norn_ir::{
        ArtifactKind, ArtifactPayload, EntityIrVersion, EntityRootV2, Link, LinkCardinality,
        LinkId, Multiplicity, ObjectTypeName, PropertyId, PropertyType, WholeNumber,
    };
    pub(crate) const HOLDING: &str = "example.Holding";
    pub(crate) const TAG: &str = "example.Tag";
    pub(crate) struct Fixture {
        pub(crate) store: CellStore,
        pub(crate) plan: QuestionPlan,
        pub(crate) context: QueryContext,
        pub(crate) definitions: Vec<MetricDefinition>,
        pub(crate) catalog: EffectiveCatalog,
    }
    fn fanout_catalog(objects: &[ObjectTypeDef]) -> EffectiveCatalog {
        let template: Vec<ArtifactEnvelope> = serde_json::from_str(include_str!(
            "../../../../fixtures/ir/metrics/ontology.json"
        ))
        .expect("artifacts");
        let artifacts: Vec<_> = objects
            .iter()
            .map(|object| {
                let mut artifact = template[0].clone();
                artifact.artifact_id = format!("{}.entity.v2", object.name.as_str());
                artifact.namespace = "example".into();
                artifact.name = object.name.as_str().into();
                artifact.provenance.source_path = Some("synthetic:query-fanout".into());
                let root = EntityRootV2 {
                    entity_version: EntityIrVersion::V2_0,
                    object_type: object.clone(),
                    mutation_authority: None,
                    extensions: None,
                };
                artifact.payload = ArtifactPayload::from_kind_json(
                    &ArtifactKind::Entity,
                    norn_ir::json_tree_from_value(serde_json::to_value(root).expect("typed root"))
                        .expect("IR tree"),
                )
                .expect("payload");
                artifact
            })
            .collect();
        ScopedView::uniform(&artifacts, &std::collections::BTreeSet::new()).into_catalog()
    }
    pub(crate) fn fanout_fixture() -> Fixture {
        let (seed, seed_plan, mut context) = fixture();
        let original = seed.model().object_types().next().expect("seed").clone();
        let mut holding = original.clone();
        holding.name = ObjectTypeName(HOLDING.into());
        holding
            .properties
            .retain(|p| ["input", "occurred_at"].contains(&p.id.as_str()));
        let value = holding
            .properties
            .iter_mut()
            .find(|p| p.id.as_str() == "input")
            .expect("value");
        value.id = PropertyId("value".into());
        value.property_type = PropertyType::Decimal {
            additivity: value.property_type.additivity().clone(),
            scale: WholeNumber(3),
            unit: None,
            currency_source: None,
            per_unit: None,
            rounding: None,
            unit_source: Vec::new(),
        };
        holding.links = vec![Link {
            id: LinkId("tags".into()),
            description: None,
            target: ObjectTypeName(TAG.into()),
            cardinality: LinkCardinality {
                to: Multiplicity::Many,
                from: Multiplicity::Many,
                required: false,
            },
            acyclic: false,
            inverse: None,
            properties: vec![],
        }];
        let mut tag = original;
        tag.name = ObjectTypeName(TAG.into());
        tag.properties.retain(|p| p.id.as_str() == "metal");
        tag.properties[0].id = PropertyId("label".into());
        let objects = [holding, tag];
        let catalog = fanout_catalog(&objects);
        let model = Model::from_definitions(&objects, &[]).expect("model");
        let mut measure = seed_plan
            .definitions()
            .iter()
            .find(|d| d.name == "demo.input")
            .expect("measure")
            .clone();
        measure.name = "example.value".into();
        measure.type_params.expr = Some("value".into());
        measure
            .type_params
            .metric_aggregation_params
            .as_mut()
            .expect("aggregate")
            .semantic_model = ObjectTypeName(HOLDING.into());
        let definitions = vec![measure];
        let mut question = seed_plan.question().clone();
        question.name = "example.holding_value".into();
        question.object_set = ObjectTypeName(HOLDING.into());
        question.metrics = vec![QuestionMetric {
            metric: "example.value".into(),
            inline: None,
            reaggregate: None,
        }];
        question.dimensions.clear();
        question.filters.clear();
        let plan = admit(&definitions, &question, &catalog, 100).expect("holding grain");
        context.mapping_pin = "synthetic:holding-values/1".into();
        context.population_pin = "all-example-holdings".into();
        context.source_cursors = BTreeMap::from([(
            "fixture".into(),
            BTreeMap::from([("holdings".into(), "seed/1".into())]),
        )]);
        context.watermarks = BTreeMap::from([(
            "fixture".into(),
            BTreeMap::from([(
                "holdings".into(),
                Watermark {
                    observed: "seed/1".into(),
                    heartbeat_ms: Some(CLOCK),
                    complete: true,
                },
            )]),
        )]);
        Fixture {
            store: CellStore::open_in_memory(model).expect("store"),
            plan,
            context,
            definitions,
            catalog,
        }
    }
    pub(crate) fn holding(id: &str, value: i64) -> FactWriteRow {
        FactWriteRow::Put {
            object_type: HOLDING.into(),
            key: id.into(),
            values: BTreeMap::from([
                (
                    "value".into(),
                    V::from(Decimal::parse(&value.to_string()).expect("exact")),
                ),
                ("occurred_at".into(), V::from("2026-10-23T00:00:00Z")),
            ]),
        }
    }
    pub(crate) fn tags(batch: &mut CommitBatch, id: &str, count: u8) {
        for n in 0..count {
            let tag = format!("{id}-tag-{n}");
            batch.writes.push(FactWriteRow::Put {
                object_type: TAG.into(),
                key: tag.clone(),
                values: BTreeMap::from([("label".into(), V::from(tag.clone()))]),
            });
            batch.links.push(LinkChange::Add {
                object_type: HOLDING.into(),
                link: "tags".into(),
                source: id.into(),
                target: tag,
                target_type: Some(TAG.into()),
                values: BTreeMap::new(),
            });
        }
    }
    pub(crate) fn fanout_batch() -> CommitBatch {
        CommitBatch {
            world: WORLD.into(),
            scope: "synthetic".into(),
            logical_time: CLOCK,
            ..CommitBatch::default()
        }
    }
}
