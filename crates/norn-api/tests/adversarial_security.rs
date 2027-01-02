#![cfg(not(target_arch = "wasm32"))]

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer as _, SigningKey};
use hegel::generators as gs;
use norn_api::authz::Authorizer as _;
use norn_api::cell_definitions::codes as def_codes;
use norn_api::policy::{LEGACY_STATIC_KEY_AUTH_METHOD, LocalActor, PolicyEngine};
use norn_api::principal::{
    AttrValue, LEEWAY_SECONDS, MAX_LIFETIME_SECONDS, STUDIO_ROLES, TokenVerifier,
};
use norn_api::refusal::codes as refusal_codes;
use norn_api::runtime::{CellRuntime, DEFAULT_LOCAL_CLOCK_MS, HttpRequest, LocalCellPacks};
use norn_api::scope::CellScope;
use norn_cell::engine::NativeEngine;
use norn_cell::fork_evidence::verify_main_receipt;
use norn_cell::{
    CellError, FactWriteRow, HostStore, MAIN_WORLD, MarkingReveal, ProofStep, SqliteCell,
    StoreOptions, adopt_fork,
};
use norn_checker::{EntityArtifactSetContext, ReceiptSources, admit_world};
use norn_ir::v2::label::ConfidentialOutcome;
use norn_ir::{
    ArtifactEnvelope, EffectiveMarkingMode, MarkingId, ResourceLimitProfile, RuntimeValue,
};
use norn_kernel::authz::ActorKind;
use norn_kernel::{
    CellCommit, CellHost as _, FactKey, FactMutation, FactVersion, FactWrite, LogicalTime,
};
use norn_testkit::finite::check_oracle;
use p256::ecdsa::{Signature as P256Signature, SigningKey as P256SigningKey};
use serde_json::{Value, json, value::RawValue};

type Failure = Box<dyn std::error::Error>;

const ORG: &str = "org_demo";
const DEV_ENV: &str = "dev";
const STAGING_ENV: &str = "staging";
const ISSUER: &str = "https://auth.example.invalid";
const AUDIENCE: &str = "norn-cell";
const TOKEN_NOW: u64 = 1_800_000_000;
const VAULT: &str = "treasury.Vault";
const LEDGER: &str = "treasury.Ledger";
const RECORD: &str = "records.Record";
const MEMBER: &str = "sample.Member";

fn cell_scope(env: &str) -> CellScope {
    CellScope {
        org_id: ORG.to_owned(),
        environment_id: env.to_owned(),
    }
}

fn scope_query_str(env: &str) -> String {
    format!("orgId={ORG}&environmentId={env}")
}

fn percent_encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~:".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push('%');
            for nibble in [byte >> 4, byte & 15] {
                if let Some(digit) = char::from_digit(u32::from(nibble), 16) {
                    out.push(digit);
                }
            }
        }
    }
    out
}

fn set_json_field(object: &mut Value, key: &str, value: Value) {
    if let Some(map) = object.as_object_mut() {
        map.insert(key.to_owned(), value);
    }
}

fn set_norn_field(claims: &mut Value, key: &str, value: Value) {
    if let Some(norn) = claims.get_mut("norn").and_then(Value::as_object_mut) {
        norn.insert(key.to_owned(), value);
    }
}

fn filter_param(property: &str, op: &str, value: Option<&str>) -> String {
    let mut clause = json!({"property": property, "op": op});
    if let Some(val) = value {
        set_json_field(&mut clause, "value", json!(val));
    }
    let raw = json!({"all": [clause]}).to_string();
    format!("&filter={}", percent_encode(&raw))
}

fn treasury_views() -> Value {
    json!([
        {
            "viewId": "treasury.all",
            "from": VAULT,
            "access": "treasury.policy",
            "filter": null,
            "groupBy": [],
            "select": [
                {"name": "label", "ty": {"kind": "text", "maxBytes": 32}, "value": {"kind": "field", "path": {"property": "label"}}},
                {"name": "balance", "ty": {"kind": "int", "lo": 0, "hi": 1000}, "value": {"kind": "field", "path": {"property": "balance"}}}
            ],
            "orderBy": [{"column": "label", "direction": "asc"}],
            "defaultLimit": 10,
            "maxLimit": 100
        },
        {
            "viewId": "treasury.labels",
            "from": VAULT,
            "access": "treasury.policy",
            "filter": null,
            "groupBy": [],
            "select": [
                {"name": "label", "ty": {"kind": "text", "maxBytes": 32}, "value": {"kind": "field", "path": {"property": "label"}}}
            ],
            "orderBy": [{"column": "label", "direction": "asc"}],
            "defaultLimit": 10,
            "maxLimit": 100
        }
    ])
}

fn treasury_documents(env: &str, with_views: bool) -> Result<Vec<Value>, Failure> {
    let mut docs: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/v2_confidential_treasury.json"))?;
    for doc in &mut docs {
        if let Some(scope) = doc.get_mut("scope").and_then(Value::as_object_mut) {
            scope.insert("environmentId".to_owned(), json!(env));
        }
    }
    if with_views {
        let vault_doc = docs.get_mut(2).ok_or("missing vault artifact")?;
        let extension = vault_doc
            .pointer_mut("/payload/extensions/norn.v2~11.0.0")
            .and_then(Value::as_object_mut)
            .ok_or("missing vault v2 extension")?;
        extension.insert("views".to_owned(), treasury_views());
    }
    Ok(docs)
}

fn open_runtime(
    path: &Path,
    env: &str,
    docs: &[Value],
) -> Result<CellRuntime<NativeEngine>, Failure> {
    let app_artifacts: Vec<Box<RawValue>> = serde_json::from_value(json!(docs))?;
    let engine = NativeEngine::open(path, StoreOptions::default())?;
    CellRuntime::open_engine(
        engine,
        cell_scope(env),
        DEFAULT_LOCAL_CLOCK_MS,
        &LocalCellPacks {
            base_artifacts: &[],
            app_artifacts: &app_artifacts,
        },
        None,
    )
    .map_err(|err| format!("{}: {}", err.code, err.message).into())
}

fn open_store(path: &Path) -> Result<HostStore<NativeEngine>, Failure> {
    let engine = NativeEngine::open(path, StoreOptions::default())?;
    let active = HostStore::read_active_definitions(&engine)?.ok_or("no active definitions")?;
    let retained = norn_api::kernel_set::retained_artifacts(&active.canonical_set)?;
    let model = norn_api::kernel_set::serving_model_installed(&retained, &active.model_hash)?;
    Ok(HostStore::from_engine(engine, model)?)
}

fn commit_rows(
    store: HostStore<NativeEngine>,
    scope_key: &str,
    logical_time: u64,
    rows: &[FactWriteRow],
) -> Result<HostStore<NativeEngine>, Failure> {
    let mut cell: SqliteCell<
        RuntimeValue,
        BTreeMap<String, RuntimeValue>,
        BTreeMap<String, RuntimeValue>,
        NativeEngine,
    > = SqliteCell::new(
        store,
        scope_key,
        |cmd: &norn_kernel::Command<BTreeMap<String, RuntimeValue>>| cmd.payload.clone(),
    )?;
    let reader = cell.owner().read();
    let mut writes = Vec::with_capacity(rows.len());
    for row in rows {
        let (object_type, key) = row.target();
        let expected = FactVersion(reader.version(MAIN_WORLD, object_type, key)?);
        let mutation = match row {
            FactWriteRow::Put { values, .. } => FactMutation::Put {
                values: values.clone(),
            },
            FactWriteRow::Delete { .. } => FactMutation::Delete,
        };
        writes.push(FactWrite {
            key: FactKey::new(object_type, key),
            expected,
            mutation,
        });
    }
    cell.advance_to(LogicalTime::from_millis(logical_time));
    cell.commit(CellCommit {
        writes,
        ..CellCommit::empty()
    })
    .map_err(|err| format!("commit failed: {err:?}"))?;
    Ok(cell.into_store())
}

fn put_row<const N: usize>(
    object_type: &str,
    key: &str,
    fields: [(&str, RuntimeValue); N],
) -> FactWriteRow {
    FactWriteRow::Put {
        object_type: object_type.to_owned(),
        key: key.to_owned(),
        values: fields
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value))
            .collect(),
    }
}

fn seed_cell(
    path: &Path,
    env: &str,
    docs: &[Value],
    rows: &[FactWriteRow],
) -> Result<CellRuntime<NativeEngine>, Failure> {
    drop(open_runtime(path, env, docs)?);
    let store = open_store(path)?;
    let _seeded = commit_rows(
        store,
        &cell_scope(env).key(),
        DEFAULT_LOCAL_CLOCK_MS.saturating_add(10),
        rows,
    )?;
    open_runtime(path, env, &[])
}

fn head_commits(runtime: &CellRuntime<NativeEngine>) -> Result<u64, Failure> {
    Ok(runtime
        .host()
        .verified_head()
        .map_err(|err| err.message)?
        .commits)
}

fn dispatch_json(
    runtime: &CellRuntime<NativeEngine>,
    actor: Option<&LocalActor>,
    method: &str,
    path: &str,
    extra_query: &str,
    body: Option<&Value>,
) -> (u16, Value) {
    let env = runtime.scope().environment_id.as_str();
    let request = HttpRequest {
        method: method.to_owned(),
        path: path.to_owned(),
        query: format!("{}{extra_query}", scope_query_str(env)),
        headers: BTreeMap::new(),
        body: body.map_or_else(String::new, Value::to_string),
    };
    let response = runtime.dispatch(&request, actor);
    let parsed: Value =
        serde_json::from_str(&response.body).unwrap_or(Value::String(response.body));
    (response.status, parsed)
}

fn normalize_opaque(value: Value) -> Value {
    match value {
        Value::String(text) => {
            if let Some(hex) = text.strip_prefix("sha256:")
                && hex.len() >= 32
                && hex.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return json!("sha256:#");
            }
            if text.len() >= 40
                && !text.contains(' ')
                && text.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return json!("#");
            }
            Value::String(text)
        }
        Value::Array(items) => Value::Array(items.into_iter().map(normalize_opaque).collect()),
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(k, v)| (k, normalize_opaque(v)))
                .collect(),
        ),
        other @ (Value::Null | Value::Bool(_) | Value::Number(_)) => other,
    }
}

fn contains_integer_secret(value: &Value, secret: i64) -> bool {
    match value {
        Value::Number(num) => num.as_i64() == Some(secret),
        Value::String(text) => {
            let needle = secret.to_string();
            text.split(|ch: char| !ch.is_ascii_alphanumeric())
                .any(|part| part == needle)
        }
        Value::Array(items) => items
            .iter()
            .any(|item| contains_integer_secret(item, secret)),
        Value::Object(map) => map.values().any(|val| contains_integer_secret(val, secret)),
        Value::Null | Value::Bool(_) => false,
    }
}

fn ed25519_key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn sign_ed25519_jwt(key: &SigningKey, header: &Value, claims: &Value) -> String {
    let head = URL_SAFE_NO_PAD.encode(header.to_string());
    let body = URL_SAFE_NO_PAD.encode(claims.to_string());
    let sig = key.sign(format!("{head}.{body}").as_bytes());
    format!("{head}.{body}.{}", URL_SAFE_NO_PAD.encode(sig.to_bytes()))
}

fn sign_p256_jwt(key: &P256SigningKey, header: &Value, claims: &Value) -> String {
    use p256::ecdsa::signature::Signer as _;
    let head = URL_SAFE_NO_PAD.encode(header.to_string());
    let body = URL_SAFE_NO_PAD.encode(claims.to_string());
    let sig: P256Signature = key.sign(format!("{head}.{body}").as_bytes());
    format!("{head}.{body}.{}", URL_SAFE_NO_PAD.encode(sig.to_bytes()))
}

fn build_jwks_json(
    ed25519_signer: &SigningKey,
    p256_signer: &P256SigningKey,
) -> Result<String, Failure> {
    let sec1 = p256_signer.verifying_key().to_sec1_point(false);
    let sec1_bytes = sec1.as_bytes();
    let p256_coord_x = URL_SAFE_NO_PAD.encode(sec1_bytes.get(1..33).ok_or("missing P-256 x")?);
    let p256_coord_y = URL_SAFE_NO_PAD.encode(sec1_bytes.get(33..65).ok_or("missing P-256 y")?);
    let ed_public_x = URL_SAFE_NO_PAD.encode(ed25519_signer.verifying_key().as_bytes());
    Ok(json!({
        "keys": [
            {"kty": "OKP", "crv": "Ed25519", "x": ed_public_x, "kid": "ed1", "alg": "EdDSA", "use": "sig"},
            {"kty": "EC", "crv": "P-256", "x": p256_coord_x, "y": p256_coord_y, "kid": "ec1", "alg": "ES256", "use": "sig"}
        ]
    })
    .to_string())
}

fn build_verifier_and_keys() -> Result<(TokenVerifier, SigningKey, P256SigningKey), Failure> {
    let ed25519_signer = ed25519_key(7);
    let p256_signer = P256SigningKey::from_bytes(&[0x33_u8; 32].into())?;
    let jwks = build_jwks_json(&ed25519_signer, &p256_signer)?;
    let verifier = TokenVerifier::from_jwks(ISSUER, AUDIENCE, &jwks, &STUDIO_ROLES)
        .map_err(|err| format!("{}: {}", err.code, err.message))?
        .with_environment_scope();
    Ok((verifier, ed25519_signer, p256_signer))
}

fn marked_probe_requests(
    secret_a_text: &str,
    amount: i64,
) -> Vec<(&'static str, &'static str, String, Option<Value>)> {
    vec![
        ("GET", "/v1/objects/treasury.Vault", String::new(), None),
        (
            "GET",
            "/v1/objects/treasury.Vault",
            "&limit=1".to_owned(),
            None,
        ),
        ("GET", "/v1/objects/treasury.Vault/v1", String::new(), None),
        (
            "GET",
            "/v1/objects/treasury.Vault/v1/lineage",
            String::new(),
            None,
        ),
        (
            "GET",
            "/v1/objects/treasury.Vault",
            "&sort=balance:asc".to_owned(),
            None,
        ),
        (
            "GET",
            "/v1/objects/treasury.Vault",
            "&sort=balance:desc".to_owned(),
            None,
        ),
        (
            "GET",
            "/v1/objects/treasury.Vault",
            filter_param("balance", "eq", Some(secret_a_text)),
            None,
        ),
        (
            "GET",
            "/v1/objects/treasury.Vault",
            filter_param("balance", "gte", Some(secret_a_text)),
            None,
        ),
        (
            "GET",
            "/v1/objects/treasury.Vault",
            filter_param("balance", "present", None),
            None,
        ),
        (
            "GET",
            "/v1/objects/treasury.Vault",
            filter_param("balance", "empty", None),
            None,
        ),
        ("GET", "/v1/views/treasury.all", String::new(), None),
        ("GET", "/v1/views/treasury.labels", String::new(), None),
        (
            "POST",
            "/v1/objects/treasury.Vault/v1/reveal",
            String::new(),
            Some(
                json!({"property": "balance", "purpose": "probe", "idempotencyKey": "unauth-reveal"}),
            ),
        ),
        (
            "POST",
            "/v2/actions/treasury.disburse",
            String::new(),
            Some(json!({
                "ids": {"ledger": "l1", "vault": "v1"},
                "input": {"amount": amount},
                "idempotencyKey": "opaque-probe",
                "outcome": "closed"
            })),
        ),
    ]
}

