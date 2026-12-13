//! Integration and unit tests for `norn test` and `norn dev` local cell runtimes.

use crate::test_support::{TempWorkspace, repo_root};
use norn_testkit::hegel::generators as gs;
use std::collections::BTreeMap;
use std::error::Error;
use std::path::PathBuf;

use norn_api::local_cell::{LocalActor, LocalCell};
use norn_ir::RuntimeValue;
use serde_json::{Value, json};

use super::dev_auth::DevAuth;
use super::dev_server::{DevPackArgs, dev_app_pack, dispatch_http_request, parse_bind};
use super::http_wire::{HttpRequest, HttpResponse, percent_decode_path, percent_decode_query};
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
    let linked = source + include_str!("../../tests/fixtures/seed_local_account.ts.txt");
    scratch.write("crm-linked.ts", &linked)
}

fn seed_crm_account(cell: &LocalCell, id: &str) -> TestResult {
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

const Q: &str = "orgId=org_demo&environmentId=dev";

struct Dev {
    cell: LocalCell,
    auth: DevAuth,
}

impl Dev {
    fn with(cell: Result<LocalCell, BootFailure>) -> Result<Self, String> {
        Ok(Self {
            cell: cell.map_err(boot_err)?,
            auth: DevAuth::with_token(TEST_DEV_TOKEN),
        })
    }

    fn boot(pack: &PackInput) -> Result<Self, String> {
        Self::boot_at(None, &[], pack)
    }

    fn boot_at(clock: Option<u64>, base: &[PathBuf], pack: &PackInput) -> Result<Self, String> {
        let cell = boot_local_cell("org_demo", "dev", clock, None, base, Some(pack));
        Self::with(cell)
    }

    fn who<'a>(&'a self, actor: &'a str, roles: &'a str) -> [(&'a str, &'a str); 3] {
        [
            ("x-norn-dev-token", self.auth.token()),
            ("x-norn-actor", actor),
            ("x-norn-roles", roles),
        ]
    }

    fn req(&self, m: &str, p: &str, q: &str, h: &[(&str, &str)], b: &str) -> HttpResponse {
        dispatch_http_request(&self.cell, &self.auth, &make_http_request(m, p, q, h, b))
    }

    fn get(&self, p: &str, h: &[(&str, &str)]) -> HttpResponse {
        self.req("GET", p, Q, h, "")
    }

    fn post(&self, p: &str, h: &[(&str, &str)], b: &str) -> HttpResponse {
        self.req("POST", p, Q, h, b)
    }
}

fn at(body: &str, pointer: &str) -> Value {
    let doc = serde_json::from_str::<Value>(body).unwrap_or(Value::Null);
    doc.pointer(pointer).cloned().unwrap_or(Value::Null)
}

fn make_http_request(m: &str, p: &str, q: &str, h: &[(&str, &str)], b: &str) -> HttpRequest {
    let mut headers: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (key, value) in h {
        let values = headers.entry(key.to_ascii_lowercase()).or_default();
        values.push((*value).to_owned());
    }
    HttpRequest {
        method: m.to_owned(),
        path: p.to_owned(),
        query: q.to_owned(),
        headers,
        body: b.to_owned(),
    }
}

