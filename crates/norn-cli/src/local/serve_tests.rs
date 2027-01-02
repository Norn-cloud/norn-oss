use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use norn_api::local_cell::{LocalCell, WalCheckpoint};
use norn_api::principal::TestHostIssuer;
use norn_api::runtime::{HttpRequest, HttpResponse};
use serde_json::{Value, json};

use crate::test_support::{TempWorkspace, assert_hegel, range};

use super::dev_auth::DevAuth;
use super::dev_server::{
    HostClock, ServeHooks, commit_observed, dispatch_http_request, serve_listener, wall_clock_ms,
};
use super::pack::PackInput;
use super::serve::{ServeState, dispatch_serve, dispatch_serve_outcome, finish, prepare_data_dir};
use super::serve_auth::{
    HOST_AUDIENCE, HostTokens, ServeAuth, StaticToken, read_scoped_token_file,
};
use super::serve_live::{prepare_upgrade, ws_accept_key};
use super::serve_wal::{
    WAL_CHECKPOINT_INTERVAL, WAL_CHECKPOINT_WRITE_THRESHOLD, WalCheckpointPolicy, WalCheckpointer,
};
use super::{BootFailure, boot_durable_cell, local_scope};

mod keyed_view;
mod saved_input;
mod weighted_goal;

const ISSUER: &str = "https://studio.test";
const Q_DEV: &str = "orgId=org_demo&environmentId=dev";
const REVEAL_ROUTE_PACK: &str = include_str!("../../tests/fixtures/reveal_route_pack.json");

const SERVE_V2_TS: &str = r#"
import { Norn, T } from "@norn/authoring/v2"

export const serve = Norn.domain({
  namespace: "serve",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "serve.desk",
})

export const Note = Norn.object(serve, {
  name: "Note",
  implements: ["inventory.Location"],
  properties: {
    weight: T.int({ lo: 0, hi: 1000 }),
    created_by: T.text({ maxBytes: 64 }),
    created_on: T.date(),
  },
})

export const create = Norn.action(serve, {
  id: "create",
  produces: { note: Note },
  decide: (ctx) => ({
    refuse: [],
    write: { note: { weight: 1, created_by: ctx.actor.id, created_on: ctx.today } },
  }),
})

export const review = Norn.action(serve, {
  id: "review",
  pins: { note: Note },
  input: { mass: Note.properties.weight, norn_source_mapping: T.text({ maxBytes: 4096 }) },
  decide: (ctx) => ({ write: { note: { weight: ctx.input.mass } } }),
})

export const Ticket = Norn.object(serve, {
  name: "Ticket",
  implements: ["inventory.Location"],
  properties: {
    weight: T.int({ lo: 0, hi: 1000 }),
    amount: T.decimal({ scale: 2, lo: "-9007199254740993.01", hi: "9007199254740993.01" }),
  },
  namingSeries: { prefix: "T-", pad: 4, reset: "monthly", property: "code" },
})

export const issue = Norn.action(serve, {
  id: "issue",
  produces: { ticket: Ticket },
  input: { amount: Ticket.properties.amount },
  decide: (ctx) => ({ write: { ticket: { weight: 7, amount: ctx.input.amount } } }),
})

export const issueRelated = Norn.action(serve, {
  id: "issue_related",
  pins: { note: Note },
  produces: { ticket: Ticket },
  input: { amount: Ticket.properties.amount },
  decide: ({ note, input }) => ({ write: { ticket: { weight: note.weight, amount: input.amount } } }),
})

export const desk = Norn.access(serve, {
  id: "desk",
  roles: ["clerk"],
  abac: { makerChecker: [{ action: review, requesterField: "created_by" }] },
})
"#;

struct ShutdownGuard<'a>(&'a ServeState);

impl<'a> ShutdownGuard<'a> {
    const fn new(state: &'a ServeState) -> Self {
        Self(state)
    }
}

impl Drop for ShutdownGuard<'_> {
    fn drop(&mut self) {
        self.0.begin_shutdown();
    }
}

struct JwksServer {
    url: String,
    stop: Arc<AtomicBool>,
    addr: SocketAddr,
}

impl Drop for JwksServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _woken = TcpStream::connect_timeout(&self.addr, Duration::from_secs(1));
    }
}

fn boot_err(failure: BootFailure) -> String {
    let out = failure.into_output();
    if out.stdout.is_empty() {
        out.stderr
    } else {
        out.stdout
    }
}

fn now_secs() -> u64 {
    Duration::from_millis(wall_clock_ms().unwrap_or(0)).as_secs()
}

fn test_token(ch: char) -> String {
    ch.to_string().repeat(32)
}

fn rfc6455_sample_ws_key() -> String {
    ["dGhlIHNhbXBsZSBub25jZQ", "=="].concat()
}

fn make_request(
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
    HttpRequest {
        method: method.to_owned(),
        path: path.to_owned(),
        query: query.to_owned(),
        headers,
        body: body.to_owned(),
    }
}

fn pack_with_labels(arabic_label: &str) -> Result<String, String> {
    let mut artifacts: Vec<Value> =
        serde_json::from_str(REVEAL_ROUTE_PACK).map_err(|err| err.to_string())?;
    artifacts.push(json!({
        "irVersion": "0.1",
        "artifactId": "rev.item.labels",
        "kind": "labels",
        "namespace": "rev",
        "name": "ItemLabels",
        "version": "1.0.0",
        "lifecycle": "draft",
        "scope": { "orgId": "org_demo", "environmentId": "dev" },
        "dependencies": [],
        "provenance": { "source": "authoring_sdk" },
        "payload": {
            "labelsVersion": "0.1",
            "entries": [{
                "target": { "kind": "objectType", "objectType": "rev.Item" },
                "label": { "ar-EG": arabic_label, "en": "Item" }
            }],
            "requiredLocales": ["en", "ar-EG"]
        }
    }));
    serde_json::to_string(&artifacts).map_err(|err| err.to_string())
}

fn apply_artifacts(
    cell: &LocalCell,
    state: &ServeState,
    headers: &[(&str, &str)],
    artifacts_json: &str,
    expected_version: u64,
) -> Result<u64, String> {
    let body = format!(r#"{{"artifacts":{artifacts_json},"expectedVersion":{expected_version}}}"#);
    let resp = dispatch_serve(
        cell,
        state,
        &make_request("POST", "/v1/cell/definitions:apply", Q_DEV, headers, &body),
    );
    if resp.status != 200 {
        return Err(format!("apply failed {}: {}", resp.status, resp.body));
    }
    let doc: Value = serde_json::from_str(&resp.body).map_err(|err| err.to_string())?;
    doc.get("definitionsVersion")
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            format!(
                "missing definitionsVersion in apply response: {}",
                resp.body
            )
        })
}

fn spawn_jwks_server(jwks_body: String) -> Result<JwksServer, String> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|err| err.to_string())?;
    let addr = listener.local_addr().map_err(|err| err.to_string())?;
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    std::thread::Builder::new()
        .name("test-jwks-server".to_owned())
        .spawn(move || {
            for mut stream in listener.incoming().flatten() {
                if stop_bg.load(Ordering::Acquire) {
                    break;
                }
                let _timeout = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0_u8; 1024];
                let _read = stream.read(&mut buf);
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{jwks_body}",
                    jwks_body.len()
                );
                let _written = stream.write_all(response.as_bytes());
                let _flushed = stream.flush();
            }
        })
        .map_err(|err| err.to_string())?;
    Ok(JwksServer {
        url: format!("http://{addr}/jwks"),
        stop,
        addr,
    })
}

fn jwt_claims(iss: &str, aud: &str, org: &str, env: Option<&str>, exp_offset: i64) -> Value {
    let now = now_secs();
    let iat = now.saturating_sub(10);
    let exp = i64::try_from(now)
        .ok()
        .and_then(|base| base.checked_add(exp_offset))
        .and_then(|ts| u64::try_from(ts).ok())
        .unwrap_or(0);
    let mut norn = json!({
        "kind": "user",
        "org": org,
        "role": "owner",
        "amr": "password",
        "domainRoles": ["clerk"],
    });
    if let Some(env_id) = env
        && let Some(obj) = norn.as_object_mut()
    {
        obj.insert("env".to_owned(), Value::String(env_id.to_owned()));
    }
    json!({
        "iss": iss,
        "aud": aud,
        "sub": "u1",
        "iat": iat,
        "exp": exp,
        "norn": norn,
    })
}

fn write_masked_ws_text(stream: &mut TcpStream, text: &str) -> Result<(), String> {
    let payload = text.as_bytes();
    let mask = [0x37_u8, 0xfa, 0x21, 0x3d];
    let mut frame = Vec::with_capacity(payload.len().saturating_add(14));
    frame.push(0x81);
    if let Ok(len) = u8::try_from(payload.len())
        && len <= 125
    {
        frame.push(0x80 | len);
    } else if let Ok(len) = u16::try_from(payload.len()) {
        frame.push(0x80 | 0x7e);
        frame.extend_from_slice(&len.to_be_bytes());
    } else {
        return Err("test frame too large".to_owned());
    }
    frame.extend_from_slice(&mask);
    for (idx, &byte) in payload.iter().enumerate() {
        frame.push(byte ^ mask[idx & 0x3]);
    }
    stream.write_all(&frame).map_err(|err| err.to_string())?;
    stream.flush().map_err(|err| err.to_string())
}

