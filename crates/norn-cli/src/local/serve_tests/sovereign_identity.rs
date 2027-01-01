use std::collections::BTreeMap;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use norn_api::identity::{SCIM_GROUP_SCHEMA, SCIM_PATCH_SCHEMA, SCIM_USER_SCHEMA};
use norn_api::principal::TestHostIssuer;
use serde_json::{Value, json};

use super::super::dev_server::{HostClock, ServeHooks, serve_listener};
use super::super::http_wire::HttpRequest;
use super::super::pack::PackInput;
use super::super::serve::{
    ServeState, authenticate_serve_live, dispatch_serve_outcome, finish,
    load_sovereign_identity_for_serve, prepare_data_dir,
};
use super::super::serve_auth::{ServeAuth, StaticToken, check_serve_auth_config};
use super::super::serve_wal::{WalCheckpointPolicy, WalCheckpointer};
use super::super::{boot_durable_cell, local_scope};
use super::{Q_DEV, SERVE_V2_TS, ShutdownGuard, boot_err, now_secs, test_token, write_owner_only};
use crate::test_support::TempWorkspace;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SOVEREIGN_ISSUER: &str = "https://idp.example.com/tenant";
const SOVEREIGN_AUDIENCE: &str = "norn-cell:org_demo:dev";
const SCIM_TOKEN: &str = "scim-sync-secret-primary-0123456789abcdef";
const SCIM_HMAC_KEY: &str = "hex:2122232425262728292a2b2c2d2e2f303132333435363738393a3b3c3d3e3f40";
const BG_HMAC_KEY: &str = "hex:4142434445464748494a4b4c4d4e4f505152535455565758595a5b5c5d5e5f60";
const BG_SECRET: &str = "break-glass-recovery-secret-0123456789ab";

const MEMBERSHIP_V2_TS: &str = r#"
import { Norn, T } from "@norn/authoring/v2"

const desk = Norn.domain({
  namespace: "desk",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "desk.people",
})

export const people = Norn.access(desk, { id: "people", roles: ["operator"] })

const Member = Norn.object(desk, {
  name: "Member",
  implements: ["inventory.Location"],
  properties: {
    person: T.text({ maxBytes: 64 }),
    role: T.text({ maxBytes: 64 }),
    status: T.text({ maxBytes: 64 }),
    starts: T.date(),
    ends: T.option(T.date()),
  },
})

export const enroll = Norn.action(desk, {
  id: "enroll",
  produces: { member: Member },
  input: {
    person: Member.properties.person,
    role: Member.properties.role,
    status: Member.properties.status,
    starts: Member.properties.starts,
  },
  decide: (ctx) => ({
    write: {
      member: {
        person: ctx.input.person,
        role: ctx.input.role,
        status: ctx.input.status,
        starts: ctx.input.starts,
      },
    },
  }),
})

export const members = Norn.membership(desk, {
  id: "members",
  on: Member,
  subject: "person",
  status: "status",
  active: ["active"],
  from: "starts",
  until: "ends",
  timezone: "Africa/Cairo",
  keepers: { property: "role", anyOf: ["owner"] },
  withoutRecord: [],
})
"#;

struct LiveHttpReply {
    status: u16,
    headers: BTreeMap<String, String>,
    body: String,
}

fn send_tcp_http(
    addr: SocketAddr,
    method: &str,
    target: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> TestResult<LiveHttpReply> {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut wire = format!(
        "{method} {target} HTTP/1.1\r\nhost: {addr}\r\nconnection: close\r\ncontent-length: {}\r\n",
        body.len()
    );
    for (name, value) in headers {
        wire.push_str(name);
        wire.push_str(": ");
        wire.push_str(value);
        wire.push_str("\r\n");
    }
    wire.push_str("\r\n");
    wire.push_str(body);
    stream.write_all(wire.as_bytes())?;
    stream.flush()?;

    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    let _read = reader.read_line(&mut status_line)?;
    let status = status_line
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| format!("missing HTTP status line: `{status_line}`"))?
        .parse::<u16>()?;
    let mut resp_headers = BTreeMap::new();
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            resp_headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    let body_text = if let Some(len) = resp_headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
    {
        let mut buf = vec![0_u8; len];
        reader.read_exact(&mut buf)?;
        String::from_utf8(buf)?
    } else {
        let mut buf = String::new();
        let _read = reader.read_to_string(&mut buf)?;
        buf
    };
    Ok(LiveHttpReply {
        status,
        headers: resp_headers,
        body: body_text,
    })
}