fn assert_marked_probe_indistinguishable(
    world_a: &CellRuntime<NativeEngine>,
    world_b: &CellRuntime<NativeEngine>,
    principal: &LocalActor,
    probes: &[(&str, &str, String, Option<Value>)],
    secrets: (i64, i64),
) {
    let (secret_a, secret_b) = secrets;
    for (method, path, extra_query, body) in probes {
        let (status_a, body_a) = dispatch_json(
            world_a,
            Some(principal),
            method,
            path,
            extra_query,
            body.as_ref(),
        );
        let (status_b, body_b) = dispatch_json(
            world_b,
            Some(principal),
            method,
            path,
            extra_query,
            body.as_ref(),
        );
        assert_eq!(
            status_a, status_b,
            "{} {method} {path}{extra_query}",
            principal.user_id
        );
        let norm_a = normalize_opaque(body_a);
        let norm_b = normalize_opaque(body_b);
        assert_eq!(
            norm_a, norm_b,
            "{} {method} {path}{extra_query}",
            principal.user_id
        );
        let mut disclosed_body = norm_a.clone();
        if let Some(query_obj) = disclosed_body
            .pointer_mut("/query")
            .and_then(Value::as_object_mut)
        {
            query_obj.remove("filter");
        }
        assert!(
            !contains_integer_secret(&disclosed_body, secret_a)
                && !contains_integer_secret(&disclosed_body, secret_b),
            "secret leaked to {} on {method} {path}{extra_query}: {norm_a}",
            principal.user_id
        );
    }
}

fn run_marked_differential_probe(secret_a: i64, secret_b: i64, amount: i64) -> Result<(), Failure> {
    let docs = treasury_documents(DEV_ENV, true)?;
    let dir_a = tempfile::tempdir()?;
    let dir_b = tempfile::tempdir()?;
    let rows_for = |balance: i64| {
        vec![
            put_row(LEDGER, "l1", [("note", "ops".into())]),
            put_row(
                VAULT,
                "v1",
                [("label", "main".into()), ("balance", balance.into())],
            ),
            put_row(
                VAULT,
                "v2",
                [("label", "spare".into()), ("balance", 50_i64.into())],
            ),
        ]
    };
    let world_a = seed_cell(
        &dir_a.path().join("world_a.sqlite"),
        DEV_ENV,
        &docs,
        &rows_for(secret_a),
    )?;
    let world_b = seed_cell(
        &dir_b.path().join("world_b.sqlite"),
        DEV_ENV,
        &docs,
        &rows_for(secret_b),
    )?;
    let operator = LocalActor::new("user:operator", vec!["operator".to_owned()]);
    let visitor = LocalActor::new("user:visitor", vec!["visitor".to_owned()]);
    let auditor = LocalActor::new("user:auditor", vec!["auditor".to_owned()]);
    let probes = marked_probe_requests(&secret_a.to_string(), amount);

    for principal in [&operator, &visitor] {
        assert_marked_probe_indistinguishable(
            &world_a,
            &world_b,
            principal,
            &probes,
            (secret_a, secret_b),
        );
    }

    let reveal_body =
        json!({"property": "balance", "purpose": "audit", "idempotencyKey": "control-reveal"});
    let (status_a, revealed_a) = dispatch_json(
        &world_a,
        Some(&auditor),
        "POST",
        "/v1/objects/treasury.Vault/v1/reveal",
        "",
        Some(&reveal_body),
    );
    let (status_b, revealed_b) = dispatch_json(
        &world_b,
        Some(&auditor),
        "POST",
        "/v1/objects/treasury.Vault/v1/reveal",
        "",
        Some(&reveal_body),
    );
    assert_eq!((status_a, status_b), (200, 200));
    assert_eq!(
        revealed_a.get("value"),
        Some(&json!(secret_a.saturating_sub(amount)))
    );
    assert_eq!(revealed_b.get("value"), Some(&json!(secret_b)));
    Ok(())
}

#[test]
fn class_1_ifc_non_interference_marked_values_and_confidential_outcomes() {
    hegel::Hegel::new(|tc| {
        let secret_a = tc.draw(gs::integers::<i64>().min_value(200).max_value(500));
        let secret_b = tc.draw(gs::integers::<i64>().min_value(15).max_value(45));
        let amount = tc.draw(gs::integers::<i64>().min_value(60).max_value(150));
        let outcome = run_marked_differential_probe(secret_a, secret_b, amount)
            .map_err(|err| err.to_string());
        assert_eq!(outcome, Ok(()));
    })
    .settings(norn_testkit::hegel_settings(4))
    .run();
}

fn row_scoped_documents() -> Vec<Value> {
    vec![
        json!({
            "irVersion": "0.1",
            "artifactId": "records.Record.entity",
            "kind": "entity",
            "namespace": "records",
            "name": "Record",
            "version": "1.0.0",
            "lifecycle": "draft",
            "scope": {"orgId": ORG, "environmentId": DEV_ENV},
            "dependencies": [],
            "provenance": {"source": "authoring_sdk"},
            "payload": {
                "entityVersion": "2.0",
                "objectType": {
                    "name": RECORD,
                    "properties": [
                        {"id": "title", "type": {"kind": "text"}},
                        {"id": "department", "type": {"kind": "text"}},
                        {"id": "rank", "type": {"kind": "integer"}}
                    ]
                }
            }
        }),
        json!({
            "irVersion": "0.1",
            "artifactId": "records.policy.policy",
            "kind": "policy",
            "namespace": "records",
            "name": "policy",
            "version": "1.0.0",
            "lifecycle": "draft",
            "scope": {"orgId": ORG, "environmentId": DEV_ENV},
            "dependencies": [],
            "provenance": {"source": "authoring_sdk"},
            "payload": {
                "accessVersion": "0.1",
                "policyId": "records.policy",
                "rules": [{
                    "ruleId": "read_own_department",
                    "actions": ["norn.read"],
                    "resourceType": RECORD,
                    "scope": {"dimensions": ["org", "environment"]},
                    "allOf": [
                        {"role": {"anyOf": ["member"]}},
                        {"resource": {
                            "name": "department",
                            "op": "eq",
                            "value": {"principalAttribute": "dept"}
                        }}
                    ]
                }]
            }
        }),
    ]
}

fn scoped_actor(user_id: &str, dept: &str) -> LocalActor {
    LocalActor::new(user_id, vec!["member".to_owned()])
        .with_attributes(BTreeMap::from([(
            "dept".to_owned(),
            AttrValue::String(dept.to_owned()),
        )]))
        .attested()
}

fn row_scoped_world_rows(include_restricted: bool) -> Vec<FactWriteRow> {
    let mut rows = vec![put_row(
        RECORD,
        "r-alpha-1",
        [
            ("title", "public".into()),
            ("department", "alpha".into()),
            ("rank", 10_i64.into()),
        ],
    )];
    if include_restricted {
        for (id, title, rank) in [
            ("r-hidden-1", "classified-1", 1_i64),
            ("r-hidden-2", "classified-2", 2_i64),
            ("r-hidden-3", "classified-3", 3_i64),
        ] {
            rows.push(put_row(
                RECORD,
                id,
                [
                    ("title", title.into()),
                    ("department", "restricted".into()),
                    ("rank", rank.into()),
                ],
            ));
        }
    }
    rows
}

fn row_scoped_probes() -> [(&'static str, String); 8] {
    [
        ("/v1/objects/records.Record", String::new()),
        ("/v1/objects/records.Record", "&limit=1".to_owned()),
        ("/v1/objects/records.Record", "&sort=rank:asc".to_owned()),
        ("/v1/objects/records.Record", "&sort=rank:desc".to_owned()),
        (
            "/v1/objects/records.Record",
            filter_param("department", "eq", Some("restricted")),
        ),
        (
            "/v1/objects/records.Record",
            filter_param("title", "contains", Some("classified")),
        ),
        ("/v1/objects/records.Record/r-hidden-1", String::new()),
        (
            "/v1/objects/records.Record/r-hidden-1/lineage",
            String::new(),
        ),
    ]
}

#[test]
fn class_1_ifc_non_interference_row_scoped_existence_and_counts() -> Result<(), Failure> {
    let docs = row_scoped_documents();
    let dir_a = tempfile::tempdir()?;
    let dir_b = tempfile::tempdir()?;
    let world_a = seed_cell(
        &dir_a.path().join("scoped_a.sqlite"),
        DEV_ENV,
        &docs,
        &row_scoped_world_rows(false),
    )?;
    let world_b = seed_cell(
        &dir_b.path().join("scoped_b.sqlite"),
        DEV_ENV,
        &docs,
        &row_scoped_world_rows(true),
    )?;
    let alpha_user = scoped_actor("user:alpha_reader", "alpha");
    let restricted_user = scoped_actor("user:restricted_reader", "restricted");

    check_oracle(row_scoped_probes(), |(path, extra_query)| {
        let answer_a = dispatch_json(&world_a, Some(&alpha_user), "GET", path, &extra_query, None);
        let answer_b = dispatch_json(&world_b, Some(&alpha_user), "GET", path, &extra_query, None);
        assert_eq!(answer_a, answer_b, "{path}{extra_query}");
        Ok::<_, Failure>(())
    })?;

    let list = dispatch_json(
        &world_b,
        Some(&alpha_user),
        "GET",
        "/v1/objects/records.Record",
        "",
        None,
    );
    assert_eq!(list.0, 200);
    assert_eq!(list.1.pointer("/total/count"), Some(&json!(1)));
    assert_eq!(list.1.get("next"), Some(&Value::Null));

    let hidden = dispatch_json(
        &world_b,
        Some(&alpha_user),
        "GET",
        "/v1/objects/records.Record/r-hidden-1",
        "",
        None,
    );
    let absent = dispatch_json(
        &world_b,
        Some(&alpha_user),
        "GET",
        "/v1/objects/records.Record/never-existed",
        "",
        None,
    );
    assert_eq!((hidden.0, absent.0), (404, 404));
    assert_eq!(hidden.1, absent.1);

    let ctrl_a = dispatch_json(
        &world_a,
        Some(&restricted_user),
        "GET",
        "/v1/objects/records.Record",
        "",
        None,
    );
    let ctrl_b = dispatch_json(
        &world_b,
        Some(&restricted_user),
        "GET",
        "/v1/objects/records.Record",
        "",
        None,
    );
    assert_eq!((ctrl_a.0, ctrl_b.0), (200, 200));
    assert_eq!(ctrl_a.1.pointer("/total/count"), Some(&json!(0)));
    assert_eq!(ctrl_b.1.pointer("/total/count"), Some(&json!(3)));
    let ctrl_get = dispatch_json(
        &world_b,
        Some(&restricted_user),
        "GET",
        "/v1/objects/records.Record/r-hidden-1",
        "",
        None,
    );
    assert_eq!(ctrl_get.0, 200);
    Ok(())
}

fn assert_tampered_and_invalid_keys_rejected(
    runtime: &CellRuntime<NativeEngine>,
    auditor: &LocalActor,
    other_auditor: &LocalActor,
    original: &Value,
) {
    let tampered_cases = [
        (
            auditor,
            json!({"ids": {"ledger": "l1", "vault": "v1"}, "input": {"amount": 41}, "idempotencyKey": "pay-001", "outcome": {"open": "verify debit"}}),
        ),
        (
            auditor,
            json!({"ids": {"ledger": "l1", "vault": "v2"}, "input": {"amount": 40}, "idempotencyKey": "pay-001", "outcome": {"open": "verify debit"}}),
        ),
        (other_auditor, original.clone()),
    ];
    for (caller, body) in tampered_cases {
        let (status, resp) = dispatch_json(
            runtime,
            Some(caller),
            "POST",
            "/v2/actions/treasury.disburse",
            "",
            Some(&body),
        );
        assert_eq!(status, 409, "tampered replay must conflict: {resp}");
        assert_eq!(
            resp.pointer("/refusal/code"),
            Some(&json!("action.idempotency_conflict"))
        );
    }

    for bad_key in [
        String::new(),
        "   ".to_owned(),
        "norn.timer/forged".to_owned(),
        "k".repeat(200),
    ] {
        let body = json!({"ids": {"ledger": "l1", "vault": "v1"}, "input": {"amount": 10}, "idempotencyKey": bad_key, "outcome": {"open": "verify debit"}});
        let (status, resp) = dispatch_json(
            runtime,
            Some(auditor),
            "POST",
            "/v2/actions/treasury.disburse",
            "",
            Some(&body),
        );
        assert_eq!(status, 400, "invalid key must fail: {resp}");
        assert_eq!(
            resp.pointer("/refusal/code"),
            Some(&json!("action.idempotency_key"))
        );
    }
}

fn check_action_replay_and_conflicts(
    runtime: &CellRuntime<NativeEngine>,
    path: &Path,
    auditor: &LocalActor,
    other_auditor: &LocalActor,
) -> Result<(), Failure> {
    let original = json!({
        "ids": {"ledger": "l1", "vault": "v1"},
        "input": {"amount": 40},
        "idempotencyKey": "pay-001",
        "outcome": {"open": "verify debit"}
    });
    let head_before = head_commits(runtime)?;
    let (first_status, first_resp) = dispatch_json(
        runtime,
        Some(auditor),
        "POST",
        "/v2/actions/treasury.disburse",
        "",
        Some(&original),
    );
    assert_eq!(first_status, 200, "first call failed: {first_resp}");
    let first_hash = first_resp
        .get("receiptHash")
        .cloned()
        .ok_or("missing receiptHash")?;
    assert!(head_commits(runtime)? > head_before);
    let version_after_first = open_store(path)?.read().version(MAIN_WORLD, VAULT, "v1")?;

    let (replay_status, replay_resp) = dispatch_json(
        runtime,
        Some(auditor),
        "POST",
        "/v2/actions/treasury.disburse",
        "",
        Some(&original),
    );
    assert_eq!(replay_status, 200, "identical replay failed: {replay_resp}");
    assert_eq!(replay_resp.get("receiptHash"), Some(&first_hash));
    assert_eq!(
        open_store(path)?.read().version(MAIN_WORLD, VAULT, "v1")?,
        version_after_first
    );
    let head_after_replay = head_commits(runtime)?;

    assert_tampered_and_invalid_keys_rejected(runtime, auditor, other_auditor, &original);

    let store_check = open_store(path)?;
    assert_eq!(
        store_check
            .read()
            .object(MAIN_WORLD, VAULT, "v1")?
            .and_then(|row| row.values.get("balance").cloned()),
        Some(460_i64.into())
    );
    assert_eq!(
        store_check
            .read()
            .object(MAIN_WORLD, VAULT, "v2")?
            .and_then(|row| row.values.get("balance").cloned()),
        Some(400_i64.into())
    );
    assert_eq!(
        store_check.read().version(MAIN_WORLD, VAULT, "v1")?,
        version_after_first
    );
    assert_eq!(head_commits(runtime)?, head_after_replay);
    Ok(())
}

fn check_reveal_replay_and_conflicts(
    runtime: &CellRuntime<NativeEngine>,
    auditor: &LocalActor,
) -> Result<(), Failure> {
    let reveal_req =
        json!({"property": "balance", "purpose": "audit-check", "idempotencyKey": "rev-001"});
    let (rev1_status, rev1_body) = dispatch_json(
        runtime,
        Some(auditor),
        "POST",
        "/v1/objects/treasury.Vault/v1/reveal",
        "",
        Some(&reveal_req),
    );
    assert_eq!(rev1_status, 200);
    assert_eq!(rev1_body.get("value"), Some(&json!(460)));
    assert_eq!(rev1_body.pointer("/receipt/replayed"), Some(&json!(false)));
    let rev1_hash = rev1_body
        .pointer("/receipt/receiptHash")
        .cloned()
        .ok_or("missing reveal receiptHash")?;
    let rev1_seq = rev1_body
        .pointer("/receipt/commitSeq")
        .cloned()
        .ok_or("missing reveal commitSeq")?;
    let head_after_rev1 = head_commits(runtime)?;

    let (rev2_status, rev2_body) = dispatch_json(
        runtime,
        Some(auditor),
        "POST",
        "/v1/objects/treasury.Vault/v1/reveal",
        "",
        Some(&reveal_req),
    );
    assert_eq!(rev2_status, 200);
    assert_eq!(rev2_body.pointer("/receipt/replayed"), Some(&json!(true)));
    assert_eq!(rev2_body.pointer("/receipt/receiptHash"), Some(&rev1_hash));
    assert_eq!(rev2_body.pointer("/receipt/commitSeq"), Some(&rev1_seq));
    let head_after_rev2 = head_commits(runtime)?;
    assert_eq!(head_after_rev2, head_after_rev1.saturating_add(1));

    let tampered_reveal =
        json!({"property": "balance", "purpose": "altered-purpose", "idempotencyKey": "rev-001"});
    let (conflict_status, conflict_body) = dispatch_json(
        runtime,
        Some(auditor),
        "POST",
        "/v1/objects/treasury.Vault/v1/reveal",
        "",
        Some(&tampered_reveal),
    );
    assert_eq!(conflict_status, 409);
    assert_eq!(
        conflict_body.get("code"),
        Some(&json!("reveal.idempotency_conflict"))
    );
    assert_eq!(head_commits(runtime)?, head_after_rev2);
    Ok(())
}

#[test]
fn class_2_idempotency_replay_and_tampered_payload_attacks() -> Result<(), Failure> {
    let docs = treasury_documents(DEV_ENV, false)?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("replay.sqlite");
    let rows = vec![
        put_row(LEDGER, "l1", [("note", "ops".into())]),
        put_row(
            VAULT,
            "v1",
            [("label", "main".into()), ("balance", 500_i64.into())],
        ),
        put_row(
            VAULT,
            "v2",
            [("label", "backup".into()), ("balance", 400_i64.into())],
        ),
    ];
    let runtime = seed_cell(&path, DEV_ENV, &docs, &rows)?;
    let auditor = LocalActor::new("user:auditor_one", vec!["auditor".to_owned()]);
    let other_auditor = LocalActor::new("user:auditor_two", vec!["auditor".to_owned()]);
    check_oracle([false, true], |check_reveal| {
        if check_reveal {
            check_reveal_replay_and_conflicts(&runtime, &auditor)
        } else {
            check_action_replay_and_conflicts(&runtime, &path, &auditor, &other_auditor)
        }
    })
}

fn smuggled_artifact_candidates(base_artifact: &Value) -> Vec<(&'static str, Value)> {
    let mut bad_top = base_artifact.clone();
    if let Some(obj) = bad_top.as_object_mut() {
        obj.insert("bypass".to_owned(), json!(true));
    }
    let mut bad_scope = base_artifact.clone();
    if let Some(obj) = bad_scope.get_mut("scope").and_then(Value::as_object_mut) {
        obj.insert("role".to_owned(), json!("owner"));
    }
    let mut bad_prov = base_artifact.clone();
    if let Some(obj) = bad_prov
        .get_mut("provenance")
        .and_then(Value::as_object_mut)
    {
        obj.insert("approved".to_owned(), json!(true));
    }
    let mut bad_dep = base_artifact.clone();
    set_json_field(
        &mut bad_dep,
        "dependencies",
        json!([{
            "artifactId": "treasury.Ledger.entity",
            "kind": "entity",
            "required": true,
            "extra": "smuggled"
        }]),
    );
    vec![
        ("top-level envelope", bad_top),
        ("envelope scope", bad_scope),
        ("envelope provenance", bad_prov),
        ("envelope dependency", bad_dep),
    ]
}

fn assert_openapi_contract_closes_envelope_wire(
    runtime: &CellRuntime<NativeEngine>,
) -> Result<(), Failure> {
    let (openapi_status, openapi_doc) =
        dispatch_json(runtime, None, "GET", "/v1/openapi.json", "", None);
    assert_eq!(openapi_status, 200);
    for schema_name in [
        "NornArtifactEnvelope",
        "NornIrArtifactDependency",
        "NornIrArtifactProvenance",
        "NornIrScopeRef",
    ] {
        assert_eq!(
            openapi_doc.pointer(&format!(
                "/components/schemas/{schema_name}/additionalProperties"
            )),
            Some(&json!(false)),
            "{schema_name} must be closed in live OpenAPI"
        );
    }
    let generated_openapi = format!("{}\n", norn_api::openapi::openapi_json()?);
    let checked_in_openapi = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdks/openapi/norn-api.openapi.json"),
    )?;
    assert_eq!(generated_openapi, checked_in_openapi);
    Ok(())
}

