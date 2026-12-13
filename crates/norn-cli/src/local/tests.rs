use super::dev_auth::DevAuth;
use super::dev_server::{DevPackArgs, dev_app_pack, dispatch_http_request, parse_bind};
use super::http_wire::{HttpRequest, HttpResponse, percent_decode_path, percent_decode_query};
use super::pack::{PackInput, load_packs, load_packs_with_budget};
use super::scenario::encode_action_body;
use super::scenario_assert::values_match;
use super::serve::{DEFAULT_BIND, ServeState, dispatch_serve, finish, prepare_data_dir};
use super::serve_auth::{ServeAuth, StaticToken, check_auth_config, read_token_file};
use super::{BootFailure, boot_durable_cell, boot_local_cell, format_refusal};
use crate::test_support::{TempWorkspace, repo_root};
use norn_api::local_cell::{LocalActor, LocalCell};
use norn_ir::RuntimeValue;
use norn_testkit::hegel::generators as gs;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::error::Error;
use std::path::PathBuf;

type TestResult = Result<(), Box<dyn Error>>;

const TEST_DEV_TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn boot_err(failure: BootFailure) -> String {
    let out = failure.into_output();
    [out.stdout, out.stderr]
        .into_iter()
        .find(|s| !s.is_empty())
        .unwrap_or_default()
}

fn crm_source_path() -> PathBuf {
    repo_root().join("tools/norn-ts/fixtures/definitions/crm.source.ts")
}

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
    let (org_id, environment_id) = (Some("org_demo".to_owned()), Some("dev".to_owned()));
    let query = norn_api::actions::ActionQuery {
        org_id,
        environment_id,
        version: None,
    };
    let actor = LocalActor::new("m1", vec!["member".to_owned()]);
    let body = json!({"input": {"account_id": id}, "idempotencyKey": format!("seed-{id}")});
    let body = body.to_string();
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
        let (cell, auth) = (cell.map_err(boot_err)?, DevAuth::with_token(TEST_DEV_TOKEN));
        Ok(Self { cell, auth })
    }

    fn boot(pack: &PackInput) -> Result<Self, String> {
        Self::boot_at(None, &[], pack)
    }

    fn boot_at(clock: Option<u64>, base: &[PathBuf], pack: &PackInput) -> Result<Self, String> {
        let cell = boot_local_cell("org_demo", "dev", clock, None, base, Some(pack));
        Self::with(cell)
    }

    fn who<'a>(&'a self, actor: &'a str, roles: &'a str) -> [(&'a str, &'a str); 3] {
        who(self.auth.token(), actor, roles)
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

fn who<'a>(token: &'a str, actor: &'a str, roles: &'a str) -> [(&'a str, &'a str); 3] {
    let token = ("x-norn-dev-token", token);
    [token, ("x-norn-actor", actor), ("x-norn-roles", roles)]
}

fn at(body: &str, pointer: &str) -> Value {
    let doc = serde_json::from_str::<Value>(body).unwrap_or(Value::Null);
    doc.pointer(pointer).cloned().unwrap_or(Value::Null)
}

fn make_http_request(m: &str, p: &str, q: &str, h: &[(&str, &str)], b: &str) -> HttpRequest {
    let mut headers: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (key, value) in h {
        headers
            .entry(key.to_ascii_lowercase())
            .or_default()
            .push((*value).to_owned());
    }
    let [method, path, query, body] = [m, p, q, b].map(str::to_owned);
    HttpRequest {
        method,
        path,
        query,
        headers,
        body,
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
        let (source, artifacts) = (None, None);
        let bare = DevPackArgs { source, artifacts };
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
#[test]
fn token_files_admit_only_owner_only_single_line_secrets() {
    use std::os::unix::fs::PermissionsExt as _;
    crate::test_support::assert_hegel(32, |tc| {
        let body = tc.draw(gs::from_regex("[!-~]{10,24}[ \t]?[!-~]{0,8}\r?\n?"));
        let mode = tc.draw(gs::integers::<u32>().min_value(0o400).max_value(0o777));
        let scratch = TempWorkspace::new("token-file")?;
        let path = scratch.write("token", &body)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode))?;
        let line = body.strip_suffix('\n').unwrap_or(&body);
        let line = line.strip_suffix('\r').unwrap_or(line);
        let blank = line
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control());
        let admitted = mode & 0o077 == 0 && line.len() >= 16 && !blank;
        assert_eq!(
            read_token_file(&path).ok().as_deref(),
            admitted.then_some(line)
        );
        if admitted {
            let token = StaticToken::load(&path)?;
            assert!(token.verify(line) && !token.verify(&format!("{line}x")) && !token.verify(""));
        }
        assert!(read_token_file(scratch.path()).is_err());
        Ok(())
    });
}