fn read_server_ws_frame<R: Read>(reader: &mut R) -> Result<(u8, Vec<u8>), String> {
    let mut frame_head = [0_u8; 2];
    reader
        .read_exact(&mut frame_head)
        .map_err(|err| err.to_string())?;
    let opcode = frame_head[0] & 0x0f;
    let masked = (frame_head[1] & 0x80) != 0;
    if masked {
        return Err("server WS frame must not be masked".to_owned());
    }
    let len7 = frame_head[1] & 0x7f;
    let len = match len7 {
        0..=125 => usize::from(len7),
        126 => {
            let mut ext = [0_u8; 2];
            reader.read_exact(&mut ext).map_err(|err| err.to_string())?;
            usize::from(u16::from_be_bytes(ext))
        }
        _ => {
            let mut ext = [0_u8; 8];
            reader.read_exact(&mut ext).map_err(|err| err.to_string())?;
            usize::try_from(u64::from_be_bytes(ext)).map_err(|err| err.to_string())?
        }
    };
    let mut payload = vec![0_u8; len];
    reader
        .read_exact(&mut payload)
        .map_err(|err| err.to_string())?;
    Ok((opcode, payload))
}

fn read_server_ws_text<R: Read>(reader: &mut R) -> Result<(u8, String), String> {
    let (opcode, payload) = read_server_ws_frame(reader)?;
    let text = String::from_utf8(payload).map_err(|err| err.to_string())?;
    Ok((opcode, text))
}

fn read_server_ws_close<R: Read>(reader: &mut R) -> Result<(u16, String), String> {
    let (opcode, payload) = read_server_ws_frame(reader)?;
    if opcode != 0x8 {
        return Err(format!("expected close frame 0x8, got 0x{opcode:x}"));
    }
    if payload.len() < 2 {
        return Err("close frame missing status code".to_owned());
    }
    let code = u16::from_be_bytes([payload[0], payload[1]]);
    let reason = String::from_utf8(payload[2..].to_vec()).map_err(|err| err.to_string())?;
    Ok((code, reason))
}

fn read_http_head<R: BufRead>(reader: &mut R) -> Result<String, String> {
    let mut out = String::new();
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line).map_err(|err| err.to_string())?;
        if read == 0 {
            break;
        }
        out.push_str(&line);
        if line == "\r\n" {
            break;
        }
    }
    Ok(out)
}

fn write_owner_only(scratch: &TempWorkspace, name: &str, body: &str) -> std::path::PathBuf {
    let path = scratch.write(name, body).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    path
}

#[test]
fn scoped_static_token_enforces_org_and_env_across_load_verify_and_reload() {
    let scratch = TempWorkspace::new("scoped-static-token").unwrap();
    let scope_dev = local_scope("org_demo", "dev");
    let scope_prod = local_scope("org_demo", "prod");
    let scope_other_org = local_scope("org_other", "dev");

    let secret_a = test_token('a');
    let secret_b = test_token('b');
    let scoped_json = json!({
        "org": "org_demo",
        "env": "dev",
        "token": secret_a,
    })
    .to_string();
    let tok_path = write_owner_only(&scratch, "token.json", &scoped_json);

    assert_eq!(
        read_scoped_token_file(&tok_path, &scope_dev).unwrap(),
        secret_a
    );
    assert!(read_scoped_token_file(&tok_path, &scope_prod).is_err());
    assert!(read_scoped_token_file(&tok_path, &scope_other_org).is_err());

    let loaded = StaticToken::load_scoped(&tok_path, scope_dev.clone()).unwrap();
    assert!(loaded.verify_for_scope(&secret_a, &scope_dev));
    assert!(!loaded.verify_for_scope(&secret_a, &scope_prod));
    assert!(!loaded.verify_for_scope(&secret_a, &scope_other_org));

    let wrong_env_json = json!({
        "org": "org_demo",
        "env": "prod",
        "token": secret_b,
    })
    .to_string();
    let _rewrote = scratch.write("token.json", &wrong_env_json).unwrap();
    assert!(loaded.reload().is_err());
    assert!(loaded.verify_for_scope(&secret_a, &scope_dev));

    let rotated_json = json!({
        "org": "org_demo",
        "env": "dev",
        "token": secret_b,
    })
    .to_string();
    let _rewrote = scratch.write("token.json", &rotated_json).unwrap();
    loaded.reload().unwrap();
    assert!(!loaded.verify_for_scope(&secret_a, &scope_dev));
    assert!(loaded.verify_for_scope(&secret_b, &scope_dev));
}

#[test]
fn scoped_static_token_decodes_unicode_escaped_json_keys_before_plain_fallback() {
    let scratch = TempWorkspace::new("scoped-static-unicode").unwrap();
    let scope_dev = local_scope("org_demo", "dev");
    let secret = test_token('u');

    let escaped_wrong_env =
        format!(r#"{{"\u006frg":"org_demo","\u0065nv":"prod","\u0074oken":"{secret}"}}"#);
    let path = write_owner_only(&scratch, "escaped.json", &escaped_wrong_env);
    let err = read_scoped_token_file(&path, &scope_dev).unwrap_err();
    assert!(err.contains("org_demo/prod"), "{err}");

    let escaped_matching_env =
        format!(r#"{{"\u006frg":"org_demo","\u0065nv":"dev","\u0074oken":"{secret}"}}"#);
    let _rewrote = scratch
        .write("escaped.json", &escaped_matching_env)
        .unwrap();
    assert_eq!(read_scoped_token_file(&path, &scope_dev).unwrap(), secret);
}

type BadJwtCase<'a> = (
    &'static str,
    &'a TestHostIssuer,
    &'static str,
    &'static str,
    &'static str,
    Option<&'static str>,
    i64,
);

fn bad_jwt_cases<'a>(issuer: &'a TestHostIssuer, rogue: &'a TestHostIssuer) -> [BadJwtCase<'a>; 7] {
    [
        (
            "wrong issuer",
            issuer,
            "https://evil.test",
            HOST_AUDIENCE,
            "org_demo",
            Some("dev"),
            240,
        ),
        (
            "wrong audience",
            issuer,
            ISSUER,
            "wrong-aud",
            "org_demo",
            Some("dev"),
            240,
        ),
        (
            "wrong org",
            issuer,
            ISSUER,
            HOST_AUDIENCE,
            "org_other",
            Some("dev"),
            240,
        ),
        (
            "wrong env",
            issuer,
            ISSUER,
            HOST_AUDIENCE,
            "org_demo",
            Some("prod"),
            240,
        ),
        (
            "missing env",
            issuer,
            ISSUER,
            HOST_AUDIENCE,
            "org_demo",
            None,
            240,
        ),
        (
            "expired",
            issuer,
            ISSUER,
            HOST_AUDIENCE,
            "org_demo",
            Some("dev"),
            -120,
        ),
        (
            "forged key",
            rogue,
            ISSUER,
            HOST_AUDIENCE,
            "org_demo",
            Some("dev"),
            240,
        ),
    ]
}

fn assert_bad_jwts_refused_with_known_etag(
    cell: &LocalCell,
    state: &ServeState,
    issuer: &TestHostIssuer,
    rogue: &TestHostIssuer,
    labels_query: &str,
    known_etag: &str,
) {
    let missing = dispatch_serve(
        cell,
        state,
        &make_request(
            "GET",
            "/v1/labels",
            labels_query,
            &[("if-none-match", known_etag)],
            "",
        ),
    );
    assert_eq!(missing.status, 401, "{}", missing.body);
    assert!(missing.header("etag").is_none());

    for (label, signer, iss, aud, org, env, exp_offset) in bad_jwt_cases(issuer, rogue) {
        let bearer = format!(
            "Bearer {}",
            signer.sign_jwt(&jwt_claims(iss, aud, org, env, exp_offset))
        );
        let resp = dispatch_serve(
            cell,
            state,
            &make_request(
                "GET",
                "/v1/labels",
                labels_query,
                &[
                    ("authorization", bearer.as_str()),
                    ("if-none-match", known_etag),
                ],
                "",
            ),
        );
        assert!(
            matches!(resp.status, 401 | 403),
            "{label}: expected 401/403, got {} {}",
            resp.status,
            resp.body
        );
        assert!(
            resp.header("etag").is_none(),
            "{label} must not emit an ETag"
        );
    }
}