#[test]
fn bind_auth_config_systemd_units_and_bare_dev_discovers_an_app_root() {
    crate::test_support::assert_hegel(16, |tc| {
        let ip: [u8; 4] = tc.draw(gs::arrays(gs::integers::<u8>()));
        let (port, allow) = (tc.draw(gs::integers::<u16>()), tc.draw(gs::booleans()));
        let addr = std::net::SocketAddr::from((ip, port));
        let open = allow || addr.ip().is_loopback();
        assert_eq!(parse_bind(&addr.to_string(), allow).is_ok(), open);
        assert!(parse_bind(&format!("invalid-{port}"), allow).is_err());
        for bits in 0..8 {
            let (token, key, issuer) = (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0);
            let (jwks, iss) = (key.then_some("https://i/j"), issuer.then_some("i"));
            let allowed = key == issuer && (token || key);
            assert_eq!(check_auth_config(token, jwks, iss).is_ok(), allowed);
        }
        let units = super::serve_units::Units {
            org: "o",
            env: "e",
            data_dir: "/srv/n",
            token_file: "/srv/t",
            bind: parse_bind(DEFAULT_BIND, false)?,
            norn_bin: "/bin/norn",
            tunnel: "norn-cell",
        };
        let text = super::serve_units::render_units(&units)
            .map(|(n, u)| format!("{n}\n{u}"))
            .concat();
        let needles = "norn-cell.service|--bind 127.0.0.1:4040|--token-file /srv/t|Restart=always|RestartSec=3|TimeoutStopSec=30|-HUP $MAINPID|serve backup --data-dir /srv/n|OnCalendar=*-*-* 00/6:00:00|--url http://127.0.0.1:4040 norn-cell";
        let missing: Vec<_> = needles.split('|').filter(|n| !text.contains(n)).collect();
        assert!(missing.is_empty(), "{missing:?} {text}");
        let app = TempWorkspace::new("dev-app")?;
        app.write("norn.json", "{}")?;
        let bare = DevPackArgs {
            source: None,
            artifacts: None,
        };
        let stock = repo_root().join("fixtures/authoring_v2/stock");
        for (dir, found) in [(app.path().to_path_buf(), true), (stock, false)] {
            let want = found.then(|| PackInput::Source(dir.clone()));
            assert_eq!(dev_app_pack(&bare, &dir), want, "{dir:?}");
        }
        Ok(())
    });
}

#[test]
fn norn_dev_auth_discovery_and_actionable_bad_request_hints() {
    crate::test_support::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("foreign_[a-z]{4}"));
        let (pack, base) = (PackInput::Source(crm_source_path()), [PathBuf::from("std")]);
        let dev = Dev::boot_at(None, &base, &pack)?;
        let tok = dev.auth.token();
        let bearer = format!("Bearer {tok}");
        for (path, ptr, expected) in [
            ("/", "/format", "norn/dev-index@1"),
            ("/health", "/status", "ok"),
            ("/v1/capabilities", "/format", "norn/dev-capabilities@1"),
            ("/openapi.json", "/x-norn-dev/scope/orgId", "org_demo"),
        ] {
            let resp = dev.req("GET", path, "", &[("authorization", bearer.as_str())], "");
            let clean = resp.status == 200 && !resp.body.contains(tok);
            let shown = at(&resp.body, ptr) == expected;
            assert!(clean && shown, "{path}: {}", resp.body);
        }
        let t = format!("x-norn-dev-token={tok}");
        let v = "x-norn-actor=u1;x-norn-roles=viewer";
        let r = "x-norn-represents";
        for bad in [
            format!("authorization={bearer};{v}"),
            format!("{t};x-norn-org=org_demo;x-norn-org-id={generated};{v}"),
            format!("{t};x-norn-actor=u1;x-norn-actor=u2;x-norn-roles=viewer"),
            format!("{t};{r}-type=crm.Account;{r}-type=crm.Account;{r}-key=a"),
            format!("{t};{r}-type=crm.Account;{r}-key=a;{r}-key=b"),
        ] {
            let bad: Vec<_> = bad.split(';').filter_map(|h| h.split_once('=')).collect();
            let resp = dev.req("GET", "/v1/defs", Q, &bad, "");
            let hinted = at(&resp.body, "/hint").is_string();
            assert!(resp.status == 400 && hinted, "{bad:?}");
        }
        let (th, wrong) = ([("x-norn-dev-token", tok)], [("x-norn-dev-token", "wrong")]);
        for (path, query, h, status, needle) in [
            ("/health", "", &[][..], 401, Some("X-Norn-Dev-Token")),
            ("/health", "", &wrong[..], 401, Some("X-Norn-Dev-Token")),
            ("/v1/objects/crm.Contact", "", &th[..], 400, Some("orgId")),
            ("/v1/defs", Q, &th[..], 403, None),
            ("/v1/nope", "", &th[..], 404, None),
        ] {
            let resp = dev.req("GET", path, query, h, "");
            let hint = at(&resp.body, "/hint");
            let text = hint.as_str().unwrap_or_default();
            let hinted = needle.map_or(hint.is_null(), |n| text.contains(n));
            assert!(resp.status == status && hinted, "{path}: {}", resp.body);
        }
        Ok(())
    });
}

