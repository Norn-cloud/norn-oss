use super::dev_auth::DevAuth;
use super::dev_server::{DevPackArgs, dev_app_pack, dispatch_http_request, parse_bind};
use super::http_wire::{HttpRequest, HttpResponse, percent_decode_path, percent_decode_query};
use super::pack::{PackInput, load_packs, load_packs_with_budget};
use super::scenario::encode_action_body;
use super::scenario_assert::values_match;
use super::serve::{DEFAULT_BIND, ServeState, dispatch_serve, finish, prepare_data_dir};
use super::serve_auth::{ServeAuth, StaticToken, check_auth_config, read_token_file};
use super::serve_live::{Connection, send_live_messages};
use super::{BootFailure, boot_durable_cell, format_refusal};
use crate::test_support::{TempWorkspace, range, repo_root, rx};
use norn_api::live::{Outgoing, Text};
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
        for bits in 0..16 {
            let (token, key, issuer, oidc) =
                (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0, bits & 8 != 0);
            let (jwks, iss, oidc_iss) = (
                key.then_some("https://i/j"),
                issuer.then_some("https://i"),
                oidc.then_some("https://oidc.example"),
            );
            let allowed = (!oidc || (!key && !issuer)) && (key == issuer) && (token || key || oidc);
            assert_eq!(
                check_auth_config(token, jwks, iss, oidc_iss).is_ok(),
                allowed
            );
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
const Q_OTHER: &str = "orgId=org_other&environmentId=dev";

#[cfg(unix)]
const SERVE_REV_V2_TS: &str = r#"
import { Norn, T, marking } from "@norn/authoring/v2"

export const rev = Norn.domain({
  namespace: "rev",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "rev.desk",
})

export const Item = Norn.object(rev, {
  name: "Item",
  implements: ["inventory.Item"],
  properties: {
    label: T.text({ maxBytes: 64 }),
    secret: marking("rev.secret", T.text({ maxBytes: 64 })),
  },
})

export const seed = Norn.action(rev, {
  id: "seed",
  produces: { item: Item },
  input: {
    label: Item.properties.label,
    secret: Item.properties.secret,
  },
  decide: (ctx) => ({
    write: { item: { label: ctx.input.label, secret: ctx.input.secret } },
  }),
})

export const rename = Norn.action(rev, {
  id: "rename",
  pins: { item: Item },
  input: {
    label: Item.properties.label,
  },
  decide: (ctx) => ({
    write: { item: { label: ctx.input.label } },
  }),
})

export const desk = Norn.access(rev, {
  id: "desk",
  grants: {
    cleared: [seed],
    member: [rename],
  },
  reveal: {
    cleared: ["rev.secret"],
  },
})
"#;

#[cfg(unix)]
const SERVE_REV_BAD_V2_TS: &str = r#"
import { Norn, T } from "@norn/authoring/v2"

export const rev = Norn.domain({
  namespace: "rev",
  version: "2.0.0",
  scope: ["org", "environment"],
  access: "rev.desk",
})

export const Item = Norn.object(rev, {
  name: "Item",
  implements: ["inventory.Item"],
  properties: {
    label: T.text({ maxBytes: 64 }),
  },
})

export const rename = Norn.action(rev, {
  id: "rename",
  pins: { item: Item },
  input: {
    label: Item.properties.label,
  },
  decide: (ctx) => ({
    write: { item: { label: ctx.input.label } },
  }),
})

export const desk = Norn.access(rev, {
  id: "desk",
  grants: {
    member: [rename],
  },
})
"#;

#[cfg(unix)]
fn compile_v2(
    scratch: &TempWorkspace,
    name: &str,
    source: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let path = scratch.write(name, source)?;
    crate::authoring::compile_source_to_json(&path, "org_demo", "dev", false, None).map_err(
        |failure| {
            let out = failure.into_output();
            let text = if out.stdout.is_empty() {
                out.stderr
            } else {
                out.stdout
            };
            text.into()
        },
    )
}

#[cfg(unix)]
struct Served {
    state: ServeState,
    dev: DevAuth,
}

#[cfg(unix)]
impl Served {
    fn call_scoped(
        &self,
        cell: &LocalCell,
        query: &str,
        (method, path): (&str, &str),
        headers: &[(&str, &str)],
        body: &str,
    ) -> HttpResponse {
        dispatch_serve(
            cell,
            &self.state,
            &make_http_request(method, path, query, headers, body),
        )
    }

    fn call(
        &self,
        cell: &LocalCell,
        m: &str,
        p: &str,
        h: &[(&str, &str)],
        b: &str,
    ) -> HttpResponse {
        self.call_scoped(cell, Q, (m, p), h, b)
    }

    fn parity_scoped(
        &self,
        cell: &LocalCell,
        query: &str,
        (method, path): (&str, &str),
        headers: &[(&str, &str)],
        body: &str,
    ) -> u16 {
        let served = self.call_scoped(cell, query, (method, path), headers, body);
        let local = dispatch_http_request(
            cell,
            &self.dev,
            &make_http_request(method, path, query, headers, body),
        );
        assert_eq!(
            (served.status, &served.body),
            (local.status, &local.body),
            "{method} {path}?{query} {headers:?}"
        );
        served.status
    }

    fn parity(&self, cell: &LocalCell, m: &str, p: &str, h: &[(&str, &str)], b: &str) -> u16 {
        self.parity_scoped(cell, Q, (m, p), h, b)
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

    fn reviewed(
        &self,
        cell: &LocalCell,
        admin: &[(&str, &str)],
        artifacts: &str,
        version: u64,
    ) -> Result<String, String> {
        let context = "a".repeat(64);
        let mut body = json!({
            "artifacts": serde_json::from_str::<Value>(artifacts).map_err(|e| e.to_string())?,
            "impactContext": context, "expectedVersion": version
        });
        let (plan, apply) = ("/v1/cell/definitions:plan", "/v1/cell/definitions:apply");
        let preview = self.json(cell, "POST", plan, admin, &body.to_string())?;
        assert!(preview.get("checkedObjects").is_none());
        assert_eq!(
            self.call(cell, "POST", apply, admin, &body.to_string())
                .status,
            400
        );
        let pin = preview["impactSnapshot"].as_str().ok_or("impactSnapshot")?;
        assert_eq!(pin.len(), 64);
        body["expectedSnapshot"] = json!(pin);
        let reviewed = body.to_string();
        assert_eq!(self.json(cell, "POST", plan, admin, &reviewed)?, preview);
        body["impactContext"] = json!("b".repeat(64));
        assert_eq!(
            self.call(cell, "POST", apply, admin, &body.to_string())
                .status,
            409
        );
        Ok(reviewed)
    }

    fn install(
        &self,
        cell: &LocalCell,
        admin: &[(&str, &str)],
        artifacts: &str,
    ) -> Result<u64, String> {
        let plan_path = "/v1/cell/definitions:plan";
        let apply_path = "/v1/cell/definitions:apply";
        let plan_body = format!(r#"{{"artifacts":{artifacts}}}"#);
        assert_eq!(self.parity(cell, "POST", plan_path, admin, &plan_body), 200);
        let plan = self.json(cell, "POST", plan_path, admin, &plan_body)?;
        let base_version = plan["baseVersion"].as_u64().ok_or("baseVersion")?;
        assert_eq!(plan["unchanged"], json!(false));
        assert_eq!(plan["newObjectTypes"], json!(["rev.Item"]));
        let stale_body = format!(r#"{{"artifacts":{artifacts},"expectedVersion":999}}"#);
        assert_eq!(
            [
                self.parity(cell, "POST", apply_path, admin, &plan_body),
                self.parity(cell, "POST", apply_path, admin, &stale_body),
                self.parity_scoped(cell, Q_OTHER, ("POST", plan_path), admin, &plan_body),
            ],
            [400, 409, 403]
        );
        let apply_body = self.reviewed(cell, admin, artifacts, base_version)?;
        let applied = self.json(cell, "POST", apply_path, admin, &apply_body)?;
        assert_eq!(applied["outcome"], json!("installed"));
        let version = applied["definitionsVersion"]
            .as_u64()
            .ok_or("definitionsVersion")?;
        let unchanged_body = format!(r#"{{"artifacts":{artifacts},"expectedVersion":{version}}}"#);
        let unchanged = self.json(cell, "POST", apply_path, admin, &unchanged_body)?;
        assert_eq!(
            (
                &unchanged["outcome"],
                unchanged["definitionsVersion"].as_u64()
            ),
            (&json!("unchanged"), Some(version))
        );
        Ok(version)
    }
}

#[cfg(unix)]
fn reopen(path: &std::path::Path) -> Result<LocalCell, String> {
    boot_durable_cell(("org_demo", "dev"), None, path, &[], None, None).map_err(boot_err)
}

#[cfg(unix)]
struct ServedActors<'a> {
    admin: [(&'a str, &'a str); 3],
    viewer: [(&'a str, &'a str); 3],
    cleared: [(&'a str, &'a str); 3],
    member: [(&'a str, &'a str); 3],
    bare: [(&'a str, &'a str); 1],
}

#[cfg(unix)]
struct PersistedExpect {
    version: u64,
    seed_body: String,
    committed: Value,
    reveal_body: String,
    revealed: Value,
}

#[cfg(unix)]
fn assert_pre_install_routes(
    s: &Served,
    cell: &LocalCell,
    actors: &ServedActors<'_>,
    forged: &str,
    item: &str,
) {
    let with_actor = [
        actors.bare[0],
        ("x-norn-actor", "op"),
        ("x-norn-roles", "admin"),
    ];
    let with_rep = [
        actors.bare[0],
        ("x-norn-represents-type", "rev.Item"),
        ("x-norn-represents-key", item),
    ];
    let openapi = "/v1/openapi.json";
    let probes: [(&str, &[(&str, &str)]); 7] = [
        ("/healthz", &[]),
        ("/readyz", &[]),
        (openapi, &[]),
        (openapi, &[("authorization", "Bearer x")]),
        (openapi, &[("x-norn-dev-token", forged)]),
        (openapi, &actors.bare),
        (openapi, &actors.admin),
    ];
    let statuses = probes.map(|(p, h)| s.call(cell, "GET", p, h, "").status);
    assert_eq!(statuses, [200, 503, 401, 401, 401, 200, 200]);
    assert_eq!(
        [
            s.parity(cell, "GET", "/v1/capabilities", &actors.admin, ""),
            s.parity(cell, "POST", "/v1/definitions:stage", &actors.admin, "{}"),
            s.parity(cell, "GET", "/v1/actions", &actors.cleared, ""),
            s.parity(
                cell,
                "POST",
                "/v1/actions/rev.seed:call",
                &actors.cleared,
                "{}"
            ),
        ],
        [404, 404, 404, 404]
    );
    for route in ["/v1/cell/definitions:plan", "/v1/cell/definitions:apply"] {
        let refused: [(&str, &[(&str, &str)]); 5] = [
            ("POST", &actors.bare),
            ("POST", &actors.viewer),
            ("POST", &with_actor),
            ("POST", &with_rep),
            ("GET", &actors.admin),
        ];
        let refused = refused.map(|(m, h)| s.parity(cell, m, route, h, "{}"));
        assert_eq!(refused, [403, 403, 400, 400, 405], "{route}");
    }
}

#[cfg(unix)]
fn assert_action_and_failed_upgrade(
    s: &Served,
    cell: &LocalCell,
    actors: &ServedActors<'_>,
    version: u64,
    bad_artifacts: &str,
    (item, secret_text, req_key): (&str, &str, &str),
) -> Result<(String, Value), String> {
    let seed_route = "/v2/actions/rev.seed";
    let seed = json!({"ids": {"item": item}, "input": {"label": "alpha", "secret": secret_text}, "idempotencyKey": req_key}).to_string();
    assert_eq!(
        [
            s.parity(
                cell,
                "POST",
                "/v2/actions/rev.seed/preflight",
                &actors.cleared,
                &seed
            ),
            s.parity(cell, "POST", seed_route, &actors.member, &seed),
            s.parity(cell, "POST", seed_route, &actors.viewer, &seed),
            s.parity(cell, "POST", seed_route, &actors.bare, &seed),
            s.parity_scoped(cell, Q_OTHER, ("POST", seed_route), &actors.cleared, &seed),
        ],
        [200, 403, 403, 403, 403]
    );
    let committed = s.json(cell, "POST", seed_route, &actors.cleared, &seed)?;
    assert_eq!(committed["ok"], json!(true));
    assert_eq!(
        committed.pointer("/output/item/label"),
        Some(&json!("alpha"))
    );
    assert!(committed.pointer("/output/item/secret").is_none());
    assert!(
        committed["receiptHash"]
            .as_str()
            .is_some_and(|hash| hash.starts_with("sha256:")),
        "{committed}"
    );
    assert_eq!(
        s.parity(cell, "POST", seed_route, &actors.cleared, &seed),
        200
    );
    assert_eq!(
        s.json(cell, "POST", seed_route, &actors.cleared, &seed)?,
        committed
    );
    let bad_plan = format!(r#"{{"artifacts":{bad_artifacts}}}"#);
    let bad_apply = format!(r#"{{"artifacts":{bad_artifacts},"expectedVersion":{version}}}"#);
    assert_eq!(
        [
            s.parity(
                cell,
                "POST",
                "/v1/cell/definitions:plan",
                &actors.admin,
                &bad_plan
            ),
            s.parity(
                cell,
                "POST",
                "/v1/cell/definitions:apply",
                &actors.admin,
                &bad_apply
            ),
        ],
        [409, 409]
    );
    let mut reviewed: Value = serde_json::from_str(&bad_plan).map_err(|e| e.to_string())?;
    reviewed["impactContext"] = json!("c".repeat(64));
    let refused = s.call(
        cell,
        "POST",
        "/v1/cell/definitions:plan",
        &actors.admin,
        &reviewed.to_string(),
    );
    assert_eq!(refused.status, 409);
    let response: Value = serde_json::from_str(&refused.body).map_err(|e| e.to_string())?;
    assert!(matches!(
        response["code"].as_str(),
        Some("defs.live_data_refused" | "defs.migration_refused")
    ));
    assert!(response.get("checkedObjects").is_none());
    assert!(response["diagnostics"].as_array().is_none_or(Vec::is_empty));
    assert!(!refused.body.contains(secret_text));
    Ok((seed, committed))
}

#[cfg(unix)]
fn assert_objects_and_reveal(
    s: &Served,
    cell: &LocalCell,
    actors: &ServedActors<'_>,
    object: &str,
    (secret_text, req_key): (&str, &str),
) -> Result<(String, Value), String> {
    let probes: [(&str, &[(&str, &str)]); 7] = [
        ("/v1/defs", &actors.admin),
        ("/v1/definitions", &actors.admin),
        ("/v1/defs", &actors.bare),
        ("/v1/objects/rev.Item", &actors.cleared),
        (object, &actors.cleared),
        (object, &actors.member),
        (object, &actors.viewer),
    ];
    let statuses = probes.map(|(p, h)| s.parity(cell, "GET", p, h, ""));
    assert_eq!(statuses, [200, 200, 403, 200, 200, 200, 403]);
    assert_eq!(
        s.parity_scoped(cell, Q_OTHER, ("GET", object), &actors.cleared, ""),
        403
    );
    let cleared_obj = s.json(cell, "GET", object, &actors.cleared, "")?;
    let member_obj = s.json(cell, "GET", object, &actors.member, "")?;
    assert_eq!(
        (
            cleared_obj.pointer("/values/label"),
            cleared_obj.pointer("/masked/secret/revealable"),
            member_obj.pointer("/masked/secret/revealable"),
        ),
        (
            Some(&json!("alpha")),
            Some(&json!(true)),
            Some(&json!(false))
        )
    );
    let reveal_route = format!("{object}:reveal");
    let reveal_body = json!({"property": "secret", "purpose": "audit", "expectedVersion": 1, "idempotencyKey": format!("rev-{req_key}")}).to_string();
    let stale_reveal = json!({"property": "secret", "purpose": "audit", "expectedVersion": 2, "idempotencyKey": format!("stale-{req_key}")}).to_string();
    assert_eq!(
        [
            s.parity(cell, "POST", &reveal_route, &actors.member, &reveal_body),
            s.parity(cell, "POST", &reveal_route, &actors.viewer, &reveal_body),
            s.parity(cell, "POST", &reveal_route, &actors.cleared, &stale_reveal),
        ],
        [403, 403, 412]
    );
    let revealed = s.json(cell, "POST", &reveal_route, &actors.cleared, &reveal_body)?;
    assert_eq!(
        (
            &revealed["value"],
            revealed.pointer("/receipt/replayed"),
            revealed.pointer("/receipt/markings"),
        ),
        (
            &json!(secret_text),
            Some(&json!(false)),
            Some(&json!(["rev.secret"]))
        )
    );
    assert_eq!(
        s.parity(cell, "POST", &reveal_route, &actors.cleared, &reveal_body),
        200
    );
    let replayed = s.json(cell, "POST", &reveal_route, &actors.cleared, &reveal_body)?;
    assert_eq!(
        (
            replayed.pointer("/receipt/replayed"),
            replayed.pointer("/receipt/receiptHash")
        ),
        (Some(&json!(true)), revealed.pointer("/receipt/receiptHash"))
    );
    Ok((reveal_body, revealed))
}

#[cfg(unix)]
fn assert_restart_durability(
    s: &Served,
    paths: &[&std::path::Path],
    actors: &ServedActors<'_>,
    object: &str,
    secret_text: &str,
    expect: &PersistedExpect,
) -> Result<(), String> {
    let reveal_route = format!("{object}:reveal");
    for (index, &path) in paths.iter().enumerate() {
        let reopened = reopen(path)?;
        let ignored = reopened.ignored_rules();
        assert!(ignored.is_empty(), "{ignored:?}");
        let ready_ver = s.json(&reopened, "GET", "/readyz", &[], "")?["definitionsVersion"].clone();
        let obj = s.json(&reopened, "GET", object, &actors.cleared, "")?;
        let viewer_status = s.call(&reopened, "GET", object, &actors.viewer, "").status;
        let replay = s.json(
            &reopened,
            "POST",
            "/v2/actions/rev.seed",
            &actors.cleared,
            &expect.seed_body,
        )?;
        let rev_replay = s.json(
            &reopened,
            "POST",
            &reveal_route,
            &actors.cleared,
            &expect.reveal_body,
        )?;
        assert_eq!(
            (
                ready_ver,
                obj.pointer("/values/label"),
                viewer_status,
                replay,
                &rev_replay["value"],
                rev_replay.pointer("/receipt/replayed"),
                rev_replay.pointer("/receipt/receiptHash"),
            ),
            (
                json!(expect.version),
                Some(&json!("alpha")),
                403,
                expect.committed.clone(),
                &json!(secret_text),
                Some(&json!(true)),
                expect.revealed.pointer("/receipt/receiptHash"),
            ),
            "{path:?}"
        );
        let first_after_restart = json!({
            "property": "secret", "purpose": "audit", "expectedVersion": 1,
            "idempotencyKey": format!("restarted-{index}"),
        })
        .to_string();
        let refused = s.call(
            &reopened,
            "POST",
            &reveal_route,
            &actors.member,
            &first_after_restart,
        );
        assert_eq!(refused.status, 403);
        let shown = s.json(
            &reopened,
            "POST",
            &reveal_route,
            &actors.cleared,
            &first_after_restart,
        )?;
        assert_eq!(
            (&shown["value"], shown.pointer("/receipt/replayed")),
            (&json!(secret_text), Some(&json!(false)))
        );
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn oracle_durable_serve_cell_bootstraps_by_staging_survives_restart_and_matches_dev_routes() {
    use std::os::unix::fs::PermissionsExt as _;
    crate::test_support::assert_hegel(4, |tc| {
        let item = tc.draw(gs::from_regex("i[a-z0-9]{1,8}").fullmatch(true));
        let secret_text = tc.draw(gs::from_regex("val-[a-z0-9]{3,12}").fullmatch(true));
        let req_key = tc.draw(gs::from_regex("k[a-z0-9]{2,8}").fullmatch(true));
        let object = format!("/v1/objects/rev.Item/{item}");
        let scratch = TempWorkspace::new("sqlite-persist")?;
        let v2_artifacts = compile_v2(&scratch, "rev.ts", SERVE_REV_V2_TS)?;
        let bad_artifacts = compile_v2(&scratch, "rev_bad.ts", SERVE_REV_BAD_V2_TS)?;
        let db_path = prepare_data_dir(&scratch.path().join("data"))?;
        let secret = super::dev_auth::generate_random_hex_token()?;
        let tok = scratch.write("token", &format!("{secret}\n"))?;
        std::fs::set_permissions(&tok, std::fs::Permissions::from_mode(0o600))?;
        let (token, host) = (Some(StaticToken::load(&tok)?), None);
        let dev = DevAuth::with_token(secret.clone());
        let state = ServeState::new(ServeAuth { token, host }, "0.0.0.0:1".parse()?);
        let s = Served { state, dev };
        let as_ = |actor, roles| who(&secret, actor, roles);
        let bearer = format!("Bearer {secret}");
        let actors = ServedActors {
            admin: as_("op", "admin"),
            viewer: as_("v1", "viewer"),
            cleared: as_("c1", "cleared,member"),
            member: as_("m1", "member"),
            bare: [("authorization", bearer.as_str())],
        };
        let forged = secret.chars().skip(1).collect::<String>();
        let cell = reopen(&db_path)?;
        assert_pre_install_routes(&s, &cell, &actors, &forged, &item);
        let version = s.install(&cell, &actors.admin, &v2_artifacts)?;
        assert_eq!(
            s.json(&cell, "GET", "/readyz", &[], "")?["definitionsVersion"],
            json!(version)
        );
        let reviewed = s.reviewed(&cell, &actors.admin, &v2_artifacts, version)?;
        let apply = "/v1/cell/definitions:apply";
        assert_eq!(
            s.call(&cell, "POST", apply, &actors.viewer, &reviewed)
                .status,
            403
        );
        assert_eq!(
            s.call_scoped(&cell, Q_OTHER, ("POST", apply), &actors.admin, &reviewed)
                .status,
            403
        );
        assert_eq!(
            s.call(&cell, "POST", apply, &as_("op2", "admin"), &reviewed)
                .status,
            409
        );
        assert_eq!(
            s.json(&cell, "POST", apply, &actors.admin, &reviewed)?["outcome"],
            "unchanged"
        );
        let (seed_body, committed) = assert_action_and_failed_upgrade(
            &s,
            &cell,
            &actors,
            version,
            &bad_artifacts,
            (&item, &secret_text, &req_key),
        )?;
        assert_eq!(
            s.call(&cell, "POST", apply, &actors.admin, &reviewed)
                .status,
            409
        );
        let (reveal_body, revealed) =
            assert_objects_and_reveal(&s, &cell, &actors, &object, (&secret_text, &req_key))?;
        let backup = scratch.path().join("data/backups/cell-0.db");
        LocalCell::backup_file(&db_path, &backup).map_err(|r| format_refusal(&r))?;
        assert_eq!(finish(&cell)?.exit_code, 0);
        drop(cell);
        let expect = PersistedExpect {
            version,
            seed_body,
            committed,
            reveal_body,
            revealed,
        };
        assert_restart_durability(
            &s,
            &[backup.as_path(), db_path.as_path()],
            &actors,
            &object,
            &secret_text,
            &expect,
        )?;
        s.state.begin_shutdown();
        let reopened = reopen(&db_path)?;
        let stopping = s.call(&reopened, "GET", "/readyz", &[], "").status;
        assert_eq!((stopping, finish(&reopened)?.exit_code), (503, 0));
        Ok(())
    });
}

const REVEAL_ROUTE_PACK: &str = include_str!("../../tests/fixtures/reveal_route_pack.json");

struct SignsOut {
    after: usize,
    arrived: Vec<String>,
    renewed: Vec<Outgoing>,
    closed: Option<u16>,
}

impl Connection for SignsOut {
    fn signed_in(&self) -> bool {
        self.arrived.len() < self.after
    }

    fn write(&mut self, text: &Text) -> bool {
        self.arrived.push(text.to_string());
        true
    }

    fn close(&mut self, code: u16, _reason: &str) {
        self.closed = Some(code);
    }

    fn renew(&mut self, _token: &str) -> Option<Vec<Outgoing>> {
        Some(std::mem::take(&mut self.renewed))
    }
}

#[test]
fn nothing_arrives_after_signing_out_between_two_messages_of_a_batch() {
    crate::test_support::assert_hegel(128, |tc| {
        let (before, renewed, last) = (range(&tc, 0, 6), range(&tc, 0, 6), range(&tc, 0, 6));
        let middle = before.saturating_add(renewed);
        let total = middle.saturating_add(last);
        let after = range(&tc, 0, total.saturating_add(1));
        let message = |place: usize| Outgoing::Message(place.to_string().into());
        let mut batch: Vec<_> = (0..before).map(message).collect();
        batch.push(Outgoing::Renew {
            id: "r".to_owned(),
            token: "t".to_owned(),
        });
        batch.extend((middle..total).map(message));
        let mut connection = SignsOut {
            after,
            arrived: Vec::new(),
            renewed: (before..middle).map(message).collect(),
            closed: None,
        };
        let open = send_live_messages(&mut connection, batch);
        let expected: Vec<_> = (0..after.min(total))
            .map(|place| place.to_string())
            .collect();
        assert_eq!(connection.arrived, expected);
        assert_eq!(connection.closed, (after < total).then_some(4401));
        assert_eq!(open, after >= total);
        Ok(())
    });
}