fn assert_labels_etag_and_dev_parity(
    cell: &LocalCell,
    state: &ServeState,
    auth: &[(&str, &str)],
    labels_query: &str,
    v1: u64,
) -> String {
    let first = dispatch_serve(
        cell,
        state,
        &make_request("GET", "/v1/labels", labels_query, auth, ""),
    );
    assert_eq!(first.status, 200, "{}", first.body);
    let etag_v1 = first
        .header("etag")
        .expect("ETag on 200 /v1/labels")
        .to_owned();
    let body_v1: Value = serde_json::from_str(&first.body).unwrap();
    assert_eq!(
        (&body_v1["rtl"], &body_v1["direction"]),
        (&json!(true), &json!("rtl"))
    );
    assert_eq!(
        body_v1["entries"]["objectType:rev.Item"]["label"],
        json!("عنصر")
    );

    let cached_headers = [
        auth[0],
        ("if-none-match", "\"stale-tag\""),
        ("if-none-match", etag_v1.as_str()),
    ];
    let cached = dispatch_serve(
        cell,
        state,
        &make_request("GET", "/v1/labels", labels_query, &cached_headers, ""),
    );
    assert_eq!(cached.status, 304);
    assert_eq!(cached.body, "");
    assert_eq!(cached.header("etag"), Some(etag_v1.as_str()));

    let dev_token = test_token('d');
    let dev = DevAuth::with_token(dev_token.clone());
    let dev_headers = [
        ("x-norn-dev-token", dev_token.as_str()),
        ("x-norn-actor", "dev-op"),
        ("x-norn-roles", "admin"),
        ("if-none-match", etag_v1.as_str()),
    ];
    let dev_cached = dispatch_http_request(
        cell,
        &dev,
        &make_request("GET", "/v1/labels", labels_query, &dev_headers, ""),
    );
    assert_eq!(
        (cached.status, &cached.body, cached.header("etag")),
        (
            dev_cached.status,
            &dev_cached.body,
            dev_cached.header("etag")
        )
    );

    let v2 = apply_artifacts(
        cell,
        state,
        auth,
        &pack_with_labels("عنصر محدث").unwrap(),
        v1,
    )
    .unwrap();
    assert!(v2 > v1);
    let stale_hdr = [auth[0], ("if-none-match", etag_v1.as_str())];
    let refreshed = dispatch_serve(
        cell,
        state,
        &make_request("GET", "/v1/labels", labels_query, &stale_hdr, ""),
    );
    assert_eq!(refreshed.status, 200);
    let etag_v2 = refreshed
        .header("etag")
        .expect("ETag on refreshed /v1/labels")
        .to_owned();
    assert_ne!(etag_v2, etag_v1);
    let body_v2: Value = serde_json::from_str(&refreshed.body).unwrap();
    assert_eq!(
        body_v2["entries"]["objectType:rev.Item"]["label"],
        json!("عنصر محدث")
    );
    etag_v2
}

#[test]
fn serve_jwt_jwks_and_labels_etag_parity_enforce_issuer_audience_env_and_expiry() {
    let issuer = TestHostIssuer::from_seed([3_u8; 32], "k1");
    let rogue = TestHostIssuer::from_seed([9_u8; 32], "k1");
    let jwks = spawn_jwks_server(issuer.jwks_json()).unwrap();
    let host_tokens = HostTokens::new(
        jwks.url.clone(),
        ISSUER.to_owned(),
        HOST_AUDIENCE.to_owned(),
    )
    .map(HostTokens::with_environment_scope)
    .unwrap();

    let scratch = TempWorkspace::new("serve-jwt-labels").unwrap();
    let db_path = prepare_data_dir(&scratch.path().join("data")).unwrap();
    let cell = boot_durable_cell(("org_demo", "dev"), None, &db_path, &[], None, None)
        .map_err(boot_err)
        .unwrap();
    let state = ServeState::new(
        ServeAuth {
            token: None,
            host: Some(host_tokens),
        },
        "127.0.0.1:1".parse().unwrap(),
    );

    let valid_jwt = format!(
        "Bearer {}",
        issuer.sign_jwt(&jwt_claims(
            ISSUER,
            HOST_AUDIENCE,
            "org_demo",
            Some("dev"),
            240,
        ))
    );
    let auth = [("authorization", valid_jwt.as_str())];
    let v1 = apply_artifacts(&cell, &state, &auth, &pack_with_labels("عنصر").unwrap(), 1).unwrap();
    let labels_query = format!("{Q_DEV}&locale=ar-EG");
    let etag_v2 = assert_labels_etag_and_dev_parity(&cell, &state, &auth, &labels_query, v1);
    assert_bad_jwts_refused_with_known_etag(
        &cell,
        &state,
        &issuer,
        &rogue,
        &labels_query,
        &etag_v2,
    );
    assert_eq!(finish(&cell).unwrap().exit_code, 0);
}

fn open_live_ws(bound: SocketAddr, auth_header: &str) -> (BufReader<TcpStream>, TcpStream) {
    let ws_key = rfc6455_sample_ws_key();
    let mut stream = TcpStream::connect(bound).unwrap();
    let _t = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _w = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let req = format!(
        "GET /v1/subscribe?{Q_DEV} HTTP/1.1\r\nhost: {bound}\r\nauthorization: {auth_header}\r\nupgrade: websocket\r\nconnection: Upgrade\r\nsec-websocket-key: {ws_key}\r\nsec-websocket-version: 13\r\nsec-websocket-protocol: norn.live.v1\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).unwrap();
    stream.flush().unwrap();
    let writer = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);
    let head = read_http_head(&mut reader).unwrap();
    assert!(head.starts_with("HTTP/1.1 101 "), "{head}");
    assert!(
        head.contains("sec-websocket-accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo="),
        "{head}"
    );
    (reader, writer)
}

fn exercise_live_websocket_client(
    bound: SocketAddr,
    valid_jwt: &str,
    issuer: &TestHostIssuer,
    cell: &LocalCell,
    state: &ServeState,
) -> BufReader<TcpStream> {
    let ws_key = rfc6455_sample_ws_key();
    let mut unauth = TcpStream::connect(bound).unwrap();
    let _t = unauth.set_read_timeout(Some(Duration::from_secs(3)));
    let unauth_req = format!(
        "GET /v1/subscribe?{Q_DEV} HTTP/1.1\r\nhost: {bound}\r\nupgrade: websocket\r\nconnection: Upgrade\r\nsec-websocket-key: {ws_key}\r\nsec-websocket-version: 13\r\nsec-websocket-protocol: norn.live.v1\r\n\r\n"
    );
    unauth.write_all(unauth_req.as_bytes()).unwrap();
    let unauth_head = read_http_head(&mut BufReader::new(&unauth)).unwrap();
    assert!(unauth_head.starts_with("HTTP/1.1 401 "), "{unauth_head}");
    drop(unauth);

    let (mut reader, mut writer) = open_live_ws(bound, valid_jwt);
    write_masked_ws_text(
        &mut writer,
        r#"{"type":"subscribe","id":"bad!","path":"/v1/defs"}"#,
    )
    .unwrap();
    let (op1, msg1) = read_server_ws_text(&mut reader).unwrap();
    assert_eq!(op1, 0x1);
    let v1: Value = serde_json::from_str(&msg1).unwrap();
    assert_eq!(v1["type"], json!("refused"));
    assert_eq!(v1["code"], json!("live.invalid_id"));

    write_masked_ws_text(
        &mut writer,
        r#"{"type":"subscribe","id":"s_bad","path":"/v1/subscribe"}"#,
    )
    .unwrap();
    let (_op2, msg2) = read_server_ws_text(&mut reader).unwrap();
    let v2: Value = serde_json::from_str(&msg2).unwrap();
    assert_eq!(v2["code"], json!("live.not_subscribable"));

    let sub_path = format!("/v1/objects/serve.Note/live1?{Q_DEV}");
    write_masked_ws_text(
        &mut writer,
        &json!({ "type": "subscribe", "id": "s1", "path": sub_path }).to_string(),
    )
    .unwrap();
    let (_op3, snap1_raw) = read_server_ws_text(&mut reader).unwrap();
    let snap1: Value = serde_json::from_str(&snap1_raw).unwrap();
    assert_eq!(snap1["type"], json!("snapshot"));
    assert_eq!(snap1["id"], json!("s1"));
    assert_eq!(snap1["status"], json!(404));

    let input =
        norn_ir::RuntimeValue::from_json_text(r#"{"ids":{"note":"live1"},"input":{}}"#).unwrap();
    let create_body = super::scenario::encode_action_body(&input, "ws-create-1").unwrap();
    let mut http_client = TcpStream::connect(bound).unwrap();
    let _ht = http_client.set_read_timeout(Some(Duration::from_secs(5)));
    let post_req = format!(
        "POST /v2/actions/serve.create?{Q_DEV} HTTP/1.1\r\nhost: {bound}\r\nauthorization: {valid_jwt}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{create_body}",
        create_body.len()
    );
    http_client.write_all(post_req.as_bytes()).unwrap();
    http_client.flush().unwrap();
    let mut post_reader = BufReader::new(http_client);
    let post_head = read_http_head(&mut post_reader).unwrap();
    assert!(post_head.starts_with("HTTP/1.1 200 "), "{post_head}");

    let (_op4, snap2_raw) = read_server_ws_text(&mut reader).unwrap();
    let snap2: Value = serde_json::from_str(&snap2_raw).unwrap();
    assert_eq!(snap2["type"], json!("snapshot"));
    assert_eq!(snap2["id"], json!("s1"));
    assert_eq!(snap2["status"], json!(200));
    assert_ne!(snap2["digest"], snap1["digest"]);
    assert_eq!(snap2["body"]["id"], json!("live1"));

    write_masked_ws_text(&mut writer, r#"{"type":"unsubscribe","id":"s1"}"#).unwrap();
    drop(writer);
    check_native_replay(
        cell,
        state,
        issuer,
        valid_jwt,
        &create_body,
        &post_head,
        &mut post_reader,
    );
    reader
}

fn check_native_replay(
    cell: &LocalCell,
    state: &ServeState,
    issuer: &TestHostIssuer,
    token: &str,
    body: &str,
    head: &str,
    reader: &mut impl Read,
) {
    let len = head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())?
        })
        .unwrap();
    let mut bytes = vec![0; len];
    reader.read_exact(&mut bytes).unwrap();
    let posted: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(posted["output"]["note"]["created_by"], "user:u1");
    assert_eq!(
        posted["output"]["note"]["created_on"]
            .as_str()
            .unwrap()
            .len(),
        10
    );
    assert!(
        posted["receiptHash"]
            .as_str()
            .is_some_and(|s| s.starts_with("sha256:"))
    );
    let send = |path: &str, bearer: &str, body: &str| {
        dispatch_serve(
            cell,
            state,
            &make_request("POST", path, Q_DEV, &[("authorization", bearer)], body),
        )
    };
    let replay = send("/v2/actions/serve.create", token, body);
    assert_eq!(replay.status, 200, "{}", replay.body);
    assert_eq!(serde_json::from_str::<Value>(&replay.body).unwrap(), posted);
    let mut claims = jwt_claims(ISSUER, HOST_AUDIENCE, "org_demo", Some("dev"), 240);
    claims["sub"] = json!("u2");
    let other = format!("Bearer {}", issuer.sign_jwt(&claims));
    let mapping = json!({
        "sourceRecordRef": {"system":"scale","record":"reading/r1"},
        "sourceVersion":"3",
        "mappingVersion":"weigh@2",
        "fields":{
            "weight":{"sourceFields":["mass"],"transform":"copy"},
            "created_by":{"sourceFields":["operator"],"transform":"copy"}
        }
    });
    let request = json!({
        "ids":{"note":"live1"},
        "input":{"mass":2,"norn_source_mapping":mapping.to_string()},
        "idempotencyKey":"review-1"
    })
    .to_string();
    let review = request.as_str();
    let path = "/v2/actions/serve.review";
    assert_eq!(send(path, token, review).status, 403);
    let preview = send("/v2/actions/serve.review/preflight", &other, review);
    assert_eq!(preview.status, 200, "{}", preview.body);
    let get = || {
        dispatch_serve(
            cell,
            state,
            &make_request(
                "GET",
                "/v1/objects/serve.Note/live1",
                Q_DEV,
                &[("authorization", token)],
                "",
            ),
        )
    };
    let before: Value = serde_json::from_str(&get().body).unwrap();
    assert_eq!(before["values"]["created_by"], "user:u1");
    assert_eq!(
        before["values"]["created_on"],
        posted["output"]["note"]["created_on"]
    );
    assert_eq!(before["version"], 1);
    let decision = send(path, &other, review);
    assert_eq!(decision.status, 200, "{}", decision.body);
    assert_eq!(
        serde_json::from_str::<Value>(&get().body).unwrap()["version"],
        2
    );
    let read_history = |query: &str| {
        dispatch_serve(
            cell,
            state,
            &make_request(
                "GET",
                "/v1/objects/serve.Note/live1/lineage",
                query,
                &[("authorization", token)],
                "",
            ),
        )
    };
    for selector in [
        "version=1",
        "version=2",
        "%76ersion=1",
        "version",
        "version=%",
        "limit=1",
        "version=1&version=2",
        "orgId=org_demo",
    ] {
        let response = read_history(&format!("{Q_DEV}&{selector}"));
        assert_eq!(
            response.status, 400,
            "{selector} returned {}",
            response.body
        );
        let refusal: Value = serde_json::from_str(&response.body).unwrap();
        assert_eq!(refusal["code"], "request.invalid");
        assert!(refusal.get("versions").is_none());
        assert!(!response.body.contains("reading/r1"));
    }
    let lineage = read_history(Q_DEV);
    assert_eq!(lineage.status, 200, "{}", lineage.body);
    let history: Value = serde_json::from_str(&lineage.body).unwrap();
    assert_eq!(history["versions"][0]["version"], 2);
    assert_eq!(
        history["versions"][0]["changedProperties"],
        json!(["weight"])
    );
    assert_eq!(history["versions"][1]["version"], 1);
    let source = &history["versions"][0]["reportedSource"];
    assert_eq!(source["sourceRecordRef"], mapping["sourceRecordRef"]);
    assert_eq!(source["sourceVersion"], "3");
    assert_eq!(source["mappingVersion"], "weigh@2");
    assert_eq!(
        source["fields"],
        json!({"weight":mapping["fields"]["weight"]})
    );
    assert!(history["versions"][1]["reportedSource"].is_null());
    for version in 0..2 {
        assert_eq!(history["versions"][version]["reportedSourceHidden"], false);
    }
    assert!(!lineage.body.contains("user:u1"));
    let historical = send("/v2/actions/serve.create", token, body);
    assert_eq!(
        serde_json::from_str::<Value>(&historical.body).unwrap(),
        posted
    );
    check_ticket_replay(|route, request| send(route, token, request));
    claims["norn"]["domainRoles"] = json!([]);
    let denied = format!("Bearer {}", issuer.sign_jwt(&claims));
    assert_eq!(send(path, &denied, review).status, 403);
}

