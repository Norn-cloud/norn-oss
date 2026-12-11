//! Integration and unit tests for `norn test` and `norn dev` local cell runtimes.

use crate::test_support::{TempWorkspace, repo_root};
use std::collections::BTreeMap;
use std::error::Error;
use std::path::PathBuf;

use norn_api::local_cell::LocalActor;
use norn_api::scope::ScopeQuery;
use norn_ir::RuntimeValue;
use serde_json::{Value, json};

use super::dev_auth::DevAuth;
use super::dev_server::{DevPackArgs, dev_app_pack, dispatch_http_request, parse_loopback_bind};
use super::http_wire::{HttpRequest, percent_decode_path, percent_decode_query};
use super::pack::{PackInput, load_packs, load_packs_with_budget};
use super::scenario::encode_action_body;
use super::scenario_assert::values_match;
use super::{BootFailure, boot_local_cell, format_refusal};

type TestResult = Result<(), Box<dyn Error>>;

const TEST_DEV_TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn boot_err(failure: BootFailure) -> String {
    let out = failure.into_output();
    if out.stdout.is_empty() {
        out.stderr
    } else {
        out.stdout
    }
}

fn crm_source_path() -> PathBuf {
    repo_root().join("tools/norn-ts/fixtures/definitions/crm.source.ts")
}

