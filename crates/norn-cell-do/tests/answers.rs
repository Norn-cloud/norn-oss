//! Live answers and numeric traces over the analytics cell, end to end: the
//! fetch dispatch, the shared question services, HOST-READ-1 and the kernel
//! PDP policy compiled against the cell's own model.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "route correspondence"
)]
use crate::hosted::request as http_request;
use norn_api::host::DevHost;
use norn_cell::engine::NativeEngine;
use norn_cell_do::analytics::{self, DemoQuestions, QUESTION};
use norn_cell_do::policy::DEMO_GRANTS;
use norn_cell_do::principal::{DEMO_FIXTURES, FixturePrincipals};
use norn_cell_do::server::{self, Response};
use norn_cell_do::tenant::Tenant;
use serde_json::Value;

const SCOPE: &str = "orgId=org_demo&environmentId=analytics";
const VIEWER: Option<&str> = Some("Bearer fixture:admin@demo");

/// The test stage's lineage key (the `NORN_LINEAGE_KEY` Worker secret in a deploy).
const SECRET: [u8; 32] = [5; 32];

type Cell = (DevHost<NativeEngine>, DemoQuestions, FixturePrincipals);

fn cell(engine: NativeEngine) -> Cell {
    let scope = analytics::analytics_scope();
    let opened = analytics::provision(engine, &scope).unwrap();
    let (host, principals) =
        crate::hosted::fixture_host(opened.store, scope.clone(), DEMO_FIXTURES).unwrap();
    let runtime = DemoQuestions::new(opened.plan, scope)
        .with_handle_key(&SECRET)
        .with_metrics(opened.definitions, opened.catalog);
    (host, runtime, principals)
}

fn call(
    cell: &Cell,
    method: &str,
    path: &str,
    query: &str,
    authorization: Option<&str>,
) -> Response {
    let request = http_request(method, path, query, authorization, 0, "");
    server::handle_with(&cell.0, &cell.2, Some(&cell.1), &request)
}

fn get(cell: &Cell, path: &str, query: &str, auth: Option<&str>) -> Response {
    call(cell, "GET", path, query, auth)
}

fn json(response: &Response) -> Value {
    serde_json::from_str(&response.body).unwrap()
}

fn answer_path() -> String {
    format!("/v1/questions/{QUESTION}/answer")
}

fn trace_query(answer: &Value, bucket: &str) -> String {
    let lineage = answer["lineageRef"].as_str().unwrap();
    let pins = form_urlencoded::Serializer::new(String::new())
        .append_pair("lineageRef", lineage)
        .append_pair("bucket", bucket)
        .finish();
    format!("{SCOPE}&{pins}")
}

#[test]
fn ungranted_foreign_and_anonymous_reads_share_one_denial() {
    let cell = cell(NativeEngine::open_in_memory().unwrap());
    let anonymous = get(&cell, &answer_path(), SCOPE, None);
    assert_eq!(anonymous.status, 403);
    for (query, auth) in [
        (SCOPE, Some("Bearer fixture:stranger@demo")),
        ("orgId=org_demo&environmentId=dev", VIEWER),
        ("orgId=org_demo", VIEWER),
    ] {
        let denied = get(&cell, &answer_path(), query, auth);
        assert_eq!(
            (denied.status, &denied.body),
            (403, &anonymous.body),
            "{query}"
        );
    }
    assert!(!anonymous.body.contains("analytics"));
}