#[cfg(unix)]
struct Served {
    state: ServeState,
    dev: DevAuth,
}

#[cfg(unix)]
impl Served {
    fn call(
        &self,
        cell: &LocalCell,
        m: &str,
        p: &str,
        h: &[(&str, &str)],
        b: &str,
    ) -> HttpResponse {
        dispatch_serve(cell, &self.state, &make_http_request(m, p, Q, h, b))
    }

    fn parity(&self, cell: &LocalCell, m: &str, p: &str, h: &[(&str, &str)], b: &str) -> u16 {
        let served = self.call(cell, m, p, h, b);
        let local = dispatch_http_request(cell, &self.dev, &make_http_request(m, p, Q, h, b));
        assert_eq!(
            (served.status, &served.body),
            (local.status, &local.body),
            "{m} {p} {h:?}"
        );
        served.status
    }

    fn json(
        &self,
        cell: &LocalCell,
        m: &str,
        p: &str,
        h: &[(&str, &str)],
        b: &str,
    ) -> Result<Value, String> {
        let response = self.call(cell, m, p, h, b);
        match serde_json::from_str::<Value>(&response.body) {
            Ok(doc) if response.status == 200 => Ok(doc),
            _ => Err(format!("{m} {p}: {} {}", response.status, response.body)),
        }
    }