#[test]
fn norn_dev_http_dispatch_routes_and_literal_plus_path_decoding() {
    crate::test_support::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("other-[a-z]{5}"));
        let scratch = TempWorkspace::new("linked-crm-http")?;
        let dev = Dev::boot(&PackInput::Source(linked_crm_source(&scratch)?))?;
        let rt = ("x-norn-represents-type", "crm.Account");
        let th = [("x-norn-dev-token", dev.auth.token())];
        let [t, a, r] = dev.who("m1", "member,Staff");
        let member = [t, a, r, rt, ("x-norn-represents-key", "dev+1")];
        let [t, a, r] = dev.who("other-staff", "member,Staff");
        let unrelated = [t, a, r, rt, ("x-norn-represents-key", generated.as_str())];
        for (m, p, query, h, status) in [
            ("POST", "/health", "", &th[..], 405),
            ("GET", "/v1/defs", Q, &th[..], 403),
            ("GET", "/v1/actions", Q, &th[..], 403),
            ("POST", "/v1/actions", Q, &member[..], 405),
            ("GET", "/v1/actions", Q, &member[..], 200),
        ] {
            assert_eq!(dev.req(m, p, query, h, "").status, status, "{m} {p}");
        }
        let catalog = at(&dev.get("/v1/actions", &member).body, "/items");
        let hidden = ["consumption", "requiredConfirmation", "refusalCodes"];
        let lean = |item: &Value| hidden.iter().all(|key| item.get(key).is_none());
        let all_lean = catalog
            .as_array()
            .is_some_and(|items| items.iter().all(lean));
        assert!(all_lean, "{catalog}");
        seed_crm_account(&dev.cell, "dev+1")?;
        let body = json!({"input":{"contact_id":"dev+1","email":"dev@example.com"},"idempotencyKey":"dev-k1"});
        let upsert = "/v1/actions/crm.contact.upsert:call";
        let committed = dev.post(upsert, &member, &body.to_string());
        assert_eq!(committed.status, 200, "body={}", committed.body);
        let obj = dev.get("/v1/objects/crm.Contact/dev+1", &member);
        let stored = (obj.status, at(&obj.body, "/values/contact_id"));
        assert_eq!(stored, (200, json!("dev+1")));
        let contact = |id: &str| dev.get(&format!("/v1/objects/crm.Contact/{id}"), &unrelated);
        let (denied, absent) = (contact("dev+1"), contact("absent"));
        let alike = (denied.status, absent.status, &absent.body) == (404, 404, &denied.body);
        let hidden = at(&denied.body, "/values").is_null();
        assert!(alike && hidden, "{}", denied.body);
        let path = percent_decode_path("a+b%20c")?;
        let query = percent_decode_query("a+b%20c")?;
        assert_eq!((path.as_str(), query.as_str()), ("a+b c", "a b c"));
        assert!(percent_decode_path("bad%ZZ").is_err());
        Ok(())
    });
}

#[test]
fn scenario_assert_preserves_exact_decimals_and_distinguishes_numeric_strings() {
    crate::test_support::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("[1-9][0-9]{19}[.]0001"));
        let text = |raw: &str| RuntimeValue::String(raw.to_owned());
        let amount = |raw: &str| RuntimeValue::from_json_text(format!(r#"{{"amount":{raw}}}"#));
        let high = generated.as_str();
        let padded = amount(&format!("{high}0"))?;
        let bumped = amount(&high.replace(".0001", ".0002"))?;
        for (left, right, same) in [
            (text("01"), text("1.0"), false),
            (text("01"), text("01"), true),
            (text("1.0"), RuntimeValue::from_json_text("1.0")?, false),
            (amount(high)?, padded, true),
            (amount(high)?, bumped, false),
        ] {
            assert_eq!(values_match(&left, &right), same, "{left:?} {right:?}");
        }
        let encoded = encode_action_body(&amount(high)?, "exact-dec-key")?;
        assert!(encoded.contains(high), "{encoded}");
        Ok(())
    });
}