fn check_ticket_replay(send: impl Fn(&str, &str) -> HttpResponse) {
    use norn_ir::RuntimeValue;
    for (route, ids, weight, amount) in [
        (
            "/v2/actions/serve.issue",
            json!({}),
            7,
            "9007199254740993.01",
        ),
        (
            "/v2/actions/serve.issue_related",
            json!({"note":"live1"}),
            2,
            "-9007199254740993.01",
        ),
    ] {
        let request = json!({"ids":ids, "input":{"amount":amount}, "idempotencyKey":format!("ticket-{weight}")}).to_string();
        let issued = send(route, &request);
        assert_eq!(issued.status, 200, "{}", issued.body);
        let ticket = RuntimeValue::from_json_text(&issued.body).unwrap();
        assert_eq!(
            ticket
                .pointer("/output/ticket/weight")
                .and_then(RuntimeValue::as_i64),
            Some(weight)
        );
        assert_eq!(
            ticket.pointer("/output/ticket/amount"),
            Some(&RuntimeValue::from_json_text(amount).unwrap())
        );
        assert!(
            ticket
                .get("receiptHash")
                .and_then(RuntimeValue::as_str)
                .is_some_and(|s| s.starts_with("sha256:"))
        );
        let again = send(route, &request);
        assert_eq!(again.status, 200);
        assert_eq!(RuntimeValue::from_json_text(&again.body).unwrap(), ticket);
    }
}

fn assert_upgrade_rejects_conflicting_scope_headers(cell: &LocalCell, ws_key: &str) {
    for conflict in [
        ("x-norn-org-id", "org_other"),
        ("x-norn-environment-id", "prod"),
    ] {
        let refused = prepare_upgrade(
            cell,
            &make_request(
                "GET",
                "/v1/subscribe",
                Q_DEV,
                &[
                    ("upgrade", "websocket"),
                    ("connection", "Upgrade"),
                    ("sec-websocket-key", ws_key),
                    ("sec-websocket-version", "13"),
                    conflict,
                ],
                "",
            ),
        );
        assert_eq!(refused.unwrap_err().status, 400);
    }
}

fn required_upgrade_sources() -> (String, String) {
    const SUBMIT: &str = r#"
export const submit = Norn.action(serve, {
  id: "submit",
  pins: { note: Note },
  decide: (ctx) => ({ write: { note: { weight: 2 } } }),
})
"#;
    let old = format!("{SERVE_V2_TS}{SUBMIT}");
    let new = old
        .replace(
            "created_on: T.date(),",
            "created_on: T.date(), due: T.date(),",
        )
        .replace(
            "created_on: ctx.today }",
            "created_on: ctx.today, due: ctx.today }",
        );
    (old, new)
}

#[test]
fn signed_upgrade_rechecks_required_fields_after_an_empty_plan()
-> Result<(), Box<dyn std::error::Error>> {
    const PLAN: &str = "/v1/cell/definitions:plan";
    const APPLY: &str = "/v1/cell/definitions:apply";
    const CREATE: &str = "/v2/actions/serve.create";
    let dir = TempWorkspace::new("signed-required")?;
    let db = prepare_data_dir(&dir.path().join("data"))?;
    let (old, new) = required_upgrade_sources();
    let previous = PackInput::Source(dir.write("old.ts", &old)?);
    let next = PackInput::Source(dir.write("new.ts", &new)?);
    let scope = ("org_demo", "dev");
    let packs =
        super::load_boot_packs(scope.0, scope.1, &[], Some(&next), None).map_err(boot_err)?;
    let body = format!(
        r#"{{"expectedVersion":2,"artifacts":{}}}"#,
        serde_json::to_string(&packs.app_artifacts)?
    );
    let issuer = TestHostIssuer::from_seed([5_u8; 32], "required");
    let keys = spawn_jwks_server(issuer.jwks_json())?;
    let host = HostTokens::new(keys.url.clone(), ISSUER.into(), HOST_AUDIENCE.into())?
        .with_environment_scope();
    let state = ServeState::new(
        ServeAuth {
            token: None,
            host: Some(host),
        },
        "127.0.0.1:1".parse()?,
    );
    let claims = jwt_claims(ISSUER, HOST_AUDIENCE, scope.0, Some(scope.1), 240);
    let bearer = format!("Bearer {}", issuer.sign_jwt(&claims));
    let post = |cell: &LocalCell,
                path: &str,
                data: &str,
                status: u16|
     -> Result<Value, Box<dyn std::error::Error>> {
        let request = make_request("POST", path, Q_DEV, &[("authorization", &bearer)], data);
        let response = dispatch_serve(cell, &state, &request);
        assert_eq!(response.status, status, "{path}: {}", response.body);
        Ok(serde_json::from_str(&response.body)?)
    };
    let cell = boot_durable_cell(scope, None, &db, &[], Some(&previous), None).map_err(boot_err)?;
    let plan = post(&cell, PLAN, &body, 200)?;
    assert_eq!(plan.get("nextVersion"), Some(&json!(3)));
    let create = r#"{"ids":{"note":"draft"},"input":{},"idempotencyKey":"create"}"#;
    let original = post(&cell, CREATE, create, 200)?;
    assert!(original.get("receiptHash").is_some());
    let head = cell.head_commit_seq().ok_or("missing commit")?;
    for path in [APPLY, PLAN] {
        let denied = post(&cell, path, &body, 409)?;
        assert_eq!(denied.get("code"), Some(&json!("defs.migration_refused")));
        assert!(
            denied
                .get("explanation")
                .and_then(Value::as_str)
                .is_some_and(|s| s.contains("serve.Note.due") && !s.contains("draft"))
        );
        assert_eq!(cell.head_commit_seq(), Some(head));
    }
    drop(cell);
    let reopened = boot_durable_cell(scope, None, &db, &[], None, None).map_err(boot_err)?;
    assert_eq!(
        reopened.active_definitions_version().ok().flatten(),
        Some(2)
    );
    assert_eq!(post(&reopened, CREATE, create, 200)?, original);
    let submit = r#"{"ids":{"note":"draft"},"input":{},"idempotencyKey":"submit"}"#;
    let result = post(&reopened, "/v2/actions/serve.submit", submit, 200)?;
    assert_eq!(result.pointer("/output/note/weight"), Some(&json!(2)));
    let blank = prepare_data_dir(&dir.path().join("blank"))?;
    let empty =
        boot_durable_cell(scope, None, &blank, &[], Some(&previous), None).map_err(boot_err)?;
    post(&empty, APPLY, &body, 200)?;
    let created = post(&empty, CREATE, create, 200)?;
    let due = created
        .pointer("/output/note/due")
        .and_then(Value::as_str)
        .ok_or("missing date")?;
    assert_eq!(
        created
            .pointer("/output/note/created_on")
            .and_then(Value::as_str),
        Some(due)
    );
    Ok(())
}