fn assert_action_and_reveal_smuggling_refused(
    runtime: &CellRuntime<NativeEngine>,
    auditor: &LocalActor,
) -> Result<u64, Failure> {
    let baseline = json!({
        "ids": {"ledger": "l1", "vault": "v1"},
        "input": {"amount": 10},
        "idempotencyKey": "clean-baseline",
        "outcome": "closed"
    });
    let (base_status, base_resp) = dispatch_json(
        runtime,
        Some(auditor),
        "POST",
        "/v2/actions/treasury.disburse",
        "",
        Some(&baseline),
    );
    assert_eq!(
        base_status, 200,
        "clean baseline action failed: {base_resp}"
    );
    let head_after_baseline = head_commits(runtime)?;

    for (label, expected_code, expect_unknown_msg, smuggled) in [
        (
            "smuggled top-level actor",
            "action.invalid",
            true,
            json!({"ids": {"ledger": "l1", "vault": "v1"}, "input": {"amount": 10}, "idempotencyKey": "smuggle-1", "outcome": "closed", "actor": "user:owner"}),
        ),
        (
            "smuggled top-level roles",
            "action.invalid",
            true,
            json!({"ids": {"ledger": "l1", "vault": "v1"}, "input": {"amount": 10}, "idempotencyKey": "smuggle-2", "outcome": "closed", "roles": ["owner"]}),
        ),
        (
            "smuggled nested input field",
            "action.invalid_input",
            false,
            json!({"ids": {"ledger": "l1", "vault": "v1"}, "input": {"amount": 10, "extra": true}, "idempotencyKey": "smuggle-3", "outcome": "closed"}),
        ),
    ] {
        let (status, resp) = dispatch_json(
            runtime,
            Some(auditor),
            "POST",
            "/v2/actions/treasury.disburse",
            "",
            Some(&smuggled),
        );
        assert_eq!(status, 400, "{label} must fail 400: {resp}");
        assert_eq!(
            resp.pointer("/refusal/code"),
            Some(&json!(expected_code)),
            "{label}: {resp}"
        );
        if expect_unknown_msg {
            let msg = resp
                .pointer("/refusal/message")
                .and_then(Value::as_str)
                .unwrap_or_default();
            assert!(
                msg.contains("unknown field"),
                "{label} must report unknown field: {resp}"
            );
        }
    }

    let (reveal_status, reveal_resp) = dispatch_json(
        runtime,
        Some(auditor),
        "POST",
        "/v1/objects/treasury.Vault/v1/reveal",
        "",
        Some(
            &json!({"property": "balance", "purpose": "audit", "idempotencyKey": "rev-smuggle", "skipAudit": true}),
        ),
    );
    assert_eq!(
        reveal_status, 400,
        "smuggled reveal must fail: {reveal_resp}"
    );
    assert_eq!(
        reveal_resp.get("code"),
        Some(&json!(refusal_codes::INVALID_REQUEST)),
        "smuggled reveal code: {reveal_resp}"
    );
    Ok(head_after_baseline)
}

#[test]
fn class_3_wire_envelope_smuggling_fails_closed_across_live_endpoints() -> Result<(), Failure> {
    let docs = treasury_documents(DEV_ENV, false)?;
    let dir = tempfile::tempdir()?;
    let rows = vec![
        put_row(LEDGER, "l1", [("note", "ops".into())]),
        put_row(
            VAULT,
            "v1",
            [("label", "main".into()), ("balance", 500_i64.into())],
        ),
    ];
    let runtime = seed_cell(&dir.path().join("smuggle.sqlite"), DEV_ENV, &docs, &rows)?;
    let owner = LocalActor::owner("user:owner").attested();
    let auditor = LocalActor::new("user:auditor", vec!["auditor".to_owned()]);
    let head_after_baseline = assert_action_and_reveal_smuggling_refused(&runtime, &auditor)?;

    let base_artifact = docs.first().cloned().ok_or("missing artifact")?;
    let expected_version = active_definitions_version(&runtime)?;
    check_oracle(
        smuggled_artifact_candidates(&base_artifact),
        |(label, candidate)| {
            assert!(
                serde_json::from_value::<ArtifactEnvelope>(candidate.clone()).is_err(),
                "{label}"
            );
            for route in ["/v1/cell/definitions:plan", "/v1/cell/definitions:apply"] {
                let body = json!({"artifacts": [candidate], "expectedVersion": expected_version});
                let (status, resp) =
                    dispatch_json(&runtime, Some(&owner), "POST", route, "", Some(&body));
                assert_eq!(status, 400, "{label} on {route}: {resp}");
                assert_eq!(
                    resp.get("code"),
                    Some(&json!(refusal_codes::INVALID_REQUEST)),
                    "{label} on {route}: {resp}"
                );
            }
            Ok::<_, Failure>(())
        },
    )?;
    for route in ["/v1/cell/definitions:plan", "/v1/cell/definitions:apply"] {
        let body = json!({"artifacts": [base_artifact], "expectedVersion": expected_version, "skipChecks": true});
        let (status, resp) = dispatch_json(&runtime, Some(&owner), "POST", route, "", Some(&body));
        assert_eq!(status, 400, "extra field on {route}: {resp}");
        assert_eq!(
            resp.get("code"),
            Some(&json!(refusal_codes::INVALID_REQUEST)),
            "extra field code on {route}: {resp}"
        );
    }
    assert_openapi_contract_closes_envelope_wire(&runtime)?;
    assert_eq!(head_commits(&runtime)?, head_after_baseline);
    Ok(())
}

fn signature_attack_tokens(
    ed25519_signer: &SigningKey,
    p256_signer: &P256SigningKey,
    base_claims: &Value,
    valid_ed25519: &str,
) -> Vec<(&'static str, String)> {
    let rogue_key = ed25519_key(99);
    vec![
        (
            "alg:none",
            format!(
                "{}.{}.",
                URL_SAFE_NO_PAD.encode(json!({"alg": "none", "kid": "ed1"}).to_string()),
                URL_SAFE_NO_PAD.encode(base_claims.to_string())
            ),
        ),
        (
            "stripped signature",
            format!(
                "{}.",
                valid_ed25519
                    .rsplit_once('.')
                    .map_or("", |(prefix, _)| prefix)
            ),
        ),
        (
            "rogue signing key",
            sign_ed25519_jwt(
                &rogue_key,
                &json!({"alg": "EdDSA", "kid": "ed1"}),
                base_claims,
            ),
        ),
        (
            "unknown kid",
            sign_ed25519_jwt(
                ed25519_signer,
                &json!({"alg": "EdDSA", "kid": "unknown-kid"}),
                base_claims,
            ),
        ),
        (
            "alg confusion ec->ed",
            sign_ed25519_jwt(
                ed25519_signer,
                &json!({"alg": "EdDSA", "kid": "ec1"}),
                base_claims,
            ),
        ),
        (
            "alg confusion ed->ec",
            sign_p256_jwt(
                p256_signer,
                &json!({"alg": "ES256", "kid": "ed1"}),
                base_claims,
            ),
        ),
    ]
}

fn claim_window_and_scope_attack_tokens(
    ed25519_signer: &SigningKey,
    base_claims: &Value,
) -> Vec<(&'static str, String)> {
    let mutate = |edit: fn(&mut Value)| -> String {
        let mut claims = base_claims.clone();
        edit(&mut claims);
        sign_ed25519_jwt(
            ed25519_signer,
            &json!({"alg": "EdDSA", "kid": "ed1"}),
            &claims,
        )
    };
    vec![
        (
            "expired",
            mutate(|c| {
                set_json_field(c, "iat", json!(TOKEN_NOW.saturating_sub(200)));
                set_json_field(
                    c,
                    "exp",
                    json!(TOKEN_NOW.saturating_sub(LEEWAY_SECONDS.saturating_add(1))),
                );
            }),
        ),
        (
            "excessive ttl",
            mutate(|c| {
                set_json_field(c, "iat", json!(TOKEN_NOW.saturating_sub(5)));
                set_json_field(
                    c,
                    "exp",
                    json!(TOKEN_NOW.saturating_add(MAX_LIFETIME_SECONDS.saturating_add(1))),
                );
            }),
        ),
        (
            "future nbf",
            mutate(|c| {
                set_json_field(
                    c,
                    "nbf",
                    json!(TOKEN_NOW.saturating_add(LEEWAY_SECONDS.saturating_add(10))),
                );
            }),
        ),
        (
            "future iat",
            mutate(|c| {
                set_json_field(
                    c,
                    "iat",
                    json!(TOKEN_NOW.saturating_add(LEEWAY_SECONDS.saturating_add(10))),
                );
            }),
        ),
        (
            "wrong audience",
            mutate(|c| {
                set_json_field(c, "aud", json!("wrong-audience"));
            }),
        ),
        (
            "wrong issuer",
            mutate(|c| {
                set_json_field(c, "iss", json!("https://attacker.invalid"));
            }),
        ),
        (
            "wrong org",
            mutate(|c| {
                set_norn_field(c, "org", json!("other_org"));
            }),
        ),
        (
            "wrong env",
            mutate(|c| {
                set_norn_field(c, "env", json!("prod"));
            }),
        ),
        (
            "missing env",
            mutate(|c| {
                if let Some(norn) = c.get_mut("norn").and_then(Value::as_object_mut) {
                    norn.remove("env");
                }
            }),
        ),
        (
            "smuggled norn field",
            mutate(|c| {
                set_norn_field(c, "isAdmin", json!(true));
            }),
        ),
    ]
}

fn escalation_attack_tokens(
    ed25519_signer: &SigningKey,
    base_claims: &Value,
) -> Vec<(&'static str, String)> {
    let mutate = |edit: fn(&mut Value)| -> String {
        let mut claims = base_claims.clone();
        edit(&mut claims);
        sign_ed25519_jwt(
            ed25519_signer,
            &json!({"alg": "EdDSA", "kid": "ed1"}),
            &claims,
        )
    };
    vec![
        (
            "domain role owner",
            mutate(|c| {
                set_norn_field(c, "domainRoles", json!(["owner"]));
            }),
        ),
        (
            "domain role cloud.admin",
            mutate(|c| {
                set_norn_field(c, "domainRoles", json!(["cloud.admin"]));
            }),
        ),
        (
            "domain role norn.timer",
            mutate(|c| {
                set_norn_field(c, "domainRoles", json!(["norn.timer"]));
            }),
        ),
        (
            "reserved attr roles",
            mutate(|c| {
                set_norn_field(c, "attributes", json!({"roles": ["owner"]}));
            }),
        ),
        (
            "reserved attr entitlement_roles",
            mutate(|c| {
                set_norn_field(c, "attributes", json!({"entitlement_roles": ["owner"]}));
            }),
        ),
        (
            "reserved attr verified_subject",
            mutate(|c| {
                set_norn_field(c, "attributes", json!({"verified_subject": "user:owner"}));
            }),
        ),
        (
            "service claiming owner",
            mutate(|c| {
                set_json_field(
                    c,
                    "norn",
                    json!({"kind": "service", "org": ORG, "env": STAGING_ENV, "role": "owner", "amr": "api_key"}),
                );
            }),
        ),
        (
            "service claiming domainRoles",
            mutate(|c| {
                set_json_field(
                    c,
                    "norn",
                    json!({"kind": "service", "org": ORG, "env": STAGING_ENV, "role": "member", "amr": "api_key", "domainRoles": ["approver"]}),
                );
            }),
        ),
        (
            "service reserved sub",
            mutate(|c| {
                set_json_field(c, "sub", json!("norn.timer"));
                set_json_field(
                    c,
                    "norn",
                    json!({"kind": "service", "org": ORG, "env": STAGING_ENV, "role": "member", "amr": "api_key"}),
                );
            }),
        ),
    ]
}