/// A hosted member can query a verified historical frontier. Outsiders
/// receive the same answer a vacant Cell gives, without a question lookup.
#[test]
fn an_outsiders_question_is_answered_as_a_scope_with_no_cell_on_the_hosted_tenant() {
    let scope = analytics::analytics_scope();
    let opened = analytics::provision(NativeEngine::open_in_memory().unwrap(), &scope).unwrap();
    let questions = DemoQuestions::new(opened.plan, scope.clone())
        .with_handle_key(&SECRET)
        .with_metrics(opened.definitions, opened.catalog);
    let mut seeded =
        Tenant::seeded(scope.clone(), &DEMO_GRANTS, opened.store, Some(questions)).unwrap();
    let seeded_principals = FixturePrincipals::new(DEMO_FIXTURES, seeded.caller());
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("vacant.sqlite");
    let mut vacant = Tenant::open(
        scope,
        &DEMO_GRANTS,
        Box::new(move || {
            NativeEngine::open(&path, norn_cell::StoreOptions::default()).map_err(|e| e.to_string())
        }),
        Some(&SECRET),
    )
    .unwrap();
    let vacant_principals = FixturePrincipals::new(DEMO_FIXTURES, vacant.caller());
    let ask = |tenant: &mut Tenant<NativeEngine>,
               principals: &FixturePrincipals,
               path: &str,
               auth: Option<&str>| {
        let request = http_request("GET", path, SCOPE, auth, 0, "");
        tenant
            .handle_analytics(principals, None, &request)
            .unwrap_or_else(|| tenant.handle(principals, &request))
    };
    let head = seeded.serving_host().unwrap().verified_head().unwrap();
    let question = crate::hosted::analytics_question("adhoc.yield_by_week", Some("gold")).unwrap();
    let body = serde_json::json!({"question": question, "knownAsOf": head.commits}).to_string();
    let request = http_request("POST", "/v1/questions:evaluate", SCOPE, VIEWER, 0, &body);
    let member = seeded.handle(&seeded_principals, &request);
    assert_eq!(member.status, 200, "{}", member.body);
    assert_eq!(json(&member)["result"]["knownAsOf"], head.commits);
    for path in [
        answer_path(),
        format!("/v1/questions/{QUESTION}/trace"),
        "/v1/questions/no.such_question/answer".to_owned(),
    ] {
        for auth in [
            None,
            Some("Bearer fixture:stranger@demo"),
            Some("Bearer junk"),
        ] {
            let at_seeded = ask(&mut seeded, &seeded_principals, &path, auth);
            let at_vacant = ask(&mut vacant, &vacant_principals, &path, auth);
            assert_eq!(
                (at_seeded.status, &json(&at_seeded)["code"]),
                (404, &serde_json::json!("question.not_found")),
                "{path} as {auth:?}: {}",
                at_seeded.body
            );
            assert_eq!(
                (at_seeded.status, &at_seeded.body),
                (at_vacant.status, &at_vacant.body),
                "{path} as {auth:?}"
            );
        }
    }
}