fn sign_sovereign_jwt(issuer: &TestHostIssuer, sub: &str) -> String {
    let now = now_secs();
    let claims = json!({
        "iss": SOVEREIGN_ISSUER,
        "aud": SOVEREIGN_AUDIENCE,
        "sub": sub,
        "iat": now.saturating_sub(5),
        "exp": now.saturating_add(240),
        "amr": ["mfa"],
        "org": "org_demo",
        "env": "dev"
    });
    issuer.sign_jwt(&claims)
}

fn write_sovereign_config(scratch: &TempWorkspace, issuer: &TestHostIssuer) -> std::path::PathBuf {
    let config = json!({
        "providers": [{
            "providerId": "idp-a",
            "issuer": SOVEREIGN_ISSUER,
            "audience": SOVEREIGN_AUDIENCE,
            "jwks": {
                "mode": "staticJwks",
                "jwksJson": issuer.jwks_json()
            },
            "roleAuthority": "cellDirectoryMapped",
            "maxTokenTtlSecs": 300,
            "allowedAmr": ["mfa"],
            "requireEnv": true
        }],
        "groupRoleMappings": [
            {
                "providerId": "idp-a",
                "externalGroupId": "grp-owners",
                "nornGroupKey": "owners",
                "roles": ["owner"]
            },
            {
                "providerId": "idp-a",
                "externalGroupId": "grp-desk",
                "nornGroupKey": "desk",
                "roles": ["member", "clerk"]
            }
        ],
        "scim": {
            "providerId": "idp-a",
            "hmacKey": SCIM_HMAC_KEY,
            "primaryKey": {
                "keyId": "k-primary",
                "bearerToken": SCIM_TOKEN
            }
        },
        "breakGlass": {
            "hmacKey": BG_HMAC_KEY,
            "recoverySecret": BG_SECRET,
            "requireActiveOwner": true
        },
        "bootstrapUsers": [{
            "providerId": "idp-a",
            "externalId": "u-owner",
            "userName": "owner@example.com",
            "displayName": "Bootstrap Owner",
            "active": true
        }],
        "bootstrapGroups": [{
            "providerId": "idp-a",
            "externalId": "grp-owners",
            "displayName": "Owners",
            "memberExternalIds": ["u-owner"]
        }],
        "strictDirectoryUsers": true
    })
    .to_string();
    write_owner_only(scratch, "sovereign-identity.json", &config)
}

fn assert_scim_error_reply(reply: &LiveHttpReply, expected_status: u16) -> TestResult {
    assert_eq!(reply.status, expected_status, "{}", reply.body);
    assert_eq!(
        reply.headers.get("content-type").map(String::as_str),
        Some("application/scim+json"),
        "expected SCIM content-type: {:?}",
        reply.headers
    );
    let doc: Value = serde_json::from_str(&reply.body)?;
    assert_eq!(
        doc.pointer("/schemas/0").and_then(Value::as_str),
        Some("urn:ietf:params:scim:api:messages:2.0:Error")
    );
    Ok(())
}

