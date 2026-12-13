//! Integration and unit tests for `norn test` and `norn dev` local cell runtimes.

use crate::test_support::{TempWorkspace, repo_root};
use norn_testkit::hegel::generators as gs;
use std::collections::BTreeMap;
use std::error::Error;
use std::path::PathBuf;

use norn_api::local_cell::LocalActor;
use norn_ir::RuntimeValue;
use serde_json::{Value, json};

use super::dev_auth::DevAuth;
use super::dev_server::{DevPackArgs, dev_app_pack, dispatch_http_request, parse_bind};
use super::http_wire::{HttpRequest, percent_decode_path, percent_decode_query};
use super::pack::{PackInput, load_packs, load_packs_with_budget};
use super::scenario::encode_action_body;
use super::scenario_assert::values_match;
use super::serve::{DEFAULT_BIND, ServeState, dispatch_serve, finish, prepare_data_dir};
use super::serve_auth::{ServeAuth, StaticToken, check_auth_config, read_token_file};
use super::{BootFailure, boot_durable_cell, boot_local_cell, format_refusal};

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
    scratch.write(
        "crm-linked.ts",
        &(source + include_str!("../../tests/fixtures/seed_local_account.ts.txt")),
    )
}

fn seed_crm_account(cell: &norn_api::local_cell::LocalCell, id: &str) -> TestResult {
    let query = norn_api::actions::ActionQuery {
        org_id: Some("org_demo".to_owned()),
        environment_id: Some("dev".to_owned()),
        version: None,
    };
    let actor = LocalActor::new("m1", vec!["member".to_owned()]);
    let body =
        json!({"input": {"account_id": id}, "idempotencyKey": format!("seed-{id}")}).to_string();
    cell.call_action(&query, Some(&actor), "localtest.account.seed", &body)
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

#[rustfmt::skip]
#[test]
fn bind_auth_config_systemd_units_and_bare_dev_discovers_an_app_root() {
    crate::test_support::assert_hegel(16, |tc| {
        let generated: ([u8; 4], u16, bool) = (tc.draw(gs::arrays(gs::integers::<u8>())), tc.draw(gs::integers::<u16>()), tc.draw(gs::booleans()));
        let check = || -> TestResult {
            let (ip,port,allow)=generated;
            let addr = std::net::SocketAddr::from((ip,port));
            assert_eq!(parse_bind(&addr.to_string(),allow).is_ok(),allow || addr.ip().is_loopback());
            assert!(parse_bind(&format!("invalid-{port}"),allow).is_err());
            for (token, key, issuer) in (0..8).map(|bits| (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0)) {
                let allowed = key == issuer && (token || key);
                assert_eq!(check_auth_config(token, key.then_some("https://i/j"), issuer.then_some("i")).is_ok(), allowed);
            }
            let text = super::serve_units::render_units(&super::serve_units::Units { org: "o", env: "e", data_dir: "/srv/n", token_file: "/srv/t", bind: parse_bind(DEFAULT_BIND, false)?, norn_bin: "/bin/norn", tunnel: "norn-cell" }).map(|(name, unit)| format!("{name}\n{unit}")).concat();
            assert!(["norn-cell.service", "--bind 127.0.0.1:4040", "--token-file /srv/t", "Restart=always", "RestartSec=3", "TimeoutStopSec=30", "-HUP $MAINPID", "serve backup --data-dir /srv/n", "OnCalendar=*-*-* 00/6:00:00", "--url http://127.0.0.1:4040 norn-cell"].iter().all(|needle| text.contains(needle)), "{text}");
            let (app, bare) = (TempWorkspace::new("dev-app")?, DevPackArgs { source: None, artifacts: None });
            app.write("norn.json", "{}")?;
            for (dir, found) in [(app.path().to_path_buf(), true), (repo_root().join("fixtures/authoring_v2/stock"), false)] {
                assert_eq!(dev_app_pack(&bare, &dir), found.then(|| PackInput::Source(dir.clone())), "{dir:?}");
            }
            Ok(())
        };
        check().expect("boundary law");
        Ok(())
    });
}

#[rustfmt::skip]
#[test]
fn norn_dev_auth_discovery_and_actionable_bad_request_hints() {
    crate::test_support::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("foreign_[a-z]{4}"));
        let check = || -> TestResult {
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
            for bad in [format!("authorization={bearer};{v}"), format!("{t};x-norn-org=org_demo;x-norn-org-id={generated};{v}"), format!("{t};x-norn-actor=u1;x-norn-actor=u2;x-norn-roles=viewer"), format!("{t};{r}-type=crm.Account;{r}-type=crm.Account;{r}-key=a"), format!("{t};{r}-type=crm.Account;{r}-key=a;{r}-key=b")] {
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
        };
        check().expect("boundary law");
        Ok(())
    });
}

