use std::collections::{BTreeMap, BTreeSet};

use norn_checker::entity_scopes::ScopedView;
use norn_checker::metric::compute::QuestionPlan;
use norn_ir::{MetricDefinition, ObjectTypeDef, QuestionIR};

use super::*;
use crate::compute::{Engine as ComputeEngine, QueryContext};
use crate::{CellError, HostStore, MAIN_WORLD, Model};

type Fixture = (HostStore, QuestionPlan, TenantId);

fn fixture() -> Result<Fixture, Box<dyn std::error::Error>> {
    let object: ObjectTypeDef = serde_json::from_str(
        r#"{"name":"demo.Order","properties":[{"id":"amount","type":{"kind":"decimal","scale":2,"additivity":{"kind":"additive"}}},{"id":"occurred_at","type":{"kind":"timestamp","timezone":"utc"}}]}"#,
    )?;
    let entity = serde_json::from_str(&format!(
        r#"{{"irVersion":"0.1","artifactId":"demo.Order","kind":"entity","namespace":"demo","name":"demo.Order","version":"1.0.0","lifecycle":"active","scope":{{"orgId":"org_demo","environmentId":"dev"}},"dependencies":[],"provenance":{{"source":"authoring_sdk"}},"payload":{{"entityVersion":"2.0","objectType":{}}}}}"#,
        serde_json::to_string(&object)?
    ))?;
    let metric: MetricDefinition = serde_json::from_str(
        r#"{"name":"demo.total_amount","label":"Total amount","type":"simple","type_params":{"expr":"amount","metric_aggregation_params":{"semantic_model":"demo.Order","agg":"sum","agg_time_dimension":"occurred_at"}},"x-norn":{"irVersion":"0.1","additivity":{"kind":"additive"},"timeDimension":{"property":"occurred_at"},"owner":"finance","certified":true}}"#,
    )?;
    let question: QuestionIR = serde_json::from_str(
        r#"{"irVersion":"0.1","name":"demo.order_total","objectSet":"demo.Order","aggregate":[{"metric":"demo.total_amount"}],"window":{"start":"2026-01-01T00:00:00Z","end":"2026-12-31T00:00:00Z"},"freshness":{"kind":"live","maxAgeMs":5000},"calendar":"iso_utc"}"#,
    )?;
    let catalog = ScopedView::uniform(&[entity], &BTreeSet::new()).into_catalog();
    let plan = norn_checker::metric::compute::admit(&[metric], &question, &catalog, 100)
        .map_err(|diags| format!("{diags:?}"))?;
    let store = HostStore::open_in_memory(Model::from_definitions(&[object], &[])?)?;
    Ok((store, plan, TenantId::of_scope("org_demo/dev")))
}

fn context() -> QueryContext {
    QueryContext {
        world: MAIN_WORLD.to_owned(),
        scope: "org_demo/dev".to_owned(),
        population_pin: "test".to_owned(),
        authorization_epoch: 1,
        mapping_pin: "test".to_owned(),
        now_ms: 10_000,
        source_cursors: BTreeMap::new(),
        watermarks: BTreeMap::new(),
    }
}

fn answer(provenance: SnapshotProvenance) -> EvaluateResponse {
    EvaluateResponse {
        population: 0,
        excluded: Vec::new(),
        buckets: Vec::new(),
        unlinked: 0,
        provenance,
    }
}

/// QUERY-FRESH-1: the cell accepts an engine's answer only for exactly
/// the snapshot it prepared, read exactly, and reports that engine.
#[test]
fn prepared_answers_bind_authorization_and_temporal_capabilities() {
    norn_testkit::check_property(
        &norn_testkit::Settings::new(file!()).cases(5),
        &("population-[a-z]{1,14}"),
        |pin| {
            let run = || -> Result<(), Box<dyn std::error::Error>> {
                assert_an_answer_is_accepted_only_for_the_snapshot_prepared(&pin)?;
                historical_reads_need_exact_bitemporal(&pin)?;
                a_denied_population_is_answered_by_the_cell(&pin)?;
                Ok(())
            };
            run().map_err(|error| proptest::test_runner::TestCaseError::fail(error.to_string()))
        },
    );
}