fn adversarial_tokens(
    ed25519_signer: &SigningKey,
    p256_signer: &P256SigningKey,
    base_claims: &Value,
    valid_ed25519: &str,
) -> Vec<(&'static str, String)> {
    let mut all = signature_attack_tokens(ed25519_signer, p256_signer, base_claims, valid_ed25519);
    all.extend(claim_window_and_scope_attack_tokens(
        ed25519_signer,
        base_claims,
    ));
    all.extend(escalation_attack_tokens(ed25519_signer, base_claims));
    all
}

#[test]
fn class_3_forged_expired_wrong_audience_and_role_escalation_tokens_fail_closed()
-> Result<(), Failure> {
    let (verifier, ed25519_signer, p256_signer) = build_verifier_and_keys()?;
    let scope = cell_scope(STAGING_ENV);
    let base_claims = json!({
        "iss": ISSUER,
        "aud": AUDIENCE,
        "sub": "subject_one",
        "iat": TOKEN_NOW.saturating_sub(10),
        "exp": TOKEN_NOW.saturating_add(120),
        "norn": {
            "kind": "user",
            "org": ORG,
            "env": STAGING_ENV,
            "role": "member",
            "amr": "oauth",
            "accountablePerson": "person-subject"
        }
    });
    let valid_ed25519 = sign_ed25519_jwt(
        &ed25519_signer,
        &json!({"alg": "EdDSA", "kid": "ed1"}),
        &base_claims,
    );
    let valid_p256 = sign_p256_jwt(
        &p256_signer,
        &json!({"alg": "ES256", "kid": "ec1"}),
        &base_claims,
    );
    let ed25519_principal = verifier
        .principal(&valid_ed25519, &scope, TOKEN_NOW)
        .map_err(|err| err.message)?;
    let p256_principal = verifier
        .principal(&valid_p256, &scope, TOKEN_NOW)
        .map_err(|err| err.message)?;
    assert_eq!(ed25519_principal, p256_principal);
    assert_eq!(ed25519_principal.subject_id, "user:subject_one");

    let baseline_refusal = verifier
        .principal("not-a-jwt", &scope, TOKEN_NOW)
        .err()
        .ok_or("garbage token must fail")?;
    assert_eq!(baseline_refusal.status, 403);
    assert_eq!(baseline_refusal.code, refusal_codes::AUTHZ_DENIED);

    check_oracle(
        adversarial_tokens(&ed25519_signer, &p256_signer, &base_claims, &valid_ed25519),
        |(label, bad_token)| {
            let refused = verifier
                .principal(&bad_token, &scope, TOKEN_NOW)
                .err()
                .ok_or_else(|| format!("{label} token must fail closed"))?;
            assert_eq!(
                refused, baseline_refusal,
                "{label} refusal must be indistinguishable"
            );
            Ok::<_, Failure>(())
        },
    )
}

fn check_main_isolated_from_fork(main_path: &Path) -> Result<(), Failure> {
    let main_runtime = open_runtime(main_path, DEV_ENV, &[])?;
    let auditor = LocalActor::new("user:auditor", vec!["auditor".to_owned()]);

    let (list_status, list_body) = dispatch_json(
        &main_runtime,
        Some(&auditor),
        "GET",
        "/v1/objects/treasury.Vault",
        "",
        None,
    );
    assert_eq!(list_status, 200);
    assert_eq!(list_body.pointer("/total/count"), Some(&json!(1)));

    let (fork_row_status, fork_row_body) = dispatch_json(
        &main_runtime,
        Some(&auditor),
        "GET",
        "/v1/objects/treasury.Vault/v-fork-only",
        "",
        None,
    );
    assert_eq!(fork_row_status, 404);
    assert_eq!(fork_row_body.get("code"), Some(&json!("object.not_found")));

    let (rev_status, rev_body) = dispatch_json(
        &main_runtime,
        Some(&auditor),
        "POST",
        "/v1/objects/treasury.Vault/v1/reveal",
        "",
        Some(
            &json!({"property": "balance", "purpose": "verify isolation", "idempotencyKey": "isolation-check"}),
        ),
    );
    assert_eq!(rev_status, 200);
    assert_eq!(rev_body.get("value"), Some(&json!(500)));

    let (advance_status, advance_resp) = dispatch_json(
        &main_runtime,
        Some(&auditor),
        "POST",
        "/v2/actions/treasury.disburse",
        "",
        Some(&json!({
            "ids": {"ledger": "l1", "vault": "v1"},
            "input": {"amount": 25},
            "idempotencyKey": "advance-main-1",
            "outcome": {"open": "advance main"}
        })),
    );
    assert_eq!(advance_status, 200, "advancing main failed: {advance_resp}");
    Ok(())
}

fn check_stale_pin_and_closed_forks(
    dir: &Path,
    main_path: &Path,
    base_head: &norn_cell::LedgerHead,
    stale_pin: &norn_cell::ForkPin,
    mut discarded: HostStore<NativeEngine>,
) -> Result<(), Failure> {
    let advanced_main = open_store(main_path)?;
    let advanced_head = advanced_main.verified_head()?;
    assert!(advanced_head.commits > base_head.commits);

    assert!(matches!(
        advanced_main.fork_pin_for("stale-branch", base_head),
        Err(CellError::ForkStaleBase { expected, head })
            if expected == base_head.commits && head == advanced_head.commits
    ));
    assert!(matches!(
        advanced_main.fork("stale-branch", base_head),
        Err(CellError::ForkStaleBase { expected, head })
            if expected == base_head.commits && head == advanced_head.commits
    ));

    let copy_path = dir.join("advanced_copy.sqlite");
    advanced_main.backup_to_file(&copy_path)?;
    let copy_engine = NativeEngine::open(&copy_path, StoreOptions::default())?;
    assert!(matches!(
        adopt_fork(&copy_engine, stale_pin),
        Err(CellError::ForkStaleBase { expected, head })
            if expected == base_head.commits && head == advanced_head.commits
    ));

    let mut bad_world_pin = advanced_main.fork_pin_for("fresh-branch", &advanced_head)?;
    MAIN_WORLD.clone_into(&mut bad_world_pin.world);
    assert!(matches!(
        adopt_fork(&copy_engine, &bad_world_pin),
        Err(CellError::ForkInvalidWorld)
    ));

    let mut bad_horizon_pin = advanced_main.fork_pin_for("fresh-branch", &advanced_head)?;
    bad_horizon_pin.main_horizon = bad_horizon_pin.main_horizon.saturating_sub(1);
    assert!(matches!(
        adopt_fork(&copy_engine, &bad_horizon_pin),
        Err(CellError::ForkStaleBase { .. })
    ));

    discarded.discard_fork()?;
    let closed_commit = commit_rows(
        discarded,
        &cell_scope(DEV_ENV).key(),
        DEFAULT_LOCAL_CLOCK_MS.saturating_add(30),
        &[put_row(
            VAULT,
            "v-after-discard",
            [("label", "dead".into()), ("balance", 1_i64.into())],
        )],
    );
    assert!(closed_commit.is_err());

    let mut expired = advanced_main.fork("to-expire", &advanced_head)?;
    expired.expire_fork()?;
    assert!(matches!(
        expired.fork("child-of-expired", &advanced_head),
        Err(CellError::ForkClosed { .. })
    ));
    Ok(())
}

#[test]
fn class_4_fork_isolation_and_stale_merge_tampering() -> Result<(), Failure> {
    let docs = treasury_documents(DEV_ENV, false)?;
    let dir = tempfile::tempdir()?;
    let main_path = dir.path().join("main.sqlite");
    let rows = vec![
        put_row(LEDGER, "l1", [("note", "ops".into())]),
        put_row(
            VAULT,
            "v1",
            [("label", "main".into()), ("balance", 500_i64.into())],
        ),
    ];
    drop(seed_cell(&main_path, DEV_ENV, &docs, &rows)?);

    let main_store = open_store(&main_path)?;
    let base_head = main_store.verified_head()?;
    let stale_pin = main_store.fork_pin_for("what-if-1", &base_head)?;
    let fork_store = commit_rows(
        main_store.fork("what-if-1", &base_head)?,
        &cell_scope(DEV_ENV).key(),
        DEFAULT_LOCAL_CLOCK_MS.saturating_add(20),
        &[
            put_row(
                VAULT,
                "v1",
                [("label", "main".into()), ("balance", 100_i64.into())],
            ),
            put_row(
                VAULT,
                "v-fork-only",
                [("label", "forked".into()), ("balance", 999_i64.into())],
            ),
        ],
    )?;

    let fork_head = fork_store.verified_head()?;
    assert!(fork_head.commits > base_head.commits);
    assert_eq!(
        fork_store
            .read()
            .object(MAIN_WORLD, VAULT, "v1")?
            .and_then(|row| row.values.get("balance").cloned()),
        Some(100_i64.into())
    );
    assert_eq!(
        fork_store
            .read()
            .object(MAIN_WORLD, VAULT, "v-fork-only")?
            .and_then(|row| row.values.get("balance").cloned()),
        Some(999_i64.into())
    );
    assert!(matches!(
        fork_store.export_record(fork_head.commits),
        Err(CellError::ForkEvidenceForbidden)
    ));
    let fork_receipt = fork_store
        .read()
        .receipt_at(fork_head.commits)?
        .ok_or("missing fork receipt")?;
    assert!(matches!(
        verify_main_receipt(&fork_receipt),
        Err(CellError::ForkEvidenceForbidden)
    ));

    drop(main_store);
    let mut pending_fork = Some(fork_store);
    check_oracle([false, true], |check_closed_forks| {
        if check_closed_forks {
            let fork = pending_fork.take().ok_or("missing fork store")?;
            check_stale_pin_and_closed_forks(dir.path(), &main_path, &base_head, &stale_pin, fork)
        } else {
            check_main_isolated_from_fork(&main_path)
        }
    })
}

fn forged_non_human_actors() -> [LocalActor; 3] {
    [
        LocalActor {
            user_id: "agent:autonomous".to_owned(),
            actor_kind: ActorKind::Agent,
            roles: vec!["owner".to_owned(), "admin".to_owned(), "auditor".to_owned()],
            represents: None,
            attributes: BTreeMap::new(),
            auth_method: Some("oauth".to_owned()),
            responsible: None,
            verified: true,
        },
        LocalActor {
            user_id: "system:internal".to_owned(),
            actor_kind: ActorKind::System,
            roles: vec!["owner".to_owned()],
            represents: None,
            attributes: BTreeMap::new(),
            auth_method: Some("oauth".to_owned()),
            responsible: None,
            verified: true,
        },
        LocalActor {
            user_id: "service:norn.timer".to_owned(),
            actor_kind: ActorKind::Service,
            roles: vec!["owner".to_owned()],
            represents: None,
            attributes: BTreeMap::new(),
            auth_method: Some("api_key".to_owned()),
            responsible: None,
            verified: true,
        },
    ]
}

fn assert_invalid_actors_refused(runtime: &CellRuntime<NativeEngine>, docs: &[Value]) {
    let action_body = json!({"ids": {"ledger": "l1", "vault": "v1"}, "input": {"amount": 10}, "idempotencyKey": "forged-act", "outcome": "closed"});
    let def_body =
        json!({"artifacts": docs, "expectedVersion": 1, "approvedLawChanges": ["law.any"]});
    for invalid_actor in &forged_non_human_actors() {
        assert!(!invalid_actor.is_valid());
        assert_eq!(
            dispatch_json(
                runtime,
                Some(invalid_actor),
                "GET",
                "/v1/objects/treasury.Vault",
                "",
                None
            )
            .0,
            403
        );
        assert_eq!(
            dispatch_json(
                runtime,
                Some(invalid_actor),
                "POST",
                "/v2/actions/treasury.disburse",
                "",
                Some(&action_body)
            )
            .0,
            403
        );
        assert_eq!(
            dispatch_json(
                runtime,
                Some(invalid_actor),
                "POST",
                "/v1/cell/definitions:apply",
                "",
                Some(&def_body)
            )
            .0,
            403
        );
    }
}

#[test]
fn class_5_agent_and_service_credentials_cannot_bypass_human_authority() -> Result<(), Failure> {
    assert!(LocalActor::asserted("agent:planner", vec!["owner".to_owned()]).is_none());
    assert!(LocalActor::asserted("system:root", vec!["owner".to_owned()]).is_none());
    assert!(LocalActor::asserted("service:norn.timer", vec!["owner".to_owned()]).is_none());

    let docs = treasury_documents(DEV_ENV, false)?;
    let dir = tempfile::tempdir()?;
    let rows = vec![
        put_row(LEDGER, "l1", [("note", "ops".into())]),
        put_row(
            VAULT,
            "v1",
            [("label", "main".into()), ("balance", 500_i64.into())],
        ),
    ];
    let runtime = seed_cell(
        &dir.path().join("agent_boundary.sqlite"),
        DEV_ENV,
        &docs,
        &rows,
    )?;
    let head_before = head_commits(&runtime)?;
    assert_invalid_actors_refused(&runtime, &docs);

    let service_member = LocalActor {
        user_id: "service:worker".to_owned(),
        actor_kind: ActorKind::Service,
        roles: vec!["member".to_owned()],
        represents: None,
        attributes: BTreeMap::new(),
        auth_method: Some("api_key".to_owned()),
        responsible: Some("user:operator_one".to_owned()),
        verified: true,
    };
    let legacy_owner = LocalActor::owner("user:legacy_owner")
        .with_auth_method(LEGACY_STATIC_KEY_AUTH_METHOD)
        .attested();
    let unverified_owner = LocalActor::owner("user:unverified_owner");
    let law_body =
        json!({"artifacts": docs, "expectedVersion": 1, "approvedLawChanges": ["treasury.law"]});

    check_oracle(
        [&service_member, &legacy_owner, &unverified_owner],
        |non_approver| {
            let (status, resp) = dispatch_json(
                &runtime,
                Some(non_approver),
                "POST",
                "/v1/cell/definitions:apply",
                "",
                Some(&law_body),
            );
            assert_eq!(
                status, 403,
                "{} must not approve law changes: {resp}",
                non_approver.user_id
            );
            Ok::<_, Failure>(())
        },
    )?;

    let policy = PolicyEngine::new();
    let mandate_evidence = BTreeMap::from([
        ("mandate_org".to_owned(), ORG.into()),
        ("mandate_env".to_owned(), DEV_ENV.into()),
        ("mandate_type".to_owned(), VAULT.into()),
        ("mandate_id".to_owned(), "v1".into()),
        ("mandate_version".to_owned(), "1".into()),
        ("mandate_action".to_owned(), "treasury.disburse".into()),
        ("company_id".to_owned(), "c1".into()),
        ("decisionBasis".to_owned(), "companyMandate".into()),
    ]);
    let service_mandate = norn_api::policy::with_actor(Some(&service_member), || {
        policy.verifies_mandate(&service_member.user_id, &mandate_evidence)
    });
    assert!(!service_mandate);
    assert_eq!(head_commits(&runtime)?, head_before);
    Ok(())
}

fn retired_guest_claim_tokens(ed25519_signer: &SigningKey) -> Vec<(String, String)> {
    let grant_obj = json!({"grantId": "g-1", "generation": 1, "revision": 1});
    let claim_values = [
        ("grant_obj", grant_obj),
        ("empty_obj", json!({})),
        ("bool_true", json!(true)),
        ("null_val", Value::Null),
        ("string_id", json!("g-1")),
    ];
    let claim_keys = [
        "guest",
        "guest_grant",
        "guest_binding",
        "guestGrant",
        "guestBinding",
    ];
    let roles = ["member", "owner", "guest"];
    let header = json!({"alg": "EdDSA", "kid": "ed1"});
    let mut tokens = Vec::new();
    for role in roles {
        for claim_key in claim_keys {
            for (shape, value) in &claim_values {
                let mut claims = json!({
                    "iss": ISSUER,
                    "aud": AUDIENCE,
                    "sub": "guest_subject",
                    "iat": TOKEN_NOW.saturating_sub(5),
                    "exp": TOKEN_NOW.saturating_add(120),
                    "norn": {
                        "kind": "user",
                        "org": ORG,
                        "env": STAGING_ENV,
                        "role": role,
                        "amr": "oauth"
                    }
                });
                set_norn_field(&mut claims, claim_key, value.clone());
                tokens.push((
                    format!("role={role} claim={claim_key} shape={shape}"),
                    sign_ed25519_jwt(ed25519_signer, &header, &claims),
                ));
            }
        }
    }
    let bare_guest_role = json!({
        "iss": ISSUER,
        "aud": AUDIENCE,
        "sub": "guest_only_role",
        "iat": TOKEN_NOW.saturating_sub(5),
        "exp": TOKEN_NOW.saturating_add(120),
        "norn": {
            "kind": "user",
            "org": ORG,
            "env": STAGING_ENV,
            "role": "guest",
            "amr": "oauth"
        }
    });
    tokens.push((
        "bare guest role".to_owned(),
        sign_ed25519_jwt(ed25519_signer, &header, &bare_guest_role),
    ));
    tokens
}