#[rustfmt::skip]
#[test]
fn norn_dev_http_dispatch_routes_and_literal_plus_path_decoding() {
    crate::test_support::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("other-[a-z]{5}"));
        let check = || -> TestResult {
            let scratch = TempWorkspace::new("linked-crm-http")?;
            let pack = PackInput::Source(linked_crm_source(&scratch)?);
            let cell = boot_local_cell("org_demo", "dev", None, None, &[], Some(&pack)).map_err(boot_err)?;
            let (auth, q) = (test_auth(), "orgId=org_demo&environmentId=dev");
            let tok = auth.token();
            let staff = |actor, account| [("x-norn-dev-token", tok), ("x-norn-actor", actor), ("x-norn-roles", "member,Staff"), ("x-norn-represents-type", "crm.Account"), ("x-norn-represents-key", account)];
            let (member_headers, unrelated) = (staff("m1", "dev+1"), staff("other-staff", generated.as_str()));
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
        };
        check().expect("boundary law");
        Ok(())
    });
}

#[rustfmt::skip]
#[test]
fn scenario_assert_preserves_exact_decimals_and_distinguishes_numeric_strings() {
    crate::test_support::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("[1-9][0-9]{19}[.]0001"));
        let check = || -> TestResult {
            let text = |raw: &str| RuntimeValue::String(raw.to_owned());
            let amount = |raw: &str| RuntimeValue::from_json_text(format!(r#"{{"amount":{raw}}}"#));
            let high = generated.as_str();
            for (left, right, same) in [
                (text("01"), text("1.0"), false),
                (text("01"), text("01"), true),
                (text("1.0"), RuntimeValue::from_json_text("1.0")?, false),
                (amount(high)?, amount(&format!("{high}0"))?, true),
                (amount(high)?, amount(&high.replace(".0001", ".0002"))?, false),
            ] {
                assert_eq!(values_match(&left, &right), same, "{left:?} {right:?}");
            }
            let encoded = encode_action_body(&amount(high)?, "exact-dec-key")?;
            assert!(encoded.contains(high), "{encoded}");
            Ok(())
        };
        check().expect("boundary law");
        Ok(())
    });
}

