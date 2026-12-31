mod proposals;

use super::{
    HOST_AUDIENCE, HostTokens, ISSUER, JwksServer, LocalCell, PackInput, ServeAuth, ServeState,
    TempWorkspace, TestHostIssuer, boot_durable_cell, boot_err, dispatch_serve, jwt_claims,
    make_request, now_secs, prepare_data_dir, spawn_jwks_server,
};
use norn_api::principal::{STUDIO_ROLES, TokenVerifier};
use serde_json::{Value, json};

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

const APP: &str = include_str!("../../../tests/fixtures/v2/guest_review.ts");
const ACCESS: &str = "/v1/guest/access";
const READ: &str = "/v1/guest/evidence";
const GRANTS: &str = "/v1/guest/grants";
const AUDIT: &str = "/v1/guest/audit?grantId=review-1";

fn compiled_artifact(dir: &TempWorkspace, source: &str, id: &str) -> Test<String> {
    let source = PackInput::Source(dir.write("guest_review.ts", source)?);
    let packs = crate::local::load_boot_packs(
        "org_demo",
        "staging",
        &["foundation".into()],
        Some(&source),
        None,
    )
    .map_err(boot_err)?;
    for artifact in packs.app_artifacts {
        let wire: Value = serde_json::from_str(artifact.get())?;
        if wire.get("artifactId").and_then(Value::as_str) == Some(id) {
            return Ok(artifact.get().to_owned());
        }
    }
    Err(format!("compiled artifact missing: {id}").into())
}

fn evidence() -> Value {
    json!({"kind":"evidence","objectType":"archive.Record","objectId":"entry-1","version":1,"fields":["reference"]})
}

fn binding(generation: u64, revision: u64) -> Value {
    json!({"grantId":"review-1","generation":generation,"revision":revision})
}

fn approve(scope: &Value, expires_at: u64) -> Value {
    json!({"operation":"approve","approval":{
        "grantId":"review-1","subject":"external-subject","personId":"visitor",
        "firmId":"reviewers","engagementId":"december","purpose":"Inspect the closing record",
        "expiresAt":expires_at,"scope":scope
    }})
}

struct Fixture {
    cell: LocalCell,
    state: ServeState,
    issuer: TestHostIssuer,
    _keys: JwksServer,
}

impl Fixture {
    fn open(dir: &TempWorkspace, org: &str, env: &str, new: bool) -> Test<Self> {
        let issuer = TestHostIssuer::from_seed([42; 32], "guest-review");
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
        let db = prepare_data_dir(&dir.path().join(org).join(env))?;
        let pack = if new {
            Some(PackInput::Source(dir.write("guest_review.ts", APP)?))
        } else {
            None
        };
        let cell = boot_durable_cell(
            (org, env),
            None,
            &db,
            &["foundation".into()],
            pack.as_ref(),
            None,
        )
        .map_err(boot_err)?;
        let fixture = Self {
            cell,
            state,
            issuer,
            _keys: keys,
        };
        if new {
            let input = json!({
                "ids":{"entry":"entry-1"},"input":{"reference":org,"note":"never-disclose"},
                "idempotencyKey":"entry-1"
            });
            fixture.call(
                &fixture.customer(),
                "/v2/actions/archive.insert",
                Some(&input),
                200,
            )?;
        }
        Ok(fixture)
    }

    fn customer(&self) -> Value {
        let scope = self.cell.scope();
        let mut claims = jwt_claims(
            ISSUER,
            HOST_AUDIENCE,
            &scope.org_id,
            Some(&scope.environment_id),
            240,
        );
        claims["norn"]["accountablePerson"] = json!("sponsor");
        claims["norn"]["domainRoles"] = json!(["clerk", "view_reviewer"]);
        claims
    }

    fn guest(&self, grant: &Value) -> Value {
        let mut claims = self.customer();
        claims["sub"] = json!("external-subject");
        claims["iat"] = json!(now_secs());
        claims["norn"] = json!({
            "kind":"user","org":self.cell.scope().org_id,"env":self.cell.scope().environment_id,
            "role":"guest","amr":"password","guest":grant
        });
        claims
    }