    fn install(&self, cell: &LocalCell, admin: &[(&str, &str)]) -> Result<Value, String> {
        let staging = "/v1/definitions:stage";
        let bundle = format!(r#"{{"artifacts":{REVEAL_ROUTE_PACK}}}"#);
        let digest = norn_api::uploads::sha256_hex(bundle.as_bytes());
        let begin = format!(r#"{{"totalParts":1,"expectedSha256":"{digest}"}}"#);
        let sid = self.json(cell, "POST", staging, admin, &begin)?["stageId"].clone();
        let stage = format!("{staging}/{}", sid.as_str().ok_or("stageId")?);
        let part = json!({ "data": bundle }).to_string();
        self.json(cell, "PUT", &format!("{stage}/parts/0"), admin, &part)?;
        let admitted = self.json(cell, "POST", &format!("{stage}:admit"), admin, "")?;
        let install = json!({ "expectedVersion": admitted.pointer("/plan/baseVersion") });
        let installed = self.json(
            cell,
            "POST",
            &format!("{stage}:install"),
            admin,
            &install.to_string(),
        )?;
        Ok(installed["installed"].clone())
    }
}

#[cfg(unix)]
fn reopen(path: &std::path::Path) -> Result<LocalCell, String> {
    boot_durable_cell(("org_demo", "dev"), None, path, &[], None, None).map_err(boot_err)
}

#[cfg(unix)]
#[test]
fn oracle_durable_serve_cell_bootstraps_by_staging_survives_restart_and_matches_dev_routes() {
    use std::os::unix::fs::PermissionsExt as _;
    crate::test_support::assert_hegel(4, |tc| {
        let item = tc.draw(gs::from_regex("i[a-z0-9]{1,8}"));
        let object = format!("/v1/objects/rev.Item/{item}");
        let scratch = TempWorkspace::new("sqlite-persist")?;
        let db_path = prepare_data_dir(&scratch.path().join("data"))?;
        let secret = super::dev_auth::generate_random_hex_token()?;
        let tok = scratch.write("token", &format!("{secret}\n"))?;
        std::fs::set_permissions(&tok, std::fs::Permissions::from_mode(0o600))?;
        let (token, host) = (Some(StaticToken::load(&tok)?), None);
        let dev = DevAuth::with_token(secret.clone());
        let state = ServeState::new(ServeAuth { token, host }, "0.0.0.0:1".parse()?);
        let s = Served { state, dev };
        let as_ = |actor, roles| who(&secret, actor, roles);
        let (admin, viewer) = (as_("op", "admin"), as_("v1", "viewer"));
        let cleared = as_("c1", "cleared,member");
        let bearer = format!("Bearer {secret}");
        let bare = [("authorization", bearer.as_str())];
        let with_actor = [bare[0], ("x-norn-actor", "op"), ("x-norn-roles", "admin")];
        let rep = [
            ("x-norn-represents-type", "rev.Item"),
            ("x-norn-represents-key", item.as_str()),
        ];
        let with_rep = [bare[0], rep[0], rep[1]];
        let forged = secret.chars().skip(1).collect::<String>();
        let cell = reopen(&db_path)?;
        let caps = "/v1/capabilities";
        let probes: [(&str, &[(&str, &str)]); 7] = [
            ("/healthz", &[]),
            ("/readyz", &[]),
            (caps, &[]),
            (caps, &[("authorization", "Bearer x")]),
            (caps, &[("x-norn-dev-token", forged.as_str())]),
            (caps, &bare),
            (caps, &admin),
        ];
        let statuses = probes.map(|(p, h)| s.call(&cell, "GET", p, h, "").status);
        assert_eq!(statuses, [200, 503, 401, 401, 401, 200, 200]);
        let refused: [(&str, &[(&str, &str)]); 5] = [
            ("POST", &bare),
            ("POST", &viewer),
            ("POST", &with_actor),
            ("POST", &with_rep),
            ("GET", &admin),
        ];
        let refused = refused.map(|(m, h)| s.parity(&cell, m, "/v1/definitions:stage", h, "{}"));
        assert_eq!(refused, [403, 403, 400, 400, 405]);
        assert_eq!(s.install(&cell, &admin)?, json!(true));
        let seed = json!({"input":{"item_id":item,"secret":"top-val"},"idempotencyKey":"s1"});
        let (call, seed) = ("/v1/actions/rev.seed:call", seed.to_string());
        s.json(&cell, "POST", call, &cleared, &seed)?;
        let version = s.json(&cell, "GET", "/readyz", &[], "")?["definitionsVersion"].clone();
        assert!(version.is_u64(), "{version}");
        let reads: [(&str, &[(&str, &str)]); 5] = [
            ("/v1/defs", &admin),
            ("/v1/actions", &cleared),
            (object.as_str(), &cleared),
            (object.as_str(), &viewer),
            ("/v1/defs", &bare),
        ];
        let statuses = reads.map(|(p, h)| s.parity(&cell, "GET", p, h, ""));
        assert_eq!(statuses, [200, 200, 200, 403, 403]);
        let backup = scratch.path().join("data/backups/cell-0.db");
        LocalCell::backup_file(&db_path, &backup).map_err(|r| format_refusal(&r))?;
        assert_eq!(finish(&cell)?.exit_code, 0);
        drop(cell);
        for path in [&backup, &db_path] {
            let reopened = reopen(path)?;
            let ready = s.json(&reopened, "GET", "/readyz", &[], "")?["definitionsVersion"].clone();
            let read = s.call(&reopened, "GET", &object, &cleared, "").status;
            assert_eq!((ready, read), (version.clone(), 200), "{path:?}");
        }
        s.state.begin_shutdown();
        let reopened = reopen(&db_path)?;
        let stopping = s.call(&reopened, "GET", "/readyz", &[], "").status;
        assert_eq!((stopping, finish(&reopened)?.exit_code), (503, 0));
        Ok(())
    });
}

const REVEAL_ROUTE_PACK: &str = include_str!("../../tests/fixtures/reveal_route_pack.json");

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
