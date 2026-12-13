#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "route correspondence"
)]
use crate::hosted::analytics_question;
use crate::hosted::field;
use crate::hosted::request as http_request;
use norn_api::authz::ReadCapability;
use norn_api::host::DevHost;
use norn_api::question_routes::{AdHocQuestions, QuestionRuntime, QuestionSnapshot};
use norn_api::refusal::Refusal;
use norn_api::scope::CellScope;
use norn_cell::engine::NativeEngine;
use norn_cell::{HostStore, ObjectRecord};
use norn_cell_do::analytics::{self, DemoQuestions};
use norn_cell_do::principal::FixturePrincipals;
use norn_cell_do::server::{self, Response};
use norn_checker::EffectiveCatalog;
use norn_checker::metric::compute::QuestionPlan;
use norn_ir::MetricDefinition;
use norn_kernel::authz::AccessRequest;
use serde_json::{Value, json};

const SCOPE: &str = "orgId=org_demo&environmentId=analytics";
const ADMIN: Option<&str> = Some("Bearer fixture:admin@demo");
const VIEWER: Option<&str> = Some("Bearer fixture:guest@demo");

/// The analytics runtime with overridable bounds and one metric whose access
/// mapping is withheld from the caller (an ungranted metric).
struct Bounded {
    inner: DemoQuestions,
    rows: u32,
    buckets: usize,
    ungranted: Option<&'static str>,
    /// The metric space in place of the analytics cell's own, when set.
    definitions: Option<Vec<MetricDefinition>>,
}

impl QuestionRuntime<NativeEngine> for Bounded {
    fn plan(&self, question: &str) -> Result<QuestionPlan, Refusal> {
        QuestionRuntime::<NativeEngine>::plan(&self.inner, question)
    }
    fn snapshot(
        &self,
        store: &HostStore<NativeEngine>,
        plan: &QuestionPlan,
        actor: &str,
    ) -> Result<QuestionSnapshot, Refusal> {
        self.inner.snapshot(store, plan, actor)
    }
    fn access(
        &self,
        scope: &CellScope,
        actor: &str,
        question: &str,
        capability: ReadCapability,
        row: Option<&ObjectRecord>,
    ) -> Result<AccessRequest, Refusal> {
        let actor = if row.is_none() && self.ungranted == Some(question) {
            "nobody"
        } else {
            actor
        };
        QuestionRuntime::<NativeEngine>::access(
            &self.inner,
            scope,
            actor,
            question,
            capability,
            row,
        )
    }
    fn min_disclosed_bucket(&self) -> usize {
        QuestionRuntime::<NativeEngine>::min_disclosed_bucket(&self.inner)
    }
    fn handle_key(&self) -> &[u8] {
        QuestionRuntime::<NativeEngine>::handle_key(&self.inner)
    }
}

impl AdHocQuestions<NativeEngine> for Bounded {
    fn definitions(&self) -> &[MetricDefinition] {
        self.definitions
            .as_deref()
            .unwrap_or_else(|| AdHocQuestions::<NativeEngine>::definitions(&self.inner))
    }
    fn catalog(&self) -> &EffectiveCatalog {
        AdHocQuestions::<NativeEngine>::catalog(&self.inner)
    }
    fn max_rows(&self) -> u32 {
        self.rows
    }
    fn max_buckets(&self) -> usize {
        self.buckets
    }
    fn admit(
        &self,
        question: &norn_ir::QuestionIR,
        max_rows: u32,
    ) -> Result<norn_checker::metric::compute::QuestionPlan, Vec<norn_checker::Diagnostic>> {
        norn_api::question_routes::admit_declared::<NativeEngine>(self, question, max_rows)
    }
    fn unit_partition(&self, _metric: &str) -> Vec<String> {
        Vec::new()
    }
}

struct Cell {
    host: DevHost<NativeEngine>,
    runtime: Bounded,
    principals: FixturePrincipals,
}