    fn request(&self, claims: &Value, path: &str, body: Option<&Value>) -> norn_api::HttpRequest {
        let bearer = format!("Bearer {}", self.issuer.sign_jwt(claims));
        let scope = self.cell.scope();
        let mut query = format!(
            "orgId={}&environmentId={}",
            scope.org_id, scope.environment_id
        );
        let path = if let Some((path, extra)) = path.split_once('?') {
            query.push('&');
            query.push_str(extra);
            path
        } else {
            path
        };
        make_request(
            if body.is_some() { "POST" } else { "GET" },
            path,
            &query,
            &[("authorization", &bearer)],
            &body.map_or_else(String::new, Value::to_string),
        )
    }

    fn call(&self, claims: &Value, path: &str, body: Option<&Value>, status: u16) -> Test<Value> {
        let response = dispatch_serve(&self.cell, &self.state, &self.request(claims, path, body));
        assert_eq!(response.status, status, "{path} {}", response.body);
        if path.starts_with("/v1/guest/") {
            assert_eq!(response.header("cache-control"), Some("no-store"));
            assert!(!response.body.contains("never-disclose"));
        }
        Ok(serde_json::from_str(&response.body)?)
    }

    fn grant(&self, scope: &Value, expires_at: u64) -> Test<Value> {
        let receipt = self.call(
            &self.customer(),
            GRANTS,
            Some(&approve(scope, expires_at)),
            200,
        )?;
        assert_eq!(receipt["orgId"], self.cell.scope().org_id);
        assert_eq!(receipt["environmentId"], self.cell.scope().environment_id);
        assert_eq!(receipt["grants"], json!([binding(1, 1)]));
        Ok(self.guest(&receipt["grants"][0]))
    }
}

