use super::dev_auth::DevAuth;
use super::dev_server::{DevPackArgs, dev_app_pack, dispatch_http_request, parse_bind};
use super::http_wire::{HttpRequest, HttpResponse, percent_decode_path, percent_decode_query};
use super::pack::{PackInput, load_packs, load_packs_with_budget};
use super::scenario::encode_action_body;
use super::scenario_assert::values_match;
use super::serve::{DEFAULT_BIND, ServeState, dispatch_serve, finish, prepare_data_dir};
use super::serve_auth::{ServeAuth, StaticToken, check_auth_config, read_token_file};
use super::{BootFailure, boot_durable_cell, format_refusal};
use crate::test_support::{TempWorkspace, range, repo_root, rx};
use norn_api::local_cell::LocalCell;
use norn_ir::RuntimeValue;
use norn_testkit::hegel::generators as gs;
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn boot_err(failure: BootFailure) -> String {
    let o = failure.into_output();
    if o.stdout.is_empty() {
        o.stderr
    } else {
        o.stdout
    }
}

const Q: &str = "orgId=org_demo&environmentId=dev";

fn who<'a>(token: &'a str, actor: &'a str, roles: &'a str) -> [(&'a str, &'a str); 3] {
    [
        ("x-norn-dev-token", token),
        ("x-norn-actor", actor),
        ("x-norn-roles", roles),
    ]
}