fn cell() -> Cell {
    let engine = crate::storage::engine().unwrap();
    let (host, inner, principals) = crate::hosted::analytics_host(engine).unwrap();
    Cell {
        host,
        runtime: Bounded {
            inner,
            rows: analytics::AD_HOC_MAX_ROWS,
            buckets: analytics::AD_HOC_MAX_BUCKETS,
            ungranted: None,
            definitions: None,
        },
        principals,
    }
}

fn call(cell: &Cell, method: &str, path: &str, auth: Option<&str>, body: &str) -> Response {
    let request = http_request(method, path, SCOPE, auth, 0, body);
    server::handle_with(&cell.host, &cell.principals, Some(&cell.runtime), &request)
}

fn post(cell: &Cell, path: &str, auth: Option<&str>, body: &Value) -> Response {
    call(cell, "POST", path, auth, &body.to_string())
}

fn json_of(response: &Response) -> Value {
    serde_json::from_str(&response.body).unwrap()
}

/// The weekly yield question, as an ad-hoc `QuestionIR` for `metal`.
fn question(metal: &str) -> Value {
    analytics_question("adhoc.yield_by_week", Some(metal)).unwrap()
}

fn evaluate(cell: &Cell, auth: Option<&str>, question: &Value) -> Response {
    post(
        cell,
        "/v1/questions:evaluate",
        auth,
        &json!({ "question": question }),
    )
}

#[test]
fn evaluate_under_sqlite_spill_and_reopen() {
    crate::storage::assert_laws(&[
        an_admitted_ad_hoc_question_answers_exactly_as_the_named_one,
        an_ad_hoc_answer_applies_d53_per_bucket,
        an_ungranted_metric_is_the_opaque_denial_never_a_diagnostic,
        a_ratio_is_refused_unless_the_denominators_type_is_readable_too,
        an_undeclared_metric_is_a_diagnostic_only_for_a_caller_who_reads_every_metric,
        the_question_catalog_lists_only_what_the_caller_may_read,
    ]);
}

fn an_admitted_ad_hoc_question_answers_exactly_as_the_named_one() {
    let cell = cell();
    let adhoc = evaluate(&cell, ADMIN, &question("gold"));
    assert_eq!(adhoc.status, 200, "{}", adhoc.body);
    let named = call(
        &cell,
        "GET",
        &format!("/v1/questions/{}/answer", analytics::QUESTION),
        ADMIN,
        "",
    );
    assert_eq!(named.status, 200, "{}", named.body);
    let (adhoc, named) = (json_of(&adhoc), json_of(&named));
    assert_eq!(*field(&adhoc, "/rows"), *field(&named, "/rows"));
    assert_eq!(*field(&adhoc, "/freshness"), "exact");
    let handle = field(&adhoc, "/lineageRef").as_str().unwrap();
    assert_eq!(handle.len(), 64);
    let bucket = field(&adhoc, "/rows")
        .as_object()
        .unwrap()
        .keys()
        .next()
        .unwrap()
        .clone();
    let trace = post(
        &cell,
        "/v1/questions:trace",
        ADMIN,
        &json!({"question": question("gold"), "lineageRef": handle, "bucket": bucket}),
    );
    assert_eq!(trace.status, 200, "{}", trace.body);
    assert_eq!(
        field(&json_of(&trace), "/contributions")
            .as_array()
            .unwrap()
            .len(),
        4
    );
}

