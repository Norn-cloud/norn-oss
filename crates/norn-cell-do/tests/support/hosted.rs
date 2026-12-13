//! Shared request and cell fixtures for the native hosted-route suites.

use std::path::{Path, PathBuf};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer as _, SigningKey};
use norn_api::definition_routes::DefinitionKinds;
use norn_api::host::DevHost;
use norn_api::scope::CellScope;
use norn_cell::engine::{NativeEngine, SqlEngine};
use norn_cell::{HostStore, StoreOptions};
use norn_cell_do::analytics::{self, DemoQuestions};
use norn_cell_do::base;
use norn_cell_do::policy::{DEMO_GRANTS, ReadPolicy};
use norn_cell_do::principal::{DEMO_FIXTURES, FixturePrincipals, TokenPrincipals};
use norn_cell_do::server::{self, Request, Response};
use norn_cell_do::tenant::Tenant;
use serde_json::{Value, json};

pub(crate) const ANALYTICS_SCOPE: &str = "orgId=org_demo&environmentId=analytics";
pub(crate) const DEMO_SCOPE: &str = "orgId=org_demo&environmentId=dev";
pub(crate) const PROD_SCOPE: &str = "orgId=org_a&environmentId=prod";
pub(crate) const NOW: u64 = 1_800_000_000;
pub(crate) const ISSUER: &str = "https://studio-preview.example";

pub(crate) fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

pub(crate) fn scope(org: &str, environment: &str) -> CellScope {
    CellScope {
        org_id: org.into(),
        environment_id: environment.into(),
    }
}

pub(crate) fn prod_scope() -> CellScope {
    scope("org_a", "prod")
}

pub(crate) fn scope_query(scope: &CellScope) -> String {
    format!(
        "orgId={}&environmentId={}",
        scope.org_id, scope.environment_id
    )
}

pub(crate) fn request<'a>(
    method: &'a str,
    path: &'a str,
    query: &'a str,
    authorization: Option<&'a str>,
    now: u64,
    body: &'a str,
) -> Request<'a> {
    Request {
        method,
        path,
        query,
        authorization,
        now,
        body,
    }
}

#[track_caller]
pub(crate) fn json_of(response: &Response) -> Value {
    let parsed = serde_json::from_str(&response.body);
    assert!(
        parsed.is_ok(),
        "invalid response JSON (HTTP {}): {parsed:?}",
        response.status
    );
    parsed.unwrap_or_default()
}

#[track_caller]
pub(crate) fn expect_document(response: &Response, status: u16) -> Value {
    assert_eq!(response.status, status, "{}", response.body);
    json_of(response)
}

#[track_caller]
pub(crate) fn document(response: &Response) -> (u16, Value) {
    (response.status, json_of(response))
}

pub(crate) fn key() -> &'static SigningKey {
    static KEY: std::sync::OnceLock<SigningKey> = std::sync::OnceLock::new();
    KEY.get_or_init(|| SigningKey::from_bytes(&[1; 32]))
}

pub(crate) fn jwks() -> String {
    json!({ "keys": [{ "kty": "OKP", "crv": "Ed25519", "alg": "EdDSA", "kid": "k1",
                       "x": URL_SAFE_NO_PAD.encode(key().verifying_key().as_bytes()) }] })
    .to_string()
}

pub(crate) fn sign_with(signer: &SigningKey, claims: &Value) -> String {
    let head = URL_SAFE_NO_PAD.encode(json!({ "alg": "EdDSA", "kid": "k1" }).to_string());
    let body = URL_SAFE_NO_PAD.encode(claims.to_string());
    let signature = signer.sign(format!("{head}.{body}").as_bytes());
    format!(
        "Bearer {head}.{body}.{}",
        URL_SAFE_NO_PAD.encode(signature.to_bytes())
    )
}

pub(crate) fn sign_bearer(claims: &Value) -> String {
    sign_with(key(), claims)
}

pub(crate) fn bearer(
    kind: &str,
    org: &str,
    role: &str,
    subject: &str,
    accountable_person: bool,
) -> String {
    bearer_with_attributes(kind, org, role, subject, accountable_person, None)
}