#[test]
fn signed_evidence_is_named_minimal_and_cannot_be_used_as_a_member() -> Test {
    let dir = TempWorkspace::new("guest-evidence")?;
    let f = Fixture::open(&dir, "org_demo", "staging", true)?;
    let owner = f.customer();
    let scope = evidence();
    let until = now_secs().saturating_add(120);
    let before = f.guest(&binding(1, 1));
    f.call(&before, ACCESS, None, 403)?;
    f.call(&owner, ACCESS, None, 403)?;
    let mut invalid = approve(&scope, until);
    for (field, value) in [
        ("subject", "u1"),
        ("personId", "sponsor"),
        ("subject", "mail@example.test"),
    ] {
        invalid["approval"][field] = json!(value);
        f.call(&owner, GRANTS, Some(&invalid), 403)?;
        invalid = approve(&scope, until);
    }
    let mut restricted = owner.clone();
    restricted["norn"]["domainRoles"] = json!([]);
    f.call(&restricted, GRANTS, Some(&approve(&scope, until)), 403)?;
    let mut stale = scope.clone();
    stale["version"] = json!(2);
    f.call(&owner, GRANTS, Some(&approve(&stale, until)), 403)?;
    f.call(&owner, GRANTS, Some(&approve(&scope, now_secs())), 403)?;
    let mut member = owner.clone();
    member["norn"]["role"] = json!("member");
    f.call(&member, GRANTS, Some(&approve(&scope, until)), 403)?;
    let mut unnamed = owner.clone();
    unnamed["norn"]["accountablePerson"] = Value::Null;
    f.call(&unnamed, GRANTS, Some(&approve(&scope, until)), 403)?;
    let guest = f.grant(&scope, until)?;
    let access = f.call(&guest, ACCESS, None, 200)?;
    assert_eq!(
        access,
        json!({"orgId":"org_demo","environmentId":"staging","grantId":"review-1",
        "generation":1,"revision":1,"expiresAt":until,"scope":scope})
    );
    let read = f.call(&guest, READ, Some(&scope), 200)?;
    assert_eq!(
        read,
        json!({"objectType":"archive.Record","objectId":"entry-1","version":1,
        "values":{"reference":"org_demo"},"masked":[]})
    );
    for (key, value) in [
        ("objectId", json!("entry-2")),
        ("version", json!(2)),
        ("fields", json!(["note"])),
    ] {
        let mut wrong = scope.clone();
        wrong[key] = value;
        f.call(&guest, READ, Some(&wrong), 403)?;
    }
    f.call(&guest, GRANTS, Some(&invalid), 403)?;
    f.call(&guest, AUDIT, None, 403)?;
    f.call(&guest, "/v1/guest/access?orgId=other", None, 400)?;
    for (path, body) in [
        ("/v1/objects/archive.Record/entry-1", None),
        ("/v1/objects/archive.Record/entry-1/lineage", None),
        ("/v1/objects/archive.Record/entry-1:reveal", Some(json!({}))),
        (
            "/v2/actions/archive.insert",
            Some(json!({"idempotencyKey":"entry-1"})),
        ),
        ("/v1/defs", None),
        ("/v1/mcp", Some(json!({}))),
    ] {
        let response = dispatch_serve(&f.cell, &f.state, &f.request(&guest, path, body.as_ref()));
        assert!(
            matches!(response.status, 401 | 403),
            "{path}: {}",
            response.status
        );
        assert!(!response.body.contains("never-disclose"));
    }
    let audit = f.call(&owner, AUDIT, None, 200)?;
    assert_eq!(audit["activities"][0]["operation"], "refused");
    assert_eq!(audit["activities"][3]["operation"], "evidenceRead");
    assert_eq!(audit["activities"][4]["personId"], "sponsor");
    let entry = |id: &str, reference: &str| {
        json!({
            "ids":{"entry":id},"input":{"reference":reference,"note":"never-disclose"},
            "idempotencyKey":id
        })
    };
    let insert = "/v2/actions/archive.insert";
    f.call(&owner, insert, Some(&entry("entry-2", "user:u1")), 200)?;
    let declare = |version: &str, expected: u64, free: &[&str]| {
        json!({"expectedVersion":expected,"artifacts":[{
            "irVersion":"0.1","artifactId":"archive.members.membership","kind":"membership",
            "namespace":"archive","name":"members","version":version,"lifecycle":"draft",
            "dependencies":[],"scope":{"orgId":"org_demo","environmentId":"staging"},
            "provenance":{"source":"authoring_sdk"},"payload":{
                "membershipVersion":"0.1","objectType":"archive.Record","subject":"reference",
                "status":"reference","active":["user:u1"],"timezone":"UTC",
                "keepers":{"property":"reference","anyOf":["user:u1"]},"withoutRecord":free
            }
        }]})
    };
    let apply = "/v1/cell/definitions:apply";
    f.call(&owner, apply, Some(&declare("1.0.0", 2, &[])), 200)?;
    let mut colleague = owner.clone();
    colleague["sub"] = json!("u2");
    colleague["norn"]["accountablePerson"] = json!("colleague");
    let revoke =
        json!({"operation":"revokeEngagement","firmId":"reviewers","engagementId":"december"});
    for (claims, path, body) in [
        (&colleague, AUDIT, None),
        (&colleague, GRANTS, Some(&revoke)),
        (&guest, ACCESS, None),
        (&guest, READ, Some(&scope)),
    ] {
        let told = f.call(claims, path, body, 403)?;
        assert_eq!(told["code"], "authz.no_active_access", "{path}");
    }
    let both = ["user:u2", "guest:visitor"];
    f.call(&owner, apply, Some(&declare("1.0.1", 3, &both)), 200)?;
    f.call(&guest, ACCESS, None, 200)?;
    f.call(&colleague, GRANTS, Some(&revoke), 200)?;
    f.call(&guest, ACCESS, None, 403)?;
    Ok(())
}