fn an_ad_hoc_answer_applies_d53_per_bucket() {
    let cell = cell();
    let gold = json_of(&evaluate(&cell, VIEWER, &question("gold")));
    for (bucket, row) in field(&gold, "/rows").as_object().unwrap() {
        assert!(
            row["totals"].as_array().is_some_and(|t| !t.is_empty()),
            "{bucket}"
        );
        assert!(row.get("suppressed").is_none(), "{bucket}");
        assert!(
            row["members"]
                .as_object()
                .unwrap()
                .values()
                .all(|m| m["amounts"].is_null() && m["restricted"] == true),
            "{bucket}"
        );
    }
    let viewer = evaluate(&cell, VIEWER, &question("silver"));
    let viewer = crate::hosted::expect_document(&viewer, 200);
    let admin = json_of(&evaluate(&cell, ADMIN, &question("silver")));
    assert_ne!(field(&viewer, "/rows").as_object().unwrap().len(), 0);
    for (bucket, row) in field(&viewer, "/rows").as_object().unwrap() {
        assert_eq!(row["members"].as_object().unwrap().len(), 1, "{bucket}");
        assert_eq!(row["suppressed"], true, "{bucket}");
        assert!(
            row["value"].is_null() && row["totals"] == json!([]),
            "{bucket}"
        );
        let open = field(&admin, "/rows").get(bucket).unwrap();
        assert!(
            open.get("suppressed").is_none() && !open["value"].is_null(),
            "{bucket}"
        );
    }
    let bucket = field(&viewer, "/rows")
        .as_object()
        .unwrap()
        .keys()
        .next()
        .unwrap()
        .clone();
    let trace = json_of(&post(
        &cell,
        "/v1/questions:trace",
        VIEWER,
        &json!({"question": question("silver"), "lineageRef": *field(&viewer,"/lineageRef"), "bucket": bucket}),
    ));
    let traced = field(&trace, "/result/rows").get(&bucket).unwrap();
    assert_eq!(*field(traced, "/suppressed"), true);
    assert!(
        field(&trace, "/contributions")
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["values"].is_null() && c["amounts"].is_null())
    );
}

fn an_ungranted_metric_is_the_opaque_denial_never_a_diagnostic() {
    let mut cell = cell();
    let baseline = evaluate(&cell, None, &question("gold"));
    assert_eq!(baseline.status, 403);
    let mut inadmissible = question("gold");
    *inadmissible.pointer_mut("/filter").unwrap() =
        json!([{"path": {"property": "metal"}, "operator": "gt", "value": "gold"}]);
    assert_eq!(evaluate(&cell, None, &inadmissible).body, baseline.body);
    cell.runtime.ungranted = Some("demo.recovered");
    assert_eq!(
        evaluate(&cell, ADMIN, &question("gold")).body,
        baseline.body
    );
    assert_eq!(evaluate(&cell, ADMIN, &inadmissible).body, baseline.body);
    let trace = post(
        &cell,
        "/v1/questions:trace",
        ADMIN,
        &json!({"question": question("gold"), "lineageRef": "0".repeat(64), "bucket": "\"2026-10-19\""}),
    );
    assert_eq!(trace.body, baseline.body);
    cell.runtime.ungranted = None;
    let refused = evaluate(&cell, ADMIN, &inadmissible);
    let refused = crate::hosted::expect_document(&refused, 422);
    assert_eq!(*field(&refused, "/code"), "question.refused");
    let diagnostics = field(&refused, "/diagnostics").as_array().unwrap();
    assert_ne!(diagnostics.len(), 0);
    assert!(
        diagnostics
            .iter()
            .all(|d| d["code"].is_string() && d["severity"].is_string())
    );
}

fn a_ratio_is_refused_unless_the_denominators_type_is_readable_too() {
    let mut cell = cell();
    let granted = evaluate(&cell, ADMIN, &question("gold"));
    assert_eq!(granted.status, 200, "{}", granted.body);
    let baseline = evaluate(&cell, None, &question("gold"));
    assert_eq!(baseline.status, 403);
    let mut definitions = AdHocQuestions::<NativeEngine>::definitions(&cell.runtime.inner).to_vec();
    let ratio = definitions
        .iter()
        .find(|definition| definition.name == "demo.yield")
        .unwrap();
    let (numerator, denominator) = (
        ratio.type_params.numerator.clone().unwrap(),
        ratio.type_params.denominator.clone().unwrap(),
    );
    let operand = definitions
        .iter_mut()
        .find(|definition| definition.name == denominator)
        .unwrap();
    operand
        .type_params
        .metric_aggregation_params
        .as_mut()
        .unwrap()
        .semantic_model = norn_ir::ObjectTypeName("demo.Unreadable".into());
    assert!(definitions.iter().any(|definition| {
        definition.name == numerator
            && definition
                .type_params
                .metric_aggregation_params
                .as_ref()
                .is_some_and(|params| params.semantic_model.0 == analytics::TYPE)
    }));
    cell.runtime.definitions = Some(definitions);
    let refused = evaluate(&cell, ADMIN, &question("gold"));
    assert_eq!(refused.status, 403, "{}", refused.body);
    assert_eq!(refused.body, baseline.body);
}