pub(crate) fn bearer_with_attributes(
    kind: &str,
    org: &str,
    role: &str,
    subject: &str,
    accountable_person: bool,
    attributes: Option<serde_json::Value>,
) -> String {
    let amr = if kind == "service" {
        "api_key"
    } else {
        "password"
    };
    let mut claims = serde_json::Map::from_iter([
        ("kind".into(), json!(kind)),
        ("org".into(), json!(org)),
        ("role".into(), json!(role)),
        ("amr".into(), json!(amr)),
    ]);
    if accountable_person {
        claims.insert("accountablePerson".into(), json!(subject));
    }
    if let Some(attrs) = attributes {
        claims.insert("attributes".into(), attrs);
    }
    sign_bearer(&json!({
        "iss": ISSUER, "aud": "norn-host", "sub": subject,
        "iat": NOW.saturating_sub(10), "exp": NOW.saturating_add(290), "norn": claims
    }))
}

pub(crate) fn open_tenant<E: SqlEngine + 'static>(
    scope: &CellScope,
    open: impl Fn() -> Result<E, String> + 'static,
    handle_key: Option<&[u8]>,
) -> Result<(Tenant<E>, TokenPrincipals), String> {
    let tenant = Tenant::open(scope.clone(), &DEMO_GRANTS, Box::new(open), handle_key)
        .map_err(|error| error.to_string())?;
    let tokens = TokenPrincipals::new(ISSUER, &jwks(), scope.clone(), tenant.caller(), NOW)
        .map_err(|refusal| format!("{refusal:?}"))?;
    Ok((tenant, tokens))
}

pub(crate) fn file_tenant(
    path: &Path,
    scope: &CellScope,
    handle_key: Option<&[u8]>,
) -> Result<(Tenant<NativeEngine>, TokenPrincipals), String> {
    let path = path.to_owned();
    open_tenant(
        scope,
        move || {
            NativeEngine::open(&path, StoreOptions::default()).map_err(|error| error.to_string())
        },
        handle_key,
    )
}

pub(crate) fn submission(artifacts: &[Value]) -> Result<Value, String> {
    let base = base::trusted_base().map_err(|error| error.to_string())?;
    Ok(json!({ "baseSha256": base.sha256(), "artifacts": artifacts }))
}

pub(crate) fn fixture_host<E: SqlEngine>(
    store: HostStore<E>,
    scope: CellScope,
    fixtures: &'static [(&'static str, &'static [&'static str])],
) -> Result<(DevHost<E>, FixturePrincipals), String> {
    let policy = ReadPolicy::compile(store.model().object_types(), &scope, &DEMO_GRANTS)
        .map_err(|error| error.to_string())?;
    let principals = FixturePrincipals::new(fixtures, policy.caller());
    let host = DevHost::from_store(store, scope, |command| command.payload.clone())
        .map_err(|refusal| format!("{refusal:?}"))?
        .with_authorizer(policy);
    Ok((host, principals))
}

pub(crate) fn demo_host(
    fixtures: &'static [(&'static str, &'static [&'static str])],
) -> Result<(DevHost<NativeEngine>, FixturePrincipals), String> {
    let scope = norn_cell_do::seed::demo_scope();
    let engine = NativeEngine::open_in_memory().map_err(|error| error.to_string())?;
    let store = norn_cell_do::seed::provision(engine, &scope).map_err(|error| error.to_string())?;
    fixture_host(store, scope, fixtures)
}

pub(crate) fn analytics_host(
    engine: NativeEngine,
) -> Result<(DevHost<NativeEngine>, DemoQuestions, FixturePrincipals), String> {
    let scope = analytics::analytics_scope();
    let opened = analytics::provision(engine, &scope).map_err(|error| format!("{error:?}"))?;
    let (host, principals) = fixture_host(opened.store, scope.clone(), DEMO_FIXTURES)?;
    let questions = DemoQuestions::new(opened.plan, scope)
        .with_handle_key(&[5; 32])
        .with_metrics(opened.definitions, opened.catalog);
    Ok((host, questions, principals))
}

pub(crate) fn flow_cell(
    fixtures: &'static [(&'static str, &'static [&'static str])],
    builtins: norn_api::flow_definitions::Builtins,
) -> Result<AnalyticsCell, String> {
    let kinds = DefinitionKinds::default()
        .with_roles(["viewer", "member", "admin", "owner"])
        .with_restater(norn_api::definition_routes::checker_restatement)
        .with_builtins(builtins);
    let engine = NativeEngine::open_in_memory().map_err(|error| error.to_string())?;
    AnalyticsCell::open(engine, fixtures, kinds, &[5; 32], |_, _| {})
}