#[test]
fn numbering_continues_after_the_project_timezone_changes() -> Result<(), Box<dyn std::error::Error>>
{
    let scope = ("org_demo", "dev");
    let issuer = TestHostIssuer::from_seed([5_u8; 32], "numbering");
    let keys = spawn_jwks_server(issuer.jwks_json())?;
    let host = HostTokens::new(keys.url.clone(), ISSUER.into(), HOST_AUDIENCE.into())?
        .with_environment_scope();
    let state = ServeState::new(
        ServeAuth {
            token: None,
            host: Some(host),
        },
        "127.0.0.1:1".parse()?,
    );
    let claims = jwt_claims(ISSUER, HOST_AUDIENCE, scope.0, Some(scope.1), 240);
    let bearer = format!("Bearer {}", issuer.sign_jwt(&claims));
    for (reset, codes) in [
        ("yearly", ["T-2026-0001", "T-2026-0002", "T-2025-0001"]),
        (
            "monthly",
            ["T-202601-0001", "T-202601-0002", "T-202512-0001"],
        ),
        ("none", ["T-0001", "T-0002", "T-0003"]),
    ] {
        let dir = TempWorkspace::new("numbering-timezone")?;
        let db = prepare_data_dir(&dir.path().join("data"))?;
        let pack = |name: &str, timezone: &str| {
            let source = SERVE_V2_TS
                .replace(r#"reset: "monthly""#, &format!(r#"reset: "{reset}""#))
                .replace(
                    r#"access: "serve.desk","#,
                    &format!(r#"access: "serve.desk", {timezone}"#),
                );
            dir.write(name, &source).map(PackInput::Source)
        };
        let cell = boot_durable_cell(scope, None, &db, &[], Some(&pack("old.ts", "")?), None)
            .map_err(boot_err)?;
        let post = |path: &str, data: &str| -> Result<String, Box<dyn std::error::Error>> {
            let request = make_request("POST", path, Q_DEV, &[("authorization", &bearer)], data);
            let response = dispatch_serve(&cell, &state, &request);
            assert_eq!(response.status, 200, "{reset} {path}: {}", response.body);
            Ok(response.body)
        };
        let stored = |code: &str| {
            let path = format!("/v1/objects/serve.Ticket/{code}");
            let request = make_request("GET", &path, Q_DEV, &[("authorization", &bearer)], "");
            dispatch_serve(&cell, &state, &request).status
        };
        for (index, (zone, code)) in [None, Some("Africa/Cairo"), Some("America/New_York")]
            .into_iter()
            .zip(codes)
            .enumerate()
        {
            if let Some(zone) = zone {
                let next = pack("next.ts", &format!(r#"timezone: "{zone}","#))?;
                let packs = super::load_boot_packs(scope.0, scope.1, &[], Some(&next), None)
                    .map_err(boot_err)?;
                let version = cell
                    .active_definitions_version()
                    .ok()
                    .flatten()
                    .ok_or("missing definitions")?;
                let body = format!(
                    r#"{{"expectedVersion":{version},"artifacts":{}}}"#,
                    serde_json::to_string(&packs.app_artifacts)?
                );
                post("/v1/cell/definitions:apply", &body)?;
            }
            assert_ne!(stored(code), 200, "{code} existed before it was issued");
            let request = json!({"ids": {}, "input": {"amount": "1.00"}, "idempotencyKey": format!("issue-{index}")});
            let issued = post("/v2/actions/serve.issue", &request.to_string())?;
            assert_eq!(
                stored(code),
                200,
                "{reset} {zone:?} did not issue {code}: {issued}"
            );
        }
    }
    Ok(())
}

#[test]
fn signed_action_replay_preserves_receipt_after_restart_and_backup() {
    let issuer = TestHostIssuer::from_seed([5_u8; 32], "receipt");
    let jwks = spawn_jwks_server(issuer.jwks_json()).unwrap();
    let host = HostTokens::new(jwks.url.clone(), ISSUER.into(), HOST_AUDIENCE.into())
        .unwrap()
        .with_environment_scope();
    let state = ServeState::new(
        ServeAuth {
            token: None,
            host: Some(host),
        },
        "127.0.0.1:1".parse().unwrap(),
    );
    let claims = jwt_claims(ISSUER, HOST_AUDIENCE, "org_demo", Some("dev"), 240);
    let bearer = format!("Bearer {}", issuer.sign_jwt(&claims));
    let scratch = TempWorkspace::new("receipt-replay").unwrap();
    let db = prepare_data_dir(&scratch.path().join("data")).unwrap();
    let backup = scratch.path().join("backup.db");
    let pack = PackInput::Source(scratch.write("serve.ts", SERVE_V2_TS).unwrap());
    let written_at = norn_api::local_cell::DEFAULT_LOCAL_CLOCK_MS + 60_000;
    let run = |path: &std::path::Path, source: Option<&PackInput>, advance: bool| {
        let cell = boot_durable_cell(("org_demo", "dev"), None, path, &[], source, None)
            .map_err(boot_err)
            .unwrap();
        if advance {
            assert_eq!(cell.advance_clock_to(written_at), written_at);
        }
        assert_eq!(cell.clock_ms(), written_at);
        let request = make_request(
            "POST",
            "/v2/actions/serve.create",
            Q_DEV,
            &[("authorization", bearer.as_str())],
            r#"{"ids":{"note":"one"},"input":{},"idempotencyKey":"same"}"#,
        );
        let response = dispatch_serve(&cell, &state, &request);
        assert_eq!(response.status, 200, "{}", response.body);
        let result: Value = serde_json::from_str(&response.body).unwrap();
        assert_eq!(result["ok"], true);
        assert!(
            result["receiptHash"]
                .as_str()
                .is_some_and(|s| s.starts_with("sha256:"))
        );
        result
    };
    let original = run(&db, Some(&pack), true);
    LocalCell::backup_file(&db, &backup).unwrap();
    let rebuilt = scratch.path().join("rebuilt.db");
    norn_api::cell_restore::restore_cell(
        &backup,
        &rebuilt,
        &scratch.path().join("journal"),
        None,
        false,
    )
    .unwrap();
    for path in [&db, &backup, &rebuilt] {
        assert_eq!(run(path, None, false), original);
    }
    let view = r#"
import { Agg } from "@norn/authoring/v2"

export const counts = Norn.view(serve, {
  id: "counts", from: Note, groupBy: ["created_by"],
  select: { created_by: (n) => n.created_by, notes: Agg.count() },
  orderBy: [{ column: "created_by" }], limit: { default: 10, max: 20 },
})
"#;
    let updated = PackInput::Source(
        scratch
            .write("new.ts", &format!("{SERVE_V2_TS}{view}"))
            .unwrap(),
    );
    assert_eq!(
        run(&db, Some(&updated), false),
        json!({"ok": true, "output": {}, "receiptHash": original["receiptHash"]})
    );
    let later = written_at + 1;
    let reopened = boot_durable_cell(
        ("org_demo", "dev"),
        Some(later),
        &db,
        &[],
        Some(&updated),
        None,
    )
    .map_err(boot_err)
    .unwrap();
    assert_eq!(reopened.clock_ms(), later);
    let query = make_request(
        "GET",
        "/v1/views/serve.counts",
        Q_DEV,
        &[("authorization", bearer.as_str())],
        "",
    );
    let response = dispatch_serve(&reopened, &state, &query);
    assert_eq!(response.status, 200, "{}", response.body);
    let body: Value = serde_json::from_str(&response.body).unwrap();
    assert_eq!(body["rows"], json!([{"created_by":"user:u1","notes":1}]));
}

#[test]
fn serve_live_websocket_parity_streams_snapshots_and_drains_cleanly() {
    let ws_key = rfc6455_sample_ws_key();
    assert_eq!(ws_accept_key(&ws_key), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");

    let issuer = TestHostIssuer::from_seed([5_u8; 32], "k-live");
    let jwks = spawn_jwks_server(issuer.jwks_json()).unwrap();
    let host_tokens = HostTokens::new(
        jwks.url.clone(),
        ISSUER.to_owned(),
        HOST_AUDIENCE.to_owned(),
    )
    .map(HostTokens::with_environment_scope)
    .unwrap();

    let scratch = TempWorkspace::new("serve-live-ws").unwrap();
    let db_path = prepare_data_dir(&scratch.path().join("data")).unwrap();
    let pack_path = scratch.write("serve.ts", SERVE_V2_TS).unwrap();
    let app_pack = PackInput::Source(pack_path);
    let cell = boot_durable_cell(
        ("org_demo", "dev"),
        None,
        &db_path,
        &[],
        Some(&app_pack),
        None,
    )
    .map_err(boot_err)
    .unwrap();
    assert_upgrade_rejects_conflicting_scope_headers(&cell, &ws_key);

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let bound = listener.local_addr().unwrap();
    let state = Arc::new(ServeState::new(
        ServeAuth {
            token: None,
            host: Some(host_tokens),
        },
        bound,
    ));
    let valid_jwt = format!(
        "Bearer {}",
        issuer.sign_jwt(&jwt_claims(
            ISSUER,
            HOST_AUDIENCE,
            "org_demo",
            Some("dev"),
            240,
        ))
    );

    let non_ws = dispatch_serve(
        &cell,
        &state,
        &make_request(
            "GET",
            "/v1/subscribe",
            Q_DEV,
            &[("authorization", valid_jwt.as_str())],
            "",
        ),
    );
    assert_eq!(non_ws.status, 426);

    let wal = WalCheckpointer::new(WalCheckpointPolicy::default_serve());
    std::thread::scope(|scope| {
        let _shutdown = ShutdownGuard::new(&state);
        let state_srv = Arc::clone(&state);
        let cell_ref = &cell;
        let wal_ref = &wal;
        let listener_ref = &listener;
        let _server = scope.spawn(move || {
            let dispatch = |req: &HttpRequest| dispatch_serve_outcome(cell_ref, &state_srv, req);
            let hooks = ServeHooks {
                dispatch: &dispatch,
                resolver: &state_srv.resolver,
                wal: Some(wal_ref),
            };
            serve_listener(
                listener_ref,
                cell_ref,
                &HostClock::Live,
                &hooks,
                state_srv.stop_flag(),
            )
            .unwrap();
        });

        let mut reader = exercise_live_websocket_client(bound, &valid_jwt, &issuer, &cell, &state);
        state.begin_shutdown();
        let (close_code, close_reason) = read_server_ws_close(&mut reader).unwrap();
        assert_eq!(close_code, 1001);
        assert_eq!(close_reason, "server shutting down");
        drop(reader);
    });

    assert_eq!(finish(&cell).unwrap().exit_code, 0);
}

#[test]
fn serve_live_websocket_closes_with_4401_when_jwt_expires() {
    let issuer = TestHostIssuer::from_seed([6_u8; 32], "k-exp");
    let jwks = spawn_jwks_server(issuer.jwks_json()).unwrap();
    let host_tokens = HostTokens::new(
        jwks.url.clone(),
        ISSUER.to_owned(),
        HOST_AUDIENCE.to_owned(),
    )
    .map(HostTokens::with_environment_scope)
    .unwrap();

    let scratch = TempWorkspace::new("serve-live-ws-exp").unwrap();
    let db_path = prepare_data_dir(&scratch.path().join("data")).unwrap();
    let cell = boot_durable_cell(("org_demo", "dev"), None, &db_path, &[], None, None)
        .map_err(boot_err)
        .unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let bound = listener.local_addr().unwrap();
    let state = Arc::new(ServeState::new(
        ServeAuth {
            token: None,
            host: Some(host_tokens),
        },
        bound,
    ));
    let short_jwt = format!(
        "Bearer {}",
        issuer.sign_jwt(&jwt_claims(
            ISSUER,
            HOST_AUDIENCE,
            "org_demo",
            Some("dev"),
            1,
        ))
    );

    let wal = WalCheckpointer::new(WalCheckpointPolicy::default_serve());
    std::thread::scope(|scope| {
        let _shutdown = ShutdownGuard::new(&state);
        let state_srv = Arc::clone(&state);
        let cell_ref = &cell;
        let wal_ref = &wal;
        let listener_ref = &listener;
        let _server = scope.spawn(move || {
            let dispatch = |req: &HttpRequest| dispatch_serve_outcome(cell_ref, &state_srv, req);
            let hooks = ServeHooks {
                dispatch: &dispatch,
                resolver: &state_srv.resolver,
                wal: Some(wal_ref),
            };
            serve_listener(
                listener_ref,
                cell_ref,
                &HostClock::Live,
                &hooks,
                state_srv.stop_flag(),
            )
            .unwrap();
        });
        let (mut reader, _writer) = open_live_ws(bound, &short_jwt);
        let (close_code, close_reason) = read_server_ws_close(&mut reader).unwrap();
        assert_eq!(close_code, 4401);
        assert_eq!(close_reason, "token expired");
        state.begin_shutdown();
    });

    assert_eq!(finish(&cell).unwrap().exit_code, 0);
}

fn answer_status(
    bound: SocketAddr,
    auth_header: &str,
    start: &str,
    body: &str,
) -> std::io::Result<String> {
    let mut client = TcpStream::connect(bound)?;
    client.set_read_timeout(Some(Duration::from_secs(5)))?;
    let asked = format!(
        "{start}?{Q_DEV} HTTP/1.1\r\nhost: {bound}\r\nauthorization: {auth_header}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    client.write_all(asked.as_bytes())?;
    let mut status = String::new();
    BufReader::new(client).read_line(&mut status)?;
    Ok(status.split(' ').nth(1).unwrap_or_default().to_owned())
}

fn ws_upgrade_status(bound: SocketAddr, auth_header: &str) -> std::io::Result<String> {
    let mut client = TcpStream::connect(bound)?;
    client.set_read_timeout(Some(Duration::from_secs(5)))?;
    let ws_key = rfc6455_sample_ws_key();
    let asked = format!(
        "GET /v1/subscribe?{Q_DEV} HTTP/1.1\r\nhost: {bound}\r\nauthorization: {auth_header}\r\nupgrade: websocket\r\nconnection: Upgrade\r\nsec-websocket-key: {ws_key}\r\nsec-websocket-version: 13\r\nsec-websocket-protocol: norn.live.v2\r\n\r\n"
    );
    client.write_all(asked.as_bytes())?;
    let mut status = String::new();
    BufReader::new(client).read_line(&mut status)?;
    Ok(status.split(' ').nth(1).unwrap_or_default().to_owned())
}

#[test]
fn serve_refuses_an_ended_sign_in_and_closes_its_live_connection() {
    const END: &str = "POST /v1/cell/sign-ins:end";
    let issuer = TestHostIssuer::from_seed([7_u8; 32], "k-ended");
    let jwks = spawn_jwks_server(issuer.jwks_json()).unwrap();
    assert_hegel(6, |tc| {
        let host_tokens = HostTokens::new(
            jwks.url.clone(),
            ISSUER.to_owned(),
            HOST_AUDIENCE.to_owned(),
        )
        .map(HostTokens::with_environment_scope)
        .unwrap();
        let scratch = TempWorkspace::new("serve-ended-sign-in")?;
        let db_path = prepare_data_dir(&scratch.path().join("data"))?;
        let cell = boot_durable_cell(("org_demo", "dev"), None, &db_path, &[], None, None)
            .map_err(boot_err)?;
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let bound = listener.local_addr()?;
        let state = Arc::new(ServeState::new(
            ServeAuth {
                token: None,
                host: Some(host_tokens),
            },
            bound,
        ));
        let people: Vec<_> = (0..range(&tc, 2, 4))
            .map(|who| {
                let mut claims = jwt_claims(ISSUER, HOST_AUDIENCE, "org_demo", Some("dev"), 240);
                claims["sub"] = json!(format!("u{who}"));
                format!("Bearer {}", issuer.sign_jwt(&claims))
            })
            .collect();
        let last = people.len().saturating_sub(1);
        let ends: Vec<_> = (0..range(&tc, 1, 4))
            .map(|_| (range(&tc, 0, last), range(&tc, 0, last)))
            .collect();
        let wal = WalCheckpointer::new(WalCheckpointPolicy::default_serve());
        std::thread::scope(|scope| {
            let _shutdown = ShutdownGuard::new(&state);
            let state_srv = Arc::clone(&state);
            let (cell_ref, wal_ref, listener_ref) = (&cell, &wal, &listener);
            let _server = scope.spawn(move || {
                let dispatch =
                    |req: &HttpRequest| dispatch_serve_outcome(cell_ref, &state_srv, req);
                let hooks = ServeHooks {
                    dispatch: &dispatch,
                    resolver: &state_srv.resolver,
                    wal: Some(wal_ref),
                };
                serve_listener(
                    listener_ref,
                    cell_ref,
                    &HostClock::Live,
                    &hooks,
                    state_srv.stop_flag(),
                )
                .unwrap();
            });
            let mut live: Vec<_> = people
                .iter()
                .map(|bearer| Some(open_live_ws(bound, bearer)))
                .collect();
            for (operator, person) in ends {
                let wanted = if live[operator].is_some() {
                    "200"
                } else {
                    "401"
                };
                let body = json!({"person": format!("user:u{person}"), "reason": "left"});
                let told = answer_status(bound, &people[operator], END, &body.to_string());
                assert_eq!(told.unwrap(), wanted, "{operator} ends {person}");
                if wanted == "200"
                    && let Some((mut reader, _writer)) = live[person].take()
                {
                    assert_eq!(read_server_ws_close(&mut reader).unwrap().0, 4401);
                }
                for (who, bearer) in people.iter().enumerate() {
                    let wanted = if live[who].is_some() { "200" } else { "401" };
                    let told = answer_status(bound, bearer, "GET /v1/defs", "");
                    assert_eq!(
                        told.unwrap(),
                        wanted,
                        "{who} after {operator} ends {person}"
                    );
                    if live[who].is_none() {
                        assert_eq!(
                            ws_upgrade_status(bound, bearer).unwrap(),
                            "401",
                            "ended sign-in {who} upgraded after {operator} ended {person}"
                        );
                    }
                }
            }
            state.begin_shutdown();
            for (mut reader, _writer) in live.into_iter().flatten() {
                assert_eq!(read_server_ws_close(&mut reader).unwrap().0, 1001);
            }
        });
        assert_eq!(finish(&cell)?.exit_code, 0);
        Ok(())
    });
}

#[test]
fn serve_refuses_live_upgrade_before_101_for_revoked_user_and_responsible() {
    const END: &str = "POST /v1/cell/sign-ins:end";
    let issuer = TestHostIssuer::from_seed([8_u8; 32], "k-ended-resp");
    let jwks = spawn_jwks_server(issuer.jwks_json()).unwrap();
    assert_hegel(2, |tc| {
        let host_tokens = HostTokens::new(
            jwks.url.clone(),
            ISSUER.to_owned(),
            HOST_AUDIENCE.to_owned(),
        )
        .map(HostTokens::with_environment_scope)
        .unwrap();
        let scratch = TempWorkspace::new("serve-ended-live-upgrade")?;
        let db_path = prepare_data_dir(&scratch.path().join("data"))?;
        let cell = boot_durable_cell(("org_demo", "dev"), None, &db_path, &[], None, None)
            .map_err(boot_err)?;
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let bound = listener.local_addr()?;
        let state = Arc::new(ServeState::new(
            ServeAuth {
                token: None,
                host: Some(host_tokens),
            },
            bound,
        ));
        let mut op_claims = jwt_claims(ISSUER, HOST_AUDIENCE, "org_demo", Some("dev"), 240);
        op_claims["sub"] = json!("u0");
        let operator = format!("Bearer {}", issuer.sign_jwt(&op_claims));

        let mut user_claims = jwt_claims(ISSUER, HOST_AUDIENCE, "org_demo", Some("dev"), 240);
        user_claims["sub"] = json!("u1");
        let user_bearer = format!("Bearer {}", issuer.sign_jwt(&user_claims));

        let mut svc_claims = jwt_claims(ISSUER, HOST_AUDIENCE, "org_demo", Some("dev"), 240);
        svc_claims["sub"] = json!("bot");
        svc_claims["norn"]["kind"] = json!("service");
        svc_claims["norn"]["role"] = json!("member");
        svc_claims["norn"]["amr"] = json!("api_key");
        svc_claims["norn"]["domainRoles"] = json!([]);
        svc_claims["norn"]["responsiblePerson"] = json!("u1");
        let svc_bearer = format!("Bearer {}", issuer.sign_jwt(&svc_claims));

        let open_first = range(&tc, 0, 1) == 1;
        let wal = WalCheckpointer::new(WalCheckpointPolicy::default_serve());
        std::thread::scope(|scope| {
            let _shutdown = ShutdownGuard::new(&state);
            let state_srv = Arc::clone(&state);
            let (cell_ref, wal_ref, listener_ref) = (&cell, &wal, &listener);
            let _server = scope.spawn(move || {
                let dispatch =
                    |req: &HttpRequest| dispatch_serve_outcome(cell_ref, &state_srv, req);
                let hooks = ServeHooks {
                    dispatch: &dispatch,
                    resolver: &state_srv.resolver,
                    wal: Some(wal_ref),
                };
                serve_listener(
                    listener_ref,
                    cell_ref,
                    &HostClock::Live,
                    &hooks,
                    state_srv.stop_flag(),
                )
                .unwrap();
            });
            let opened = open_first.then(|| {
                (
                    open_live_ws(bound, &user_bearer),
                    open_live_ws(bound, &svc_bearer),
                )
            });
            let body = json!({"person": "user:u1", "reason": "revoked"});
            let ended = answer_status(bound, &operator, END, &body.to_string()).unwrap();
            assert_eq!(ended, "200");
            if let Some(((mut user_reader, _), (mut svc_reader, _))) = opened {
                assert_eq!(read_server_ws_close(&mut user_reader).unwrap().0, 4401);
                assert_eq!(read_server_ws_close(&mut svc_reader).unwrap().0, 4401);
            }
            assert_eq!(ws_upgrade_status(bound, &user_bearer).unwrap(), "401");
            assert_eq!(ws_upgrade_status(bound, &svc_bearer).unwrap(), "401");
            state.begin_shutdown();
        });
        assert_eq!(finish(&cell)?.exit_code, 0);
        Ok(())
    });
}

#[test]
fn serve_live_websocket_does_not_apply_jwt_expiry_to_dotted_static_token() {
    let scratch = TempWorkspace::new("serve-live-dotted-static").unwrap();
    let db_path = prepare_data_dir(&scratch.path().join("data")).unwrap();
    let cell = boot_durable_cell(("org_demo", "dev"), None, &db_path, &[], None, None)
        .map_err(boot_err)
        .unwrap();

    let dotted_static = "aaa.eyJleHAiOjF9.bbb";
    let tok_path = write_owner_only(&scratch, "token", &format!("{dotted_static}\n"));
    let scope = local_scope("org_demo", "dev");

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let bound = listener.local_addr().unwrap();
    let state = Arc::new(ServeState::new(
        ServeAuth {
            token: Some(StaticToken::load_scoped(&tok_path, scope).unwrap()),
            host: None,
        },
        bound,
    ));
    let auth_header = format!("Bearer {dotted_static}");

    let wal = WalCheckpointer::new(WalCheckpointPolicy::default_serve());
    std::thread::scope(|scope_threads| {
        let _shutdown = ShutdownGuard::new(&state);
        let state_srv = Arc::clone(&state);
        let cell_ref = &cell;
        let wal_ref = &wal;
        let listener_ref = &listener;
        let _server = scope_threads.spawn(move || {
            let dispatch = |req: &HttpRequest| dispatch_serve_outcome(cell_ref, &state_srv, req);
            let hooks = ServeHooks {
                dispatch: &dispatch,
                resolver: &state_srv.resolver,
                wal: Some(wal_ref),
            };
            serve_listener(
                listener_ref,
                cell_ref,
                &HostClock::Live,
                &hooks,
                state_srv.stop_flag(),
            )
            .unwrap();
        });

        let (mut reader, mut writer) = open_live_ws(bound, &auth_header);
        write_masked_ws_text(
            &mut writer,
            &json!({ "type": "subscribe", "id": "d1", "path": format!("/v1/defs?{Q_DEV}") })
                .to_string(),
        )
        .unwrap();
        let (opcode, text) = read_server_ws_text(&mut reader).unwrap();
        assert_eq!(opcode, 0x1, "static token must not close with 4401: {text}");
        let snap: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(snap["type"], json!("snapshot"));
        assert_eq!(snap["id"], json!("d1"));

        state.begin_shutdown();
        let (close_code, _) = read_server_ws_close(&mut reader).unwrap();
        assert_eq!(close_code, 1001);
        drop(writer);
        drop(reader);
    });

    assert_eq!(finish(&cell).unwrap().exit_code, 0);
}

#[test]
fn serve_live_websocket_interrupts_incomplete_frame_on_shutdown() {
    let issuer = TestHostIssuer::from_seed([8_u8; 32], "k-partial");
    let jwks = spawn_jwks_server(issuer.jwks_json()).unwrap();
    let host_tokens = HostTokens::new(
        jwks.url.clone(),
        ISSUER.to_owned(),
        HOST_AUDIENCE.to_owned(),
    )
    .map(HostTokens::with_environment_scope)
    .unwrap();

    let scratch = TempWorkspace::new("serve-live-ws-partial").unwrap();
    let db_path = prepare_data_dir(&scratch.path().join("data")).unwrap();
    let cell = boot_durable_cell(("org_demo", "dev"), None, &db_path, &[], None, None)
        .map_err(boot_err)
        .unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let bound = listener.local_addr().unwrap();
    let state = Arc::new(ServeState::new(
        ServeAuth {
            token: None,
            host: Some(host_tokens),
        },
        bound,
    ));
    let valid_jwt = format!(
        "Bearer {}",
        issuer.sign_jwt(&jwt_claims(
            ISSUER,
            HOST_AUDIENCE,
            "org_demo",
            Some("dev"),
            240,
        ))
    );

    let wal = WalCheckpointer::new(WalCheckpointPolicy::default_serve());
    std::thread::scope(|scope| {
        let _shutdown = ShutdownGuard::new(&state);
        let state_srv = Arc::clone(&state);
        let cell_ref = &cell;
        let wal_ref = &wal;
        let listener_ref = &listener;
        let _server = scope.spawn(move || {
            let dispatch = |req: &HttpRequest| dispatch_serve_outcome(cell_ref, &state_srv, req);
            let hooks = ServeHooks {
                dispatch: &dispatch,
                resolver: &state_srv.resolver,
                wal: Some(wal_ref),
            };
            serve_listener(
                listener_ref,
                cell_ref,
                &HostClock::Live,
                &hooks,
                state_srv.stop_flag(),
            )
            .unwrap();
        });
        let (mut reader, mut writer) = open_live_ws(bound, &valid_jwt);
        writer.write_all(&[0x81, 0x8A]).unwrap();
        writer.flush().unwrap();
        std::thread::sleep(Duration::from_millis(60));

        let started = Instant::now();
        state.begin_shutdown();
        let (close_code, close_reason) = read_server_ws_close(&mut reader).unwrap();
        assert_eq!(close_code, 1001);
        assert_eq!(close_reason, "server shutting down");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "shutdown took too long while reading incomplete WS frame: {:?}",
            started.elapsed()
        );
        drop(writer);
        drop(reader);
    });

    assert_eq!(finish(&cell).unwrap().exit_code, 0);
}

#[test]
fn route_commit_detection_publishes_when_commit_seq_advances_regardless_of_status() {
    assert!(commit_observed(
        Some(4),
        Some(5),
        Some(1),
        Some(1),
        500,
        true
    ));
    assert!(commit_observed(
        Some(4),
        Some(4),
        Some(1),
        Some(2),
        500,
        true
    ));
    assert!(commit_observed(Some(4), Some(4), None, Some(1), 500, true));
    assert!(commit_observed(
        Some(4),
        Some(4),
        Some(1),
        Some(1),
        200,
        true
    ));
    assert!(!commit_observed(
        Some(4),
        Some(4),
        Some(1),
        Some(1),
        500,
        true
    ));
    assert!(!commit_observed(
        Some(4),
        Some(4),
        Some(1),
        Some(1),
        200,
        false
    ));
}

#[test]
fn wal_checkpointer_requeues_when_passive_is_busy_or_incomplete() {
    let checkpointer = WalCheckpointer::new(WalCheckpointPolicy {
        write_threshold: 2,
        interval: Duration::from_millis(25),
    });
    assert!(!checkpointer.record_write());
    assert!(checkpointer.record_write());

    let busy = checkpointer.maybe_checkpoint_with(|| {
        Ok(WalCheckpoint {
            busy: true,
            log_frames: 4,
            checkpointed_frames: 2,
        })
    });
    assert!(matches!(busy, Some(Ok(stats)) if stats.busy));
    assert_eq!(checkpointer.pending_writes(), 1);

    let skipped_calls = AtomicU64::new(0);
    let immediate = checkpointer.maybe_checkpoint_with(|| {
        skipped_calls.fetch_add(1, Ordering::AcqRel);
        Ok(WalCheckpoint {
            busy: false,
            log_frames: 0,
            checkpointed_frames: 0,
        })
    });
    assert!(immediate.is_none());
    assert_eq!(skipped_calls.load(Ordering::Acquire), 0);

    std::thread::sleep(Duration::from_millis(35));
    let incomplete = checkpointer.maybe_checkpoint_with(|| {
        Ok(WalCheckpoint {
            busy: false,
            log_frames: 4,
            checkpointed_frames: 3,
        })
    });
    assert!(matches!(incomplete, Some(Ok(_))));
    assert_eq!(checkpointer.pending_writes(), 1);

    std::thread::sleep(Duration::from_millis(35));
    let errored = checkpointer.maybe_checkpoint_with(|| Err("temporary lock".to_owned()));
    assert!(matches!(errored, Some(Err(_))));
    assert_eq!(checkpointer.pending_writes(), 1);

    let drained = checkpointer.maybe_checkpoint_with(|| {
        Ok(WalCheckpoint {
            busy: false,
            log_frames: 4,
            checkpointed_frames: 4,
        })
    });
    assert!(matches!(drained, Some(Ok(_))));
    assert_eq!(checkpointer.pending_writes(), 0);
}

fn run_sustained_writes(
    cell: &LocalCell,
    state: &ServeState,
    secret: &str,
    checkpointer: &WalCheckpointer,
    writers: usize,
    per_writer: usize,
) -> (u64, u64) {
    let passive_runs = AtomicU64::new(0);
    let passive_frames = AtomicU64::new(0);
    std::thread::scope(|scope_threads| {
        for worker in 0..writers {
            let runs_ref = &passive_runs;
            let frames_ref = &passive_frames;
            let _handle = scope_threads.spawn(move || {
                let clerk = [
                    ("x-norn-dev-token", secret),
                    ("x-norn-actor", "writer"),
                    ("x-norn-roles", "member,clerk"),
                ];
                for seq in 0..per_writer {
                    let body = json!({
                        "ids": { "note": format!("w{worker}-n{seq}") },
                        "input": {},
                        "idempotencyKey": format!("idem-{worker}-{seq}")
                    })
                    .to_string();
                    let resp: HttpResponse = dispatch_serve(
                        cell,
                        state,
                        &make_request("POST", "/v2/actions/serve.create", Q_DEV, &clerk, &body),
                    );
                    assert_eq!(
                        resp.status, 200,
                        "write {worker}:{seq} failed: {}",
                        resp.body
                    );
                    if checkpointer.record_write()
                        && let Some(Ok(stats)) = checkpointer.maybe_checkpoint(cell)
                    {
                        runs_ref.fetch_add(1, Ordering::AcqRel);
                        frames_ref.fetch_add(stats.checkpointed_frames, Ordering::AcqRel);
                    }
                }
            });
        }
    });
    (
        passive_runs.load(Ordering::Acquire),
        passive_frames.load(Ordering::Acquire),
    )
}

#[test]
fn wal_checkpoint_policy_and_sustained_writes_stay_bounded_without_stalling() {
    let policy = WalCheckpointPolicy::default_serve();
    assert!(!policy.should_checkpoint(0, Duration::from_secs(60)));
    assert!(!policy.should_checkpoint(
        WAL_CHECKPOINT_WRITE_THRESHOLD.saturating_sub(1),
        Duration::from_millis(10)
    ));
    assert!(policy.should_checkpoint(WAL_CHECKPOINT_WRITE_THRESHOLD, Duration::ZERO));
    assert!(policy.should_checkpoint(1, WAL_CHECKPOINT_INTERVAL));

    let scratch = TempWorkspace::new("wal-sustained-writes").unwrap();
    let db_path = prepare_data_dir(&scratch.path().join("data")).unwrap();
    let pack_path = scratch.write("serve.ts", SERVE_V2_TS).unwrap();
    let app_pack = PackInput::Source(pack_path);
    let cell = boot_durable_cell(
        ("org_demo", "dev"),
        None,
        &db_path,
        &[],
        Some(&app_pack),
        None,
    )
    .map_err(boot_err)
    .unwrap();

    let scope = local_scope("org_demo", "dev");
    let token = test_token('w');
    let tok_path = write_owner_only(&scratch, "token", &format!("{token}\n"));
    let state = ServeState::new(
        ServeAuth {
            token: Some(StaticToken::load_scoped(&tok_path, scope).unwrap()),
            host: None,
        },
        "127.0.0.1:1".parse().unwrap(),
    );

    let checkpointer = WalCheckpointer::new(WalCheckpointPolicy {
        write_threshold: 16,
        interval: Duration::from_secs(5),
    });
    let (writers, per_writer) = (4_usize, 32_usize);
    let total_items = writers.saturating_mul(per_writer);
    let (passive_runs, passive_frames) =
        run_sustained_writes(&cell, &state, &token, &checkpointer, writers, per_writer);
    assert!(passive_runs >= 2, "expected >=2 passive WAL checkpoints");
    assert!(
        passive_frames > 0,
        "expected passive WAL checkpoints to fold frames"
    );

    let started = Instant::now();
    let final_stats = cell.checkpoint_wal_truncate().unwrap();
    let elapsed = started.elapsed();
    assert!(!final_stats.busy);
    assert_eq!(final_stats.log_frames, 0);
    assert!(
        elapsed < Duration::from_secs(10),
        "shutdown WAL truncate took too long: {elapsed:?}"
    );
    let wal_file = db_path.with_extension("db-wal");
    if wal_file.exists() {
        assert_eq!(std::fs::metadata(&wal_file).unwrap().len(), 0);
    }
    drop(cell);

    let reopened = boot_durable_cell(("org_demo", "dev"), None, &db_path, &[], None, None)
        .map_err(boot_err)
        .unwrap();
    let clerk = [
        ("x-norn-dev-token", token.as_str()),
        ("x-norn-actor", "reader"),
        ("x-norn-roles", "clerk"),
    ];
    let list = dispatch_serve(
        &reopened,
        &state,
        &make_request(
            "GET",
            "/v1/objects/serve.Note",
            &format!("{Q_DEV}&limit=200"),
            &clerk,
            "",
        ),
    );
    assert_eq!(list.status, 200, "{}", list.body);
    let doc: Value = serde_json::from_str(&list.body).unwrap();
    let records = doc["records"].as_array().expect("records array");
    assert_eq!(records.len(), total_items);
}
