#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "integration-test assertions and fixture mutation"
)]

use std::collections::BTreeSet;

use crate::checker_fixture::assert_error_code as assert_code;
use norn_checker::Diagnostic;
use norn_ir::WholeNumber;
use norn_ir::metric::FreshnessPolicy;
use norn_testkit::hegel::{Hegel, generators};

use norn_checker::entity_scopes::ScopedView;
use norn_checker::metric::codes;
use norn_checker::{EffectiveCatalog, check_metrics_and_questions};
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

const CUSTOMERS: &str =
    include_str!("../../../fixtures/ir/metrics/distinct-customers.definition.json");

const SALES_QUESTION: &str =
    include_str!("../../../fixtures/ir/metrics/sales-by-store-day.question.json");

const MODEL: &str = "/type_params/metric_aggregation_params/semantic_model";

const MEASURE: &str = "/type_params/expr";

const TIME: &str = "/x-norn/timeDimension";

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

fn run(metrics: &[&Value], questions: &[&Value], source: &str) -> Vec<Diagnostic> {
    let metrics: Vec<_> = metrics.iter().map(|value| decode(value)).collect();
    let questions: Vec<_> = questions.iter().map(|value| decode(value)).collect();
    check_metrics_and_questions(&metrics, &questions, &catalog(source))
}

fn check(metric: &Value, question: &Value) -> Vec<Diagnostic> {
    run(&[metric], &[question], ONTOLOGY)
}

fn sales() -> (Value, Value) {
    (wire(SALES), wire(SALES_QUESTION))
}

fn set(value: &mut Value, pointer: &str, replacement: Value) {
    let (parent, key) = pointer.rsplit_once('/').expect("field pointer");
    let parent = value.pointer_mut(parent).expect("fixture parent");
    if parent.is_array() {
        parent[key.parse::<usize>().expect("array index")] = replacement;
    } else {
        parent[key] = replacement;
    }
}