#[rustfmt::skip]
#[test]
fn load_packs_preserves_layers_refuses_duplicate_base_and_shares_budget() {
    crate::test_support::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("core[.]b[a-z]{4}[.]entity"));
        let check = || -> TestResult {
            let scratch = TempWorkspace::new("pack-layers")?;
            let pack = |path, id: &str| scratch.write(path, &json!([{ "artifactId": id }]).to_string());
            let (base_a, base_b, app_spoof) = (pack("base-a.json","core.a.entity")?, pack("base-b.json",generated.as_str())?, pack("app-spoof.json","core.a.entity")?);
            let public = base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, std::array::from_fn::<_, 32, _>(|i| if i == 0 { 88_u8 } else { 102 }));
            for (id, valid) in [("rev.labels.entity", true), ("missing.entity", false)] {
                let config = format!(r#"{{"rootPublicKey":"{public}","protected":["{id}"],"baseline":{REVEAL_ROUTE_PACK}}}"#);
                assert_eq!(super::serve_seal::load(&scratch.write("seal.json", &config)?).is_ok(), valid);
            }
            let load_error = |err| match err { super::pack::PackLoadError::Diagnostics(doc) => format!("load_packs diagnostics: {doc}"), super::pack::PackLoadError::Io(msg) => format!("load_packs io error: {msg}") };
            let loaded = load_packs(std::slice::from_ref(&base_a), Some(&PackInput::Artifacts(app_spoof)), "org_demo", "dev").map_err(load_error)?;
            assert_eq!((loaded.base.artifacts.len(), loaded.app_artifacts.len()), (1, 1));
            assert!(load_packs(&[base_a.clone(), base_a.clone()], None, "org_demo", "dev").is_err(), "duplicate base artifactId must fail closed");
            let combined_cap = std::fs::metadata(&base_a)?.len().saturating_add(10);
            let limited = load_packs_with_budget(std::slice::from_ref(&base_a), None, "org_demo", "dev", combined_cap).map_err(load_error)?;
            assert_eq!([&limited.base, &loaded.base].map(|base| base.replacement(&PackInput::Artifacts(base_b.clone()), "org_demo", "dev", None).is_ok()), [false, true]);
            assert!(load_packs_with_budget(&[base_a, base_b], None, "org_demo", "dev", combined_cap).is_err(), "combined packs exceeding aggregate budget must fail closed");
            Ok(())
        };
        check().expect("boundary law");
        Ok(())
    });
}