fn assert_an_answer_is_accepted_only_for_the_snapshot_prepared(
    pin: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let (store, plan, tenant) = fixture()?;
    let prepared = store.analytics_prepare(
        &plan,
        QueryContext {
            population_pin: pin.to_owned(),
            ..context()
        },
        &tenant,
    )?;
    let Source::Mirror {
        world,
        table,
        frontier,
        scope,
        ..
    } = prepared.request().source.clone()
    else {
        return Err("a mirror source".into());
    };
    let read = ReadSnapshot::Mirror {
        world,
        table: table.clone(),
        frontier,
        scope,
        model_pin: store.model().model_hash().to_owned(),
        schema_pin: store.analytics_table(&table)?.pin,
    };
    let exact = SnapshotProvenance {
        engine: AnalyticalEngineId::DataFusion,
        tenant: tenant.clone(),
        snapshot: read,
        freshness: Freshness::Exact,
    };
    let edit = |f: fn(&mut SnapshotProvenance)| {
        let mut p = exact.clone();
        f(&mut p);
        p
    };
    let stale = [
        edit(|p| p.tenant = TenantId::of_scope("org_other/dev")),
        edit(|p| p.freshness = Freshness::Stale),
        edit(|p| p.freshness = Freshness::Fresh),
        edit(|p| {
            if let ReadSnapshot::Mirror { world, .. } = &mut p.snapshot {
                *world = "branch".into();
            }
        }),
        edit(|p| {
            if let ReadSnapshot::Mirror { frontier, .. } = &mut p.snapshot {
                *frontier = u64::MAX;
            }
        }),
        edit(|p| {
            if let ReadSnapshot::Mirror { model_pin, .. } = &mut p.snapshot {
                *model_pin = "another model".into();
            }
        }),
        edit(|p| {
            if let ReadSnapshot::Mirror { schema_pin, .. } = &mut p.snapshot {
                *schema_pin = "another schema".into();
            }
        }),
        edit(|p| {
            p.snapshot = ReadSnapshot::Dataset {
                table: "demo.Order".into(),
                load: "load-1".into(),
            };
        }),
    ];
    for provenance in stale {
        let prepared = store.analytics_prepare(
            &plan,
            QueryContext {
                population_pin: pin.to_owned(),
                ..context()
            },
            &tenant,
        )?;
        let res = store.analytics_answer(prepared, answer(provenance.clone()));
        assert!(
            matches!(
                res,
                Err(CellError::ComputeRefused("core.compute.stale_input"))
            ),
            "{provenance:?}"
        );
    }
    let prepared = store.analytics_prepare(
        &plan,
        QueryContext {
            population_pin: pin.to_owned(),
            ..context()
        },
        &tenant,
    )?;
    let result = store.analytics_answer(prepared, answer(exact))?;
    assert_eq!(result.engine, ComputeEngine::DataFusion);
    Ok(())
}

/// / Core 03: a historical read (a valid-time `as_of` or a knowledge
/// cutoff's model) needs `exact_bitemporal`; a current read needs nothing.
fn historical_reads_need_exact_bitemporal(pin: &str) -> Result<(), Box<dyn std::error::Error>> {
    let (store, plan, tenant) = fixture()?;
    let prepared = store.analytics_prepare(
        &plan,
        QueryContext {
            population_pin: pin.to_owned(),
            ..context()
        },
        &tenant,
    )?;
    let current = prepared.request().query.clone();
    let as_of = Lowered {
        as_of: Some(crate::analytics::AsOf {
            column: "occurred_at".into(),
            periods: Vec::new(),
        }),
        ..current.clone()
    };
    let mut at_cutoff = prepared.request().source.clone();
    if let Source::Mirror { model, .. } = &mut at_cutoff {
        *model = Some(store.model().model_hash().to_owned());
    }
    let live = &prepared.request().source;
    let none = EngineCapabilities::default();
    for (caps, query, source, answers) in [
        (none, &current, live, true),
        (none, &as_of, live, false),
        (none, &current, &at_cutoff, false),
        (EngineCapabilities::DUCKDB, &as_of, &at_cutoff, true),
    ] {
        assert_eq!(caps.answers(query, source), answers, "{query:?} {source:?}");
    }
    Ok(())
}

/// A caller the population gate denies gets the cell's own empty answer:
/// no engine call, so no engine is named.
fn a_denied_population_is_answered_by_the_cell(
    pin: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let (store, plan, tenant) = fixture()?;
    let prepared = store.analytics_prepare(
        &plan,
        QueryContext {
            population_pin: pin.to_owned(),
            ..context()
        },
        &tenant,
    )?;
    let result = store.analytics_empty_authorized_answer(prepared)?;
    assert_eq!(result.engine, ComputeEngine::Cell);
    assert!(result.rows.is_empty());
    Ok(())
}