fn edited(value: &Value, changes: &[(&str, Value)]) -> Value {
    let mut result = value.clone();
    for (pointer, replacement) in changes {
        set(&mut result, pointer, replacement.clone());
    }
    result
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

fn at(findings: &[Diagnostic], code: &str, pointer: &str) -> bool {
    findings
        .iter()
        .any(|d| d.code == code && d.span.as_ref().is_some_and(|s| s.pointer == pointer))
}

fn dimension(links: &[&str], property: &str) -> Value {
    json!({"links":links, "property":property})
}

fn filter(path: &Value, operator: &str, value: &Value) -> Value {
    json!([{"path":path, "operator":operator, "value":value}])
}

fn rollup(aggregate: &str, axes: &[Value], over_time: bool) -> Value {
    json!({"aggregate":aggregate, "across":axes, "overTime":over_time})
}

#[test]
fn fan_out_is_checked_at_every_hop_in_both_directions() {
    let (mut metric, question) = sales();
    for links in [
        &["parent_sales_invoice", "items"][..],
        &["parent_sales_invoice", "customer", "stores"][..],
    ] {
        let axis = dimension(links, "name");
        let question = edited(&question, &[("/groupBy", json!([{"path":axis}]))]);
        remove(&mut metric, "/x-norn/safeAggregation");
        assert_code(&check(&metric, &question), codes::FAN_OUT);
        metric["x-norn"]["safeAggregation"] = json!("symmetric");
        assert_eq!(check(&metric, &question), []);
        let rolled = edited(
            &question,
            &[("/aggregate/0/reaggregate", rollup("sum", &[axis], false))],
        );
        let findings = check(&metric, &rolled);
        assert_code(&findings, codes::FAN_OUT_ROLLUP);
        assert!(
            at(
                &findings,
                codes::FAN_OUT_ROLLUP,
                "/questions/0/aggregate/0/reaggregate/across/0"
            ),
            "{findings:?}"
        );
    }
    let mut ontology = wire(ONTOLOGY);
    ontology[1]["payload"]["objectType"]["links"][0]["inverse"] = json!("invoices");
    let metric = edited(
        &wire(CUSTOMERS),
        &[
            (MODEL, json!("erpnext.Customer")),
            (MEASURE, json!("name")),
            (TIME, dimension(&["invoices"], "posting_date")),
            ("/x-norn/safeAggregation", json!("symmetric")),
        ],
    );
    assert_code(
        &run(&[&metric], &[], &ontology.to_string()),
        codes::INVALID_TIME,
    );
}

fn ratio() -> Value {
    json!({"name":"erpnext.ratio","label":"Ratio","type":"ratio","type_params":{"numerator":"erpnext.net_sales","denominator":"erpnext.other"},"x-norn":{"irVersion":"0.1","additivity":{"kind":"non_additive"},"timeDimension":{"links":["parent_sales_invoice"],"property":"posting_date"},"owner":"finance","certified":false}})
}

#[test]
fn ratios_check_units_currencies_object_grain_references_cycles_and_additivity() {
    let (sales, _) = sales();
    let mut other = sales.clone();
    other["name"] = json!("erpnext.other");
    let base_ratio = ratio();
    let run = |a: &Value, b: &Value, c: &Value| run(&[a, b, c], &[], ONTOLOGY);
    assert_eq!(run(&sales, &other, &base_ratio), []);
    let mut average = other.clone();
    average["type_params"]["metric_aggregation_params"]["agg"] = json!("average");
    average["x-norn"]["additivity"] = json!({"kind":"non_additive"});
    assert_code(
        &run(&sales, &average, &base_ratio),
        codes::RATIO_AGGREGATION,
    );

    other["x-norn"]["currency"] = json!({"property":{"links":["parent_sales_invoice"],"property":"currency"},"conversion":{"target":"USD","rate":{"property":"conversion_rate"}}});
    assert_code(&run(&sales, &other, &base_ratio), codes::UNIT_MISMATCH);
    let mut kg = sales;
    remove(&mut kg, "/x-norn/currency");
    kg["type_params"]["expr"] = json!("weight");
    let mut liters = kg.clone();
    liters["name"] = json!("erpnext.other");
    liters["type_params"]["expr"] = json!("volume");
    assert_code(&run(&kg, &liters, &base_ratio), codes::UNIT_MISMATCH);
    liters["type_params"]["expr"] = json!("weight");
    assert_eq!(run(&kg, &liters, &base_ratio), []);
    let mut bad = base_ratio.clone();
    bad["type_params"]["numerator"] = json!("erpnext.absent");
    assert_code(&run(&kg, &liters, &bad), codes::UNKNOWN_METRIC);
    bad["type_params"]["numerator"] = json!("erpnext.ratio");
    assert_code(&run(&kg, &liters, &bad), codes::METRIC_CYCLE);
    bad = base_ratio.clone();
    bad["x-norn"]["additivity"] = json!({"kind":"additive"});
    assert_code(&run(&kg, &liters, &bad), codes::INVALID_ADDITIVITY);
    liters["x-norn"]["timeDimension"] = json!({"property":"name"});
    assert_code(&run(&kg, &liters, &base_ratio), codes::GRAIN_MISMATCH);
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

fn marked_catalog(object: &str, field: &str, id: &str, label: &str, mask: &Value) -> String {
    let mut ontology = wire(ONTOLOGY);
    property(&mut ontology, object, field)["markings"] = json!([id]);
    let mut marking = ontology[0].clone();
    marking["artifactId"] = json!("erpnext.markings.entity");
    marking["name"] = json!("Markings");
    marking["payload"] = json!({"entityVersion":"2.0","markings":[{
        "id":id,"label":label,"severity":"high","category":id,"mask":mask
    }]});
    ontology.as_array_mut().expect("ontology").push(marking);
    ontology.to_string()
}

#[test]
fn a_question_cannot_group_or_filter_by_a_marked_field() {
    let (metric, question) = sales();
    let ontology = marked_catalog(
        "erpnext.Customer",
        "customer_name",
        "pii.contact",
        "Contact",
        &json!({"kind":"pseudonym","subject":"Customer"}),
    );
    let check = |question: &Value| run(&[&metric], &[question], &ontology);
    assert_eq!(check(&question), []);
    let links = ["parent_sales_invoice", "customer"];
    let path = dimension(&links, "customer_name");
    let grouped = edited(&question, &[("/groupBy/0", json!({"path":path}))]);
    let findings = check(&grouped);
    assert!(at(&findings, codes::MARKED_FIELD, "/questions/0/groupBy/0"));
    let filtered = edited(
        &question,
        &[("/filter", filter(&path, "eq", &json!("Ada")))],
    );
    let findings = check(&filtered);
    let marked = findings.iter().filter(|d| d.code == codes::MARKED_FIELD);
    assert_eq!(marked.count(), 1);
    let unmarked = edited(
        &question,
        &[("/groupBy/0", json!({"path":dimension(&links,"name")}))],
    );
    assert!(
        check(&unmarked)
            .iter()
            .all(|d| d.code != codes::MARKED_FIELD)
    );
}