#[test]
fn a_restarted_analytics_cell_answers_identically_without_reloading() {
    let directory =
        std::env::temp_dir().join(format!("norn-cell-do-analytics-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join("cell.sqlite");
    let open = || NativeEngine::open(&path, norn_cell::StoreOptions::default()).unwrap();
    let first = get(&cell(open()), &answer_path(), SCOPE, VIEWER).body;
    let reopened = analytics::provision(open(), &analytics::analytics_scope()).unwrap();
    assert_eq!(
        reopened.store.verified_head().unwrap().commits,
        2,
        "the governed provision and the K1 load each happen exactly once"
    );
    drop(reopened);
    assert_eq!(
        get(&cell(open()), &answer_path(), SCOPE, VIEWER).body,
        first
    );
    std::fs::remove_dir_all(&directory).unwrap();
}

/// The analytics cell as the Worker's constructor builds it: the runtime keyed
/// through [`DemoQuestions::try_with_handle_key`] from the configured
/// `NORN_LINEAGE_KEY` (a string in the Worker `env`), or refused.
fn cell_configured(lineage_key: Option<&str>) -> Result<Cell, String> {
    let (host, plan, scope, principals) = unkeyed_parts();
    let questions = DemoQuestions::new(plan, scope)
        .try_with_handle_key(lineage_key.map(str::as_bytes))
        .map_err(|refusal| refusal.to_string())?;
    Ok((host, questions, principals))
}

fn unkeyed_parts() -> (
    DevHost<NativeEngine>,
    norn_checker::metric::compute::QuestionPlan,
    norn_api::scope::CellScope,
    FixturePrincipals,
) {
    let (host, _, principals) = cell(NativeEngine::open_in_memory().unwrap());
    let scope = analytics::analytics_scope();
    let plan = analytics::provision(NativeEngine::open_in_memory().unwrap(), &scope)
        .unwrap()
        .plan;
    (host, plan, scope, principals)
}

/// S2: the Worker passes `NORN_LINEAGE_KEY` into the constructor. A missing or
/// short secret refuses to open the cell, with an error naming the secret; a
/// configured one makes the authenticated answer and trace routes work, with a
/// keyed handle that no other stage's secret can redeem.
#[test]
fn the_configured_lineage_key_serves_authenticated_answers_and_traces() {
    for short in [None, Some(""), Some("0123456789012345678901234567890")] {
        let Err(refusal) = cell_configured(short) else {
            panic!("{short:?} must refuse to open");
        };
        assert!(
            refusal.contains("NORN_LINEAGE_KEY") && refusal.contains("32 bytes"),
            "{refusal}"
        );
    }
    let key = "stage-secret-stage-secret-stage-secret";
    let ours = cell_configured(Some(key)).unwrap();
    let answer = get(&ours, &answer_path(), SCOPE, VIEWER);
    assert_eq!(answer.status, 200, "{}", answer.body);
    let answer = json(&answer);
    let handle = answer["lineageRef"].as_str().unwrap();
    assert!(
        handle.len() == 64
            && handle
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
        "{handle}"
    );
    let trace = format!("/v1/questions/{QUESTION}/trace");
    let bucket = answer["rows"].as_object().unwrap().keys().next().unwrap();
    let traced = get(&ours, &trace, &trace_query(&answer, bucket), VIEWER);
    assert_eq!(traced.status, 200, "{}", traced.body);
    let again = json(&get(
        &cell_configured(Some(key)).unwrap(),
        &answer_path(),
        SCOPE,
        VIEWER,
    ));
    assert_eq!(again["lineageRef"], answer["lineageRef"]);
    let other = cell_configured(Some("another-stage-secret-another-stage!")).unwrap();
    let foreign = json(&get(&other, &answer_path(), SCOPE, VIEWER));
    assert_ne!(foreign["lineageRef"], answer["lineageRef"]);
    assert_ne!(
        get(&other, &trace, &trace_query(&answer, bucket), VIEWER).status,
        200,
        "another stage's key does not redeem this stage's handle"
    );
}

/// A cell opened before the analytics cell had a definitions version (the K1
/// rows in a model-only store) upgrades in place on open: v1 is installed
/// once, after the rows, which keep answering identically.
#[test]
fn an_analytics_cell_without_definitions_upgrades_in_place_once() {
    let directory = std::env::temp_dir().join(format!(
        "norn-cell-do-analytics-upgrade-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join("cell.sqlite");
    let open = || NativeEngine::open(&path, norn_cell::StoreOptions::default()).unwrap();
    let scope = analytics::analytics_scope();
    {
        let object = analytics::object_type().unwrap();
        let model = norn_cell::Model::from_definitions(std::slice::from_ref(&object), &[]).unwrap();
        let mut old = norn_cell::CellStore::from_engine(open(), model).unwrap();
        norn_cell::provision::k1_conversions(&mut old, &scope.key()).unwrap();
        assert!(old.read().installed_definitions(None).unwrap().is_none());
    }
    let fresh = get(
        &cell(NativeEngine::open_in_memory().unwrap()),
        &answer_path(),
        SCOPE,
        VIEWER,
    )
    .body;
    let upgraded = analytics::provision(open(), &scope).unwrap();
    assert_eq!(
        upgraded.store.verified_head().unwrap().commits,
        2,
        "the K1 load, then v1"
    );
    let v1 = upgraded
        .store
        .read()
        .installed_definitions(None)
        .unwrap()
        .unwrap();
    assert_eq!((v1.version, v1.commit_seq), (1, 2));
    drop(upgraded);
    let reopened = analytics::provision(open(), &scope).unwrap();
    assert_eq!(reopened.store.verified_head().unwrap().commits, 2);
    assert_eq!(
        reopened
            .store
            .read()
            .installed_definitions(None)
            .unwrap()
            .unwrap(),
        v1
    );
    drop(reopened);
    let served = cell(open());
    let history_free = |body: &str| {
        let mut answer: Value = serde_json::from_str(body).unwrap();
        let fields = answer.as_object_mut().unwrap();
        fields.remove("lineageRef").unwrap();
        fields["revision"]
            .as_object_mut()
            .unwrap()
            .remove("hash")
            .unwrap();
        answer
    };
    assert_eq!(
        history_free(&get(&served, &answer_path(), SCOPE, VIEWER).body),
        history_free(&fresh)
    );
    let catalog: Value =
        serde_json::from_str(&get(&served, "/v1/definitions", SCOPE, VIEWER).body).unwrap();
    assert_eq!(catalog["version"], 1, "{catalog}");
    std::fs::remove_dir_all(&directory).unwrap();
}