const RETIRED_GUEST_ROUTES: [(&str, &str); 8] = [
    ("GET", "/v1/guest/access"),
    ("GET", "/v1/guest/audit"),
    ("POST", "/v1/guest/grants"),
    ("POST", "/v1/guest/evidence"),
    ("POST", "/v1/guest/proposals"),
    ("POST", "/v1/guest/proposals:preflight"),
    ("POST", "/v1/guest/proposals:review"),
    ("POST", "/v1/guest/proposals:publish"),
];

fn assert_live_endpoints_refuse_actor(
    runtime: &CellRuntime<NativeEngine>,
    actor: Option<&LocalActor>,
    action_refusal_code: &str,
    label: &str,
) {
    let action_body = json!({
        "ids": {"ledger": "l1", "vault": "v1"},
        "input": {"amount": 10},
        "idempotencyKey": "guest-refusal-probe",
        "outcome": "closed"
    });
    let plan_body = json!({"artifacts": [], "expectedVersion": 1});
    let mcp_body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}});
    for (method, path, body, expected_code, code_pointer) in [
        (
            "GET",
            "/v1/objects/treasury.Vault",
            None,
            refusal_codes::AUTHZ_DENIED,
            "/code",
        ),
        (
            "POST",
            "/v2/actions/treasury.disburse",
            Some(&action_body),
            action_refusal_code,
            "/refusal/code",
        ),
        (
            "POST",
            "/v1/cell/definitions:plan",
            Some(&plan_body),
            refusal_codes::AUTHZ_DENIED,
            "/code",
        ),
        (
            "POST",
            "/v1/mcp",
            Some(&mcp_body),
            refusal_codes::AUTHZ_DENIED,
            "/code",
        ),
    ] {
        let (status, resp) = dispatch_json(runtime, actor, method, path, "", body);
        assert_eq!(status, 403, "{label} {method} {path}: {resp}");
        assert_eq!(
            resp.pointer(code_pointer),
            Some(&json!(expected_code)),
            "{label} {method} {path} refusal code: {resp}"
        );
    }
}

fn signed_staging_owner_jwt(ed25519_signer: &SigningKey) -> String {
    sign_ed25519_jwt(
        ed25519_signer,
        &json!({"alg": "EdDSA", "kid": "ed1"}),
        &json!({
            "iss": ISSUER,
            "aud": AUDIENCE,
            "sub": "owner_one",
            "iat": TOKEN_NOW.saturating_sub(5),
            "exp": TOKEN_NOW.saturating_add(120),
            "norn": {
                "kind": "user",
                "org": ORG,
                "env": STAGING_ENV,
                "role": "owner",
                "amr": "oauth",
                "accountablePerson": "person-owner"
            }
        }),
    )
}

fn bearer_http_request(env: &str, method: &str, path: &str, token: Option<&str>) -> HttpRequest {
    let mut headers = BTreeMap::new();
    if let Some(jwt) = token {
        headers.insert("authorization".to_owned(), vec![format!("Bearer {jwt}")]);
    }
    HttpRequest {
        method: method.to_owned(),
        path: path.to_owned(),
        query: scope_query_str(env),
        headers,
        body: String::new(),
    }
}

#[cfg(feature = "http-server")]
fn spawn_loopback_jwks(
    jwks_body: String,
) -> Result<(String, std::thread::JoinHandle<()>), Failure> {
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let handle = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut req_buf = [0_u8; 1024];
            let _read = stream.read(&mut req_buf);
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{jwks_body}",
                jwks_body.len()
            );
            let _written = stream.write_all(reply.as_bytes());
        }
    });
    Ok((format!("http://{addr}/jwks.json"), handle))
}

#[cfg(feature = "http-server")]
fn assert_bearer_http_auth_refuses_guest_tokens(
    runtime: &CellRuntime<NativeEngine>,
    scope: &CellScope,
    owner_jwt: &str,
    jwks_json: String,
    guest_tokens: &[(String, String)],
) -> Result<(), Failure> {
    let (jwks_url, server_handle) = spawn_loopback_jwks(jwks_json)?;
    let jwks_verifier =
        norn_api::http_server::JwksVerifier::new(jwks_url, ISSUER.to_owned(), AUDIENCE.to_owned())
            .map_err(|err| format!("jwks verifier: {err}"))?
            .with_environment_scope();
    let resolver = norn_api::http_server::PrincipalResolver::serve(None, Some(jwks_verifier))
        .map_err(|err| format!("principal resolver: {err}"))?;

    let unauth_req = bearer_http_request(STAGING_ENV, "GET", "/v1/defs", None);
    let unauth_err = resolver
        .resolve(&unauth_req, scope, TOKEN_NOW)
        .err()
        .ok_or("missing bearer token must fail closed")?;
    assert_eq!(unauth_err.status, 401);
    assert_eq!(unauth_err.code, "auth.unauthenticated");

    let owner_req = bearer_http_request(STAGING_ENV, "GET", "/v1/defs", Some(owner_jwt));
    let resolved_owner = resolver
        .resolve(&owner_req, scope, TOKEN_NOW)
        .map_err(|err| format!("{}: {}", err.code, err.message))?;
    assert_eq!(
        runtime.dispatch(&owner_req, resolved_owner.as_ref()).status,
        200
    );

    let mut header_smuggle_req = owner_req;
    header_smuggle_req
        .headers
        .insert("x-norn-actor".to_owned(), vec!["user:spoofed".to_owned()]);
    header_smuggle_req
        .headers
        .insert("x-norn-roles".to_owned(), vec!["owner".to_owned()]);
    let smuggle_err = resolver
        .resolve(&header_smuggle_req, scope, TOKEN_NOW)
        .err()
        .ok_or("JWT with x-norn-actor smuggling must fail closed")?;
    assert_eq!(smuggle_err.status, 400);
    assert_eq!(smuggle_err.code, refusal_codes::INVALID_REQUEST);

    for (label, guest_jwt) in guest_tokens {
        let req = bearer_http_request(
            STAGING_ENV,
            "GET",
            "/v1/objects/treasury.Vault",
            Some(guest_jwt),
        );
        let refused = resolver
            .resolve(&req, scope, TOKEN_NOW)
            .err()
            .ok_or_else(|| format!("http_server bearer must refuse {label}"))?;
        assert_eq!(refused.status, 403, "{label}: {refused:?}");
        assert_eq!(refused.code, refusal_codes::AUTHZ_DENIED, "{label}");
        let resp = runtime.dispatch(&req, None);
        assert_eq!(resp.status, 403, "{label}: {}", resp.body);
        let parsed: Value = serde_json::from_str(&resp.body)?;
        assert_eq!(
            parsed.get("code"),
            Some(&json!(refusal_codes::AUTHZ_DENIED)),
            "{label}: {parsed}"
        );
    }
    let _joined = server_handle.join();
    Ok(())
}

#[cfg(not(feature = "http-server"))]
fn assert_bearer_http_auth_refuses_guest_tokens(
    runtime: &CellRuntime<NativeEngine>,
    scope: &CellScope,
    verifier: &TokenVerifier,
    guest_tokens: &[(String, String)],
) -> Result<(), Failure> {
    for (label, guest_jwt) in guest_tokens {
        let req = bearer_http_request(
            STAGING_ENV,
            "GET",
            "/v1/objects/treasury.Vault",
            Some(guest_jwt),
        );
        let presented = req
            .header("authorization")
            .and_then(|raw| raw.strip_prefix("Bearer "))
            .ok_or("missing Bearer header")?;
        let refused = verifier
            .principal(presented, scope, TOKEN_NOW)
            .err()
            .ok_or_else(|| format!("bearer verification must refuse {label}"))?;
        assert_eq!(refused.status, 403, "{label}: {refused:?}");
        assert_eq!(refused.code, refusal_codes::AUTHZ_DENIED, "{label}");
        let resp = runtime.dispatch(&req, None);
        assert_eq!(resp.status, 403, "{label}: {}", resp.body);
        let parsed: Value = serde_json::from_str(&resp.body)?;
        assert_eq!(
            parsed.get("code"),
            Some(&json!(refusal_codes::AUTHZ_DENIED)),
            "{label}: {parsed}"
        );
    }
    Ok(())
}

#[test]
fn class_6_retired_guest_claims_and_routes_fail_closed() -> Result<(), Failure> {
    let docs = treasury_documents(STAGING_ENV, true)?;
    let dir = tempfile::tempdir()?;
    let rows = vec![
        put_row(LEDGER, "l1", [("note", "ops".into())]),
        put_row(
            VAULT,
            "v1",
            [("label", "main".into()), ("balance", 500_i64.into())],
        ),
    ];
    let runtime = seed_cell(
        &dir.path().join("retired_guest.sqlite"),
        STAGING_ENV,
        &docs,
        &rows,
    )?;
    let (verifier, ed25519_signer, p256_signer) = build_verifier_and_keys()?;
    let scope = cell_scope(STAGING_ENV);
    let owner_jwt = signed_staging_owner_jwt(&ed25519_signer);
    let owner_principal = verifier
        .principal(&owner_jwt, &scope, TOKEN_NOW)
        .map_err(|err| err.message)?;
    let owner_actor = LocalActor::from_principal(&owner_principal);
    assert_eq!(
        dispatch_json(&runtime, Some(&owner_actor), "GET", "/v1/defs", "", None).0,
        200
    );

    let baseline_refusal = verifier
        .principal("not-a-jwt", &scope, TOKEN_NOW)
        .err()
        .ok_or("garbage token must fail")?;
    assert_eq!(baseline_refusal.status, 403);
    assert_eq!(baseline_refusal.code, refusal_codes::AUTHZ_DENIED);

    let head_before = head_commits(&runtime)?;
    let version_before = active_definitions_version(&runtime)?;
    let guest_tokens = retired_guest_claim_tokens(&ed25519_signer);

    check_oracle(&guest_tokens, |(label, bad_token)| {
        let refused = verifier
            .principal(bad_token, &scope, TOKEN_NOW)
            .err()
            .ok_or_else(|| format!("{label} must fail closed"))?;
        assert_eq!(refused, baseline_refusal, "{label}");
        Ok::<_, Failure>(())
    })?;

    #[cfg(feature = "http-server")]
    assert_bearer_http_auth_refuses_guest_tokens(
        &runtime,
        &scope,
        &owner_jwt,
        build_jwks_json(&ed25519_signer, &p256_signer)?,
        &guest_tokens,
    )?;
    #[cfg(not(feature = "http-server"))]
    {
        let _unused = &p256_signer;
        assert_bearer_http_auth_refuses_guest_tokens(&runtime, &scope, &verifier, &guest_tokens)?;
    }

    assert_live_endpoints_refuse_actor(&runtime, None, "authz.unverified", "unauthenticated");
    let forged_guest_actor = LocalActor::new("guest:external", vec!["guest".to_owned()]);
    assert_live_endpoints_refuse_actor(
        &runtime,
        Some(&forged_guest_actor),
        "action.permission_denied",
        "forged guest actor",
    );

    let dummy_body = json!({"grantId": "g-1"});
    check_oracle(RETIRED_GUEST_ROUTES, |(method, path)| {
        let body = if method == "POST" {
            Some(&dummy_body)
        } else {
            None
        };
        let (owner_status, owner_resp) =
            dispatch_json(&runtime, Some(&owner_actor), method, path, "", body);
        assert_eq!(
            owner_status, 404,
            "retired route {method} {path} must return 404: {owner_resp}"
        );
        assert_eq!(owner_resp.get("code"), Some(&json!("route.not_found")));
        let (anon_status, anon_resp) = dispatch_json(&runtime, None, method, path, "", body);
        assert_eq!(
            anon_status, 404,
            "retired route {method} {path} unauthenticated must return 404: {anon_resp}"
        );
        assert_eq!(anon_resp.get("code"), Some(&json!("route.not_found")));
        Ok::<_, Failure>(())
    })?;

    assert_eq!(head_commits(&runtime)?, head_before);
    assert_eq!(active_definitions_version(&runtime)?, version_before);
    Ok(())
}

fn padded_entity_artifact(name: &str, padding_bytes: usize, extends: Option<&str>) -> Value {
    let mut object_type = json!({
        "name": format!("treasury.{name}"),
        "properties": [{"id": "note", "type": {"kind": "text"}}]
    });
    if let Some(parent) = extends {
        set_json_field(&mut object_type, "extends", json!(parent));
    }
    json!({
        "irVersion": "0.1",
        "artifactId": format!("treasury.{name}.entity"),
        "kind": "entity",
        "namespace": "treasury",
        "name": name,
        "version": "1.0.0",
        "lifecycle": "draft",
        "scope": {"orgId": ORG, "environmentId": DEV_ENV},
        "dependencies": [],
        "provenance": {
            "source": "authoring_sdk",
            "sourcePath": "x".repeat(padding_bytes.max(1))
        },
        "payload": {
            "entityVersion": "2.0",
            "objectType": object_type
        }
    })
}

fn assert_oversized_refused(
    runtime: &CellRuntime<NativeEngine>,
    owner: &LocalActor,
    unauthorized: &[Option<&LocalActor>],
    expected_version: u64,
    label: &str,
    expected_code: &str,
    artifacts: &[Value],
) {
    let body = json!({"artifacts": artifacts, "expectedVersion": expected_version});
    for route in ["/v1/cell/definitions:plan", "/v1/cell/definitions:apply"] {
        for caller in unauthorized {
            let (status, resp) = dispatch_json(runtime, *caller, "POST", route, "", Some(&body));
            assert_eq!(
                status, 403,
                "unauthorized caller must fail before size check on {label} {route}: {resp}"
            );
        }
        let (status, resp) = dispatch_json(runtime, Some(owner), "POST", route, "", Some(&body));
        assert_eq!(
            status, 413,
            "{label} must fail 413 on {route}: {status} {resp}"
        );
        assert_eq!(
            resp.get("code"),
            Some(&json!(expected_code)),
            "{label} on {route}: {resp}"
        );
    }
}