#[cfg(unix)]
#[rustfmt::skip]
#[test]
fn oracle_durable_serve_cell_bootstraps_by_staging_survives_restart_and_matches_dev_routes() {
    crate::test_support::assert_hegel(4, |tc| {
    let item = tc.draw(gs::from_regex("i[a-z0-9]{1,8}"));
    let object = format!("/v1/objects/rev.Item/{item}");
    use std::os::unix::fs::PermissionsExt as _;
    let scratch = TempWorkspace::new("sqlite-persist")?;
    let (db_path, tok, secret) = (prepare_data_dir(&scratch.path().join("data"))?, scratch.path().join("token"), super::dev_auth::generate_random_hex_token()?);
    let prefix = |len: usize| secret.chars().take(len).collect::<String>();
    for (body, mode, ok) in [(String::new(), 0o600, false), (format!("{} {secret}", prefix(8)), 0o600, false), (prefix(15), 0o600, false), (format!("{secret}\n"), 0o640, false), (format!("{secret}\n"), 0o600, true)] {
        std::fs::write(&tok, &body)?; std::fs::set_permissions(&tok, std::fs::Permissions::from_mode(mode))?;
        assert_eq!(read_token_file(&tok).is_ok(), ok, "{mode:o}");
    }
    let token = StaticToken::load(&tok)?;
    assert_eq!(([secret.as_str(), &prefix(63), ""].map(|c| token.verify(c)), read_token_file(scratch.path()).is_ok()), ([true, false, false], false));
    let (state, dev, q, staging, bearer) = (ServeState::new(ServeAuth { token: Some(token), host: None }, "0.0.0.0:1".parse()?), DevAuth::with_token(secret.clone()), "orgId=org_demo&environmentId=dev", "/v1/definitions:stage", format!("Bearer {secret}"));
    let as_ = |actor, roles| [("x-norn-dev-token", secret.as_str()), ("x-norn-actor", actor), ("x-norn-roles", roles)];
    let (admin, viewer, cleared, bare) = (as_("op", "admin"), as_("v1", "viewer"), as_("c1", "cleared,member"), [("authorization", bearer.as_str())]);
    let (with_actor, with_rep) = ([bare[0], ("x-norn-actor", "op"), ("x-norn-roles", "admin")], [bare[0], ("x-norn-represents-type", "rev.Item"), ("x-norn-represents-key", item.as_str())]);
    let serve = |cell: &norn_api::local_cell::LocalCell, m: &str, p: &str, h: &[(&str, &str)], b: &str| dispatch_serve(cell, &state, &make_http_request(m, p, q, h, b));
    let parity = |cell: &norn_api::local_cell::LocalCell, m: &str, p: &str, h: &[(&str, &str)], b: &str| { let (served, local) = (serve(cell, m, p, h, b), dispatch_http_request(cell, &dev, &make_http_request(m, p, q, h, b))); assert_eq!((served.status, &served.body), (local.status, &local.body), "{m} {p} {h:?}"); served.status };
    let admin_call = |cell: &norn_api::local_cell::LocalCell, m: &str, p: &str, b: &str| -> Result<Value, Box<dyn Error>> { let r = serve(cell, m, p, &admin, b); if r.status == 200 { Ok(serde_json::from_str(&r.body)?) } else { Err(format!("{m} {p}: {} {}", r.status, r.body).into()) } };
    let cell = boot_durable_cell(("org_demo", "dev"), None, &db_path, &[], None, None).map_err(boot_err)?;
    assert_eq!([("/healthz", &[][..]), ("/readyz", &[]), ("/v1/capabilities", &[]), ("/v1/capabilities", &[("authorization", "Bearer x")]), ("/v1/capabilities", &[("x-norn-dev-token", &secret.chars().skip(1).collect::<String>())]), ("/v1/capabilities", &bare), ("/v1/capabilities", &admin)].map(|(p, h)| serve(&cell, "GET", p, h, "").status), [200, 503, 401, 401, 401, 200, 200]);
    let bundle = format!(r#"{{"artifacts":{REVEAL_ROUTE_PACK}}}"#);
    let begin = format!(r#"{{"totalParts":1,"expectedSha256":"{}"}}"#, norn_api::uploads::sha256_hex(bundle.as_bytes()));
    assert_eq!([("POST", &bare[..]), ("POST", &viewer), ("POST", &with_actor), ("POST", &with_rep), ("GET", &admin)].map(|(m, h)| parity(&cell, m, staging, h, &begin)), [403, 403, 400, 400, 405]);
    let sid = admin_call(&cell, "POST", staging, &begin)?.get("stageId").and_then(Value::as_str).ok_or("stageId")?.to_owned();
    admin_call(&cell, "PUT", &format!("{staging}/{sid}/parts/0"), &json!({ "data": bundle }).to_string())?;
    let from_version = admin_call(&cell, "POST", &format!("{staging}/{sid}:admit"), "")?.pointer("/plan/baseVersion").cloned().ok_or("baseVersion")?;
    assert_eq!(admin_call(&cell, "POST", &format!("{staging}/{sid}:install"), &json!({ "expectedVersion": from_version }).to_string())?.get("installed"), Some(&json!(true)));
    assert_eq!(serve(&cell, "POST", "/v1/actions/rev.seed:call", &cleared, &json!({"input":{"item_id":item,"secret":"top-val"},"idempotencyKey":"s1"}).to_string()).status, 200);
    let version = serde_json::from_str::<Value>(&serve(&cell, "GET", "/readyz", &[], "").body)?.get("definitionsVersion").cloned();
    assert!(version.as_ref().is_some_and(Value::is_u64), "{version:?}");
    assert_eq!([("/v1/defs", &admin[..]), ("/v1/actions", &cleared), (object.as_str(), &cleared), (object.as_str(), &viewer), ("/v1/defs", &bare)].map(|(p, h)| parity(&cell, "GET", p, h, "")), [200, 200, 200, 403, 403]);
    let backup = scratch.path().join("data/backups/cell-0.db");
    norn_api::local_cell::LocalCell::backup_file(&db_path, &backup).map_err(|r| format_refusal(&r))?;
    assert_eq!(finish(&cell)?.exit_code, 0); drop(cell);
    for path in [&backup, &db_path] {
        let reopened = boot_durable_cell(("org_demo", "dev"), None, path, &[], None, None).map_err(boot_err)?;
        assert_eq!(serde_json::from_str::<Value>(&serve(&reopened, "GET", "/readyz", &[], "").body)?.get("definitionsVersion").cloned(), version, "{path:?}");
        assert_eq!(serve(&reopened, "GET", object.as_str(), &cleared, "").status, 200, "{path:?}");
        if *path == db_path { state.begin_shutdown(); assert_eq!((serve(&reopened, "GET", "/readyz", &[], "").status, finish(&reopened)?.exit_code), (503, 0)); }
    }
    Ok(())
    });
}

const REVEAL_ROUTE_PACK: &str = include_str!("../../tests/fixtures/reveal_route_pack.json");

#[rustfmt::skip]
#[test]
fn norn_dev_object_reveal_route_matrix() {
    crate::test_support::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("secret[a-z]{4}"));
        let check = || -> TestResult {
            let scratch = TempWorkspace::new("dev-reveal-route")?;
            let pack = PackInput::Artifacts(scratch.write("pack.json", REVEAL_ROUTE_PACK)?);
            let cell = boot_local_cell("org_demo", "dev", None, None, &[], Some(&pack)).map_err(boot_err)?;
            let (auth, q) = (test_auth(), "orgId=org_demo&environmentId=dev");
            let tok = auth.token();
            let cleared = [("x-norn-dev-token", tok), ("x-norn-actor", "c1"), ("x-norn-roles", "cleared,member")];
            let staff = [("x-norn-dev-token", tok), ("x-norn-actor", "s1"), ("x-norn-roles", "member")];
            let call = |m: &str, p: &str, h: &[(&str, &str)], b: &str| dispatch_http_request(&cell, &auth, &make_http_request(m, p, q, h, b));
            let seed = call("POST", "/v1/actions/rev.seed:call", &cleared, &r#"{"input":{"item_id":"i1","secret":"top-val"},"idempotencyKey":"s1"}"#.replace("top-val",&generated));
            assert_eq!(seed.status, 200, "{}", seed.body);
            let rev = r#"{"property":"secret","purpose":"check","idempotencyKey":"rk1"}"#;
            for (label, m, hdrs, body, status, want) in [("cleared", "POST", &cleared[..], rev, 200_u16, Some(generated.as_str())), ("uncleared", "POST", &staff[..], rev, 403_u16, None), ("wrong-method", "GET", &cleared[..], "", 405_u16, None)] {
                let resp = call(m, "/v1/objects/rev.Item/i1/reveal", hdrs, body);
                assert_eq!(resp.status, status, "{label}: {}", resp.body);
                if let Some(val) = want { assert_eq!(serde_json::from_str::<Value>(&resp.body)?.get("value").and_then(Value::as_str), Some(val), "{label}"); }
            }
            Ok(())
        };
        check().expect("boundary law");
        Ok(())
    });
}