/// Keep the CRM read rule intact. These fixtures materialize its account
/// relation, and bind read actors to that exact ontology identity.
fn linked_crm_source(scratch: &TempWorkspace) -> Result<PathBuf, Box<dyn Error>> {
    let source = std::fs::read_to_string(crm_source_path())?;
    let upsert = r#"  writes: [
    { type: Contact, change: "created" },
    { type: Contact, change: "modified" },
  ],
  effect: { kind: "upsert_input_object", type: Contact, objectIdField: "contact_id" },"#;
    if source.matches(upsert).count() != 1 {
        return Err("CRM fixture upsert changed".into());
    }
    let source = source.replace(
        upsert,
        r#"  writes: [{ type: Contact, change: "created" }],
  slice: [{ name: "account", type: Account, key: { property: { from: "input", property: "contact_id" } } }],
  createLinks: [{ link: "account", targetType: Account, targetIdField: "contact_id" }],
  effect: { kind: "upsert_input_object", type: Contact, objectIdField: "contact_id", writeMode: { kind: "create_only" } },"#,
    );
    scratch.write("crm-linked.ts", &(source + r#"
export const SeedLocalAccount = Norn.action({
  id: "localtest.account.seed", title: "Synthetic account for the CRM relation", version: "0.1.0",
  scopeRequired: ["orgId", "environmentId"], idempotent: true, ledgered: true,
  input: Schema.Struct({ account_id: Schema.String }), output: Schema.Struct({ account_id: Schema.String }),
  writes: [{ type: Account, change: "created" }],
  effect: { kind: "upsert_input_object", type: Account, objectIdField: "account_id", writeMode: { kind: "create_only" } },
})
"#))
}

fn represented_crm_actor(id: &str) -> LocalActor {
    LocalActor::new("m1", vec!["member".to_owned(), "Staff".to_owned()]).representing(
        norn_ir::entitlement::ObjectRef {
            object_type: norn_ir::ObjectTypeName("crm.Account".to_owned()),
            key: id.to_owned(),
        },
    )
}

fn seed_crm_account(cell: &norn_api::local_cell::LocalCell, id: &str) -> TestResult {
    let query = norn_api::actions::ActionQuery {
        org_id: Some("org_demo".to_owned()),
        environment_id: Some("dev".to_owned()),
        version: None,
    };
    let actor = LocalActor::new("m1", vec!["member".to_owned()]);
    cell.call_action(
        &query,
        Some(&actor),
        "localtest.account.seed",
        &json!({
            "input": { "account_id": id }, "idempotencyKey": format!("seed-{id}")
        })
        .to_string(),
    )
    .map_err(|refusal| format_refusal(&refusal))?;
    Ok(())
}

fn test_auth() -> DevAuth {
    DevAuth::with_token(TEST_DEV_TOKEN)
}

fn make_http_request(
    method: &str,
    path: &str,
    query: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> HttpRequest {
    let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (key, value) in headers {
        map.entry((*key).to_ascii_lowercase())
            .or_default()
            .push((*value).to_owned());
    }
    HttpRequest {
        method: method.to_owned(),
        path: path.to_owned(),
        query: query.to_owned(),
        headers: map,
        body: body.to_owned(),
    }
}

#[test]
#[rustfmt::skip]
fn loopback_bind_and_bare_dev_discovers_an_app_root() -> TestResult {
    for (bind, loopback) in [("0.0.0.0:4040", false), ("192.168.1.5:4040", false), ("[::]:4040", false), ("not-an-addr", false), ("127.0.0.1:0", true), ("[::1]:0", true)] {
        assert_eq!(parse_loopback_bind(bind).is_ok_and(|addr| addr.ip().is_loopback()), loopback, "{bind}");
    }
    let (app, bare) = (TempWorkspace::new("dev-app")?, DevPackArgs { source: None, artifacts: None });
    app.write("norn.json", "{}")?;
    for (dir, found) in [(app.path().to_path_buf(), true), (repo_root().join("fixtures/authoring_v2/stock"), false)] {
        assert_eq!(dev_app_pack(&bare, &dir), found.then(|| PackInput::Source(dir.clone())), "{dir:?}");
    }
    Ok(())
}

#[test]
#[rustfmt::skip]
fn norn_dev_auth_discovery_and_actionable_bad_request_hints() -> TestResult {
    let (pack, base) = (PackInput::Source(crm_source_path()), [PathBuf::from("std")]);
    let cell = boot_local_cell("org_demo", "dev", None, None, &base, Some(&pack)).map_err(boot_err)?;
    let auth = test_auth();
    let (tok, bearer, q) = (auth.token(), format!("Bearer {}", auth.token()), "orgId=org_demo&environmentId=dev");
    let get = |p: &str, query: &str, h: &[(&str, &str)]| dispatch_http_request(&cell, &auth, &make_http_request("GET", p, query, h, ""));
    let bearer_hdr = [("authorization", bearer.as_str())];
    for (path, ptr, expected) in [("/", "/format", "norn/dev-index@1"), ("/health", "/status", "ok"), ("/v1/capabilities", "/format", "norn/dev-capabilities@1"), ("/openapi.json", "/x-norn-dev/scope/orgId", "org_demo")] {
        let resp = get(path, "", &bearer_hdr);
        assert_eq!(resp.status, 200, "{path}: {}", resp.body);
        assert!(!resp.body.contains(tok), "{path} must not echo token");
        assert_eq!(serde_json::from_str::<Value>(&resp.body)?.pointer(ptr).and_then(Value::as_str), Some(expected));
    }
    let (tok_hdr, t, v, r) = ([("x-norn-dev-token", tok)], format!("x-norn-dev-token={tok}"), "x-norn-actor=u1;x-norn-roles=viewer", "x-norn-represents");
    for bad in [format!("authorization={bearer};{v}"), format!("{t};x-norn-org=org_demo;x-norn-org-id=other_org;{v}"), format!("{t};x-norn-actor=u1;x-norn-actor=u2;x-norn-roles=viewer"), format!("{t};{r}-type=crm.Account;{r}-type=crm.Account;{r}-key=a"), format!("{t};{r}-type=crm.Account;{r}-key=a;{r}-key=b")] {
        let bad: Vec<_> = bad.split(';').filter_map(|h| h.split_once('=')).collect();
        let resp = get("/v1/defs", q, &bad);
        assert_eq!(resp.status, 400, "{bad:?}");
        assert!(serde_json::from_str::<Value>(&resp.body)?.get("hint").and_then(Value::as_str).is_some());
    }
    let wrong = [("x-norn-dev-token", "wrong")];
    for (path, query, headers, status, needle) in [("/health", "", &[][..], 401, Some("X-Norn-Dev-Token")), ("/health", "", &wrong[..], 401, Some("X-Norn-Dev-Token")), ("/v1/objects/crm.Contact", "", &tok_hdr[..], 400, Some("orgId")), ("/v1/defs", q, &tok_hdr[..], 403, None), ("/v1/nope", "", &tok_hdr[..], 404, None)] {
        let resp = get(path, query, headers);
        assert_eq!(resp.status, status, "{path}: {}", resp.body);
        let doc: Value = serde_json::from_str(&resp.body)?;
        let hint = doc.get("hint").and_then(Value::as_str);
        assert_eq!(hint.is_some(), needle.is_some(), "{path}: {doc}");
        if let Some(want) = needle { assert!(hint.is_some_and(|h| h.contains(want)), "{path}: {doc}"); }
    }
    Ok(())
}

#[test]
#[rustfmt::skip]
fn norn_dev_http_dispatch_routes_and_literal_plus_path_decoding() -> TestResult {
    let scratch = TempWorkspace::new("linked-crm-http")?;
    let pack = PackInput::Source(linked_crm_source(&scratch)?);
    let cell = boot_local_cell("org_demo", "dev", None, None, &[], Some(&pack)).map_err(boot_err)?;
    let (auth, q) = (test_auth(), "orgId=org_demo&environmentId=dev");
    let tok = auth.token();
    let staff = |actor, account| [("x-norn-dev-token", tok), ("x-norn-actor", actor), ("x-norn-roles", "member,Staff"), ("x-norn-represents-type", "crm.Account"), ("x-norn-represents-key", account)];
    let (member_headers, unrelated) = (staff("m1", "dev+1"), staff("other-staff", "unrelated-account"));
    let req = |m: &str, p: &str, q: &str, h: &[(&str, &str)], b: &str| dispatch_http_request(&cell, &auth, &make_http_request(m, p, q, h, b));
    for (m, p, query, h, status) in [("POST", "/health", "", &[("x-norn-dev-token", tok)][..], 405), ("GET", "/v1/defs", q, &[("x-norn-dev-token", tok)][..], 403), ("GET", "/v1/actions", q, &[("x-norn-dev-token", tok)][..], 403), ("POST", "/v1/actions", q, &member_headers[..], 405), ("GET", "/v1/actions", q, &member_headers[..], 200)] {
        assert_eq!(req(m, p, query, h, "").status, status, "{m} {p}");
    }
    let catalog: Value = serde_json::from_str(&req("GET", "/v1/actions", q, &member_headers, "").body)?;
    assert!(catalog["items"].as_array().is_some_and(|items| items.iter().all(|item| ["consumption", "requiredConfirmation", "refusalCodes"].iter().all(|key| item.get(key).is_none()))), "{catalog}");
    seed_crm_account(&cell, "dev+1")?;
    let body = json!({"input":{"contact_id":"dev+1","email":"dev@example.com"},"idempotencyKey":"dev-k1"}).to_string();
    let committed = req("POST", "/v1/actions/crm.contact.upsert:call", q, &member_headers, &body);
    assert_eq!(committed.status, 200, "body={}", committed.body);
    let obj = req("GET", "/v1/objects/crm.Contact/dev+1", q, &member_headers, "");
    assert_eq!(obj.status, 200, "body={}", obj.body);
    assert_eq!(serde_json::from_str::<Value>(&obj.body)?.pointer("/values/contact_id").and_then(Value::as_str), Some("dev+1"));
    let [denied, absent] = ["/v1/objects/crm.Contact/dev+1", "/v1/objects/crm.Contact/absent"].map(|p| req("GET", p, q, &unrelated, ""));
    assert_eq!((denied.status, absent.status, absent.body.as_str()), (404, 404, denied.body.as_str()));
    assert!(serde_json::from_str::<Value>(&denied.body)?.get("values").is_none());
    assert_eq!((percent_decode_path("a+b%20c")?, percent_decode_query("a+b%20c")?), ("a+b c".to_owned(), "a b c".to_owned()));
    assert!(percent_decode_path("bad%ZZ").is_err());
    Ok(())
}

#[test]
fn scenario_assert_preserves_exact_decimals_and_distinguishes_numeric_strings() -> TestResult {
    assert!(!values_match(
        &RuntimeValue::String("01".to_owned()),
        &RuntimeValue::String("1.0".to_owned()),
    ));
    assert!(values_match(
        &RuntimeValue::String("01".to_owned()),
        &RuntimeValue::String("01".to_owned()),
    ));
    assert!(!values_match(
        &RuntimeValue::String("1.0".to_owned()),
        &RuntimeValue::from_json_text("1.0")?,
    ));

    let high_a = RuntimeValue::from_json_text(r#"{"amount":12345678901234567890.0001}"#)?;
    let high_a_zero = RuntimeValue::from_json_text(r#"{"amount":12345678901234567890.00010}"#)?;
    let high_b = RuntimeValue::from_json_text(r#"{"amount":12345678901234567890.0002}"#)?;
    assert!(values_match(&high_a, &high_a_zero));
    assert!(!values_match(&high_a, &high_b));
    let encoded = encode_action_body(&high_a, "exact-dec-key")?;
    assert!(
        encoded.contains("12345678901234567890.0001"),
        "encoded action body rounded decimal: {encoded}"
    );
    Ok(())
}

#[rustfmt::skip]
#[test]
fn load_packs_preserves_layers_refuses_duplicate_base_and_shares_budget() -> TestResult {
    let scratch = TempWorkspace::new("pack-layers")?;
    let base_a = scratch.write("base-a.json", &json!([{ "artifactId": "core.a.entity" }]).to_string())?;
    let base_b = scratch.write("base-b.json", &json!([{ "artifactId": "core.b.entity" }]).to_string())?;
    let app_spoof = scratch.write("app-spoof.json", &json!([{ "artifactId": "core.a.entity" }]).to_string())?;
    let loaded = load_packs(std::slice::from_ref(&base_a), Some(&PackInput::Artifacts(app_spoof)), "org_demo", "dev").map_err(|err| match err { super::pack::PackLoadError::Diagnostics(doc) => format!("load_packs diagnostics: {doc}"), super::pack::PackLoadError::Io(msg) => format!("load_packs io error: {msg}") })?;
    assert_eq!((loaded.base_artifacts.len(), loaded.app_artifacts.len()), (1, 1));
    assert!(load_packs(&[base_a.clone(), base_a.clone()], None, "org_demo", "dev").is_err(), "duplicate base artifactId must fail closed");
    let combined_cap = std::fs::metadata(&base_a)?.len().saturating_add(10);
    assert!(load_packs_with_budget(&[base_a, base_b], None, "org_demo", "dev", combined_cap).is_err(), "combined packs exceeding aggregate budget must fail closed");
    Ok(())
}

#[rustfmt::skip]
#[test]
fn local_cell_sqlite_db_persists_state_across_reopen() -> TestResult {
    let scratch = TempWorkspace::new("sqlite-persist")?;
    let db_path = scratch.path().join("cell.sqlite");
    let (pack, member) = (PackInput::Source(linked_crm_source(&scratch)?), represented_crm_actor("persist-1"));
    let sq = ScopeQuery { org_id: Some("org_demo".to_owned()), environment_id: Some("dev".to_owned()) };
    {
        let cell = boot_local_cell("org_demo", "dev", None, Some(&db_path), &[], Some(&pack)).map_err(boot_err)?;
        seed_crm_account(&cell, "persist-1")?;
        let q = norn_api::actions::ActionQuery { org_id: Some("org_demo".to_owned()), environment_id: Some("dev".to_owned()), version: None };
        let body = json!({"input":{"contact_id":"persist-1","email":"p@example.com"},"idempotencyKey":"persist-k1"}).to_string();
        cell.call_action(&q, Some(&member), "crm.contact.upsert", &body).map_err(|r| format_refusal(&r))?;
    }
    let reopened = boot_local_cell("org_demo", "dev", None, Some(&db_path), &[], Some(&pack)).map_err(boot_err)?;
    let record = reopened.get_object(&sq, Some(&member), "crm.Contact", "persist-1").map_err(|r| format_refusal(&r))?;
    assert!(!record.withheld);
    let parsed: Value = serde_json::from_str(&norn_api::privacy::serialize_disclosed(&record).map_err(|r| format_refusal(&r))?)?;
    assert_eq!(parsed.pointer("/values/email").and_then(Value::as_str), Some("p@example.com"));
    Ok(())
}

const REVEAL_ROUTE_PACK: &str = r#"[
{"irVersion":"0.1","artifactId":"rev.labels.entity","kind":"entity","namespace":"rev","name":"Labels","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","markings":[{"id":"pii.secret","label":"Secret","category":"pii","severity":"high","mask":{"kind":"redacted"}}]}},
{"irVersion":"0.1","artifactId":"rev.Item.entity","kind":"entity","namespace":"rev","name":"Item","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[{"artifactId":"rev.labels.entity","version":"1.0.0","kind":"entity","required":true}],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","objectType":{"name":"rev.Item","identity":[{"name":"primary","properties":["item_id"]}],"properties":[{"id":"item_id","type":{"kind":"text"}},{"id":"secret","type":{"kind":"text"},"markings":["pii.secret"]}]}}},
{"irVersion":"0.1","artifactId":"rev.access.policy","kind":"policy","namespace":"rev","name":"Access","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"accessVersion":"0.1","policyId":"rev.access","rules":[{"ruleId":"read_item","actions":["norn.read"],"resourceType":"rev.Item","scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["cleared","member"]}}]},{"ruleId":"seed_item","actions":["rev.seed"],"resourceType":"rev.Item","scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["cleared"]}}]},{"ruleId":"reveal_secret","actions":["norn.reveal"],"resourceType":"norn.Marking","scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["cleared"]}},{"marking":{"anyOf":["pii.secret"]}}]}]}},
{"irVersion":"0.1","artifactId":"rev.seed.action","kind":"action","namespace":"rev","name":"Seed","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[{"artifactId":"rev.Item.entity","version":"1.0.0","kind":"entity","required":true},{"artifactId":"rev.access.policy","version":"1.0.0","kind":"policy","required":true}],"provenance":{"source":"authoring_sdk"},"payload":{"actionId":"rev.seed","scopeRequired":["orgId","environmentId"],"access":{"artifactId":"rev.access.policy","version":"1.0.0"},"inputSchema":{"type":"object","additionalProperties":false,"properties":{"item_id":{"type":"string"},"secret":{"type":"string"}},"required":["item_id","secret"]},"outputSchema":{"type":"object","additionalProperties":false,"properties":{}},"writes":[{"entityKind":"rev.Item","change":"created"}],"effectProgram":{"kind":"upsert_input_object","objectIdField":"item_id","objectKind":"rev.Item","entityArtifactId":"rev.Item.entity","entityArtifactVersion":"1.0.0","writeMode":{"kind":"create_only"}},"idempotent":true,"ledgered":true}}
]"#;