fn assert_oversized_smuggling_and_first_start_refused(
    runtime: &CellRuntime<NativeEngine>,
    dir: &Path,
    owner: &LocalActor,
    version_before: u64,
    mut initial_docs: Vec<Value>,
) -> Result<(), Failure> {
    let mut sub_cap_top = padded_entity_artifact("SmuggledSubCapTop", 1_000_000, None);
    set_json_field(&mut sub_cap_top, "bypassLimit", json!(true));
    let mut sub_cap_prov = padded_entity_artifact("SmuggledSubCapProv", 1_000_000, None);
    if let Some(prov) = sub_cap_prov
        .get_mut("provenance")
        .and_then(Value::as_object_mut)
    {
        prov.insert("approved".to_owned(), json!(true));
    }
    let mut over_cap_top = padded_entity_artifact("SmuggledOverCapTop", 5_000_000, None);
    set_json_field(&mut over_cap_top, "bypassLimit", json!(true));
    for (label, candidate) in [
        ("sub-cap top-level smuggling", sub_cap_top),
        ("sub-cap provenance smuggling", sub_cap_prov),
        ("over-cap top-level smuggling", over_cap_top),
    ] {
        let body = json!({"artifacts": [candidate], "expectedVersion": version_before});
        for route in ["/v1/cell/definitions:plan", "/v1/cell/definitions:apply"] {
            let (status, resp) =
                dispatch_json(runtime, Some(owner), "POST", route, "", Some(&body));
            assert_eq!(status, 400, "{label} must fail 400 on {route}: {resp}");
            assert_eq!(
                resp.get("code"),
                Some(&json!(refusal_codes::INVALID_REQUEST)),
                "{label} code on {route}: {resp}"
            );
            let diag_msg = resp
                .pointer("/diagnostics/0/message")
                .and_then(Value::as_str)
                .unwrap_or_default();
            assert!(
                diag_msg.contains("unknown field"),
                "{label} diagnostic must cite unknown field on {route}: {resp}"
            );
        }
    }

    let first_start_path = dir.join("oversized_first_start.sqlite");
    initial_docs.push(padded_entity_artifact(
        "FirstStartTooLarge",
        10_500_000,
        None,
    ));
    let first_start_err = open_runtime(&first_start_path, DEV_ENV, &initial_docs)
        .err()
        .ok_or("oversized initial pack must fail closed")?;
    assert!(
        first_start_err
            .to_string()
            .contains(def_codes::SET_TOO_LARGE),
        "unexpected initial pack refusal: {first_start_err}"
    );
    let fresh_engine = NativeEngine::open(&first_start_path, StoreOptions::default())?;
    assert!(HostStore::read_active_definitions(&fresh_engine)?.is_none());
    Ok(())
}

fn assert_small_definition_update_succeeds(
    runtime: &CellRuntime<NativeEngine>,
    owner: &LocalActor,
    version_before: u64,
    head_before: u64,
) -> Result<(), Failure> {
    let small_valid = json!({
        "artifacts": [padded_entity_artifact("SeededLarge", 16, None)],
        "expectedVersion": version_before
    });
    let (plan_status, plan_resp) = dispatch_json(
        runtime,
        Some(owner),
        "POST",
        "/v1/cell/definitions:plan",
        "",
        Some(&small_valid),
    );
    assert_eq!(plan_status, 200, "small valid plan failed: {plan_resp}");
    let (apply_status, apply_resp) = dispatch_json(
        runtime,
        Some(owner),
        "POST",
        "/v1/cell/definitions:apply",
        "",
        Some(&small_valid),
    );
    assert_eq!(apply_status, 200, "small valid apply failed: {apply_resp}");
    assert_eq!(
        apply_resp.get("definitionsVersion"),
        Some(&json!(version_before.saturating_add(1)))
    );
    assert!(head_commits(runtime)? > head_before);
    Ok(())
}

fn active_definitions_version(runtime: &CellRuntime<NativeEngine>) -> Result<u64, Failure> {
    Ok(runtime
        .host()
        .active_definitions()
        .map_err(|err| err.message)?
        .ok_or("missing active definitions")?
        .version)
}

fn seed_baseline_large_entity(
    runtime: &CellRuntime<NativeEngine>,
    owner: &LocalActor,
) -> Result<(u64, u64), Failure> {
    let initial_version = active_definitions_version(runtime)?;
    let seed_large = json!({
        "artifacts": [padded_entity_artifact("SeededLarge", 6_000_000, None)],
        "expectedVersion": initial_version
    });
    let (seed_status, seed_resp) = dispatch_json(
        runtime,
        Some(owner),
        "POST",
        "/v1/cell/definitions:apply",
        "",
        Some(&seed_large),
    );
    assert_eq!(
        seed_status, 200,
        "6 MiB baseline install failed: {seed_resp}"
    );
    Ok((head_commits(runtime)?, active_definitions_version(runtime)?))
}

#[test]
fn class_7_installed_definitions_set_limit_and_smuggling_fail_closed() -> Result<(), Failure> {
    let docs = treasury_documents(DEV_ENV, false)?;
    let dir = tempfile::tempdir()?;
    let rows = vec![
        put_row(LEDGER, "l1", [("note", "ops".into())]),
        put_row(
            VAULT,
            "v1",
            [("label", "main".into()), ("balance", 500_i64.into())],
        ),
    ];
    let runtime = seed_cell(&dir.path().join("set_limit.sqlite"), DEV_ENV, &docs, &rows)?;
    let owner = LocalActor::owner("user:owner").attested();
    let member = LocalActor::new("user:member", vec!["member".to_owned()]).attested();
    let operator = LocalActor::new("user:operator", vec!["operator".to_owned()]).attested();
    let unauthorized = [None, Some(&member), Some(&operator)];

    let (head_before, version_before) = seed_baseline_large_entity(&runtime, &owner)?;

    let single_over_body = vec![padded_entity_artifact("BodyOver8MiB", 8_500_000, None)];
    let cumulative_over_set = vec![padded_entity_artifact("SecondChunk5MiB", 5_000_000, None)];
    let split_over_set = vec![
        padded_entity_artifact("SplitPartA", 2_500_000, None),
        padded_entity_artifact("SplitPartB", 2_500_000, None),
    ];
    let broken_over_set = vec![padded_entity_artifact(
        "BrokenOverSet",
        5_000_000,
        Some("treasury.NonExistentParent"),
    )];

    check_oracle(
        [
            (
                "single body over 8 MiB request bound",
                "request.too_large",
                single_over_body.as_slice(),
            ),
            (
                "cumulative installed set over 10 MiB",
                def_codes::SET_TOO_LARGE,
                cumulative_over_set.as_slice(),
            ),
            (
                "split artifacts pushing installed set over 10 MiB",
                def_codes::SET_TOO_LARGE,
                split_over_set.as_slice(),
            ),
            (
                "oversized broken extends refused by size before checker",
                def_codes::SET_TOO_LARGE,
                broken_over_set.as_slice(),
            ),
        ],
        |(label, expected_code, artifacts)| {
            assert_oversized_refused(
                &runtime,
                &owner,
                &unauthorized,
                version_before,
                label,
                expected_code,
                artifacts,
            );
            Ok::<_, Failure>(())
        },
    )?;

    assert_oversized_smuggling_and_first_start_refused(
        &runtime,
        dir.path(),
        &owner,
        version_before,
        docs,
    )?;

    assert_eq!(head_commits(&runtime)?, head_before);
    assert_eq!(active_definitions_version(&runtime)?, version_before);
    assert_small_definition_update_succeeds(&runtime, &owner, version_before, head_before)
}

fn multi_marking_treasury_documents() -> Result<Vec<Value>, Failure> {
    let mut docs = treasury_documents(DEV_ENV, true)?;
    let markings_doc = docs.first_mut().ok_or("missing markings artifact")?;
    let markings = markings_doc
        .pointer_mut("/payload/markings")
        .and_then(Value::as_array_mut)
        .ok_or("missing markings array")?;
    let mut audit_marking = markings.first().cloned().ok_or("missing first marking")?;
    set_json_field(&mut audit_marking, "id", json!("treasury.audit"));
    set_json_field(&mut audit_marking, "label", json!("Audit"));
    markings.push(audit_marking);

    let both = json!(["treasury.balance", "treasury.audit"]);
    let vault_doc = docs.get_mut(2).ok_or("missing vault artifact")?;
    for ptr in [
        "/payload/objectType/properties/1",
        "/payload/extensions/norn.v2~11.0.0/object/properties/balance",
    ] {
        let slot = vault_doc
            .pointer_mut(ptr)
            .and_then(Value::as_object_mut)
            .ok_or("missing balance property")?;
        slot.insert("markings".to_owned(), both.clone());
    }

    let action_doc = docs.get_mut(3).ok_or("missing action artifact")?;
    let action_ext = action_doc
        .pointer_mut("/payload/extensions/norn.v2~11.0.0/action")
        .and_then(Value::as_object_mut)
        .ok_or("missing action ext")?;
    action_ext.insert("confidentialOutcome".to_owned(), both.clone());

    let policy_doc = docs.get_mut(4).ok_or("missing policy artifact")?;
    let rules = policy_doc
        .pointer_mut("/payload/rules")
        .and_then(Value::as_array_mut)
        .ok_or("missing policy rules")?;
    for rule in rules.iter_mut() {
        if let Some(any_of) = rule.pointer_mut("/allOf/0/role/anyOf")
            && *any_of == json!(["operator", "auditor"])
        {
            *any_of = json!(["operator", "auditor", "controller"]);
        }
    }
    rules.push(json!({
        "ruleId": "reveal_controller",
        "actions": ["norn.reveal"],
        "resourceType": "norn.Marking",
        "scope": {"dimensions": ["org", "environment"]},
        "allOf": [
            {"role": {"anyOf": ["controller"]}},
            {"marking": {"anyOf": ["treasury.balance", "treasury.audit"]}}
        ]
    }));
    let access = policy_doc
        .pointer_mut("/payload/extensions/norn.v2~11.0.0/access")
        .and_then(Value::as_object_mut)
        .ok_or("missing v2 access")?;
    access.insert(
        "roles".to_owned(),
        json!(["operator", "auditor", "controller"]),
    );
    if let Some(reveal_map) = access.get_mut("reveal").and_then(Value::as_object_mut) {
        reveal_map.insert("controller".to_owned(), both);
    }
    Ok(docs)
}

fn ledger_reveals(path: &Path) -> Result<Vec<MarkingReveal>, Failure> {
    let store = open_store(path)?;
    let entries = store.read().ledger_page(0, 10_000)?;
    Ok(entries
        .iter()
        .filter_map(|entry| MarkingReveal::from_ledger_event(&entry.event))
        .collect())
}

fn assert_sealed_admitted_world_contract(
    runtime: &CellRuntime<NativeEngine>,
    docs: &[Value],
) -> Result<(), Failure> {
    assert!(ConfidentialOutcome::try_new(Vec::new()).is_err());
    assert!(ConfidentialOutcome::try_new(vec![MarkingId("   ".to_owned())]).is_err());

    let decoded: Vec<ArtifactEnvelope> = serde_json::from_value(json!(docs))?;
    let sources = ReceiptSources::from_decoded(decoded, Vec::new(), BTreeMap::new())
        .map_err(|err| format!("receipt sources: {err:?}"))?;
    let registry = BTreeSet::new();
    let context = EntityArtifactSetContext {
        registry: &registry,
        base: &[],
        tenant: None,
    };
    let limits = ResourceLimitProfile::norn_limits_v1();
    let world_full = admit_world(
        &sources,
        &context,
        &limits,
        None,
        EffectiveMarkingMode::Full,
    )
    .map_err(|err| format!("admit full world: {err:?}"))?;
    let world_saved = admit_world(
        &sources,
        &context,
        &limits,
        None,
        EffectiveMarkingMode::AsSaved,
    )
    .map_err(|err| format!("admit saved world: {err:?}"))?;
    assert_ne!(world_full.key(), world_saved.key());
    let action = world_full
        .action("treasury.disburse")
        .ok_or("missing admitted treasury.disburse")?;
    let outcome = action
        .confidential_outcome()
        .ok_or("missing typed confidential outcome")?;
    assert_eq!(
        outcome.markings(),
        &[
            MarkingId("treasury.balance".to_owned()),
            MarkingId("treasury.audit".to_owned())
        ]
    );

    let owner = LocalActor::owner("user:owner").attested();
    let head_before = head_commits(runtime)?;
    let expected_version = active_definitions_version(runtime)?;
    let base_action = docs.get(3).cloned().ok_or("missing action artifact")?;
    for bad_outcome in [
        json!([]),
        json!([""]),
        json!(123),
        json!(["treasury.nonexistent"]),
    ] {
        let mut malformed = base_action.clone();
        if let Some(ext) = malformed
            .pointer_mut("/payload/extensions/norn.v2~11.0.0/action")
            .and_then(Value::as_object_mut)
        {
            ext.insert("confidentialOutcome".to_owned(), bad_outcome.clone());
        }
        let body = json!({"artifacts": [malformed], "expectedVersion": expected_version});
        for route in ["/v1/cell/definitions:plan", "/v1/cell/definitions:apply"] {
            let (status, resp) =
                dispatch_json(runtime, Some(&owner), "POST", route, "", Some(&body));
            assert!(
                status == 400 || status == 422,
                "malformed confidentialOutcome {bad_outcome} must fail on {route}: {status} {resp}"
            );
        }
    }
    assert_eq!(head_commits(runtime)?, head_before);
    Ok(())
}