#[test]
fn load_packs_preserves_layers_refuses_duplicate_base_and_shares_budget() {
    use super::pack::PackLoadError as E;
    crate::test_support::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("core[.]b[a-z]{4}[.]entity"));
        let scratch = TempWorkspace::new("pack-layers")?;
        let pack = |path, id: &str| scratch.write(path, &json!([{ "artifactId": id }]).to_string());
        let base_a = pack("base-a.json", "core.a.entity")?;
        let base_b = pack("base-b.json", &generated)?;
        let app_spoof = PackInput::Artifacts(pack("app-spoof.json", "core.a.entity")?);
        let key = std::array::from_fn::<_, 32, _>(|i| if i == 0 { 88_u8 } else { 102 });
        let public = base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, key);
        for (id, valid) in [("rev.labels.entity", true), ("missing.entity", false)] {
            let config = format!(
                r#"{{"rootPublicKey":"{public}","protected":["{id}"],"baseline":{REVEAL_ROUTE_PACK}}}"#
            );
            let seal = super::serve_seal::load(&scratch.write("seal.json", &config)?);
            assert_eq!(seal.is_ok(), valid);
        }
        let load_error = |err| match err {
            E::Diagnostics(doc) => format!("load_packs diagnostics: {doc}"),
            E::Io(msg) => format!("load_packs io error: {msg}"),
        };
        let a = std::slice::from_ref(&base_a);
        let loaded = load_packs(a, Some(&app_spoof), "org_demo", "dev").map_err(load_error)?;
        let layers = (loaded.base.artifacts.len(), loaded.app_artifacts.len());
        assert_eq!(layers, (1, 1));
        let duplicate = load_packs(&[base_a.clone(), base_a.clone()], None, "org_demo", "dev");
        assert!(duplicate.is_err(), "duplicate base must fail closed");
        let cap = std::fs::metadata(&base_a)?.len().saturating_add(10);
        let limited =
            load_packs_with_budget(a, None, "org_demo", "dev", cap).map_err(load_error)?;
        let b = PackInput::Artifacts(base_b.clone());
        let swapped = [&limited.base, &loaded.base]
            .map(|l| l.replacement(&b, "org_demo", "dev", None).is_ok());
        assert_eq!(swapped, [false, true]);
        let both = load_packs_with_budget(&[base_a.clone(), base_b], None, "org_demo", "dev", cap);
        assert!(both.is_err(), "aggregate budget must fail closed");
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

#[test]
fn norn_dev_object_reveal_route_matrix() {
    crate::test_support::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("secret[a-z]{4}"));
        let scratch = TempWorkspace::new("dev-reveal-route")?;
        let pack = PackInput::Artifacts(scratch.write("pack.json", REVEAL_ROUTE_PACK)?);
        let dev = Dev::boot(&pack)?;
        let (cleared, staff) = (dev.who("c1", "cleared,member"), dev.who("s1", "member"));
        let seed = r#"{"input":{"item_id":"i1","secret":"top-val"},"idempotencyKey":"s1"}"#;
        let seed = seed.replace("top-val", &generated);
        let seeded = dev.post("/v1/actions/rev.seed:call", &cleared, &seed);
        assert_eq!(seeded.status, 200, "{}", seeded.body);
        let rev = r#"{"property":"secret","purpose":"check","idempotencyKey":"rk1"}"#;
        for (m, h, body, status, want) in [
            ("POST", &cleared[..], rev, 200, json!(generated)),
            ("POST", &staff[..], rev, 403, Value::Null),
            ("GET", &cleared[..], "", 405, Value::Null),
        ] {
            let resp = dev.req(m, "/v1/objects/rev.Item/i1/reveal", Q, h, body);
            let revealed = want.is_null() || at(&resp.body, "/value") == want;
            assert!(resp.status == status && revealed, "{m}: {}", resp.body);
        }
        Ok(())
    });
}