pub(crate) struct AnalyticsCell<E: SqlEngine = NativeEngine> {
    pub(crate) host: DevHost<E>,
    pub(crate) questions: DemoQuestions,
    pub(crate) principals: FixturePrincipals,
    pub(crate) kinds: DefinitionKinds,
}

impl<E: SqlEngine> AnalyticsCell<E> {
    pub(crate) fn open(
        engine: E,
        fixtures: &'static [(&'static str, &'static [&'static str])],
        kinds: DefinitionKinds,
        key: &[u8],
        seed: impl FnOnce(&mut HostStore<E>, &str),
    ) -> Result<Self, String> {
        let scope = analytics::analytics_scope();
        let mut opened = analytics::provision(engine, &scope).map_err(|error| error.to_string())?;
        seed(&mut opened.store, &scope.key());
        let questions = DemoQuestions::new(opened.plan, scope.clone())
            .with_handle_key(key)
            .with_metrics(opened.definitions, opened.catalog);
        let (host, principals) = fixture_host(opened.store, scope, fixtures)?;
        Ok(Self {
            host,
            questions,
            principals,
            kinds,
        })
    }

    pub(crate) fn serve(&self, req: Request<'_>) -> Response {
        server::handle_all(
            &self.host,
            &self.principals,
            Some(&self.questions),
            &self.kinds,
            &req,
        )
    }

    #[track_caller]
    pub(crate) fn post(&self, path: &str, auth: Option<&str>, body: &Value) -> (u16, Value) {
        document(&self.serve(request(
            "POST",
            path,
            ANALYTICS_SCOPE,
            auth,
            NOW,
            &body.to_string(),
        )))
    }

    #[track_caller]
    pub(crate) fn get(&self, path: &str, query: &str, auth: Option<&str>) -> (u16, Value) {
        document(&self.serve(request(
            "GET",
            path,
            &format!("{ANALYTICS_SCOPE}{query}"),
            auth,
            NOW,
            "",
        )))
    }
}

/// Live yield over the analytics fixture, with an optional metal filter.
pub(crate) fn analytics_question(name: &str, metal: Option<&str>) -> serde_json::Result<Value> {
    let mut fields: serde_json::Map<String, Value> = serde_json::from_str(include_str!(
        "../../../../fixtures/ir/metrics/sales-by-store-day.question.json"
    ))?;
    fields.remove("compare");
    fields.remove("filter");
    fields.extend([
        ("name".into(), json!(name)),
        ("objectSet".into(), json!(analytics::TYPE)),
        ("aggregate".into(), json!([{"metric": "demo.yield"}])),
        (
            "groupBy".into(),
            json!([{"path": {"property": "occurred_at"}, "grain": "week"}]),
        ),
        (
            "window".into(),
            json!({"start": "2026-07-06T00:00:00Z", "end": "2026-10-26T00:00:00Z"}),
        ),
        (
            "freshness".into(),
            json!({"kind": "live", "maxAgeMs": 5000}),
        ),
    ]);
    if let Some(metal) = metal {
        fields.insert(
            "filter".into(),
            json!([{"path": {"property": "metal"}, "operator": "eq", "value": metal}]),
        );
    }
    Ok(Value::Object(fields))
}

pub(crate) fn dashboard(title: &str) -> serde_json::Result<Value> {
    Ok(json!({
        "title": title,
        "tiles": [{
            "id": "t1",
            "title": "Yield by week",
            "question": analytics_question("studio.tile.yield", None)?,
            "view": { "kind": "chart", "chart": "line" },
            "layout": { "x": 0, "y": 0, "w": 6, "h": 4 }
        }]
    }))
}

/// Run a hosted property through the dev-only re-export. The attribute macro
/// requires a direct dependency under the name `hegel`.
pub(crate) fn assert_hegel(cases: u64, property: impl FnMut(norn_testkit::hegel::TestCase)) {
    use norn_testkit::hegel::{Database, HealthCheck, Hegel, Settings};

    let settings = Settings::new()
        .test_cases(cases)
        .database(Database::Disabled)
        .suppress_health_check([HealthCheck::TooSlow]);
    Hegel::new(property).settings(settings).run();
}

pub(crate) fn with_command_id(mut check: impl FnMut(&str)) {
    assert_hegel(4, |case| {
        let n = case.draw(norn_testkit::hegel::generators::integers::<u32>());
        check(&format!("command-{n}"));
    });
}
