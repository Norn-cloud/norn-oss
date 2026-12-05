#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "integration-test assertions and fixture mutation"
)]

use std::collections::{BTreeMap, BTreeSet};

use crate::checker_fixture::diagnostic_cases;
use norn_checker::Diagnostic;
use norn_checker::metric::compute::{
    AMBIGUOUS_GRAIN, UNSUPPORTED_ENGINE, admit, contribution::project,
};
use norn_ir::metric::FreshnessPolicy;
use norn_ir::{RuntimeValue, WholeNumber};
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
const CUSTOMER_QUESTION: &str =
    include_str!("../../../fixtures/ir/metrics/customers-by-region-week.question.json");

const AGG: &str = "/type_params/metric_aggregation_params/agg";
const MODEL: &str = "/type_params/metric_aggregation_params/semantic_model";
const MEASURE: &str = "/type_params/expr";
const CURRENCY: &str = "/x-norn/currency";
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

const ITEM: &str = "erpnext.SalesInvoiceItem";
const INVOICE: &str = "erpnext.SalesInvoice";

fn at(findings: &[Diagnostic], code: &str, pointer: &str) -> bool {
    findings
        .iter()
        .any(|d| d.code == code && d.span.as_ref().is_some_and(|s| s.pointer == pointer))
}

#[track_caller]
fn assert_code(findings: &[Diagnostic], code: &str) {
    crate::checker_fixture::assert_code(findings, code);
    for finding in findings {
        assert!(
            finding.registration().is_some() && finding.is_error(),
            "{finding:?}"
        );
        if [codes::UNDECLARED_ADDITIVITY, codes::RATIO_AGGREGATION].contains(&finding.code.as_str())
        {
            assert_eq!(
                finding.remediation,
                Some(norn_checker::DiagnosticRemediation::FixDefinition)
            );
        }
        assert!(
            finding
                .span
                .as_ref()
                .expect("span")
                .pointer
                .starts_with('/')
        );
    }
}