#[test]
fn norn_dev_serves_v2_views_live_and_withholds_uncleared_columns() {
    crate::test_support::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("clerk[a-z]{4}"));
        let pack = PackInput::Source(repo_root().join("fixtures/authoring_v2/sales/sales.ts"));
        let none = std::collections::BTreeSet::new();
        let scope = ("org_demo", "dev");
        let booted =
            super::boot_local_cell_with_seeds(scope, None, &[], Some(&pack), None, &[], &none);
        let dev = Dev::with(booted.map(|(cell, _)| cell))?;
        for (id, region, stage, amount, margin) in [
            ("o1", "north", "open", "120.50", "30.25"),
            ("o2", "north", "open", "79.50", "-5.00"),
            ("o3", "south", "open", "10.00", "1.00"),
            ("o4", "south", "shipped", "500.00", "90.00"),
        ] {
            let row = format!(
                r#"{{"region":"{region}","stage":"{stage}","amount":{amount},"margin":{margin}}}"#
            );
            let fields = RuntimeValue::from_json_text(row)?.as_object().cloned();
            let fields = fields.ok_or("seed row")?;
            let seeded = dev
                .cell
                .seed_object(("sales.SalesOrder", id), fields, Vec::new());
            seeded.map_err(|refusal| format_refusal(&refusal))?;
        }
        let (manager, clerk) = (dev.who("m1", "clerk,manager"), dev.who(&generated, "clerk"));
        let get = |view: &str, query: &str, h: &[(&str, &str)]| {
            let (path, query) = (format!("/v1/views/{view}"), format!("{Q}{query}"));
            let resp = dev.req("GET", &path, &query, h, "");
            let mut body = serde_json::from_str::<Value>(&resp.body).unwrap_or(Value::Null);
            let fields = body.as_object_mut().filter(|_| resp.status == 200);
            let version = fields.map(|fields| fields.remove("snapshotVersion"));
            let stamped = version.is_none_or(|read| read.as_ref().is_some_and(Value::is_u64));
            assert!(stamped, "{view}: {}", resp.body);
            (resp.status, body)
        };
        let (sum, mar) = ("sales.open_orders_summary", "sales.margin_by_region");
        let summary = json!({"viewId": sum, "limit": 20, "rows": [{"region": "north", "total": "200.00", "orders": 2, "largest": "120.50"}, {"region": "south", "total": "10.00", "orders": 1, "largest": "10.00"}]});
        let margin = json!({"viewId": mar, "limit": 1, "rows": [{"region": "north", "margin": "25.25"}], "fieldMarkings": {"margin": ["sales.margin"]}});
        assert_eq!(get(sum, "", &manager), (200, summary.clone()));
        assert_eq!(get(sum, "", &clerk), (200, summary));
        assert_eq!(get(mar, "&limit=1", &manager), (200, margin));
        let anonymous = [("x-norn-dev-token", dev.auth.token())];
        for (view, query, h, status, code) in [
            (mar, "", &clerk[..], 403, "view.withheld"),
            ("sales.nope", "", &manager[..], 404, "view.not_found"),
            (sum, "&limit=0", &manager[..], 400, "view.limit"),
            (sum, "", &anonymous[..], 403, ""),
        ] {
            let (got, body) = get(view, query, h);
            let coded = code.is_empty() || body["code"] == code;
            assert!(got == status && coded, "{view}{query}: {got} {body}");
        }
        Ok(())
    });
}

