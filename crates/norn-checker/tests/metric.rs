#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "integration-test assertions and fixture mutation"
)]

use std::collections::BTreeSet;

use norn_ir::WholeNumber;
use norn_ir::metric::FreshnessPolicy;
use norn_testkit::hegel::{Hegel, generators};

use norn_checker::entity_scopes::ScopedView;

use norn_checker::EffectiveCatalog;
use norn_ir::{ArtifactEnvelope, MetricDefinition, PropertyTypeName, QuestionIR};
use serde_json::{Value, json};

fn decode<T: serde::de::DeserializeOwned>(value: &Value) -> T {
    let mut value = value.clone();
    if value.get("type").is_some_and(|t| t == "simple")
        && let Some(time) = value.pointer("/x-norn/timeDimension")
    {
        let path: norn_ir::metric::DimensionPath =
            serde_json::from_value(time.clone()).expect("time");
        value["type_params"]["metric_aggregation_params"]["agg_time_dimension"] =
            json!(norn_checker::metric::field_name(&path));
    }
    serde_json::from_str(&value.to_string()).expect("typed fixture decodes")
}

const ONTOLOGY: &str = include_str!("../../../fixtures/ir/metrics/ontology.json");

const SALES: &str = include_str!("../../../fixtures/ir/metrics/net-sales.definition.json");

const SALES_QUESTION: &str =
    include_str!("../../../fixtures/ir/metrics/sales-by-store-day.question.json");

fn wire(source: &str) -> Value {
    serde_json::from_str(source).expect("fixture JSON")
}

fn catalog(source: &str) -> EffectiveCatalog {
    let artifacts: Vec<ArtifactEnvelope> = serde_json::from_str(source).expect("ontology");
    ScopedView::uniform(
        &artifacts,
        &BTreeSet::from([PropertyTypeName("iso4217.currency_code".into())]),
    )
    .into_catalog()
}

fn sales() -> (Value, Value) {
    (wire(SALES), wire(SALES_QUESTION))
}

fn remove(value: &mut Value, pointer: &str) {
    let (parent, key) = pointer.rsplit_once('/').expect("field pointer");
    value
        .pointer_mut(parent)
        .and_then(Value::as_object_mut)
        .expect("object")
        .remove(key);
}

fn property<'a>(ontology: &'a mut Value, object: &str, field: &str) -> &'a mut Value {
    ontology
        .as_array_mut()
        .expect("ontology")
        .iter_mut()
        .find(|artifact| artifact["payload"]["objectType"]["name"] == object)
        .expect("object")["payload"]["objectType"]["properties"]
        .as_array_mut()
        .expect("properties")
        .iter_mut()
        .find(|property| property["id"] == field)
        .expect("property")
}

fn keyed_compute_fixture() -> (Vec<MetricDefinition>, QuestionIR, EffectiveCatalog) {
    let (mut measure, mut question) = sales();
    measure["type_params"]["expr"] = json!("weight");
    measure["type_params"]["metric_aggregation_params"]["agg_time_dimension"] =
        json!("observed_at");
    measure["x-norn"]["timeDimension"] = json!({"property":"observed_at"});
    measure["x-norn"]["defaultFilters"] = json!([]);
    remove(&mut measure, "/x-norn/currency");
    remove(&mut question, "/compare");
    question["groupBy"] = json!([{"path":{"property":"observed_at"},"grain":"week"}]);
    let mut ontology: Value = serde_json::from_str(ONTOLOGY).expect("ontology");
    ontology[0]["payload"]["objectType"]["properties"]
        .as_array_mut()
        .expect("properties")
        .push(json!({"id":"observed_at","type":{"kind":"timestamp","timezone":"utc"}}));
    (
        vec![decode(&measure)],
        decode(&question),
        catalog(&ontology.to_string()),
    )
}

#[test]
fn query_freshness_shape_never_admits_a_zero_age() {
    Hegel::new(|tc| {
        let age = if tc.draw(generators::booleans()) {
            0
        } else {
            tc.draw(generators::integers::<u64>().min_value(1).max_value(10_000))
        };
        let delayed = tc.draw(generators::booleans());
        let (definitions, mut question, catalog) = keyed_compute_fixture();
        question.freshness = if delayed {
            FreshnessPolicy::Delayed {
                max_age_ms: WholeNumber(age),
            }
        } else {
            FreshnessPolicy::Live {
                max_age_ms: WholeNumber(age),
            }
        };
        assert_eq!(
            norn_checker::metric::compute::admit(&definitions, &question, &catalog, 100).is_ok(),
            age > 0
        );
    })
    .run();
}