#[rustfmt::skip]
#[test]
fn norn_dev_object_reveal_route_matrix() -> TestResult {
    let scratch = TempWorkspace::new("dev-reveal-route")?;
    let pack = PackInput::Artifacts(scratch.write("pack.json", REVEAL_ROUTE_PACK)?);
    let cell = boot_local_cell("org_demo", "dev", None, None, &[], Some(&pack)).map_err(boot_err)?;
    let (auth, q) = (test_auth(), "orgId=org_demo&environmentId=dev");
    let tok = auth.token();
    let cleared = [("x-norn-dev-token", tok), ("x-norn-actor", "c1"), ("x-norn-roles", "cleared,member")];
    let staff = [("x-norn-dev-token", tok), ("x-norn-actor", "s1"), ("x-norn-roles", "member")];
    let call = |m: &str, p: &str, h: &[(&str, &str)], b: &str| dispatch_http_request(&cell, &auth, &make_http_request(m, p, q, h, b));
    let seed = call("POST", "/v1/actions/rev.seed:call", &cleared, r#"{"input":{"item_id":"i1","secret":"top-val"},"idempotencyKey":"s1"}"#);
    assert_eq!(seed.status, 200, "{}", seed.body);
    let rev = r#"{"property":"secret","purpose":"check","idempotencyKey":"rk1"}"#;
    for (label, m, hdrs, body, status, want) in [("cleared", "POST", &cleared[..], rev, 200_u16, Some("top-val")), ("uncleared", "POST", &staff[..], rev, 403_u16, None), ("wrong-method", "GET", &cleared[..], "", 405_u16, None)] {
        let resp = call(m, "/v1/objects/rev.Item/i1/reveal", hdrs, body);
        assert_eq!(resp.status, status, "{label}: {}", resp.body);
        if let Some(val) = want { assert_eq!(serde_json::from_str::<Value>(&resp.body)?.get("value").and_then(Value::as_str), Some(val), "{label}"); }
    }
    Ok(())
}

#[test]
#[rustfmt::skip]
fn norn_dev_serves_v2_views_live_and_withholds_uncleared_columns() -> TestResult {
    let (pack, auth, q) = (PackInput::Source(repo_root().join("fixtures/authoring_v2/sales/sales.ts")), test_auth(), "orgId=org_demo&environmentId=dev");
    let cell = super::boot_local_cell_with_seeds(("org_demo", "dev"), None, &[], Some(&pack), None, &[], &std::collections::BTreeSet::new()).map_err(boot_err)?;
    for (id, row) in [("o1", r#"{"region":"north","stage":"open","amount":120.50,"margin":30.25}"#), ("o2", r#"{"region":"north","stage":"open","amount":79.50,"margin":-5.00}"#), ("o3", r#"{"region":"south","stage":"open","amount":10.00,"margin":1.00}"#), ("o4", r#"{"region":"south","stage":"shipped","amount":500.00,"margin":90.00}"#)] {
        cell.seed_object(("sales.SalesOrder", id), RuntimeValue::from_json_text(row)?.as_object().cloned().ok_or("seed row")?, Vec::new()).map_err(|refusal| format_refusal(&refusal))?;
    }
    let (manager, clerk) = ([("x-norn-dev-token", auth.token()), ("x-norn-actor", "m1"), ("x-norn-roles", "clerk,manager")], [("x-norn-dev-token", auth.token()), ("x-norn-actor", "c1"), ("x-norn-roles", "clerk")]);
    let get = |view: &str, query: &str, h: &[(&str, &str)]| {
        let resp = dispatch_http_request(&cell, &auth, &make_http_request("GET", &format!("/v1/views/{view}"), &format!("{q}{query}"), h, ""));
        let mut body = serde_json::from_str::<Value>(&resp.body).unwrap_or(Value::Null);
        assert!(body.as_object_mut().filter(|_| resp.status == 200).map(|fields| fields.remove("snapshotVersion")).is_none_or(|read| read.as_ref().is_some_and(Value::is_u64)), "{view}: {}", resp.body);
        (resp.status, body)
    };
    let summary = json!({"viewId": "sales.open_orders_summary", "limit": 20, "rows": [{"region": "north", "total": "200.00", "orders": 2, "largest": "120.50"}, {"region": "south", "total": "10.00", "orders": 1, "largest": "10.00"}]});
    for (label, h) in [("cleared", &manager[..]), ("uncleared", &clerk[..])] { assert_eq!(get("sales.open_orders_summary", "", h), (200, summary.clone()), "{label}"); }
    assert_eq!(get("sales.margin_by_region", "&limit=1", &manager), (200, json!({"viewId": "sales.margin_by_region", "limit": 1, "rows": [{"region": "north", "margin": "25.25"}], "fieldMarkings": {"margin": ["sales.margin"]}})));
    for (label, view, query, h, status, code) in [("withheld", "sales.margin_by_region", "", &clerk[..], 403, "view.withheld"), ("unknown", "sales.nope", "", &manager[..], 404, "view.not_found"), ("limit", "sales.open_orders_summary", "&limit=0", &manager[..], 400, "view.limit"), ("anonymous", "sales.open_orders_summary", "", &[("x-norn-dev-token", auth.token())][..], 403, "")] {
        let (got, body) = get(view, query, h); assert!(got == status && (code.is_empty() || body["code"] == code), "{label}: {got} {body}");
    }
    Ok(())
}

#[test]
fn i18n_extract_sync_and_check_then_dev_serves_rtl_labels_with_etag() -> TestResult {
    use clap::Parser as _;
    let (dir, auth) = (tempfile::tempdir()?, test_auth());
    let (app, src) = (dir.path().join("app"), dir.path().join("app/src"));
    let lexicon = src.join("lexicon.ts");
    std::fs::create_dir_all(&src)?;
    let sales = repo_root().join("fixtures/authoring_v2/sales/sales.ts");
    std::fs::copy(sales, src.join("sales.ts"))?;
    let manifest = r#"{"sources":["src"],"scope":{"orgId":"org_demo","environmentId":"dev"}}"#;
    std::fs::write(app.join("norn.json"), manifest)?;
    let (src_arg, lex_arg) = (src.display().to_string(), lexicon.display().to_string());
    let i18n = |command: &str, args: &[&str]| -> Result<(String, bool), Box<dyn Error>> {
        let argv = [&["norn", "i18n", command, "--source", &src_arg][..], args].concat();
        let crate::Command::I18n(args) = crate::Cli::try_parse_from(argv)?.command else {
            return Err("not an i18n command".into());
        };
        Ok(crate::i18n::execute(&args)?)
    };
    assert!(i18n("extract", &["--out", &lex_arg])?.1);
    let extracted = std::fs::read_to_string(&lexicon)?;
    for dry_run in [true, false] {
        let mut sync = vec!["--lexicon", &lex_arg, "--locale", "ar-EG", "--json"];
        sync.extend(dry_run.then_some("--dry-run"));
        let (out, admitted) = i18n("sync", &sync)?;
        let doc: Value = serde_json::from_str(&out)?;
        let rendered = doc["rendered"].as_str().unwrap_or_default();
        let fresh = doc["written"] == !dry_run && rendered.contains("needs_review");
        assert!(admitted && fresh, "{out}");
        assert_eq!(std::fs::read_to_string(&lexicon)? == extracted, dry_run);
    }
    let pack = PackInput::Source(app);
    let cell =
        boot_local_cell("org_demo", "dev", None, None, &[], Some(&pack)).map_err(boot_err)?;
    let get = |locale: &str, cached: &str| {
        let query = format!("orgId=org_demo&environmentId=dev&locale={locale}");
        let (actor, roles) = (("x-norn-actor", "o1"), ("x-norn-roles", "owner"));
        let token = ("x-norn-dev-token", auth.token());
        let headers = [token, actor, roles, ("if-none-match", cached)];
        let request = make_http_request("GET", "/v1/labels", &query, &headers, "");
        dispatch_http_request(&cell, &auth, &request)
    };
    let served = get("ar-eg", "");
    let (body, status, etag) = (&served.body, served.status, served.etag.as_deref());
    let doc: Value = serde_json::from_str(body)?;
    assert_eq!((status, etag), (200, doc["etag"].as_str()), "{body}");
    assert_eq!(doc["locale"], json!("ar-EG"), "{body}");
    assert_eq!(doc["direction"], json!("rtl"), "{body}");
    let review = doc.pointer("/entries/objectType:sales.SalesOrder/review");
    assert_eq!(review, Some(&json!("needs_review")), "{body}");
    assert_eq!(get("ar-EG", etag.unwrap_or_default()).status, 304);
    Ok(())
}

#[test]
#[rustfmt::skip]
fn norn_dev_grants_owned_rows_and_supertype_reads_for_granted_action() -> TestResult {
    let (pack, auth, q) = (PackInput::Source(repo_root().join("crates/norn-authoring/tests/fixtures/v2/dx/rows_grants.ts")), test_auth(), "orgId=org_demo&environmentId=dev");
    let cell = boot_local_cell("org_demo", "dev", None, None, &[], Some(&pack)).map_err(boot_err)?;
    let (op, owner) = ([("x-norn-dev-token", auth.token()), ("x-norn-actor", "op1"), ("x-norn-roles", "operator")], [("x-norn-dev-token", auth.token()), ("x-norn-actor", "own1"), ("x-norn-roles", "owner")]);
    let call = |m: &str, p: &str, h: &[(&str, &str)], b: &str| dispatch_http_request(&cell, &auth, &make_http_request(m, p, q, h, b));
    let commit = call("POST", "/v1/actions/rows_grants.fill:call", &op, r#"{"idempotencyKey":"k1","input":{"ids":{"order":"o1"},"input":{"lines":[{"qty":2,"sku":"A"},{"qty":3,"sku":"B"}]}}}"#); assert_eq!(commit.status, 200, "{}", commit.body);
    for (label, path, hdrs, want_status, want_items) in [("op_order", "/v1/objects/rows_grants.Order/o1", &op[..], 200_u16, None), ("op_lines", "/v1/objects/rows_grants.OrderLine", &op[..], 200_u16, Some(2_usize)), ("op_other_denied", "/v1/objects/rows_grants.OtherLine", &op[..], 403_u16, None), ("owner_other_ok", "/v1/objects/rows_grants.OtherLine", &owner[..], 200_u16, Some(0_usize))] {
        let resp = call("GET", path, hdrs, ""); assert_eq!(resp.status, want_status, "{label}: {}", resp.body);
        if let Some(count) = want_items { assert_eq!(serde_json::from_str::<Value>(&resp.body)?.get("records").and_then(Value::as_array).map(Vec::len), Some(count), "{label}: {}", resp.body); }
    } Ok(())
}

#[test]
#[rustfmt::skip]
fn local_cell_honors_manifest_foundation_strips_stubs_and_fires_v2_timer() -> TestResult {
    let dir = tempfile::tempdir()?; let app = dir.path().join("timer_app");
    std::fs::create_dir_all(app.join("src"))?;
    std::fs::write(app.join("norn.json"), r#"{"sources":["src"],"foundation":true,"scope":{"orgId":"org_demo","environmentId":"dev"}}"#)?;
    std::fs::write(app.join("src/till.ts"), "import { E, Norn, T } from \"@norn/authoring/v2\"\nexport const till = Norn.domain({ namespace: \"till\", version: \"1.0.0\", scope: [\"org\", \"environment\"], access: \"till.desk\" })\nexport const Ticket = Norn.object(till, { name: \"Ticket\", implements: [\"source.Synced\"], properties: { id: T.text({ maxBytes: 64 }) }, lifecycle: { states: [\"open\", \"pending\", \"expired\"], initial: \"open\" } })\nexport const NotOpen = Norn.refusal(till, { code: \"not_open\", status: \"conflict\" })\nexport const NotPending = Norn.refusal(till, { code: \"not_pending\", status: \"conflict\" })\nexport const openTicket = Norn.action(till, { id: \"open\", produces: { ticket: Ticket }, decide: (_ctx) => ({ refuse: [], write: { ticket: { id: E.text(\"t1\"), status: \"open\" } } }) })\nexport const expire = Norn.action(till, { id: \"expire\", pins: { ticket: Ticket }, refusal: [NotPending], decide: (ctx) => ({ refuse: [Norn.refuseIf(ctx.ticket.status !== \"pending\", NotPending)], write: { ticket: { status: \"expired\" } } }) })\nexport const hold = Norn.action(till, { id: \"hold\", pins: { ticket: Ticket }, refusal: [NotOpen], timers: [{ id: \"auto_expire\", after: \"PT1H\", action: expire }], decide: (ctx) => ({ refuse: [Norn.refuseIf(ctx.ticket.status !== \"open\", NotOpen)], write: { ticket: { status: \"pending\" } } }) })\nexport const desk = Norn.access(till, { id: \"desk\", roles: [\"clerk\"] })\n")?;
    let (pack, auth, q) = (PackInput::Source(app), test_auth(), "orgId=org_demo&environmentId=dev");
    let cell = boot_local_cell("org_demo", "dev", Some(1_000), None, &[], Some(&pack)).map_err(boot_err)?;
    let clerk = [("x-norn-dev-token", auth.token()), ("x-norn-actor", "c1"), ("x-norn-roles", "clerk")];
    let call = |m: &str, p: &str, b: &str| dispatch_http_request(&cell, &auth, &make_http_request(m, p, q, &clerk, b));
    for (a, k) in [("till.open", "k1"), ("till.hold", "k2")] { let r = call("POST", &format!("/v1/actions/{a}:call"), &format!(r#"{{"idempotencyKey":"{k}","input":{{"ids":{{"ticket":"t1"}}}}}}"#)); assert_eq!(r.status, 200, "{a}: {}", r.body); }
    assert_eq!(cell.next_due_timer().map_err(|r| r.message)?, Some(3_601_001));
    assert_eq!(cell.advance_clock_to(3_601_001), 3_601_001); assert_eq!(cell.run_due_timers().map_err(|r| r.message)?.timers, 1);
    let get = call("GET", "/v1/objects/till.Ticket/t1", ""); assert_eq!(get.status, 200, "{}", get.body);
    assert_eq!(serde_json::from_str::<Value>(&get.body)?.pointer("/values/status"), Some(&json!("expired")));
    assert_eq!(cell.next_due_timer().map_err(|r| r.message)?, None);
    let spoof = [("x-norn-dev-token", auth.token()), ("x-norn-actor", norn_api::timers::TIMER_PRINCIPAL), ("x-norn-roles", norn_api::timers::TIMER_ROLE)];
    assert_eq!(dispatch_http_request(&cell, &auth, &make_http_request("POST", "/v1/actions/till.expire:call", q, &spoof, r#"{"idempotencyKey":"k3","input":{"ids":{"ticket":"t1"}}}"#)).status, 403);
    Ok(())
}

#[test]
fn mount_projects_only_readable_views_and_prunes_what_a_narrower_caller_loses() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (out, sales) = (
        dir.path().join("nornfs"),
        repo_root().join("fixtures/authoring_v2/sales"),
    );
    let mount = |roles: &str, out: &std::path::Path| {
        let (src, at) = (sales.join("sales.ts"), out.display());
        let argv =
            format!("norn mount --json --org org_demo --env dev --out {at} --actor-roles {roles}");
        let cli = <crate::Cli as clap::Parser>::try_parse_from(
            argv.split(' ')
                .chain(["--source", src.to_string_lossy().as_ref()]),
        );
        cli.map(|cli| crate::run(cli.command))
    };
    let view = out.join("views/sales/open_orders_summary.ts");
    for (roles, readable) in [("clerk", true), ("viewer,auditor", false), ("clerk", true)] {
        let output = mount(roles, &out)?;
        assert!(
            output.exit_code == 0 && view.is_file() == readable,
            "{roles}: {}",
            output.stderr
        );
    }
    assert!(out.join("manifest.json").is_file() && mount("clerk", dir.path())?.exit_code != 0);
    let foreign = dir.path().join("foreign");
    std::fs::create_dir(&foreign)?;
    let listing = r#"{"files":{"main.js":"abc"}}"#;
    std::fs::write(foreign.join("manifest.json"), listing)?;
    std::fs::write(foreign.join("main.js"), "keep")?;
    assert!(mount("clerk", &foreign)?.exit_code != 0 && foreign.join("main.js").is_file());
    Ok(())
}