#[rustfmt::skip]
#[test]
fn norn_dev_serves_v2_views_live_and_withholds_uncleared_columns() {
    crate::test_support::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("clerk[a-z]{4}"));
        let check = || -> TestResult {
            let (pack, auth, q) = (PackInput::Source(repo_root().join("fixtures/authoring_v2/sales/sales.ts")), test_auth(), "orgId=org_demo&environmentId=dev");
            let (cell, _) = super::boot_local_cell_with_seeds(("org_demo", "dev"), None, &[], Some(&pack), None, &[], &std::collections::BTreeSet::new()).map_err(boot_err)?;
            for (id, row) in [("o1", r#"{"region":"north","stage":"open","amount":120.50,"margin":30.25}"#), ("o2", r#"{"region":"north","stage":"open","amount":79.50,"margin":-5.00}"#), ("o3", r#"{"region":"south","stage":"open","amount":10.00,"margin":1.00}"#), ("o4", r#"{"region":"south","stage":"shipped","amount":500.00,"margin":90.00}"#)] {
                cell.seed_object(("sales.SalesOrder", id), RuntimeValue::from_json_text(row)?.as_object().cloned().ok_or("seed row")?, Vec::new()).map_err(|refusal| format_refusal(&refusal))?;
            }
            let (manager, clerk) = ([("x-norn-dev-token", auth.token()), ("x-norn-actor", "m1"), ("x-norn-roles", "clerk,manager")], [("x-norn-dev-token", auth.token()), ("x-norn-actor", generated.as_str()), ("x-norn-roles", "clerk")]);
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
        };
        check().expect("boundary law");
        Ok(())
    });
}