#[test]
fn i18n_extract_sync_and_check_then_dev_serves_rtl_labels_with_etag() {
    crate::test_support::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("owner[a-z]{4}"));
        use clap::Parser as _;
        let dir = tempfile::tempdir()?;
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
        let dev = Dev::boot(&PackInput::Source(app))?;
        let get = |locale: &str, cached: &str| {
            let ([t, a, r], query) = (dev.who(&generated, "owner"), format!("{Q}&locale={locale}"));
            let h = [t, a, r, ("if-none-match", cached)];
            dev.req("GET", "/v1/labels", &query, &h, "")
        };
        let served = get("ar-eg", "");
        let (body, status, etag) = (&served.body, served.status, served.etag.as_deref());
        let doc: Value = serde_json::from_str(body)?;
        let review = doc.pointer("/entries/objectType:sales.SalesOrder/review");
        let got = json!([status, etag, doc["locale"], doc["direction"], review]);
        let want = json!([200, doc["etag"], "ar-EG", "rtl", "needs_review"]);
        assert_eq!(got, want, "{body}");
        assert_eq!(get("ar-EG", etag.unwrap_or_default()).status, 304);
        Ok(())
    });
}

#[test]
fn norn_dev_grants_owned_rows_and_supertype_reads_for_granted_action() {
    crate::test_support::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("op[a-z]{4}"));
        let fixture = "crates/norn-authoring/tests/fixtures/v2/dx/rows_grants.ts";
        let dev = Dev::boot(&PackInput::Source(repo_root().join(fixture)))?;
        let (op, owner) = (dev.who(&generated, "operator"), dev.who("own1", "owner"));
        let fill = r#"{"idempotencyKey":"k1","input":{"ids":{"order":"o1"},"input":{"lines":[{"qty":2,"sku":"A"},{"qty":3,"sku":"B"}]}}}"#;
        let commit = dev.post("/v1/actions/rows_grants.fill:call", &op, fill);
        assert_eq!(commit.status, 200, "{}", commit.body);
        for (path, h, status, items) in [
            ("Order/o1", &op[..], 200, None),
            ("OrderLine", &op[..], 200, Some(2)),
            ("OtherLine", &op[..], 403, None),
            ("OtherLine", &owner[..], 200, Some(0)),
        ] {
            let resp = dev.get(&format!("/v1/objects/rows_grants.{path}"), h);
            let count = at(&resp.body, "/records").as_array().map(Vec::len);
            let listed = items.is_none() || count == items;
            assert!(resp.status == status && listed, "{path}: {}", resp.body);
        }
        Ok(())
    });
}