fn confidential_readback_probes() -> [(&'static str, &'static str, &'static str); 6] {
    [
        ("GET", "/v1/objects/treasury.Vault", ""),
        ("GET", "/v1/objects/treasury.Vault/v1", ""),
        ("GET", "/v1/objects/treasury.Vault/v1/lineage", ""),
        ("GET", "/v1/activity", ""),
        ("GET", "/v1/activity", "&objectType=treasury.Vault&id=v1"),
        ("POST", "/v2/actions/treasury.disburse/snapshot", ""),
    ]
}

fn assert_confidential_open_and_preflight_denied(
    allow_world: &CellRuntime<NativeEngine>,
    refuse_world: &CellRuntime<NativeEngine>,
    caller: &LocalActor,
    key_prefix: &str,
) {
    let open_attempt = json!({
        "ids": {"ledger": "l1", "vault": "v1"},
        "input": {"amount": 100},
        "idempotencyKey": format!("{key_prefix}-open-denied"),
        "outcome": {"open": "probe secret"}
    });
    let (allow_status, allow_body) = dispatch_json(
        allow_world,
        Some(caller),
        "POST",
        "/v2/actions/treasury.disburse",
        "",
        Some(&open_attempt),
    );
    let (refuse_status, refuse_body) = dispatch_json(
        refuse_world,
        Some(caller),
        "POST",
        "/v2/actions/treasury.disburse",
        "",
        Some(&open_attempt),
    );
    assert_eq!(
        (allow_status, refuse_status),
        (403, 403),
        "{} open attempt",
        caller.user_id
    );
    assert_eq!(
        allow_body.pointer("/refusal/code"),
        Some(&json!("action.outcome_withheld"))
    );
    assert_eq!(normalize_opaque(allow_body), normalize_opaque(refuse_body));

    let preflight_body = json!({
        "ids": {"ledger": "l1", "vault": "v1"},
        "input": {"amount": 100},
        "idempotencyKey": format!("{key_prefix}-preflight")
    });
    let pre_allow = dispatch_json(
        allow_world,
        Some(caller),
        "POST",
        "/v2/actions/treasury.disburse/preflight",
        "",
        Some(&preflight_body),
    );
    let pre_refuse = dispatch_json(
        refuse_world,
        Some(caller),
        "POST",
        "/v2/actions/treasury.disburse/preflight",
        "",
        Some(&preflight_body),
    );
    assert_eq!(pre_allow, (200, json!({"ok": true})));
    assert_eq!(pre_allow, pre_refuse);

    let preflight_with_choice = json!({
        "ids": {"ledger": "l1", "vault": "v1"},
        "input": {"amount": 100},
        "idempotencyKey": format!("{key_prefix}-preflight-bad"),
        "outcome": "closed"
    });
    assert_eq!(
        dispatch_json(
            allow_world,
            Some(caller),
            "POST",
            "/v2/actions/treasury.disburse/preflight",
            "",
            Some(&preflight_with_choice)
        )
        .0,
        400
    );
}

fn assert_confidential_closed_readback_indistinguishable(
    allow_world: &CellRuntime<NativeEngine>,
    refuse_world: &CellRuntime<NativeEngine>,
    caller: &LocalActor,
    key_prefix: &str,
) {
    let closed_body = json!({
        "ids": {"ledger": "l1", "vault": "v1"},
        "input": {"amount": 100},
        "idempotencyKey": format!("{key_prefix}-closed"),
        "outcome": "closed"
    });
    let (closed_allow_st, closed_allow_resp) = dispatch_json(
        allow_world,
        Some(caller),
        "POST",
        "/v2/actions/treasury.disburse",
        "",
        Some(&closed_body),
    );
    let (closed_refuse_st, closed_refuse_resp) = dispatch_json(
        refuse_world,
        Some(caller),
        "POST",
        "/v2/actions/treasury.disburse",
        "",
        Some(&closed_body),
    );
    assert_eq!((closed_allow_st, closed_refuse_st), (200, 200));
    assert_eq!(closed_allow_resp.get("ok"), Some(&json!(true)));
    assert_eq!(closed_allow_resp.get("output"), Some(&Value::Null));
    assert_eq!(closed_refuse_resp.get("output"), Some(&Value::Null));
    assert_eq!(
        normalize_opaque(closed_allow_resp),
        normalize_opaque(closed_refuse_resp)
    );

    let snapshot_body = json!({
        "ids": {"ledger": "l1", "vault": "v1"},
        "input": {"amount": 100},
        "idempotencyKey": format!("{key_prefix}-closed")
    });
    for (method, path, query) in confidential_readback_probes() {
        let req_body = if method == "POST" {
            Some(&snapshot_body)
        } else {
            None
        };
        let (read_allow_st, read_allow_resp) =
            dispatch_json(allow_world, Some(caller), method, path, query, req_body);
        let (read_refuse_st, read_refuse_resp) =
            dispatch_json(refuse_world, Some(caller), method, path, query, req_body);
        assert_eq!(
            read_allow_st, read_refuse_st,
            "{} {method} {path}{query}",
            caller.user_id
        );
        assert_eq!(
            normalize_opaque(read_allow_resp),
            normalize_opaque(read_refuse_resp),
            "{} {method} {path}{query}",
            caller.user_id
        );
    }
}

fn assert_controller_requires_outcome_choice(
    allow_world: &CellRuntime<NativeEngine>,
    refuse_world: &CellRuntime<NativeEngine>,
    controller: &LocalActor,
) -> Result<(), Failure> {
    let head_before_unsaid = head_commits(allow_world)?;
    let unsaid_body = json!({
        "ids": {"ledger": "l1", "vault": "v1"},
        "input": {"amount": 100},
        "idempotencyKey": "ctrl-unsaid"
    });
    let (unsaid_status, unsaid_resp) = dispatch_json(
        allow_world,
        Some(controller),
        "POST",
        "/v2/actions/treasury.disburse",
        "",
        Some(&unsaid_body),
    );
    assert_eq!(unsaid_status, 400);
    assert_eq!(
        unsaid_resp.pointer("/refusal/code"),
        Some(&json!("action.outcome_choice_required"))
    );
    assert_eq!(head_commits(allow_world)?, head_before_unsaid);

    let ctrl_closed = json!({
        "ids": {"ledger": "l1", "vault": "v1"},
        "input": {"amount": 100},
        "idempotencyKey": "ctrl-open-check",
        "outcome": "closed"
    });
    let (closed_allow_st, closed_allow_resp) = dispatch_json(
        allow_world,
        Some(controller),
        "POST",
        "/v2/actions/treasury.disburse",
        "",
        Some(&ctrl_closed),
    );
    let (closed_refuse_st, closed_refuse_resp) = dispatch_json(
        refuse_world,
        Some(controller),
        "POST",
        "/v2/actions/treasury.disburse",
        "",
        Some(&ctrl_closed),
    );
    assert_eq!((closed_allow_st, closed_refuse_st), (200, 200));
    assert_eq!(closed_allow_resp.get("ok"), Some(&json!(true)));
    assert_eq!(closed_allow_resp.get("output"), Some(&Value::Null));
    assert_eq!(closed_refuse_resp.get("output"), Some(&Value::Null));
    assert_eq!(
        normalize_opaque(closed_allow_resp),
        normalize_opaque(closed_refuse_resp)
    );
    Ok(())
}

fn assert_controller_opens_and_records_reveal(
    allow_world: &CellRuntime<NativeEngine>,
    refuse_world: &CellRuntime<NativeEngine>,
    allow_path: &Path,
    refuse_path: &Path,
    controller: &LocalActor,
    partial_auditor: &LocalActor,
) -> Result<(), Failure> {
    let ctrl_open = json!({
        "ids": {"ledger": "l1", "vault": "v1"},
        "input": {"amount": 100},
        "idempotencyKey": "ctrl-open-check",
        "outcome": {"open": "controller audit"}
    });
    let (steal_status, steal_resp) = dispatch_json(
        allow_world,
        Some(partial_auditor),
        "POST",
        "/v2/actions/treasury.disburse",
        "",
        Some(&ctrl_open),
    );
    assert_eq!(steal_status, 403);
    assert_eq!(
        steal_resp.pointer("/refusal/code"),
        Some(&json!("action.outcome_withheld"))
    );

    let (open_allow_st, open_allow_resp) = dispatch_json(
        allow_world,
        Some(controller),
        "POST",
        "/v2/actions/treasury.disburse",
        "",
        Some(&ctrl_open),
    );
    let (open_refuse_st, open_refuse_resp) = dispatch_json(
        refuse_world,
        Some(controller),
        "POST",
        "/v2/actions/treasury.disburse",
        "",
        Some(&ctrl_open),
    );
    assert_eq!(
        open_allow_st, 200,
        "allow world open failed: {open_allow_resp}"
    );
    assert_eq!(open_allow_resp.get("ok"), Some(&json!(true)));
    let opened_output = open_allow_resp
        .get("output")
        .ok_or("missing opened outcome output")?;
    assert!(
        opened_output.is_object(),
        "opened outcome must disclose object output rather than opaque null: {open_allow_resp}"
    );
    assert!(
        open_allow_resp
            .get("receiptHash")
            .and_then(Value::as_str)
            .is_some_and(|hash| hash.starts_with("sha256:") && hash.len() > "sha256:".len()),
        "opened outcome must carry disclosed sha256 receiptHash: {open_allow_resp}"
    );
    assert_eq!(
        open_refuse_st, 422,
        "refuse world open must refuse: {open_refuse_resp}"
    );
    assert_eq!(
        open_refuse_resp.pointer("/refusal/code"),
        Some(&json!("treasury.insufficient_funds")),
        "refuse world open must disclose precondition code: {open_refuse_resp}"
    );
    let allow_reveals = ledger_reveals(allow_path)?;
    let refuse_reveals = ledger_reveals(refuse_path)?;
    assert_eq!((allow_reveals.len(), refuse_reveals.len()), (1, 1));
    let first_reveal = allow_reveals.first().ok_or("missing reveal entry")?;
    assert_eq!(first_reveal.actor, "user:controller");
    assert_eq!(
        first_reveal.markings,
        vec!["treasury.audit".to_owned(), "treasury.balance".to_owned()]
    );
    Ok(())
}

#[test]
fn class_8_sealed_admitted_world_and_confidential_outcome_non_interference() -> Result<(), Failure>
{
    let docs = multi_marking_treasury_documents()?;
    let dir = tempfile::tempdir()?;
    let allow_path = dir.path().join("conf_allow.sqlite");
    let refuse_path = dir.path().join("conf_refuse.sqlite");
    let rows_for = |balance: i64| {
        vec![
            put_row(LEDGER, "l1", [("note", "ops".into())]),
            put_row(
                VAULT,
                "v1",
                [("label", "main".into()), ("balance", balance.into())],
            ),
        ]
    };
    let allow_world = seed_cell(&allow_path, DEV_ENV, &docs, &rows_for(500))?;
    let refuse_world = seed_cell(&refuse_path, DEV_ENV, &docs, &rows_for(20))?;

    assert_sealed_admitted_world_contract(&allow_world, &docs)?;

    let operator = LocalActor::new("user:operator", vec!["operator".to_owned()]);
    let partial_auditor = LocalActor::new("user:auditor", vec!["auditor".to_owned()]);
    let controller = LocalActor::new("user:controller", vec!["controller".to_owned()]);

    check_oracle(
        [(&operator, "op"), (&partial_auditor, "aud")],
        |(caller, prefix)| {
            assert_confidential_open_and_preflight_denied(
                &allow_world,
                &refuse_world,
                caller,
                prefix,
            );
            assert_confidential_closed_readback_indistinguishable(
                &allow_world,
                &refuse_world,
                caller,
                prefix,
            );
            Ok::<_, Failure>(())
        },
    )?;

    let no_reveals: &[MarkingReveal] = &[];
    assert_eq!(ledger_reveals(&allow_path)?.as_slice(), no_reveals);
    assert_eq!(ledger_reveals(&refuse_path)?.as_slice(), no_reveals);
    assert_controller_requires_outcome_choice(&allow_world, &refuse_world, &controller)?;
    assert_controller_opens_and_records_reveal(
        &allow_world,
        &refuse_world,
        &allow_path,
        &refuse_path,
        &controller,
        &partial_auditor,
    )
}

fn counting_pagination_documents() -> Result<Vec<Value>, Failure> {
    let mut docs = treasury_documents(DEV_ENV, false)?;
    let mut chest = docs.get(2).cloned().ok_or("missing vault artifact")?;
    set_json_field(&mut chest, "artifactId", json!("treasury.Chest.entity"));
    set_json_field(&mut chest, "name", json!("Chest"));
    for ptr in [
        "/payload/objectType",
        "/payload/extensions/norn.v2~11.0.0/object",
    ] {
        let obj = chest
            .pointer_mut(ptr)
            .and_then(Value::as_object_mut)
            .ok_or("missing chest object")?;
        obj.remove("implements");
        obj.insert("name".to_owned(), json!("treasury.Chest"));
        obj.insert("extends".to_owned(), json!(VAULT));
        obj.insert(
            "properties".to_owned(),
            if ptr.ends_with("objectType") {
                json!([])
            } else {
                json!({})
            },
        );
        obj.insert("markings".to_owned(), json!(["treasury.balance"]));
    }
    docs.push(chest);
    let policy_doc = docs.get_mut(4).ok_or("missing policy artifact")?;
    let rules = policy_doc
        .pointer_mut("/payload/rules")
        .and_then(Value::as_array_mut)
        .ok_or("missing policy rules")?;
    rules.push(json!({
        "ruleId": "read_Chest",
        "actions": ["norn.read"],
        "resourceType": "treasury.Chest",
        "scope": {"dimensions": ["org", "environment"]},
        "allOf": [{"role": {"anyOf": ["operator", "auditor"]}}]
    }));
    Ok(docs)
}

fn assert_first_page_non_interference(
    plain_world: &CellRuntime<NativeEngine>,
    mixed_world: &CellRuntime<NativeEngine>,
    caller: &LocalActor,
    path: &str,
    expected_visible: usize,
    limit: usize,
) {
    let first_query = format!("&limit={limit}");
    let (plain_st, plain_raw) =
        dispatch_json(plain_world, Some(caller), "GET", path, &first_query, None);
    let (mixed_st, mixed_raw) =
        dispatch_json(mixed_world, Some(caller), "GET", path, &first_query, None);
    assert_eq!((plain_st, mixed_st), (200, 200), "{path}{first_query}");
    assert_eq!(plain_raw, mixed_raw, "{path}{first_query}");
    let plain_next = plain_raw
        .get("next")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let mixed_next = mixed_raw
        .get("next")
        .and_then(Value::as_str)
        .map(str::to_owned);
    assert_eq!(plain_next, mixed_next, "{path}{first_query} next cursor");
    assert_eq!(
        plain_raw.get("total"),
        Some(&json!({"count": expected_visible, "approximate": false}))
    );
    assert_eq!(plain_raw.get("quarantineCount"), Some(&json!(0)));
    assert_eq!(plain_next.is_some(), expected_visible > limit);

    if let (Some(plain_cursor), Some(mixed_cursor)) = (plain_next, mixed_next) {
        let plain_q = format!("&limit={limit}&after={}", percent_encode(&plain_cursor));
        let mixed_q = format!("&limit={limit}&after={}", percent_encode(&mixed_cursor));
        let (next_plain_st, next_plain_raw) =
            dispatch_json(plain_world, Some(caller), "GET", path, &plain_q, None);
        let (next_mixed_st, next_mixed_raw) =
            dispatch_json(mixed_world, Some(caller), "GET", path, &mixed_q, None);
        assert_eq!((next_plain_st, next_mixed_st), (200, 200));
        assert_eq!(next_plain_raw, next_mixed_raw, "{path} page 2");
    }

    let pending_query = format!("&limit={limit}&totalPending=true");
    let (pend_plain_st, pend_plain_raw) =
        dispatch_json(plain_world, Some(caller), "GET", path, &pending_query, None);
    let (pend_mixed_st, pend_mixed_raw) =
        dispatch_json(mixed_world, Some(caller), "GET", path, &pending_query, None);
    assert_eq!((pend_plain_st, pend_mixed_st), (200, 200));
    assert_eq!(pend_plain_raw, pend_mixed_raw, "{path}{pending_query}");
    assert_eq!(
        pend_plain_raw.get("next"),
        pend_mixed_raw.get("next"),
        "{path}{pending_query} next cursor"
    );
}

fn check_row_scoped_first_page(dir: &Path) -> Result<(), Failure> {
    let scoped_docs = row_scoped_documents();
    let mut visible_rows = Vec::new();
    let mut mixed_rows = Vec::new();
    for idx in 0..6_usize {
        let row = put_row(
            RECORD,
            &format!("alpha-{idx:03}"),
            [
                ("title", format!("open-{idx}").into()),
                ("department", "alpha".into()),
                ("rank", i64::try_from(idx)?.into()),
            ],
        );
        visible_rows.push(row.clone());
        mixed_rows.push(row);
    }
    for idx in 0..270_usize {
        mixed_rows.push(put_row(
            RECORD,
            &format!("hidden-{idx:03}"),
            [
                ("title", format!("secret-{idx}").into()),
                ("department", "restricted".into()),
                ("rank", i64::try_from(idx)?.into()),
            ],
        ));
    }
    let plain_scoped = seed_cell(
        &dir.join("page_scoped_plain.sqlite"),
        DEV_ENV,
        &scoped_docs,
        &visible_rows,
    )?;
    let mixed_scoped = seed_cell(
        &dir.join("page_scoped_mixed.sqlite"),
        DEV_ENV,
        &scoped_docs,
        &mixed_rows,
    )?;
    let alpha_user = scoped_actor("user:alpha_reader", "alpha");
    assert_first_page_non_interference(
        &plain_scoped,
        &mixed_scoped,
        &alpha_user,
        "/v1/objects/records.Record",
        6,
        2,
    );
    assert_first_page_non_interference(
        &plain_scoped,
        &mixed_scoped,
        &alpha_user,
        "/v1/objects/records.Record",
        6,
        10,
    );
    Ok(())
}

fn check_counting_first_page(dir: &Path) -> Result<(), Failure> {
    let counting_docs = counting_pagination_documents()?;
    let mut vaults_only = Vec::new();
    let mut vaults_and_chests = Vec::new();
    for idx in 0..8_usize {
        let row = put_row(
            VAULT,
            &format!("v-open-{idx:03}"),
            [
                ("label", format!("open-{idx}").into()),
                ("balance", 10_i64.into()),
            ],
        );
        vaults_only.push(row.clone());
        vaults_and_chests.push(row);
    }
    for idx in 0..270_usize {
        vaults_and_chests.push(put_row(
            "treasury.Chest",
            &format!("v-chest-{idx:03}"),
            [
                ("label", format!("chest-{idx}").into()),
                ("balance", 99_i64.into()),
            ],
        ));
    }
    let plain_count = seed_cell(
        &dir.join("page_count_plain.sqlite"),
        DEV_ENV,
        &counting_docs,
        &vaults_only,
    )?;
    let mixed_count = seed_cell(
        &dir.join("page_count_mixed.sqlite"),
        DEV_ENV,
        &counting_docs,
        &vaults_and_chests,
    )?;
    let operator = LocalActor::new("user:operator", vec!["operator".to_owned()]);
    assert_first_page_non_interference(
        &plain_count,
        &mixed_count,
        &operator,
        "/v1/objects/treasury.Vault",
        8,
        3,
    );
    for runtime in [&plain_count, &mixed_count] {
        let finished = (0..10_000).any(|_| {
            matches!(
                runtime.prove_next_records(Duration::ZERO, 0),
                Ok(ProofStep::Counted)
            )
        });
        assert!(finished, "background record count did not converge");
    }
    assert_first_page_non_interference(
        &plain_count,
        &mixed_count,
        &operator,
        "/v1/objects/treasury.Vault",
        8,
        3,
    );
    Ok(())
}

fn open_vault_writes() -> Value {
    let text_ty = json!({"kind": "text", "maxBytes": 32});
    let int_ty = json!({"kind": "int", "lo": 0, "hi": 1000});
    let label_write = json!({
        "binding": "vault",
        "objectType": VAULT,
        "property": "label",
        "rule": {
            "ruleId": "treasury.open_vault.write.vault.label",
            "ruleVersion": "3",
            "params": {"label": text_ty},
            "output": text_ty,
            "slice": [],
            "program": {
                "params": [{"name": "label", "ty": text_ty}],
                "body": {
                    "lets": [{"id": 0, "ty": text_ty, "op": {"kind": "param", "param": 0}}],
                    "result": 0
                }
            }
        }
    });
    let balance_write = json!({
        "binding": "vault",
        "objectType": VAULT,
        "property": "balance",
        "rule": {
            "ruleId": "treasury.open_vault.write.vault.balance",
            "ruleVersion": "3",
            "params": {},
            "output": int_ty,
            "slice": [],
            "program": {
                "params": [],
                "body": {
                    "lets": [{"id": 0, "ty": int_ty, "op": {"kind": "const", "value": {"kind": "int", "value": 100}}}],
                    "result": 0
                }
            }
        }
    });
    json!([label_write, balance_write])
}

fn open_vault_action_artifact() -> Value {
    let input_schema = json!({
        "type": "object",
        "properties": {
            "ids": {
                "type": "object",
                "properties": {"vault": {"type": "string"}},
                "required": ["vault"],
                "additionalProperties": false
            },
            "input": {
                "type": "object",
                "properties": {"label": {"type": "string"}},
                "required": ["label"],
                "additionalProperties": false
            }
        },
        "required": ["ids", "input"],
        "additionalProperties": false
    });
    let v2_action = json!({
        "contract": {
            "actionId": "treasury.open_vault",
            "actionVersion": "2",
            "bindings": [{"name": "vault", "objectType": VAULT, "mode": "produce"}]
        },
        "inputSchema": {"label": {"kind": "text", "maxBytes": 32}},
        "slice": [],
        "writes": open_vault_writes(),
        "preconditions": [],
        "refusals": [],
        "access": "treasury.policy",
        "scope": ["org", "environment"]
    });
    json!({
        "irVersion": "0.1",
        "artifactId": "treasury.open_vault.action",
        "kind": "action",
        "namespace": "treasury",
        "name": "open_vault",
        "version": "1.0.0",
        "lifecycle": "draft",
        "scope": {"orgId": ORG, "environmentId": DEV_ENV},
        "dependencies": [],
        "provenance": {"source": "authoring_sdk"},
        "payload": {
            "actionId": "treasury.open_vault",
            "scopeRequired": ["orgId", "environmentId"],
            "idempotent": false,
            "ledgered": true,
            "writes": [{"entityKind": VAULT, "change": "created"}],
            "inputSchema": input_schema,
            "outputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
            "access": {"artifactId": "treasury.policy.policy", "version": "1.0.0"},
            "extensions": {"norn.v2/1.0.0": {"action": v2_action, "refusals": []}}
        }
    })
}

fn key_normalization_documents() -> Result<Vec<Value>, Failure> {
    let mut docs = treasury_documents(DEV_ENV, true)?;
    docs.push(open_vault_action_artifact());
    let policy_doc = docs.get_mut(4).ok_or("missing policy artifact")?;
    let rules = policy_doc
        .pointer_mut("/payload/rules")
        .and_then(Value::as_array_mut)
        .ok_or("missing policy rules")?;
    rules.push(json!({
        "ruleId": "open_vault_rule",
        "actions": ["treasury.open_vault"],
        "resourceType": VAULT,
        "scope": {"dimensions": ["org", "environment"]},
        "allOf": [{"role": {"anyOf": ["operator", "auditor"]}}]
    }));
    Ok(docs)
}

fn check_record_id_normalization(
    runtime: &CellRuntime<NativeEngine>,
    auditor: &LocalActor,
    canonical_id: &str,
    decomposed_id: &str,
) -> Result<u64, Failure> {
    let create_canonical = json!({
        "ids": {"vault": canonical_id},
        "input": {"label": "canonical"},
        "idempotencyKey": format!("open-{canonical_id}")
    });
    let (ok_status, ok_resp) = dispatch_json(
        runtime,
        Some(auditor),
        "POST",
        "/v2/actions/treasury.open_vault",
        "",
        Some(&create_canonical),
    );
    assert_eq!(
        ok_status, 200,
        "NFC create failed for {canonical_id}: {ok_resp}"
    );
    let head_after_create = head_commits(runtime)?;

    let create_decomposed = json!({
        "ids": {"vault": decomposed_id},
        "input": {"label": "confusable"},
        "idempotencyKey": format!("open-nfd-for-{canonical_id}")
    });
    let (nfd_status, nfd_resp) = dispatch_json(
        runtime,
        Some(auditor),
        "POST",
        "/v2/actions/treasury.open_vault",
        "",
        Some(&create_decomposed),
    );
    assert_eq!(nfd_status, 400, "NFD record id must be refused: {nfd_resp}");
    assert_eq!(
        nfd_resp.pointer("/refusal/code"),
        Some(&json!("action.invalid_input"))
    );
    assert_eq!(head_commits(runtime)?, head_after_create);

    let (get_canonical_st, _) = dispatch_json(
        runtime,
        Some(auditor),
        "GET",
        &format!(
            "/v1/objects/treasury.Vault/{}",
            percent_encode(canonical_id)
        ),
        "",
        None,
    );
    let (get_decomposed_st, _) = dispatch_json(
        runtime,
        Some(auditor),
        "GET",
        &format!(
            "/v1/objects/treasury.Vault/{}",
            percent_encode(decomposed_id)
        ),
        "",
        None,
    );
    assert_eq!((get_canonical_st, get_decomposed_st), (200, 404));

    let duplicate_canonical = json!({
        "ids": {"vault": canonical_id},
        "input": {"label": "duplicate"},
        "idempotencyKey": format!("dup-{canonical_id}")
    });
    let (dup_status, dup_resp) = dispatch_json(
        runtime,
        Some(auditor),
        "POST",
        "/v2/actions/treasury.open_vault",
        "",
        Some(&duplicate_canonical),
    );
    assert!(
        dup_status == 409 || dup_status == 422,
        "duplicate NFC key must be refused: {dup_status} {dup_resp}"
    );
    Ok(head_after_create)
}

fn check_key_and_fork_normalization(
    runtime: &CellRuntime<NativeEngine>,
    path: &Path,
    auditor: &LocalActor,
    canonical_id: &str,
    decomposed_id: &str,
    head_after_create: u64,
) -> Result<(), Failure> {
    let bad_action_key = json!({
        "ids": {"ledger": "l1", "vault": "v1"},
        "input": {"amount": 5},
        "idempotencyKey": format!("act-{decomposed_id}"),
        "outcome": "closed"
    });
    for suffix in ["/preflight", ""] {
        let mut body = bad_action_key.clone();
        if suffix == "/preflight"
            && let Some(obj) = body.as_object_mut()
        {
            obj.remove("outcome");
        }
        let (st, resp) = dispatch_json(
            runtime,
            Some(auditor),
            "POST",
            &format!("/v2/actions/treasury.disburse{suffix}"),
            "",
            Some(&body),
        );
        assert_eq!(st, 400, "NFD action key on {suffix}: {resp}");
        assert_eq!(
            resp.pointer("/refusal/code"),
            Some(&json!("action.idempotency_key"))
        );
    }

    let bad_reveal = json!({
        "property": "balance",
        "purpose": "audit",
        "idempotencyKey": format!("rev-{decomposed_id}")
    });
    let (rev_st, rev_resp) = dispatch_json(
        runtime,
        Some(auditor),
        "POST",
        "/v1/objects/treasury.Vault/v1/reveal",
        "",
        Some(&bad_reveal),
    );
    assert_eq!(rev_st, 400, "NFD reveal key must fail: {rev_resp}");

    let bad_view_reveal = json!({
        "views": [{"viewId": "treasury.labels"}],
        "purpose": "audit",
        "idempotencyKey": format!("view-{decomposed_id}")
    });
    let (vrev_st, vrev_resp) = dispatch_json(
        runtime,
        Some(auditor),
        "POST",
        "/v1/views/reveal",
        "",
        Some(&bad_view_reveal),
    );
    assert_eq!(vrev_st, 400, "NFD view reveal key must fail: {vrev_resp}");
    assert_eq!(head_commits(runtime)?, head_after_create);

    let store = open_store(path)?;
    let head = store.verified_head()?;
    assert!(matches!(
        store.fork(&format!("fork-{decomposed_id}"), &head),
        Err(CellError::ForkInvalidWorld)
    ));
    assert!(matches!(
        store.fork_pin_for(&format!("fork-{decomposed_id}"), &head),
        Err(CellError::ForkInvalidWorld)
    ));
    let canonical_fork = store.fork(&format!("fork-{canonical_id}"), &head)?;
    assert_eq!(canonical_fork.verified_head()?.commits, head.commits);
    let direct_decomposed = commit_rows(
        store,
        &cell_scope(DEV_ENV).key(),
        DEFAULT_LOCAL_CLOCK_MS.saturating_add(50),
        &[put_row(
            VAULT,
            decomposed_id,
            [("label", "direct-nfd".into()), ("balance", 1_i64.into())],
        )],
    );
    assert!(
        direct_decomposed.is_err(),
        "direct NFD row commit must fail"
    );
    Ok(())
}

#[test]
fn class_9_first_page_pagination_and_canonical_key_normalization() -> Result<(), Failure> {
    let dir = tempfile::tempdir()?;
    check_row_scoped_first_page(dir.path())?;
    check_counting_first_page(dir.path())?;

    let docs = key_normalization_documents()?;
    let path = dir.path().join("nfc_keys.sqlite");
    let rows = vec![
        put_row(LEDGER, "l1", [("note", "ops".into())]),
        put_row(
            VAULT,
            "v1",
            [("label", "main".into()), ("balance", 500_i64.into())],
        ),
    ];
    let runtime = seed_cell(&path, DEV_ENV, &docs, &rows)?;
    let auditor = LocalActor::new("user:auditor", vec!["auditor".to_owned()]);

    let key_pairs = [
        ("caf\u{00e9}", "cafe\u{0301}"),
        ("na\u{00ef}ve", "nai\u{0308}ve"),
        ("\u{00c5}ngstrom", "A\u{030a}ngstrom"),
    ];
    check_oracle(key_pairs, |(canonical_id, decomposed_id)| {
        let head_after_create =
            check_record_id_normalization(&runtime, &auditor, canonical_id, decomposed_id)?;
        check_key_and_fork_normalization(
            &runtime,
            &path,
            &auditor,
            canonical_id,
            decomposed_id,
            head_after_create,
        )
    })
}

fn membership_documents() -> Result<Vec<Value>, Failure> {
    let mut docs = treasury_documents(DEV_ENV, false)?;
    docs.push(json!({
        "irVersion": "0.1",
        "artifactId": "sample.Member.entity",
        "kind": "entity",
        "namespace": "sample",
        "name": "Member",
        "version": "1.0.0",
        "lifecycle": "draft",
        "scope": {"orgId": ORG, "environmentId": DEV_ENV},
        "dependencies": [],
        "provenance": {"source": "authoring_sdk"},
        "payload": {
            "entityVersion": "2.0",
            "objectType": {
                "name": MEMBER,
                "properties": [
                    {"id": "person", "type": {"kind": "text"}},
                    {"id": "role", "type": {"kind": "text"}},
                    {"id": "status", "type": {"kind": "text"}, "constraints": {"nullable": true}}
                ]
            }
        }
    }));
    docs.push(json!({
        "irVersion": "0.1",
        "artifactId": "sample.members.membership",
        "kind": "membership",
        "namespace": "sample",
        "name": "members",
        "version": "1.0.0",
        "lifecycle": "draft",
        "scope": {"orgId": ORG, "environmentId": DEV_ENV},
        "dependencies": [],
        "provenance": {"source": "authoring_sdk"},
        "payload": {
            "membershipVersion": "0.1",
            "objectType": MEMBER,
            "subject": "person",
            "status": "status",
            "active": ["active"],
            "timezone": "UTC",
            "keepers": {"property": "role", "anyOf": ["keeper"]},
            "withoutRecord": []
        }
    }));
    Ok(docs)
}

fn membership_seed_rows() -> Vec<FactWriteRow> {
    vec![
        put_row(LEDGER, "l1", [("note", "ops".into())]),
        put_row(
            VAULT,
            "v1",
            [("label", "main".into()), ("balance", 500_i64.into())],
        ),
        put_row(
            MEMBER,
            "m-keeper",
            [
                ("person", "user:keeper".into()),
                ("role", "keeper".into()),
                ("status", "active".into()),
            ],
        ),
        put_row(
            MEMBER,
            "m-operator",
            [
                ("person", "user:operator".into()),
                ("role", "operator".into()),
                ("status", "active".into()),
            ],
        ),
    ]
}

#[test]
fn class_5_revoked_membership_actor_and_delegated_service_fail_closed() -> Result<(), Failure> {
    let docs = membership_documents()?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("membership_revocation.sqlite");
    let runtime = seed_cell(&path, DEV_ENV, &docs, &membership_seed_rows())?;
    let active_human = LocalActor::new(
        "user:operator",
        vec!["operator".to_owned(), "member".to_owned()],
    );
    let delegated_service = LocalActor {
        user_id: "service:delegated_bot".to_owned(),
        actor_kind: ActorKind::Service,
        roles: vec!["operator".to_owned(), "member".to_owned()],
        represents: None,
        attributes: BTreeMap::new(),
        auth_method: Some("api_key".to_owned()),
        responsible: Some("user:operator".to_owned()),
        verified: true,
    };

    for caller in [&active_human, &delegated_service] {
        assert_eq!(
            dispatch_json(
                &runtime,
                Some(caller),
                "GET",
                "/v1/objects/treasury.Vault",
                "",
                None
            )
            .0,
            200
        );
    }

    drop(runtime);
    let _revoked = commit_rows(
        open_store(&path)?,
        &cell_scope(DEV_ENV).key(),
        DEFAULT_LOCAL_CLOCK_MS.saturating_add(20),
        &[put_row(
            MEMBER,
            "m-operator",
            [
                ("person", "user:operator".into()),
                ("role", "operator".into()),
                ("status", "suspended".into()),
            ],
        )],
    )?;
    let runtime_after = open_runtime(&path, DEV_ENV, &[])?;

    check_oracle([&active_human, &delegated_service], |caller| {
        assert_eq!(
            dispatch_json(
                &runtime_after,
                Some(caller),
                "GET",
                "/v1/objects/treasury.Vault",
                "",
                None
            )
            .0,
            403
        );
        let body = json!({
            "ids": {"ledger": "l1", "vault": "v1"},
            "input": {"amount": 10},
            "idempotencyKey": format!("after-revoke-{}", caller.user_id),
            "outcome": "closed"
        });
        assert_eq!(
            dispatch_json(
                &runtime_after,
                Some(caller),
                "POST",
                "/v2/actions/treasury.disburse",
                "",
                Some(&body)
            )
            .0,
            403
        );
        Ok::<_, Failure>(())
    })
}