fn assert_unconfigured_scim_fails_closed_over_tcp() -> TestResult {
    let scratch = TempWorkspace::new("sovereign-unconfigured-tcp")?;
    let db_path = prepare_data_dir(&scratch.path().join("data"))?;
    let cell = boot_durable_cell(("org_demo", "dev"), None, &db_path, &[], None, None)
        .map_err(boot_err)?;
    let tok_path = write_owner_only(&scratch, "token", &format!("{}\n", test_token('u')));
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let bound = listener.local_addr()?;
    let state = Arc::new(ServeState::new(
        ServeAuth {
            token: Some(StaticToken::load_scoped(
                &tok_path,
                local_scope("org_demo", "dev"),
            )?),
            host: None,
        },
        bound,
    ));
    let wal = WalCheckpointer::new(WalCheckpointPolicy::default_serve());
    std::thread::scope(|scope_threads| -> TestResult {
        let _shutdown = ShutdownGuard::new(&state);
        let state_srv = Arc::clone(&state);
        let cell_ref = &cell;
        let wal_ref = &wal;
        let listener_ref = &listener;
        let _server = scope_threads.spawn(move || {
            let dispatch = |req: &HttpRequest| dispatch_serve_outcome(cell_ref, &state_srv, req);
            let live_auth = |req: &HttpRequest| authenticate_serve_live(cell_ref, &state_srv, req);
            let hooks = ServeHooks {
                dispatch: &dispatch,
                live_auth: &live_auth,
                wal: Some(wal_ref),
            };
            let _served = serve_listener(
                listener_ref,
                cell_ref,
                &HostClock::Live,
                &hooks,
                state_srv.stop_flag(),
            );
        });
        for (method, target, body) in [
            ("GET", "/scim/v2/Users", ""),
            (
                "POST",
                "/scim/v2/Users",
                r#"{"schemas":["urn:ietf:params:scim:schemas:core:2.0:User"],"externalId":"u1","userName":"u1@example.com","active":true}"#,
            ),
        ] {
            let reply = send_tcp_http(
                bound,
                method,
                target,
                &[("content-type", "application/scim+json")],
                body,
            )?;
            assert_scim_error_reply(&reply, 401)?;
        }
        state.begin_shutdown();
        Ok(())
    })?;
    assert_eq!(finish(&cell)?.exit_code, 0);
    Ok(())
}

fn provision_scim_clerk_and_group(bound: SocketAddr, scim_auth: &str) -> TestResult<String> {
    let scim_user_body = json!({
        "schemas": [SCIM_USER_SCHEMA],
        "externalId": "u-clerk",
        "userName": "clerk@example.com",
        "displayName": "Clerk One",
        "active": true
    })
    .to_string();
    for bad_auth in [None, Some("Bearer invalid-scim-token-0123456789abcdef")] {
        let mut hdrs = vec![("content-type", "application/scim+json")];
        if let Some(auth) = bad_auth {
            hdrs.push(("authorization", auth));
        }
        let denied = send_tcp_http(bound, "POST", "/scim/v2/Users", &hdrs, &scim_user_body)?;
        assert_scim_error_reply(&denied, 401)?;
    }

    let created_user = send_tcp_http(
        bound,
        "POST",
        "/scim/v2/Users",
        &[
            ("authorization", scim_auth),
            ("content-type", "application/scim+json"),
        ],
        &scim_user_body,
    )?;
    assert_eq!(created_user.status, 201, "{}", created_user.body);
    let created_user_doc: Value = serde_json::from_str(&created_user.body)?;
    let clerk_id = created_user_doc
        .get("id")
        .and_then(Value::as_str)
        .ok_or("missing SCIM user id")?
        .to_owned();

    let scim_group_body = json!({
        "schemas": [SCIM_GROUP_SCHEMA],
        "externalId": "grp-desk",
        "displayName": "Desk Clerks",
        "members": [{ "value": clerk_id, "type": "User" }]
    })
    .to_string();
    let created_group = send_tcp_http(
        bound,
        "POST",
        "/scim/v2/Groups",
        &[
            ("authorization", scim_auth),
            ("content-type", "application/scim+json"),
        ],
        &scim_group_body,
    )?;
    assert_eq!(created_group.status, 201, "{}", created_group.body);
    Ok(clerk_id)
}