fn make_http_request(
    method: &str,
    path: &str,
    query: &str,
    raw_headers: &[(&str, &str)],
    body: &str,
) -> HttpRequest {
    let mut headers: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (key, value) in raw_headers {
        headers
            .entry(key.to_ascii_lowercase())
            .or_default()
            .push((*value).to_owned());
    }
    let [method, path, query, body] = [method, path, query, body].map(str::to_owned);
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
fn percent_decoding_keeps_literal_plus_in_paths_and_spaces_in_queries() {
    crate::test_support::assert_hegel(64, |tc| {
        let raw = rx(&tc, "[a-z+]{0,5}( [a-z+]{0,5}){0,2}");
        let enc = raw.replace(' ', "%20");
        assert_eq!(percent_decode_path(&enc)?, raw);
        assert_eq!(percent_decode_query(&enc)?, raw.replace('+', " "));
        let bad = rx(&tc, "[a-z]{0,4}%[G-Z][0-9A-F]");
        assert!(percent_decode_path(&bad).is_err());
        Ok(())
    });
}

#[test]
fn scenario_assert_preserves_exact_decimals_and_distinguishes_numeric_strings() {
    crate::test_support::assert_hegel(16, |tc| {
        let int_part = rx(&tc, "[1-9][0-9]{15,19}");
        let frac = rx(&tc, "[0-9]{3}");
        let last = tc.draw(gs::integers::<u8>().min_value(1).max_value(8));
        let zeros = range(&tc, 1, 4);
        let high = format!("{int_part}.{frac}{last}");
        let next = format!("{int_part}.{frac}{}", last.saturating_add(1));
        let text = |s: &str| RuntimeValue::String(s.to_owned());
        let amt = |s: &str| RuntimeValue::from_json_text(format!(r#"{{"amount":{s}}}"#));
        let padded = amt(&format!("{high}{}", "0".repeat(zeros)))?;
        for (l, r, same) in [
            (text("01"), text("1.0"), false),
            (text("01"), text("01"), true),
            (text(&high), RuntimeValue::from_json_text(&high)?, false),
            (amt(&high)?, padded, true),
            (amt(&high)?, amt(&next)?, false),
        ] {
            assert_eq!(values_match(&l, &r), same);
        }
        assert!(encode_action_body(&amt(&high)?, "exact-dec-key")?.contains(&high));
        Ok(())
    });
}

#[test]
fn load_packs_preserves_layers_refuses_duplicate_base_and_shares_budget() {
    use super::pack::PackLoadError as E;
    crate::test_support::assert_hegel(8, |tc| {
        let (a_id, b_id) = (
            rx(&tc, "core[.]a[a-z]{3,6}[.]entity"),
            rx(&tc, "core[.]b[a-z]{3,6}[.]entity"),
        );
        let (org, env) = (rx(&tc, "org_[a-z]{3,6}"), rx(&tc, "[a-z]{3,6}"));
        let slack = u64::try_from(range(&tc, 1, 16))?;
        let scratch = TempWorkspace::new("pack-layers")?;
        let pack = |p, id: &str| scratch.write(p, &json!([{ "artifactId": id }]).to_string());
        let (base_a, base_b) = (pack("base-a.json", &a_id)?, pack("base-b.json", &b_id)?);
        let app_spoof = PackInput::Artifacts(pack("app-spoof.json", &a_id)?);
        let key = std::array::from_fn::<_, 32, _>(|i| if i == 0 { 88_u8 } else { 102 });
        let pub_k = base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, key);
        for (id, valid) in [("rev.labels.entity", true), (b_id.as_str(), false)] {
            let cfg = format!(
                r#"{{"rootPublicKey":"{pub_k}","protected":["{id}"],"baseline":{REVEAL_ROUTE_PACK}}}"#
            );
            assert_eq!(
                super::serve_seal::load(&scratch.write("seal.json", &cfg)?).is_ok(),
                valid
            );
        }
        let err = |e| match e {
            E::Diagnostics(d) | E::Io(d) => d,
        };
        let a = std::slice::from_ref(&base_a);
        let loaded = load_packs(a, Some(&app_spoof), &org, &env).map_err(err)?;
        assert_eq!(
            (loaded.base.artifacts.len(), loaded.app_artifacts.len()),
            (1, 1)
        );
        assert!(load_packs(&[base_a.clone(), base_a.clone()], None, &org, &env).is_err());
        let cap = std::fs::metadata(&base_a)?.len().saturating_add(slack);
        let lim = load_packs_with_budget(a, None, &org, &env, cap).map_err(err)?;
        let b = PackInput::Artifacts(base_b.clone());
        assert_eq!(
            [&lim.base, &loaded.base].map(|l| l.replacement(&b, &org, &env, None).is_ok()),
            [false, true]
        );
        assert!(load_packs_with_budget(&[base_a, base_b], None, &org, &env, cap).is_err());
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
        let admitted = mode.trailing_zeros() >= 6 && line.len() >= 16 && !blank;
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
        let item = tc.draw(gs::from_regex("i[a-z0-9]{1,8}").fullmatch(true));
        let secret_val = tc.draw(gs::from_regex("val-[a-z0-9]{3,12}").fullmatch(true));
        let idem = tc.draw(gs::from_regex("k[a-z0-9]{2,8}").fullmatch(true));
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
        let seed = json!({"input":{"item_id":item,"secret":secret_val},"idempotencyKey":idem});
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
    crate::test_support::assert_hegel(4, |tc| {
        let (org, env) = (rx(&tc, "org_[a-z]{3,6}"), rx(&tc, "[a-z]{3,6}"));
        let (narrow, ffile) = (rx(&tc, "viewer,[a-z]{4,10}"), rx(&tc, "[a-z]{3,8}[.]js"));
        let dir = tempfile::tempdir()?;
        let out = dir.path().join("nornfs");
        let src = repo_root().join("fixtures/authoring_v2/sales/sales.ts");
        let mount = |roles: &str, out: &std::path::Path| {
            let (s, at) = (src.display(), out.display());
            let argv = format!(
                "norn mount --json --org {org} --env {env} --out {at} --actor-roles {roles} --source {s}"
            );
            <crate::Cli as clap::Parser>::try_parse_from(argv.split(' '))
                .map(|cli| crate::run(cli.command))
        };
        let view = out.join("views/sales/open_orders_summary.ts");
        for (roles, readable) in [("clerk", true), (narrow.as_str(), false), ("clerk", true)] {
            let o = mount(roles, &out)?;
            assert!(
                o.exit_code == 0 && view.is_file() == readable,
                "{roles}: {}",
                o.stderr
            );
        }
        assert!(out.join("manifest.json").is_file() && mount("clerk", dir.path())?.exit_code != 0);
        let foreign = dir.path().join("foreign");
        std::fs::create_dir(&foreign)?;
        let list = json!({"files": {&ffile: "abc"}}).to_string();
        std::fs::write(foreign.join("manifest.json"), list)?;
        std::fs::write(foreign.join(&ffile), "keep")?;
        assert!(mount("clerk", &foreign)?.exit_code != 0 && foreign.join(&ffile).is_file());
        Ok(())
    });
}