#[rustfmt::skip]
#[test]
fn i18n_extract_sync_and_check_then_dev_serves_rtl_labels_with_etag() {
    crate::test_support::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("owner[a-z]{4}"));
        let check = || -> TestResult {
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
            let catalog = repo_root().join("crates/norn-cli/tests/fixtures/i18n/layered.ts");
            std::fs::copy(catalog, &lexicon)?;
            let preview = ["--lexicon", &lex_arg, "--locale", "ar-EG", "--dry-run"];
            assert!(i18n("sync", &preview)?.1);
            assert!(i18n("extract", &["--out", &lex_arg])?.1);
            let extracted = std::fs::read_to_string(&lexicon)?;
            assert!(extracted.contains("حفظ") && extracted.contains("tenant"));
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
            let cell = boot_local_cell("org_demo", "dev", None, None, &[], Some(&pack)).map_err(boot_err)?;
            let get = |locale: &str, cached: &str| {
                let query = format!("orgId=org_demo&environmentId=dev&locale={locale}");
                let (actor, roles) = (("x-norn-actor", generated.as_str()), ("x-norn-roles", "owner"));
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
        };
        check().expect("boundary law");
        Ok(())
    });
}

#[rustfmt::skip]
#[test]
fn norn_dev_grants_owned_rows_and_supertype_reads_for_granted_action() {
    crate::test_support::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("op[a-z]{4}"));
        let check = || -> TestResult {
            let (pack, auth, q) = (PackInput::Source(repo_root().join("crates/norn-authoring/tests/fixtures/v2/dx/rows_grants.ts")), test_auth(), "orgId=org_demo&environmentId=dev");
            let cell = boot_local_cell("org_demo", "dev", None, None, &[], Some(&pack)).map_err(boot_err)?;
            let (op, owner) = ([("x-norn-dev-token", auth.token()), ("x-norn-actor", generated.as_str()), ("x-norn-roles", "operator")], [("x-norn-dev-token", auth.token()), ("x-norn-actor", "own1"), ("x-norn-roles", "owner")]);
            let call = |m: &str, p: &str, h: &[(&str, &str)], b: &str| dispatch_http_request(&cell, &auth, &make_http_request(m, p, q, h, b));
            let commit = call("POST", "/v1/actions/rows_grants.fill:call", &op, r#"{"idempotencyKey":"k1","input":{"ids":{"order":"o1"},"input":{"lines":[{"qty":2,"sku":"A"},{"qty":3,"sku":"B"}]}}}"#); assert_eq!(commit.status, 200, "{}", commit.body);
            for (label, path, hdrs, want_status, want_items) in [("op_order", "/v1/objects/rows_grants.Order/o1", &op[..], 200_u16, None), ("op_lines", "/v1/objects/rows_grants.OrderLine", &op[..], 200_u16, Some(2_usize)), ("op_other_denied", "/v1/objects/rows_grants.OtherLine", &op[..], 403_u16, None), ("owner_other_ok", "/v1/objects/rows_grants.OtherLine", &owner[..], 200_u16, Some(0_usize))] {
                let resp = call("GET", path, hdrs, ""); assert_eq!(resp.status, want_status, "{label}: {}", resp.body);
                if let Some(count) = want_items { assert_eq!(serde_json::from_str::<Value>(&resp.body)?.get("records").and_then(Value::as_array).map(Vec::len), Some(count), "{label}: {}", resp.body); }
            } Ok(())
        };
        check().expect("boundary law");
        Ok(())
    });
}