fn assert_oidc_action_read_and_revocation(
    bound: SocketAddr,
    issuer: &TestHostIssuer,
    scim_auth: &str,
    clerk_id: &str,
) -> TestResult {
    let clerk_jwt = format!("Bearer {}", sign_sovereign_jwt(issuer, "u-clerk"));
    let action_body = json!({
        "ids": { "note": "note-sovereign-1" },
        "input": {},
        "idempotencyKey": "sovereign-create-1"
    })
    .to_string();
    let created_note = send_tcp_http(
        bound,
        "POST",
        &format!("/v2/actions/serve.create?{Q_DEV}"),
        &[
            ("authorization", clerk_jwt.as_str()),
            ("content-type", "application/json"),
        ],
        &action_body,
    )?;
    assert_eq!(created_note.status, 200, "{}", created_note.body);

    let read_target = format!("/v1/objects/serve.Note/note-sovereign-1?{Q_DEV}");
    let read_before = send_tcp_http(
        bound,
        "GET",
        &read_target,
        &[("authorization", clerk_jwt.as_str())],
        "",
    )?;
    assert_eq!(read_before.status, 200, "{}", read_before.body);
    let read_doc: Value = serde_json::from_str(&read_before.body)?;
    assert_eq!(
        read_doc
            .pointer("/values/created_by")
            .and_then(Value::as_str),
        Some("user:idp-a:u-clerk")
    );

    let deactivate_body = json!({
        "schemas": [SCIM_PATCH_SCHEMA],
        "Operations": [{ "op": "replace", "path": "active", "value": false }]
    })
    .to_string();
    let deactivated = send_tcp_http(
        bound,
        "PATCH",
        &format!("/scim/v2/Users/{clerk_id}"),
        &[
            ("authorization", scim_auth),
            ("content-type", "application/scim+json"),
        ],
        &deactivate_body,
    )?;
    assert_eq!(deactivated.status, 200, "{}", deactivated.body);

    let read_after = send_tcp_http(
        bound,
        "GET",
        &read_target,
        &[("authorization", clerk_jwt.as_str())],
        "",
    )?;
    assert_eq!(read_after.status, 403, "{}", read_after.body);
    Ok(())
}

fn assert_owner_break_glass_over_tcp(
    bound: SocketAddr,
    issuer: &TestHostIssuer,
    scim_auth: &str,
) -> TestResult {
    let deactivate_body = json!({
        "schemas": [SCIM_PATCH_SCHEMA],
        "Operations": [{ "op": "replace", "path": "active", "value": false }]
    })
    .to_string();
    let owner_patch = send_tcp_http(
        bound,
        "PATCH",
        "/scim/v2/Users/idp-a__u-owner",
        &[
            ("authorization", scim_auth),
            ("content-type", "application/scim+json"),
        ],
        &deactivate_body,
    )?;
    assert_scim_error_reply(&owner_patch, 409)?;

    let owner_jwt = format!("Bearer {}", sign_sovereign_jwt(issuer, "u-owner"));
    let owner_still_active = send_tcp_http(
        bound,
        "GET",
        &format!("/v1/defs?{Q_DEV}"),
        &[("authorization", owner_jwt.as_str())],
        "",
    )?;
    assert_eq!(
        owner_still_active.status, 200,
        "{}",
        owner_still_active.body
    );

    let owner_break_glass = send_tcp_http(
        bound,
        "PATCH",
        "/scim/v2/Users/idp-a__u-owner",
        &[
            ("authorization", scim_auth),
            ("content-type", "application/scim+json"),
            ("x-norn-break-glass-operator", "user:secops-lead"),
            ("x-norn-break-glass-reason", "emergency owner key rotation"),
            ("x-norn-break-glass-secret", BG_SECRET),
        ],
        &deactivate_body,
    )?;
    assert_eq!(owner_break_glass.status, 200, "{}", owner_break_glass.body);

    let owner_after_bg = send_tcp_http(
        bound,
        "GET",
        &format!("/v1/defs?{Q_DEV}"),
        &[("authorization", owner_jwt.as_str())],
        "",
    )?;
    assert_eq!(owner_after_bg.status, 403, "{}", owner_after_bg.body);
    Ok(())
}