#[test]
fn local_cell_honors_manifest_foundation_strips_stubs_and_fires_v2_timer() {
    crate::test_support::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("clerk[a-z]{4}"));
        let dir = tempfile::tempdir()?;
        let app = dir.path().join("timer_app");
        std::fs::create_dir_all(app.join("src"))?;
        let manifest = r#"{"sources":["src"],"foundation":true,"scope":{"orgId":"org_demo","environmentId":"dev"}}"#;
        std::fs::write(app.join("norn.json"), manifest)?;
        let till = "import { E, Norn, T } from \"@norn/authoring/v2\"\nexport const till = Norn.domain({ namespace: \"till\", version: \"1.0.0\", scope: [\"org\", \"environment\"], access: \"till.desk\" })\nexport const Ticket = Norn.object(till, { name: \"Ticket\", implements: [\"source.Synced\"], properties: { id: T.text({ maxBytes: 64 }) }, lifecycle: { states: [\"open\", \"pending\", \"expired\"], initial: \"open\" } })\nexport const NotOpen = Norn.refusal(till, { code: \"not_open\", status: \"conflict\" })\nexport const NotPending = Norn.refusal(till, { code: \"not_pending\", status: \"conflict\" })\nexport const openTicket = Norn.action(till, { id: \"open\", produces: { ticket: Ticket }, decide: (_ctx) => ({ refuse: [], write: { ticket: { id: E.text(\"t1\"), status: \"open\" } } }) })\nexport const expire = Norn.action(till, { id: \"expire\", pins: { ticket: Ticket }, refusal: [NotPending], decide: (ctx) => ({ refuse: [Norn.refuseIf(ctx.ticket.status !== \"pending\", NotPending)], write: { ticket: { status: \"expired\" } } }) })\nexport const hold = Norn.action(till, { id: \"hold\", pins: { ticket: Ticket }, refusal: [NotOpen], timers: [{ id: \"auto_expire\", after: \"PT1H\", action: expire }], decide: (ctx) => ({ refuse: [Norn.refuseIf(ctx.ticket.status !== \"open\", NotOpen)], write: { ticket: { status: \"pending\" } } }) })\nexport const desk = Norn.access(till, { id: \"desk\", roles: [\"clerk\"] })\n";
        std::fs::write(app.join("src/till.ts"), till)?;
        let pack = PackInput::Source(app);
        let dev = Dev::boot_at(Some(1_000), &[], &pack)?;
        let clerk = dev.who(&generated, "clerk");
        for (a, k) in [("till.open", "k1"), ("till.hold", "k2")] {
            let body = format!(r#"{{"idempotencyKey":"{k}","input":{{"ids":{{"ticket":"t1"}}}}}}"#);
            let r = dev.post(&format!("/v1/actions/{a}:call"), &clerk, &body);
            assert_eq!(r.status, 200, "{a}: {}", r.body);
        }
        let due = dev.cell.next_due_timer().map_err(|r| r.message)?;
        let advanced = dev.cell.advance_clock_to(3_601_001);
        assert_eq!((due, advanced), (Some(3_601_001), 3_601_001));
        assert_eq!(dev.cell.run_due_timers().map_err(|r| r.message)?.timers, 1);
        let ticket = dev.get("/v1/objects/till.Ticket/t1", &clerk);
        let expired = (ticket.status, at(&ticket.body, "/values/status"));
        assert_eq!(expired, (200, json!("expired")));
        assert_eq!(dev.cell.next_due_timer().map_err(|r| r.message)?, None);
        use norn_api::timers::{TIMER_PRINCIPAL, TIMER_ROLE};
        let expire = r#"{"idempotencyKey":"k3","input":{"ids":{"ticket":"t1"}}}"#;
        let spoof = dev.who(TIMER_PRINCIPAL, TIMER_ROLE);
        let spoofed = dev.post("/v1/actions/till.expire:call", &spoof, expire);
        assert_eq!(spoofed.status, 403);
        Ok(())
    });
}

#[test]
fn mount_projects_only_readable_views_and_prunes_what_a_narrower_caller_loses() {
    crate::test_support::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("viewer,[a-z]{8}"));
        let dir = tempfile::tempdir()?;
        let out = dir.path().join("nornfs");
        let src = repo_root().join("fixtures/authoring_v2/sales/sales.ts");
        let mount = |roles: &str, out: &std::path::Path| {
            let (src, at) = (src.display(), out.display());
            let argv = format!(
                "norn mount --json --org org_demo --env dev --out {at} --actor-roles {roles} --source {src}"
            );
            let cli = <crate::Cli as clap::Parser>::try_parse_from(argv.split(' '));
            cli.map(|cli| crate::run(cli.command))
        };
        let view = out.join("views/sales/open_orders_summary.ts");
        let narrow = generated.as_str();
        for (roles, readable) in [("clerk", true), (narrow, false), ("clerk", true)] {
            let output = mount(roles, &out)?;
            let projected = output.exit_code == 0 && view.is_file() == readable;
            assert!(projected, "{roles}: {}", output.stderr);
        }
        assert!(out.join("manifest.json").is_file() && mount("clerk", dir.path())?.exit_code != 0);
        let foreign = dir.path().join("foreign");
        std::fs::create_dir(&foreign)?;
        let listing = r#"{"files":{"main.js":"abc"}}"#;
        std::fs::write(foreign.join("manifest.json"), listing)?;
        std::fs::write(foreign.join("main.js"), "keep")?;
        assert!(mount("clerk", &foreign)?.exit_code != 0 && foreign.join("main.js").is_file());
        Ok(())
    });
}