#[rustfmt::skip]
#[test]
fn local_cell_honors_manifest_foundation_strips_stubs_and_fires_v2_timer() {
    crate::test_support::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("clerk[a-z]{4}"));
        let check = || -> TestResult {
            let dir = tempfile::tempdir()?; let app = dir.path().join("timer_app");
            std::fs::create_dir_all(app.join("src"))?;
            std::fs::write(app.join("norn.json"), r#"{"sources":["src"],"foundation":true,"scope":{"orgId":"org_demo","environmentId":"dev"}}"#)?;
            std::fs::write(app.join("src/till.ts"), "import { E, Norn, T } from \"@norn/authoring/v2\"\nexport const till = Norn.domain({ namespace: \"till\", version: \"1.0.0\", scope: [\"org\", \"environment\"], access: \"till.desk\" })\nexport const Ticket = Norn.object(till, { name: \"Ticket\", implements: [\"source.Synced\"], properties: { id: T.text({ maxBytes: 64 }) }, lifecycle: { states: [\"open\", \"pending\", \"expired\"], initial: \"open\" } })\nexport const NotOpen = Norn.refusal(till, { code: \"not_open\", status: \"conflict\" })\nexport const NotPending = Norn.refusal(till, { code: \"not_pending\", status: \"conflict\" })\nexport const openTicket = Norn.action(till, { id: \"open\", produces: { ticket: Ticket }, decide: (_ctx) => ({ refuse: [], write: { ticket: { id: E.text(\"t1\"), status: \"open\" } } }) })\nexport const expire = Norn.action(till, { id: \"expire\", pins: { ticket: Ticket }, refusal: [NotPending], decide: (ctx) => ({ refuse: [Norn.refuseIf(ctx.ticket.status !== \"pending\", NotPending)], write: { ticket: { status: \"expired\" } } }) })\nexport const hold = Norn.action(till, { id: \"hold\", pins: { ticket: Ticket }, refusal: [NotOpen], timers: [{ id: \"auto_expire\", after: \"PT1H\", action: expire }], decide: (ctx) => ({ refuse: [Norn.refuseIf(ctx.ticket.status !== \"open\", NotOpen)], write: { ticket: { status: \"pending\" } } }) })\nexport const desk = Norn.access(till, { id: \"desk\", roles: [\"clerk\"] })\n")?;
            let (pack, auth, q) = (PackInput::Source(app), test_auth(), "orgId=org_demo&environmentId=dev");
            let cell = boot_local_cell("org_demo", "dev", Some(1_000), None, &[], Some(&pack)).map_err(boot_err)?;
            let clerk = [("x-norn-dev-token", auth.token()), ("x-norn-actor", generated.as_str()), ("x-norn-roles", "clerk")];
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
        };
        check().expect("boundary law");
        Ok(())
    });
}

#[rustfmt::skip]
#[test]
fn mount_projects_only_readable_views_and_prunes_what_a_narrower_caller_loses() {
    crate::test_support::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("viewer,[a-z]{8}"));
        let check = || -> TestResult {
            let dir = tempfile::tempdir()?;
            let (out, sales) = (dir.path().join("nornfs"), repo_root().join("fixtures/authoring_v2/sales"));
            let mount = |roles: &str, out: &std::path::Path| {
                let (src, at) = (sales.join("sales.ts"), out.display());
                let argv = format!("norn mount --json --org org_demo --env dev --out {at} --actor-roles {roles}");
                let cli = <crate::Cli as clap::Parser>::try_parse_from(
                    argv.split(' ').chain(["--source", src.to_string_lossy().as_ref()]),
                );
                cli.map(|cli| crate::run(cli.command))
            };
            let view = out.join("views/sales/open_orders_summary.ts");
            for (roles, readable) in [("clerk", true), (generated.as_str(), false), ("clerk", true)] {
                let output = mount(roles, &out)?;
                assert!(output.exit_code == 0 && view.is_file() == readable, "{roles}: {}", output.stderr);
            }
            assert!(out.join("manifest.json").is_file() && mount("clerk", dir.path())?.exit_code != 0);
            let foreign = dir.path().join("foreign");
            std::fs::create_dir(&foreign)?;
            let listing = r#"{"files":{"main.js":"abc"}}"#;
            std::fs::write(foreign.join("manifest.json"), listing)?;
            std::fs::write(foreign.join("main.js"), "keep")?;
            assert!(mount("clerk", &foreign)?.exit_code != 0 && foreign.join("main.js").is_file());
            Ok(())
        };
        check().expect("boundary law");
        Ok(())
    });
}