fn exercise_unconfigured_membership_scim_checks(
    bound: SocketAddr,
    static_secret: &str,
) -> TestResult {
    let enroll_body = json!({
        "ids": { "member": "m-keeper" },
        "input": {
            "person": "user:keeper",
            "role": "owner",
            "status": "active",
            "starts": "2020-01-01"
        },
        "idempotencyKey": "enroll-keeper-1"
    })
    .to_string();
    let enrolled = send_tcp_http(
        bound,
        "POST",
        &format!("/v2/actions/desk.enroll?{Q_DEV}"),
        &[
            ("x-norn-dev-token", static_secret),
            ("x-norn-actor", "user:keeper"),
            ("x-norn-roles", "owner,operator"),
            ("content-type", "application/json"),
        ],
        &enroll_body,
    )?;
    assert_eq!(enrolled.status, 200, "{}", enrolled.body);

    let stranger_defs = send_tcp_http(
        bound,
        "GET",
        &format!("/v1/defs?{Q_DEV}"),
        &[
            ("x-norn-dev-token", static_secret),
            ("x-norn-actor", "user:stranger"),
            ("x-norn-roles", "owner,operator"),
        ],
        "",
    )?;
    assert_eq!(stranger_defs.status, 403, "{}", stranger_defs.body);
    let stranger_doc: Value = serde_json::from_str(&stranger_defs.body)?;
    assert_eq!(
        stranger_doc.get("code").and_then(Value::as_str),
        Some("authz.no_active_access")
    );

    for (method, target, body) in [
        ("GET", "/scim/v2/Users", ""),
        (
            "POST",
            "/scim/v2/Users",
            r#"{"schemas":["urn:ietf:params:scim:schemas:core:2.0:User"],"externalId":"u1","userName":"u1@example.com","active":true}"#,
        ),
    ] {
        let reply = send_tcp_http(
            bound,
            method,
            target,
            &[("content-type", "application/scim+json")],
            body,
        )?;
        assert_scim_error_reply(&reply, 401)?;
    }
    Ok(())
}

fn assert_unconfigured_scim_fails_closed_with_membership_pack() -> TestResult {
    let scratch = TempWorkspace::new("sovereign-unconfigured-membership-tcp")?;
    let db_path = prepare_data_dir(&scratch.path().join("data"))?;
    let pack = PackInput::Source(scratch.write("membership.ts", MEMBERSHIP_V2_TS)?);
    let base = [std::path::PathBuf::from("foundation")];
    let cell = boot_durable_cell(
        ("org_demo", "dev"),
        None,
        &db_path,
        &base,
        Some(&pack),
        None,
    )
    .map_err(boot_err)?;
    let static_secret = test_token('m');
    let tok_path = write_owner_only(&scratch, "token", &format!("{static_secret}\n"));
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let bound = listener.local_addr()?;
    let state = Arc::new(ServeState::new(
        ServeAuth {
            token: Some(StaticToken::load_scoped(
                &tok_path,
                local_scope("org_demo", "dev"),
            )?),
            host: None,
        },
        bound,
    ));
    let wal = WalCheckpointer::new(WalCheckpointPolicy::default_serve());
    std::thread::scope(|scope_threads| -> TestResult {
        let _shutdown = ShutdownGuard::new(&state);
        let state_srv = Arc::clone(&state);
        let cell_ref = &cell;
        let wal_ref = &wal;
        let listener_ref = &listener;
        let _server = scope_threads.spawn(move || {
            let dispatch = |req: &HttpRequest| dispatch_serve_outcome(cell_ref, &state_srv, req);
            let live_auth = |req: &HttpRequest| authenticate_serve_live(cell_ref, &state_srv, req);
            let hooks = ServeHooks {
                dispatch: &dispatch,
                live_auth: &live_auth,
                wal: Some(wal_ref),
            };
            let _served = serve_listener(
                listener_ref,
                cell_ref,
                &HostClock::Live,
                &hooks,
                state_srv.stop_flag(),
            );
        });
        exercise_unconfigured_membership_scim_checks(bound, &static_secret)?;
        state.begin_shutdown();
        Ok(())
    })?;
    assert_eq!(finish(&cell)?.exit_code, 0);
    Ok(())
}

fn exercise_live_sovereign_tcp_flow(bound: SocketAddr, issuer: &TestHostIssuer) -> TestResult {
    let scim_auth = format!("Bearer {SCIM_TOKEN}");
    let clerk_id = provision_scim_clerk_and_group(bound, &scim_auth)?;
    assert_oidc_action_read_and_revocation(bound, issuer, &scim_auth, &clerk_id)?;
    assert_owner_break_glass_over_tcp(bound, issuer, &scim_auth)
}