#[track_caller]
fn verdict(findings: &[Diagnostic], expected: Option<&str>) {
    if let Some(code) = expected {
        assert_code(findings, code);
    } else {
        assert_eq!(findings, []);
    }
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
fn erpnext_goldens_resolve_required_parent_time_and_currency_conversion() {
    let metrics =
        [SALES, CUSTOMERS].map(|s| serde_json::from_str::<MetricDefinition>(s).expect("metric"));
    let questions = [SALES_QUESTION, CUSTOMER_QUESTION]
        .map(|s| serde_json::from_str::<QuestionIR>(s).expect("question"));
    let findings = check_metrics_and_questions(&metrics, &questions, &catalog(ONTOLOGY));
    assert_eq!(findings, [], "{findings:?}");
}

#[test]
fn metric_and_question_field_edits_report_registered_errors() {
    let (metric, question) = sales();
    assert_eq!(check(&metric, &question), []);
    for (code, pointer, value) in diagnostic_cases! {
        codes::INVALID_NAME, "/name" => json!("Sales");
        codes::INVALID_OWNER, "/x-norn/owner" => json!(" ");
        codes::UNKNOWN_OBJECT, "/type_params/metric_aggregation_params/semantic_model" => json!("erpnext.Missing");
        codes::UNKNOWN_PATH, "/type_params/expr" => json!("absent");
        codes::INVALID_MEASURE, "/type_params/expr" => json!("name");
        codes::INVALID_TIME, "/x-norn/timeDimension/property" => json!("docstatus");
        codes::UNKNOWN_PATH, "/x-norn/timeDimension/links" => json!(["absent"]);
        codes::INVALID_FILTER, "/x-norn/defaultFilters/0/value" => json!(12);
        codes::INVALID_FILTER, "/x-norn/defaultFilters/0/operator" => json!("gt");
        codes::INVALID_CURRENCY, "/x-norn/currency/property/property" => json!("name");
        codes::INVALID_CONVERSION, "/x-norn/currency/conversion/target" => json!("sar");
        codes::INVALID_CONVERSION, "/x-norn/currency/conversion/rate/property" => json!("name");
        codes::INVALID_ADDITIVITY, "/x-norn/additivity" => json!({"kind":"semi_additive","over":"time","aggregate":"sum"});
    } {
        assert_code(
            &check(&edited(&metric, &[(pointer, value)]), &question),
            code,
        );
    }
    for (code, pointer, value) in diagnostic_cases! {
        codes::QUESTION_NAME, "/name" => json!("Bad");
        codes::EMPTY_METRICS, "/aggregate" => json!([]);
        codes::UNKNOWN_METRIC, "/aggregate/0/metric" => json!("erpnext.absent");
        codes::UNKNOWN_PATH, "/groupBy/0/path/links" => json!(["parent_sales_invoice", "absent"]);
        codes::UNKNOWN_PATH, "/groupBy/0/path/property" => json!("absent");
        codes::INVALID_WINDOW, "/window/end" => json!("2026-09-01T00:00:00Z");
        codes::INVALID_WINDOW, "/window/start" => json!("2026-02-30T00:00:00Z");
        codes::INVALID_WINDOW, "/window/start" => json!("2026-10-01T00:00:00+00:00");
        codes::INVALID_FRESHNESS, "/freshness" => json!({"kind":"delayed","maxAgeMs":0});
        codes::INVALID_FRESHNESS, "/freshness" => json!({"kind":"as_of","at":"2026-02-30T00:00:00Z"});
        codes::UNKNOWN_COMPARISON, "/compare" => json!({"kind":"plan","question":"erpnext.absent"});
    } {
        assert_code(
            &check(&metric, &edited(&question, &[(pointer, value)])),
            code,
        );
    }

    let mut grouped = question.clone();
    grouped["groupBy"][0]["grain"] = json!("day");
    assert_code(&check(&metric, &grouped), codes::INVALID_DIMENSION);
    for (value, code) in [
        (json!("12.50"), Some(codes::INVALID_FILTER)),
        (json!(12.5), None),
    ] {
        let mut filtered = question.clone();
        filtered["filter"] =
            json!([{"path":{"property":"net_amount"},"operator":"eq","value":value}]);
        verdict(&check(&metric, &filtered), code);
    }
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

#[test]
fn sums_without_conversion_aggregate_per_currency() {
    let (mut metric, question) = sales();
    remove(&mut metric, "/x-norn/currency/conversion");
    let currency = dimension(&["parent_sales_invoice"], "currency");
    let mut grouped = question.clone();
    grouped["groupBy"]
        .as_array_mut()
        .expect("groupBy")
        .push(json!({"path":currency}));
    let rolled = edited(
        &grouped,
        &[(
            "/aggregate/0/reaggregate",
            rollup("sum", std::slice::from_ref(&currency), false),
        )],
    );
    for (candidate, expected) in [
        (question.clone(), Some(codes::MIXED_CURRENCY)),
        (grouped, None),
        (rolled, Some(codes::MIXED_CURRENCY)),
        (
            edited(
                &question,
                &[("/filter", filter(&currency, "eq", &json!("SAR")))],
            ),
            None,
        ),
        (
            edited(
                &question,
                &[("/filter", filter(&currency, "ne", &json!("SAR")))],
            ),
            Some(codes::MIXED_CURRENCY),
        ),
        (
            edited(
                &question,
                &[("/filter", filter(&currency, "eq", &json!("sar")))],
            ),
            Some(codes::INVALID_FILTER),
        ),
    ] {
        verdict(&check(&metric, &candidate), expected);
    }
    for other in ["fx_currency", "base_currency"] {
        metric["x-norn"]["currency"]["property"]["property"] = json!(other);
        assert_code(&check(&metric, &question), codes::CURRENCY_SOURCE_MISMATCH);
    }
}

#[test]
fn rollups_enforce_semi_additive_time_and_non_additive_dimensions() {
    let (mut metric, question) = sales();
    let time = metric["x-norn"]["timeDimension"].clone();
    let axis = question["groupBy"][0]["path"].clone();
    metric["x-norn"]["additivity"] =
        json!({"kind":"semi_additive","over":"time","aggregate":"last"});
    for (expected, path, value) in diagnostic_cases! {
        codes::SEMI_ADDITIVE_TIME, "/aggregate/0/reaggregate" => rollup("sum", &[], true);
        codes::SNAPSHOT_AGGREGATION, "/aggregate/0/reaggregate" => rollup("last", &[], true);
        codes::SEMI_ADDITIVE_TIME, "/aggregate/0/reaggregate" => rollup("sum", std::slice::from_ref(&time), false);
        codes::SNAPSHOT_AGGREGATION, "/aggregate/0/reaggregate" => rollup("sum", std::slice::from_ref(&axis), false);
        codes::MIXED_AXIS_ROLLUP, "/aggregate/0/reaggregate" => rollup("last", std::slice::from_ref(&axis), true);
        codes::MIXED_AXIS_ROLLUP, "/aggregate/0/reaggregate" => rollup("last", &[axis.clone(), time], false);
        codes::SNAPSHOT_AGGREGATION, "/groupBy" => json!([]);
        codes::SNAPSHOT_AGGREGATION, "/groupBy/1/grain" => json!("day");
        codes::SNAPSHOT_AGGREGATION, "/groupBy/1/grain" => json!("month");
        codes::SNAPSHOT_AGGREGATION, "/groupBy/1/grain" => json!("year");
    } {
        assert_code(
            &check(&metric, &edited(&question, &[(path, value)])),
            expected,
        );
    }
    for (kind, axes, expected) in [
        ("non_additive", vec![axis], codes::NON_ADDITIVE_ROLLUP),
        (
            "additive",
            vec![dimension(&[], "absent")],
            codes::INVALID_ROLLUP,
        ),
    ] {
        metric["x-norn"]["additivity"] = json!({"kind":kind});
        let rolled = edited(
            &question,
            &[("/aggregate/0/reaggregate", rollup("sum", &axes, false))],
        );
        assert_code(&check(&metric, &rolled), expected);
    }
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

#[test]
fn aggregate_algebra_rejects_additive_averages_min_max_and_distinct_counts() {
    for aggregate in ["average", "min", "max", "count_distinct"] {
        let (mut metric, question) = sales();
        metric["type_params"]["metric_aggregation_params"]["agg"] = json!(aggregate);
        assert_code(&check(&metric, &question), codes::INVALID_ADDITIVITY);
        metric["x-norn"]["additivity"] = json!({"kind":"non_additive"});
        if aggregate == "count_distinct" {
            remove(&mut metric, "/x-norn/currency");
        }
        assert_eq!(check(&metric, &question), []);
    }
    let (mut metric, question) = sales();
    remove(&mut metric, "/x-norn/currency");
    metric["type_params"]["metric_aggregation_params"]["agg"] = json!("count");
    remove(&mut metric, "/type_params/expr");
    assert_eq!(check(&metric, &question), []);
    metric["type_params"]["metric_aggregation_params"]["agg"] = json!("sum");
    assert_code(&check(&metric, &question), codes::INVALID_MEASURE);
}

#[test]
fn duplicates_comparison_cycles_and_depth_limits_are_rejected() {
    let (metric, question) = sales();
    let mut duplicate_measure = question.clone();
    duplicate_measure["aggregate"]
        .as_array_mut()
        .expect("aggregate")
        .push(question["aggregate"][0].clone());
    let mut duplicate_dimension = question.clone();
    duplicate_dimension["groupBy"]
        .as_array_mut()
        .expect("dimensions")
        .push(question["groupBy"][0].clone());
    let self_reference = edited(
        &question,
        &[(
            "/compare",
            json!({"kind":"forecast","question":question["name"]}),
        )],
    );
    let deep = edited(
        &metric,
        &[("/x-norn/timeDimension/links", json!(vec!["items"; 65]))],
    );
    for (metrics, questions, expected) in [
        (vec![&metric, &metric], vec![], codes::DUPLICATE_METRIC),
        (
            vec![&metric],
            vec![&question, &question],
            codes::DUPLICATE_QUESTION,
        ),
        (
            vec![&metric],
            vec![&duplicate_measure],
            codes::DUPLICATE_SELECTION,
        ),
        (
            vec![&metric],
            vec![&duplicate_dimension],
            codes::DUPLICATE_SELECTION,
        ),
        (
            vec![&metric],
            vec![&self_reference],
            codes::COMPARISON_CYCLE,
        ),
        (vec![&deep], vec![], codes::COMPLEXITY_LIMIT),
    ] {
        assert_code(&run(&metrics, &questions, ONTOLOGY), expected);
    }
}

#[test]
fn timestamp_windows_compare_instants_including_fractional_seconds() {
    let (metric, mut question) = sales();
    question["window"] = json!({"start":"2026-10-01T00:00:00Z","end":"2026-10-01T00:00:00.1Z"});
    assert_eq!(check(&metric, &question), []);
    question["window"] =
        json!({"start":"2026-10-01T00:00:00.10Z","end":"2026-10-01T00:00:00.100Z"});
    assert_code(&check(&metric, &question), codes::INVALID_WINDOW);
}

#[test]
fn shared_units_and_authoritative_currency_resolve_through_inheritance() {
    let (metric, question) = sales();
    for (id, name, field, kind) in [
        (
            "erpnext.property_types.entity.v2",
            "erpnext.mass",
            "weight",
            json!({
                "kind":"decimal","additivity":{"kind":"additive"},"scale":3,"unit":{"system":"ucum","code":"kg"}
            }),
        ),
        (
            "erpnext.money_types.entity.v2",
            "erpnext.money",
            "net_amount",
            json!({
                "kind":"decimal","additivity":{"kind":"additive"},"scale":2,
                "currencySource":{"links":["parent_sales_invoice"],"property":"currency"}
            }),
        ),
    ] {
        let mut ontology = wire(ONTOLOGY);
        let mut shared = ontology[0].clone();
        shared["artifactId"] = json!(id);
        shared["payload"] =
            json!({"entityVersion":"2.0","propertyTypes":[{"name":name,"type":kind}]});
        property(&mut ontology, ITEM, field)["type"] = json!({"kind":"ref","name":name});
        let mut subtype = ontology[0].clone();
        subtype["artifactId"] = json!("erpnext.SpecialInvoiceItem.entity.v2");
        subtype["payload"] = json!({"entityVersion":"2.0","objectType":{"name":"erpnext.SpecialInvoiceItem","extends":ITEM}});
        ontology
            .as_array_mut()
            .expect("ontology")
            .extend([shared, subtype]);
        let mut measure = edited(
            &metric,
            &[
                (MODEL, json!("erpnext.SpecialInvoiceItem")),
                (MEASURE, json!(field)),
            ],
        );
        let mut query = edited(
            &question,
            &[("/objectSet", json!("erpnext.SpecialInvoiceItem"))],
        );
        if field == "weight" {
            remove(&mut measure, CURRENCY);
            query["groupBy"] =
                json!([{"path":dimension(&["parent_sales_invoice","store"], "name")}]);
        }
        assert_eq!(run(&[&measure], &[&query], &ontology.to_string()), []);
        if field == "net_amount" {
            remove(&mut measure, CURRENCY);
            assert_code(
                &run(&[&measure], &[&query], &ontology.to_string()),
                codes::MIXED_CURRENCY,
            );
        }
    }
}

#[test]
fn conversion_and_currency_paths_cannot_fan_out_or_carry_quantity_units() {
    let (metric, question) = sales();
    for (code, pointer, value) in diagnostic_cases! {
        codes::INVALID_CONVERSION, "/x-norn/currency/conversion/rate/property" => json!("weight");
        codes::INVALID_CONVERSION, "/x-norn/currency/conversion/rate" => dimension(&["parent_sales_invoice","items"],"conversion_rate");
    } {
        assert_code(
            &check(&edited(&metric, &[(pointer, value)]), &question),
            code,
        );
    }
    let both = edited(
        &metric,
        &[
            (
                "/x-norn/currency/conversion/rate",
                dimension(&["parent_sales_invoice", "items"], "conversion_rate"),
            ),
            (
                "/x-norn/currency/property/links",
                json!(["parent_sales_invoice", "items", "parent_sales_invoice"]),
            ),
        ],
    );
    assert_code(&check(&both, &question), codes::INVALID_CURRENCY);
}

#[test]
fn comparisons_check_named_questions_mappings_windows_and_outputs() {
    let (metric, question) = sales();
    let mut planned = edited(&question, &[("/name", json!("erpnext.plan"))]);
    remove(&mut planned, "/compare");
    let mut actual = edited(
        &question,
        &[("/compare", json!({"kind":"plan","question":"erpnext.plan"}))],
    );
    let compare =
        |plan: &Value, actual: &Value, metrics: &[&Value]| run(metrics, &[actual, plan], ONTOLOGY);
    assert_eq!(compare(&planned, &actual, &[&metric]), []);
    for (expected, path, value) in diagnostic_cases! {
        codes::UNKNOWN_COMPARISON, "/groupBy" => json!([]);
        codes::COMPARISON_CYCLE, "/compare" => json!({"kind":"forecast","question":actual["name"]});
    } {
        assert_code(
            &compare(&edited(&planned, &[(path, value)]), &actual, &[&metric]),
            expected,
        );
    }
    let planned_metric = edited(&metric, &[("/name", json!("erpnext.planned_sales"))]);
    planned["aggregate"][0]["metric"] = planned_metric["name"].clone();
    actual["compare"]["mapping"] =
        json!([{"metric":"erpnext.net_sales","referenceMetric":"erpnext.planned_sales"}]);
    let mismatched_period = edited(
        &planned,
        &[("/window/start", json!("2026-08-01T00:00:00Z"))],
    );
    let mismatched_output = edited(
        &planned_metric,
        &[("/x-norn/currency/conversion/target", json!("USD"))],
    );
    let no_mapping = edited(&actual, &[("/compare/mapping", json!([]))]);
    assert_eq!(compare(&planned, &actual, &[&metric, &planned_metric]), []);
    for (plan, actual, planned_metric) in [
        (&mismatched_period, &actual, &planned_metric),
        (&planned, &actual, &mismatched_output),
        (&planned, &no_mapping, &planned_metric),
    ] {
        assert_code(
            &compare(plan, actual, &[&metric, planned_metric]),
            codes::UNKNOWN_COMPARISON,
        );
    }
}

#[test]
fn filters_validate_literal_types_without_stored_value_bounds() {
    let (metric, question) = sales();
    let bad_default = edited(
        &metric,
        &[("/x-norn/defaultFilters/0/path/property", json!("absent"))],
    );
    assert_code(&check(&bad_default, &question), codes::UNKNOWN_PATH);
    for (path, operator, value, code) in [
        (
            dimension(&["parent_sales_invoice", "absent"], "name"),
            "eq",
            json!("x"),
            Some(codes::UNKNOWN_PATH),
        ),
        (dimension(&[], "idx"), "gt", json!(0), None),
        (dimension(&[], "idx"), "gt", json!(1), None),
        (
            dimension(&[], "qty"),
            "gt",
            Value::Null,
            Some(codes::INVALID_FILTER),
        ),
        (dimension(&[], "qty"), "eq", Value::Null, None),
        (
            dimension(&["parent_sales_invoice", "items"], "name"),
            "eq",
            json!("item-1"),
            None,
        ),
    ] {
        let filtered = edited(&question, &[("/filter", filter(&path, operator, &value))]);
        verdict(&check(&metric, &filtered), code);
    }
}

#[test]
fn ratio_dependency_depth_is_bounded_and_every_operand_is_checked() {
    let (metric, _) = sales();
    let base: MetricDefinition = decode(&metric);
    let mut metrics = vec![base.clone()];
    for index in 0_u32..65 {
        let mut ratio = ratio();
        ratio["name"] = json!(format!("erpnext.ratio_{index}"));
        ratio["type_params"]["numerator"] = json!(if index == 64 {
            base.name.clone()
        } else {
            format!("erpnext.ratio_{}", index.saturating_add(1))
        });
        ratio["type_params"]["denominator"] = json!(base.name.clone());
        metrics.push(decode::<MetricDefinition>(&ratio));
    }
    assert_code(
        &check_metrics_and_questions(&metrics, &[], &catalog(ONTOLOGY)),
        codes::COMPLEXITY_LIMIT,
    );
    let mut bad = ratio();
    bad["type_params"]["numerator"] = json!("erpnext.missing_a");
    bad["type_params"]["denominator"] = json!("erpnext.missing_b");
    let findings =
        check_metrics_and_questions(&[decode::<MetricDefinition>(&bad)], &[], &catalog(ONTOLOGY));
    assert_eq!(
        findings
            .iter()
            .filter(|d| d.code == codes::UNKNOWN_METRIC)
            .count(),
        2
    );
}

#[test]
fn non_additive_distinct_counts_group_underlying_objects_but_never_roll_up() {
    let mut metric: Value = serde_json::from_str(CUSTOMERS).expect("metric");
    let mut question: Value = serde_json::from_str(CUSTOMER_QUESTION).expect("question");
    assert_eq!(check(&metric, &question), []);
    question["aggregate"][0]["reaggregate"] = json!({"aggregate":"sum","across":[question["groupBy"][0]["path"].clone()],"overTime":false});
    assert_code(&check(&metric, &question), codes::NON_ADDITIVE_ROLLUP);
    metric["x-norn"]["additivity"] = json!({"kind":"additive"});
    assert_code(&check(&metric, &question), codes::INVALID_ADDITIVITY);
}

#[test]
fn ratio_questions_resolve_every_operand_dimension_and_reject_rollups() {
    let (first, mut question) = sales();
    let mut second = first.clone();
    second["name"] = json!("erpnext.other");
    let mut ratio = ratio();
    question["aggregate"][0]["metric"] = ratio["name"].clone();
    question["groupBy"] =
        json!([{"path":{"links":["parent_sales_invoice","customer","stores"],"property":"name"}}]);
    let run = |ratio: &Value, question: &Value| {
        let metrics = [
            decode::<MetricDefinition>(&first),
            decode::<MetricDefinition>(&second),
            decode::<MetricDefinition>(ratio),
        ];
        check_metrics_and_questions(
            &metrics,
            &[decode::<QuestionIR>(question)],
            &catalog(ONTOLOGY),
        )
    };
    assert_code(&run(&ratio, &question), codes::FAN_OUT);
    ratio["x-norn"]["safeAggregation"] = json!("symmetric");
    assert_eq!(run(&ratio, &question), []);
    question["aggregate"][0]["reaggregate"] = json!({"aggregate":"sum","across":[question["groupBy"][0]["path"].clone()],"overTime":false});
    assert_code(&run(&ratio, &question), codes::NON_ADDITIVE_ROLLUP);
}

#[test]
fn mandatory_paths_reject_optional_forward_and_unproven_inverse_existence() {
    let (metric, question) = sales();
    let rate = json!({"links":["parent_sales_invoice"],"property":"fx_rate"});
    let converted = edited(&metric, &[("/x-norn/currency/conversion/rate", rate)]);
    let template = wire(ONTOLOGY);
    for patches in [
        &[(
            "/0/payload/objectType/links/0/cardinality/required",
            json!(false),
        )][..],
        &[
            ("/0/payload/objectType/links/0/id", json!("declared_parent")),
            (
                "/1/payload/objectType/links/1/inverse",
                json!("parent_sales_invoice"),
            ),
        ][..],
    ] {
        let mut ontology = edited(&template, patches);
        let findings = run(&[&metric], &[&question], &ontology.to_string());
        assert_code(&findings, codes::PARTIAL_PATH);
        let partial = |path| at(&findings, codes::PARTIAL_PATH, path);
        assert!(partial("/metrics/0/x-norn/currency/property"));
        assert!(!partial("/metrics/0/x-norn/timeDimension"));
        ontology[1]["payload"]["objectType"]["properties"]
            .as_array_mut()
            .expect("properties")
            .push(json!({"id":"fx_rate","type":{"kind":"decimal","scale":8}}));
        let findings = run(&[&converted], &[], &ontology.to_string());
        assert!(
            at(
                &findings,
                codes::PARTIAL_PATH,
                "/metrics/0/x-norn/currency/conversion/rate"
            ),
            "{findings:?}"
        );
    }
    let linked = dimension(&["parent_sales_invoice", "store"], "name");
    let own = dimension(&[], "name");
    for (path, code) in [(linked, None), (own, Some(codes::INVALID_FILTER))] {
        let query = edited(&question, &[("/filter", filter(&path, "eq", &Value::Null))]);
        verdict(&check(&metric, &query), code);
    }
}

#[test]
fn monetary_type_infers_its_currency_and_rejects_rebinding() {
    let (metric, question) = sales();
    let mut inferred = metric.clone();
    remove(&mut inferred, CURRENCY);
    assert_code(&check(&inferred, &question), codes::MIXED_CURRENCY);
    let base_currency = json!({"property":dimension(&["parent_sales_invoice"],"base_currency")});
    let rebound = edited(&metric, &[(CURRENCY, base_currency)]);
    assert_code(&check(&rebound, &question), codes::CURRENCY_SOURCE_MISMATCH);
    let mut ontology = wire(ONTOLOGY);
    property(&mut ontology, ITEM, "net_amount")["type"]["currencySource"]["property"] =
        json!("base_currency");
    assert_eq!(run(&[&inferred], &[], &ontology.to_string()), []);
    let quantity = edited(&rebound, &[(MEASURE, json!("weight"))]);
    assert_code(
        &check(&quantity, &question),
        codes::CURRENCY_SOURCE_MISMATCH,
    );
}

#[test]
fn cached_dependency_depth_is_independent_of_input_order() {
    let (mut metric, _) = sales();
    remove(&mut metric, "/x-norn/currency");
    metric["type_params"] = json!({"metric_aggregation_params":{"semantic_model":"erpnext.SalesInvoiceItem","agg":"count","agg_time_dimension":"norn_path_20_parent_usales_uinvoice_12_posting_udate_value"}});
    let mut metrics = vec![decode::<MetricDefinition>(&metric)];
    for index in 0_u32..64 {
        let mut r = ratio();
        r["name"] = json!(format!("erpnext.ratio_{index}"));
        r["type_params"]["numerator"] = if index == 0 {
            metric["name"].clone()
        } else {
            json!(format!("erpnext.ratio_{}", index.saturating_sub(1)))
        };
        r["type_params"]["denominator"] = metric["name"].clone();
        metrics.push(decode::<MetricDefinition>(&r));
    }
    assert_eq!(
        check_metrics_and_questions(&metrics[..64], &[], &catalog(ONTOLOGY)),
        []
    );
    assert_code(
        &check_metrics_and_questions(&metrics, &[], &catalog(ONTOLOGY)),
        codes::COMPLEXITY_LIMIT,
    );
    metrics.reverse();
    assert_code(
        &check_metrics_and_questions(&metrics, &[], &catalog(ONTOLOGY)),
        codes::COMPLEXITY_LIMIT,
    );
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
fn property_additivity_declared_sum_preserves_typed_identity_and_freshness() {
    let (definitions, question, catalog) = keyed_compute_fixture();
    let plan = admit(&definitions, &question, &catalog, 100).expect("keyed sum");
    assert_eq!(plan.grain(), &question.object_set);
    assert_eq!(plan.question(), &question);
    assert_eq!(plan.max_items(), 100);
    let [sum] = plan.sums() else {
        panic!("one measure")
    };
    assert_eq!(sum.property.id.as_str(), "weight");
    assert_eq!(sum.time_property.as_str(), "observed_at");
    assert!(
        matches!(&sum.property.kind, norn_checker::EffectiveKind::Base(
        norn_ir::PropertyType::Decimal { unit: Some(unit), .. }
    ) if unit.code == "kg")
    );
}

#[test]
fn query_grain_refuses_expansion_implicit_keys_and_unsupported_semantics() {
    let (definitions, question, catalog) = keyed_compute_fixture();
    let mut expanded = question.clone();
    expanded.dimensions = vec![decode(
        &json!({"path":dimension(&["parent_sales_invoice","items"],"name")}),
    )];
    let mut symmetric = definitions.clone();
    symmetric[0].norn.safe_aggregation = Some(norn_ir::metric::SafeAggregation::Symmetric);
    let mut duplicate = question.clone();
    duplicate.metrics.push(duplicate.metrics[0].clone());
    let mut multiple = question.clone();
    let mut other = definitions[0].clone();
    other.name = "erpnext.other".into();
    multiple.metrics.push(decode(&json!({"metric":other.name})));
    let both = [definitions[0].clone(), other];
    let findings = admit(&definitions, &expanded, &catalog, 100).expect_err("fanout");
    for code in [codes::FAN_OUT, AMBIGUOUS_GRAIN] {
        assert_code(&findings, code);
    }
    assert!(admit(&definitions, &duplicate, &catalog, 100).is_err());
    for (measures, query, cap, code) in [
        (symmetric.as_slice(), &expanded, 100, codes::LINKED_PATH),
        (definitions.as_slice(), &question, 0, UNSUPPORTED_ENGINE),
        (both.as_slice(), &multiple, 100, UNSUPPORTED_ENGINE),
    ] {
        assert_code(
            &admit(measures, query, &catalog, cap).expect_err(code),
            code,
        );
    }
}

/// QUERY-FANOUT: one Holding whose `tags` link is many-to-many.
fn holding_fanout_fixture() -> (Vec<MetricDefinition>, QuestionIR, EffectiveCatalog) {
    let mut ontology: Vec<Value> = serde_json::from_str(ONTOLOGY).expect("ontology");
    let template = ontology.swap_remove(0);
    let artifact = |object_type: Value| {
        let name = object_type["name"].clone();
        let mut artifact = template.clone();
        artifact["artifactId"] = json!(format!("{}.entity.v2", name.as_str().expect("name")));
        artifact["namespace"] = json!("example");
        artifact["name"] = name;
        artifact["provenance"]["sourcePath"] = json!("synthetic:query-fanout");
        artifact["payload"]["objectType"] = object_type;
        artifact
    };
    let holding = json!({"name":"example.Holding","properties":[
        {"id":"value","type":{"kind":"decimal","scale":3,"unit":{"system":"ucum","code":"g"},"additivity":{"kind":"additive"}}},
        {"id":"observed_at","type":{"kind":"timestamp","timezone":"utc"}}
    ],"links":[{"id":"tags","target":"example.Tag","cardinality":{"to":"many","from":"many","required":false}}]});
    let tag = json!({"name":"example.Tag","properties":[{"id":"label","type":{"kind":"text"}}]});
    let catalog = catalog(&json!([artifact(holding), artifact(tag)]).to_string());
    let (mut measure, mut question) = sales();
    measure["name"] = json!("example.holding_value");
    measure["type_params"]["expr"] = json!("value");
    measure["type_params"]["metric_aggregation_params"]["semantic_model"] =
        json!("example.Holding");
    measure["x-norn"]["timeDimension"] = json!({"property":"observed_at"});
    measure["x-norn"]["defaultFilters"] = json!([]);
    remove(&mut measure, "/x-norn/currency");
    remove(&mut question, "/compare");
    question["name"] = json!("example.holding_total");
    question["objectSet"] = json!("example.Holding");
    question["aggregate"] = json!([{"metric":"example.holding_value"}]);
    question["groupBy"] = json!([]);
    (vec![decode(&measure)], decode(&question), catalog)
}

/// QUERY-GRAIN-1 (QUERY-FANOUT): one holding worth 80 linked to two tags totals 80
/// at holding grain, in grams; grouping by the expanded tag grain refuses.
#[test]
fn query_grain_fanout_holding_80_with_two_tags_totals_80_and_expanded_grain_refuses() {
    let (definitions, question, catalog) = holding_fanout_fixture();
    let plan = admit(&definitions, &question, &catalog, 100).expect("holding grain");
    assert_eq!(plan.grain().as_str(), "example.Holding");
    let [sum] = plan.sums() else {
        panic!("one measure")
    };
    assert_eq!(sum.filters, [], "no link traversal at root grain");
    assert!(
        matches!(&sum.property.kind, norn_checker::EffectiveKind::Base(
        norn_ir::PropertyType::Decimal { unit: Some(unit), .. }
    ) if unit.code == "g")
    );
    let holding = BTreeMap::from([
        ("value".into(), RuntimeValue::from(80_i64)),
        (
            "observed_at".into(),
            RuntimeValue::from("2026-10-23T00:00:00Z"),
        ),
    ]);
    let contribution = project(&plan, &holding)
        .expect("project")
        .expect("in window");
    assert_eq!(contribution.bucket, RuntimeValue::Null);
    assert_eq!(contribution.amounts, vec![Some(80_000_000)], "80 at 1e-6");

    let mut expanded = question;
    expanded.dimensions = vec![decode(
        &json!({"path":{"links":["tags"],"property":"label"}}),
    )];
    let findings = admit(&definitions, &expanded, &catalog, 100).expect_err("expanded grain");
    assert_code(&findings, codes::FAN_OUT);
    assert_code(&findings, AMBIGUOUS_GRAIN);
}

fn question_wording() -> norn_checker::metric::question_display::QuestionWording {
    use norn_checker::metric::question_display::{QuestionLabels, QuestionWording};
    use norn_ir::deontic::TextDirection::{Ltr, Rtl};
    QuestionWording(BTreeMap::from(
        [
            (
                "en",
                Ltr,
                [
                    "Population",
                    "Measure",
                    "By",
                    "Where",
                    "Effective time",
                    "Knowledge policy",
                ],
            ),
            (
                "ar",
                Rtl,
                [
                    "مجتمع البيانات",
                    "المقياس",
                    "التجميع حسب",
                    "الشروط",
                    "وقت السريان",
                    "سياسة المعرفة",
                ],
            ),
        ]
        .map(|(locale, direction, labels)| {
            let [
                population,
                measure,
                by,
                filters,
                effective_time,
                knowledge_time,
            ] = labels.map(str::to_owned);
            (
                locale.into(),
                QuestionLabels {
                    direction,
                    population,
                    measure,
                    by,
                    filters,
                    effective_time,
                    knowledge_time,
                },
            )
        }),
    ))
}

#[test]
fn compute_deterministic_ratio_lowering_ignores_definition_order() {
    Hegel::new(|tc| {
        let reverse = tc.draw(generators::booleans());
        let rotation = tc.draw(generators::integers::<usize>().max_value(2));
        let filter_key = tc.draw(generators::integers::<u32>().max_value(31));
        let max_items = tc.draw(generators::integers::<u32>().min_value(1).max_value(1000));
        let (mut definitions, mut question, catalog) = keyed_compute_fixture();
        let filter = norn_ir::metric::MetricFilter {
            path: norn_ir::metric::DimensionPath {
                links: vec![],
                property: norn_ir::PropertyId("name".into()),
            },
            operator: norn_ir::metric::FilterOperator::Eq,
            value: RuntimeValue::from(format!("row-{filter_key}")),
        };
        definitions[0].norn.default_filters = vec![filter.clone()];
        let mut denominator = definitions[0].clone();
        denominator.norn.default_filters.clear();
        denominator.name = "erpnext.other".into();
        let mut ratio: MetricDefinition = decode(&ratio());
        ratio.norn.time_dimension = definitions[0].norn.time_dimension.clone();
        question.metrics[0].metric.clone_from(&ratio.name);
        definitions.extend([denominator, ratio]);
        let expected = admit(&definitions, &question, &catalog, max_items).expect("ratio");
        if reverse {
            definitions.reverse();
        }
        definitions.rotate_left(rotation);
        let actual = admit(&definitions, &question, &catalog, max_items).expect("reordered ratio");
        assert_eq!(
            actual.sums().iter().map(|s| &s.name).collect::<Vec<_>>(),
            expected.sums().iter().map(|s| &s.name).collect::<Vec<_>>()
        );
        assert_eq!(actual.sums()[0].filters.as_slice(), &[filter]);
        assert_eq!(actual.sums()[1].filters, []);
        assert_eq!(actual.grain(), expected.grain());
        assert_eq!(actual.max_items(), max_items);
    })
    .run();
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

#[test]
fn query_projection_uses_iso_weeks_exact_values_and_half_open_windows() {
    Hegel::new(|tc| {
        let day = tc.draw(generators::integers::<u8>().min_value(19).max_value(25));
        let amount = tc.draw(generators::integers::<u32>().max_value(1_000_000));
        let (definitions, mut question, catalog) = keyed_compute_fixture();
        question.time_window.start = norn_ir::UtcTimestamp("2026-10-19T00:00:00Z".into());
        question.time_window.end = norn_ir::UtcTimestamp("2026-10-26T00:00:00Z".into());
        let plan = admit(&definitions, &question, &catalog, 100).expect("plan");
        let mut row = BTreeMap::from([
            ("weight".into(), RuntimeValue::from(i64::from(amount))),
            (
                "observed_at".into(),
                RuntimeValue::from(format!("2026-10-{day}T12:00:00Z")),
            ),
        ]);
        let actual = project(&plan, &row).expect("project").expect("included");
        assert_eq!(actual.bucket, RuntimeValue::from("2026-10-19"));
        assert_eq!(
            actual.amounts,
            vec![Some(
                i64::from(amount)
                    .checked_mul(1_000_000)
                    .expect("coefficient")
            )]
        );
        let mut invalid = row.clone();
        invalid.insert(
            "weight".into(),
            RuntimeValue::from_json_text("0.0000001").expect("decimal"),
        );
        assert!(project(&plan, &invalid).is_err());
        invalid.remove("weight");
        assert!(project(&plan, &invalid).is_err());
        row.insert(
            "observed_at".into(),
            RuntimeValue::from("2026-10-26T00:00:00Z"),
        );
        assert!(project(&plan, &row).expect("boundary").is_none());
    })
    .run();
}

#[test]
fn query_ordered_predicates_refuse_before_reading_any_population() {
    let (mut definitions, mut question, catalog) = keyed_compute_fixture();
    let filter = decode(&json!({"path":{"property":"weight"},"operator":"gt","value":0}));
    question.filters = vec![filter];
    assert!(admit(&definitions, &question, &catalog, 100).is_err());
    definitions[0].norn.default_filters = std::mem::take(&mut question.filters);
    assert!(admit(&definitions, &question, &catalog, 100).is_err());
}

/// METRIC-ADDITIVITY-1: declaration, rather than unit or metric metadata, authorizes aggregation.
#[test]
fn invoice_totals_aggregate_per_their_authoritative_currency() {
    let (metric, question) = sales();
    let mut metric = edited(
        &metric,
        &[
            (MEASURE, json!("grand_total")),
            (MODEL, json!(INVOICE)),
            (TIME, json!({"property":"posting_date"})),
            ("/x-norn/defaultFilters", json!([])),
        ],
    );
    remove(&mut metric, CURRENCY);
    let mut question = edited(
        &question,
        &[
            ("/objectSet", json!(INVOICE)),
            (
                "/groupBy",
                json!([{"path":{"property":"posting_date"},"grain":"day"}]),
            ),
        ],
    );
    assert_code(&check(&metric, &question), codes::MIXED_CURRENCY);
    question["groupBy"]
        .as_array_mut()
        .expect("groupBy")
        .push(json!({"path":{"property":"currency"}}));
    assert_eq!(check(&metric, &question), []);
}

/// An undeclared amount refuses every numeric aggregate (`assert_code` also
/// requires `FixDefinition` remediation on that refusal), and ratio, price and
/// balance classes cannot be laundered through the additive sum.
#[test]
fn property_additivity_refuses_undeclared_and_laundered_aggregates() {
    let (metric, question) = sales();
    let undeclared = ["sum", "average", "min", "max", "count", "count_distinct"]
        .map(|aggregate| (None::<Value>, aggregate, codes::UNDECLARED_ADDITIVITY));
    let classes = [
        (
            Some(json!({"kind":"ratio", "numerator":"weight", "denominator":"volume"})),
            "sum",
            codes::RATIO_AGGREGATION,
        ),
        (
            Some(json!({"kind":"non_additive"})),
            "sum",
            codes::INVALID_ADDITIVITY,
        ),
        (
            Some(json!({"kind":"semi_additive"})),
            "sum",
            codes::SEMI_ADDITIVE_TIME,
        ),
    ];
    for (class, aggregate, expected) in undeclared.into_iter().chain(classes) {
        let mut ontology = wire(ONTOLOGY);
        let amount = property(&mut ontology, ITEM, "net_amount");
        if let Some(class) = class {
            amount["type"]["additivity"] = class;
        } else {
            remove(amount, "/type/additivity");
        }
        let measure = edited(&metric, &[(AGG, json!(aggregate))]);
        assert_code(
            &run(&[&measure], &[&question], &ontology.to_string()),
            expected,
        );
    }
}

#[test]
fn numeric_additivity_cannot_be_inferred_from_units_or_scale() {
    for scale in 0u64..=18 {
        for additive in [false, true] {
            let mut ontology = wire(ONTOLOGY);
            let amount = property(&mut ontology, ITEM, "weight");
            amount["type"]["scale"] = json!(scale);
            if !additive {
                remove(amount, "/type/additivity");
            }
            let (mut metric, question) = sales();
            metric["type_params"]["expr"] = json!("weight");
            remove(&mut metric, "/x-norn/currency");
            let findings = run(&[&metric], &[&question], &ontology.to_string());
            assert_eq!(
                findings
                    .iter()
                    .any(|d| d.code == codes::UNDECLARED_ADDITIVITY),
                !additive,
                "scale {scale} additive {additive}"
            );
        }
    }
}

#[test]
fn question_locale_identity() {
    use norn_checker::metric::question_display::render_question;
    Hegel::new(|tc| {
        let age = tc.draw(generators::integers::<u64>().min_value(1).max_value(10_000));
        let pinned = tc.draw(generators::booleans());
        let (definitions, mut question, catalog) = keyed_compute_fixture();
        question.freshness = if pinned {
            FreshnessPolicy::AsOf {
                at: norn_ir::UtcTimestamp("2026-11-02T00:00:00Z".to_owned()),
            }
        } else {
            FreshnessPolicy::Live {
                max_age_ms: WholeNumber(age),
            }
        };
        let plan = admit(&definitions, &question, &catalog, 100).expect("plan");
        let wording = question_wording();
        let en = render_question(&plan, &wording, "EN").expect("English");
        let ar = render_question(&plan, &wording, "ar").expect("Arabic");
        assert_eq!(&en.question, &question);
        assert_eq!(&ar.question, &question);
        assert_eq!(&en.question_digest, &ar.question_digest);
        assert_eq!(&en.binding_digest, &ar.binding_digest);
        assert_eq!(
            en.slots
                .iter()
                .map(|s| (&s.id, &s.text))
                .collect::<Vec<_>>(),
            ar.slots
                .iter()
                .map(|s| (&s.id, &s.text))
                .collect::<Vec<_>>()
        );
        assert_ne!(en.direction, ar.direction);
        assert!(en.slots[1].text.contains("kg"));
        assert!(en.slots[4].text.contains(&question.time_window.start.0));
        let policy = if pinned { "as_of" } else { "live" };
        assert!(en.slots[5].text.contains(policy));
    })
    .run();
}

#[test]
fn question_locale_identity_refuses_unknown_or_incomplete_wording_and_retains_denominator() {
    use norn_checker::metric::question_display::render_question;
    let (mut definitions, mut question, catalog) = keyed_compute_fixture();
    let mut denominator = definitions[0].clone();
    denominator.name = "erpnext.other".into();
    let mut rate: MetricDefinition = decode(&ratio());
    rate.norn.time_dimension = definitions[0].norn.time_dimension.clone();
    question.metrics[0].metric.clone_from(&rate.name);
    definitions.extend([denominator, rate]);
    let plan = admit(&definitions, &question, &catalog, 100).expect("ratio plan");
    let mut wording = question_wording();
    let en = render_question(&plan, &wording, "en").expect("English");
    assert_eq!(en.slots[1].text.matches("Σ(").count(), 2);
    assert_eq!(en.slots[1].text.matches("kg").count(), 2);
    assert!(en.slots[1].text.contains(" / "));
    assert_eq!(
        render_question(&plan, &wording, "fr").expect_err("no fallback"),
        "law.wording.unknown_locale"
    );
    wording.0.get_mut("ar").expect("Arabic").measure.clear();
    assert_eq!(
        render_question(&plan, &wording, "en").expect_err("all translations complete"),
        "law.wording.incomplete_locale"
    );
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
        &json!({
            "kind":"pseudonym","subject":"Customer"
        }),
    );
    let check = |question: &Value| run(&[&metric], &[question], &ontology);
    assert_eq!(check(&question), []);
    let links = ["parent_sales_invoice", "customer"];
    let path = dimension(&links, "customer_name");
    let grouped = edited(&question, &[("/groupBy/0", json!({"path":path}))]);
    let findings = check(&grouped);
    assert_code(&findings, codes::MARKED_FIELD);
    assert!(
        at(&findings, codes::MARKED_FIELD, "/questions/0/groupBy/0"),
        "{findings:?}"
    );
    let filtered = edited(
        &question,
        &[("/filter", filter(&path, "eq", &json!("Ada")))],
    );
    let findings = check(&filtered);
    assert_code(&findings, codes::MARKED_FIELD);
    assert_eq!(
        findings
            .iter()
            .filter(|d| d.code == codes::MARKED_FIELD)
            .count(),
        1
    );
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

#[test]
fn a_question_cannot_aggregate_or_window_a_marked_field() {
    let (metric, question) = sales();
    let question = edited(
        &question,
        &[("/groupBy", json!([])), ("/filter", json!([]))],
    );
    for (object, field, pointer) in [
        (ITEM, "net_amount", "/questions/0/aggregate"),
        (INVOICE, "posting_date", "/questions/0/window"),
    ] {
        let ontology = marked_catalog(
            object,
            field,
            "pii.financial",
            "Financial",
            &json!({"kind":"redacted"}),
        );
        let findings = run(&[&metric], &[&question], &ontology);
        assert_code(&findings, codes::MARKED_FIELD);
        assert!(at(&findings, codes::MARKED_FIELD, pointer), "{findings:?}");
    }
}

#[test]
fn a_question_cannot_group_or_filter_across_a_link_except_by_its_linked_time() {
    let (metric, mut base) = sales();
    let metric = decode(&metric);
    base["groupBy"] = json!([]);
    let catalog = catalog(ONTOLOGY);
    let findings = |question: &Value| {
        admit(
            std::slice::from_ref(&metric),
            &decode(question),
            &catalog,
            10_000,
        )
        .err()
        .unwrap_or_default()
    };
    assert!(findings(&base).iter().all(|d| d.code != codes::LINKED_PATH));
    let path = dimension(&["parent_sales_invoice", "customer"], "name");
    for (field, value, pointer) in [
        ("/groupBy", json!([{"path":path}]), "/questions/0/groupBy/0"),
        (
            "/filter",
            filter(&path, "eq", &json!("CUST-1")),
            "/questions/0/filter/0",
        ),
    ] {
        let errors = findings(&edited(&base, &[(field, value)]));
        assert!(at(&errors, codes::LINKED_PATH, pointer), "{errors:?}");
    }
}