#[test]
fn a_named_field_retains_its_mask_and_the_guest_has_no_reveal_action() -> Test {
    let dir = TempWorkspace::new("guest-mask")?;
    let f = Fixture::open(&dir, "org_demo", "staging", true)?;
    let mut scope = evidence();
    scope["fields"] = json!(["note"]);
    let guest = f.grant(&scope, now_secs().saturating_add(120))?;
    let body = f.call(&guest, READ, Some(&scope), 200)?;
    assert_eq!(body["masked"], json!(["note"]));
    assert_eq!(
        body["values"],
        json!({"note": norn_api::privacy::REDACTED_TEXT})
    );
    let path = "/v1/objects/archive.Record/entry-1:reveal";
    let reveal = json!({
        "property":"note","purpose":"review","expectedVersion":1,
        "idempotencyKey":"customer-reveal-1"
    });
    let mut employee = f.customer();
    employee["sub"] = guest["sub"].clone();
    employee["norn"]["role"] = json!("member");
    employee["norn"]["accountablePerson"] = json!("visitor");
    f.call(&employee, READ, Some(&scope), 403)?;
    let disclosed = f.call(&employee, path, Some(&reveal), 200)?;
    assert_eq!(disclosed["value"], "never-disclose");
    drop(f);
    let reopened = Fixture::open(&dir, "org_demo", "staging", false)?;
    let retry = reopened.request(&guest, path, Some(&reveal));
    let response = dispatch_serve(&reopened.cell, &reopened.state, &retry);
    assert_eq!(response.status, 403);
    assert!(!response.body.contains("never-disclose"));
    assert_eq!(reopened.call(&guest, READ, Some(&scope), 200)?, body);
    let source = APP.replace(r#""guest_evidence", "#, "");
    let policy: Value =
        serde_json::from_str(&compiled_artifact(&dir, &source, "archive.desk.policy")?)?;
    let change = json!({"expectedVersion":2, "artifacts":[policy]});
    let apply = "/v1/cell/definitions:apply";
    reopened.call(&guest, apply, Some(&change), 403)?;
    reopened.call(&reopened.customer(), apply, Some(&change), 200)?;
    reopened.call(&guest, ACCESS, None, 403)?;
    reopened.call(&guest, READ, Some(&scope), 403)?;
    let audit = reopened.call(&reopened.customer(), AUDIT, None, 200)?;
    assert_eq!(audit["revoked"], false);
    assert_eq!(audit["activities"][0]["operation"], "refused");
    Ok(())
}

#[test]
fn signed_guest_envelope_refuses_mixed_authority_services_and_untrusted_contexts() -> Test {
    let dir = TempWorkspace::new("guest-credentials")?;
    let f = Fixture::open(&dir, "org_demo", "staging", true)?;
    let guest = f.grant(&evidence(), now_secs().saturating_add(120))?;
    for (field, value) in [
        ("role", json!("admin")),
        ("domainRoles", json!(["clerk"])),
        ("kind", json!("service")),
        ("amr", json!("api_key")),
        ("guest", Value::Null),
        ("guest", binding(0, 1)),
        ("guest", binding(1, 0)),
        ("accountablePerson", json!("sponsor")),
        ("env", Value::Null),
        ("attributes", json!({"employee":true})),
        ("env", json!("prod")),
        ("org", json!("other")),
    ] {
        let mut wrong = guest.clone();
        wrong["norn"][field] = value;
        f.call(&wrong, ACCESS, None, 401)?;
    }
    let now = now_secs();
    for (field, value) in [
        ("iss", json!("https://untrusted.test")),
        ("aud", json!("other-audience")),
        ("iat", json!(now.saturating_add(20))),
        ("nbf", json!(now.saturating_add(20))),
        ("exp", json!(now)),
    ] {
        let mut wrong = guest.clone();
        wrong[field] = value;
        f.call(&wrong, ACCESS, None, 401)?;
    }
    let mut other = guest.clone();
    other["sub"] = json!("other-subject");
    f.call(&other, ACCESS, None, 403)?;
    for (query, expected) in [
        ("orgId=org_demo", 400),
        ("orgId=other&environmentId=staging", 403),
        ("orgId=org_demo&environmentId=prod", 403),
    ] {
        let mut moved = f.request(&guest, ACCESS, None);
        query.clone_into(&mut moved.query);
        let reply = dispatch_serve(&f.cell, &f.state, &moved);
        assert_eq!(reply.status, expected);
        assert!(!reply.body.contains("review-1"));
    }
    let mut forged = f.request(&guest, ACCESS, None);
    forged
        .headers
        .insert("x-norn-actor".into(), vec!["user:u1".into()]);
    assert_eq!(dispatch_serve(&f.cell, &f.state, &forged).status, 400);
    let mut rogue = f.request(&guest, ACCESS, None);
    let untrusted = TestHostIssuer::from_seed([43; 32], "guest-review");
    rogue.headers.insert(
        "authorization".into(),
        vec![format!("Bearer {}", untrusted.sign_jwt(&guest))],
    );
    assert_eq!(dispatch_serve(&f.cell, &f.state, &rogue).status, 401);
    Ok(())
}

#[test]
fn same_ids_are_cell_local_through_bulk_revocation_reissue_and_restart() -> Test {
    let dir = TempWorkspace::new("guest-cells")?;
    let a = Fixture::open(&dir, "org_demo", "staging", true)?;
    let b = Fixture::open(&dir, "other", "staging", true)?;
    let scope = evidence();
    let until = now_secs().saturating_add(120);
    let old = a.grant(&scope, until)?;
    let peer = b.grant(&scope, until)?;
    b.call(&old, READ, Some(&scope), 401)?;
    let approve_another = |id: &str, engagement: &str| -> Test<Value> {
        let mut change = approve(&scope, until);
        change["approval"]["grantId"] = json!(id);
        change["approval"]["subject"] = json!(format!("subject-{id}"));
        change["approval"]["personId"] = json!(format!("person-{id}"));
        change["approval"]["engagementId"] = json!(engagement);
        let receipt = a.call(&a.customer(), GRANTS, Some(&change), 200)?;
        let mut token = a.guest(&receipt["grants"][0]);
        token["sub"] = change["approval"]["subject"].clone();
        a.call(&token, ACCESS, None, 200)?;
        Ok(token)
    };
    let second = approve_another("review-3", "december")?;
    let separate = approve_another("review-4", "january")?;
    let bulk =
        json!({"operation":"revokeEngagement","firmId":"reviewers","engagementId":"december"});
    let revoked = a.call(&a.customer(), GRANTS, Some(&bulk), 200)?;
    assert_eq!(revoked["orgId"], "org_demo");
    assert_eq!(revoked["environmentId"], "staging");
    assert_eq!(
        revoked["grants"],
        json!([binding(1, 2), {
            "grantId":"review-3","generation":1,"revision":2
        }])
    );
    a.call(&a.customer(), GRANTS, Some(&bulk), 409)?;
    a.call(&second, ACCESS, None, 403)?;
    a.call(&separate, ACCESS, None, 200)?;
    a.call(&old, READ, Some(&scope), 403)?;
    assert_eq!(
        b.call(&peer, READ, Some(&scope), 200)?["values"]["reference"],
        "other"
    );
    drop(a);
    let a = Fixture::open(&dir, "org_demo", "staging", false)?;
    a.call(&old, ACCESS, None, 403)?;
    a.call(&second, ACCESS, None, 403)?;
    a.call(&separate, ACCESS, None, 200)?;
    let reissue = json!({"operation":"reissue","grant":binding(1,2),"expiresAt":until});
    a.call(&a.customer(), GRANTS, Some(&reissue), 200)?;
    a.call(&old, READ, Some(&scope), 403)?;
    let current = a.guest(&binding(2, 3));
    a.call(&current, READ, Some(&scope), 200)?;
    let renew =
        json!({"operation":"renew","grant":binding(2,3),"expiresAt":until.saturating_add(10)});
    a.call(&a.customer(), GRANTS, Some(&renew), 200)?;
    a.call(&a.customer(), GRANTS, Some(&renew), 409)?;
    a.call(&current, ACCESS, None, 403)?;
    a.call(&a.guest(&binding(1, 4)), ACCESS, None, 403)?;
    a.call(&a.guest(&binding(2, 4)), ACCESS, None, 200)?;
    let mut reassign = approve(&scope, until);
    reassign["approval"]["grantId"] = json!("review-2");
    reassign["approval"]["personId"] = json!("replacement");
    a.call(&a.customer(), GRANTS, Some(&reassign), 403)?;
    assert_eq!(
        a.call(&a.customer(), AUDIT, None, 200)?["grant"],
        binding(2, 4)
    );
    Ok(())
}

#[test]
fn offline_expiry_and_clock_failures_are_enforced_locally() -> Test {
    let dir = TempWorkspace::new("guest-time")?;
    let f = Fixture::open(&dir, "org_demo", "staging", true)?;
    let until = now_secs().saturating_add(90);
    let guest = f.grant(&evidence(), until)?;
    let keys =
        TokenVerifier::from_jwks(ISSUER, HOST_AUDIENCE, &f.issuer.jwks_json(), &STUDIO_ROLES)
            .map_err(|error| format!("{error:?}"))?;
    let request = f.request(&guest, READ, Some(&evidence()));
    let at = |ms| norn_api::guest::dispatch(&f.cell, &request, Some(&keys), &|| ms).status;
    let boundary = until.saturating_mul(1000);
    assert_eq!(at(None), 403);
    assert_eq!(at(Some(boundary.saturating_sub(1))), 200);
    assert_eq!(at(Some(boundary.saturating_sub(2))), 403);
    assert_eq!(at(Some(boundary)), 403);
    drop(f);
    let reopened = Fixture::open(&dir, "org_demo", "staging", false)?;
    assert_eq!(
        norn_api::guest::dispatch(&reopened.cell, &request, Some(&keys), &|| Some(
            boundary.saturating_sub(1)
        ))
        .status,
        403
    );
    Ok(())
}