#[test]
fn serve_sovereign_identity_config_live_loopback_http_lifecycle() -> TestResult {
    let auth_conflict_cases = [
        (true, false, None, None, None, true),
        (true, true, None, None, None, false),
        (true, false, None, None, Some("https://idp.test"), false),
        (
            true,
            false,
            Some("https://idp.test/jwks"),
            Some("https://idp.test"),
            None,
            false,
        ),
        (false, false, None, None, None, false),
    ];
    norn_testkit::finite::check_oracle(
        auth_conflict_cases,
        |(has_id, has_tok, jwks, iss, oidc, allowed)| -> TestResult {
            assert_eq!(
                check_serve_auth_config(has_id, has_tok, jwks, iss, oidc).is_ok(),
                allowed
            );
            Ok(())
        },
    )?;

    assert_unconfigured_scim_fails_closed_over_tcp()?;
    assert_unconfigured_scim_fails_closed_with_membership_pack()?;

    let issuer = TestHostIssuer::from_seed([73_u8; 32], "k-sovereign-live");
    let scratch = TempWorkspace::new("sovereign-live-tcp")?;
    let db_path = prepare_data_dir(&scratch.path().join("data"))?;
    let pack = PackInput::Source(scratch.write("serve.ts", SERVE_V2_TS)?);
    let base = [std::path::PathBuf::from("foundation")];
    let cell = boot_durable_cell(
        ("org_demo", "dev"),
        None,
        &db_path,
        &base,
        Some(&pack),
        None,
    )
    .map_err(boot_err)?;
    let config_path = write_sovereign_config(&scratch, &issuer);
    let loaded = load_sovereign_identity_for_serve(&config_path, cell.scope())?;
    let cell = cell.with_sovereign_identity(&loaded);

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let bound = listener.local_addr()?;
    let state = Arc::new(ServeState::from_resolver(
        loaded.principal_resolver(),
        bound,
    ));
    let wal = WalCheckpointer::new(WalCheckpointPolicy::default_serve());

    std::thread::scope(|scope_threads| -> TestResult {
        let _shutdown = ShutdownGuard::new(&state);
        let state_srv = Arc::clone(&state);
        let cell_ref = &cell;
        let wal_ref = &wal;
        let listener_ref = &listener;
        let _server = scope_threads.spawn(move || {
            let dispatch = |req: &HttpRequest| dispatch_serve_outcome(cell_ref, &state_srv, req);
            let live_auth = |req: &HttpRequest| authenticate_serve_live(cell_ref, &state_srv, req);
            let hooks = ServeHooks {
                dispatch: &dispatch,
                live_auth: &live_auth,
                wal: Some(wal_ref),
            };
            let _served = serve_listener(
                listener_ref,
                cell_ref,
                &HostClock::Live,
                &hooks,
                state_srv.stop_flag(),
            );
        });
        exercise_live_sovereign_tcp_flow(bound, &issuer)?;
        state.begin_shutdown();
        Ok(())
    })?;
    assert_eq!(finish(&cell)?.exit_code, 0);
    Ok(())
}

#[cfg(unix)]
#[test]
fn serve_sovereign_identity_refuses_non_owner_only_config_permissions() -> TestResult {
    use std::os::unix::fs::PermissionsExt as _;

    let issuer = TestHostIssuer::from_seed([79_u8; 32], "k-sovereign-perms");
    let scratch = TempWorkspace::new("sovereign-perms")?;
    let config_path = write_sovereign_config(&scratch, &issuer);
    let scope = local_scope("org_demo", "dev");

    norn_testkit::finite::check_oracle([0o644_u32, 0o640, 0o604, 0o666], |mode| -> TestResult {
        std::fs::set_permissions(&config_path, std::fs::Permissions::from_mode(mode))?;
        let err = load_sovereign_identity_for_serve(&config_path, &scope)
            .err()
            .ok_or_else(|| format!("expected refusal for mode {mode:o}"))?;
        assert!(err.contains("0600"), "unexpected error for {mode:o}: {err}");
        Ok(())
    })?;

    let malformed_path = scratch.write("malformed-perms.json", "{not-json")?;
    std::fs::set_permissions(&malformed_path, std::fs::Permissions::from_mode(0o644))?;
    let malformed_err = load_sovereign_identity_for_serve(&malformed_path, &scope)
        .err()
        .ok_or("expected permission refusal before reading malformed config")?;
    assert!(
        malformed_err.contains("0600"),
        "expected permission refusal before parse, got: {malformed_err}"
    );

    std::fs::set_permissions(&config_path, std::fs::Permissions::from_mode(0o600))?;
    let _loaded = load_sovereign_identity_for_serve(&config_path, &scope)?;
    Ok(())
}