fn an_undeclared_metric_is_a_diagnostic_only_for_a_caller_who_reads_every_metric() {
    let mut cell = cell();
    let mut undeclared = question("gold");
    *undeclared.pointer_mut("/aggregate").unwrap() = json!([{"metric": "demo.margin"}]);
    let refused = evaluate(&cell, ADMIN, &undeclared);
    let refused = crate::hosted::expect_document(&refused, 422);
    assert_eq!(*field(&refused, "/code"), "question.refused");
    let unknown: Vec<&Value> = field(&refused, "/diagnostics")
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["code"] == "metric.validation.unknown_metric")
        .collect();
    assert_eq!(unknown.len(), 1, "{refused}");
    assert_eq!(
        *unknown.first().unwrap().pointer("/span/pointer").unwrap(),
        "/question/aggregate/0/metric"
    );
    cell.runtime.ungranted = Some("demo.input");
    let baseline = evaluate(&cell, None, &question("gold"));
    assert_eq!(baseline.status, 403);
    let hidden_undeclared = evaluate(&cell, ADMIN, &undeclared);
    let mut ungranted = question("gold");
    *ungranted.pointer_mut("/aggregate").unwrap() = json!([{"metric": "demo.input"}]);
    let hidden_ungranted = evaluate(&cell, ADMIN, &ungranted);
    assert_eq!(hidden_undeclared.status, 403);
    assert_eq!(hidden_undeclared.body, hidden_ungranted.body);
    assert_eq!(hidden_undeclared.body, baseline.body);
    let mut recovered = question("gold");
    *recovered.pointer_mut("/aggregate").unwrap() = json!([{"metric": "demo.recovered"}]);
    assert_eq!(evaluate(&cell, ADMIN, &recovered).status, 200);
}

fn the_question_catalog_lists_only_what_the_caller_may_read() {
    let mut cell = cell();
    let names = |document: &Value| {
        document["metrics"]
            .as_array()
            .unwrap()
            .iter()
            .map(|metric| metric["name"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let read = call(&cell, "GET", "/v1/questions:catalog", ADMIN, "");
    let catalog = crate::hosted::expect_document(&read, 200);
    assert_eq!(
        names(&catalog),
        ["demo.input", "demo.recovered", "demo.yield"]
    );
    assert_eq!(*field(&catalog, "/objectTypes/0/name"), analytics::TYPE);
    let properties = field(&catalog, "/objectTypes/0/properties")
        .as_array()
        .unwrap();
    assert!(
        properties.iter().any(|p| p["id"] == "metal"),
        "{properties:?}"
    );
    assert!(
        properties
            .iter()
            .any(|p| *p.pointer("/id").unwrap() == "recovered"
                && *p.pointer("/type/unit/code").unwrap() == "g"),
        "{properties:?}"
    );
    assert_eq!(
        *field(&catalog, "/grains"),
        json!(["day", "week", "month", "quarter", "year"])
    );
    assert_eq!(*field(&catalog, "/operators"), json!(["eq", "ne"]));
    assert_eq!(*field(&catalog, "/maxGroupBy"), json!(4));
    assert_eq!(
        *field(&catalog, "/maxBuckets"),
        json!(analytics::AD_HOC_MAX_BUCKETS)
    );
    cell.runtime.ungranted = Some("demo.recovered");
    let narrowed = call(&cell, "GET", "/v1/questions:catalog", ADMIN, "");
    assert_eq!(names(&json_of(&narrowed)), ["demo.input"]);
    let anonymous = call(&cell, "GET", "/v1/questions:catalog", None, "");
    assert_eq!(anonymous.status, 403);
    assert_eq!(
        anonymous.body,
        evaluate(&cell, None, &question("gold")).body
    );
    assert_eq!(
        call(&cell, "POST", "/v1/questions:catalog", ADMIN, "").status,
        405
    );
}
