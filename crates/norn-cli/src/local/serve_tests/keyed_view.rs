use super::{
    HOST_AUDIENCE, HostTokens, ISSUER, PackInput, Q_DEV, ServeAuth, ServeState, TempWorkspace,
    TestHostIssuer, boot_durable_cell, boot_err, dispatch_serve, jwt_claims, make_request,
    prepare_data_dir, spawn_jwks_server,
};
use serde_json::{Value, json};

const LOOKUP: &str = "/v1/views/archive.located/lookup";
const KEY: &str = r#"{"key":{"reference":"R2","region":"west"}}"#;
const ARCHIVE: &str = include_str!("../../../tests/fixtures/v2/keyed_view.ts");

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn signed(issuer: &TestHostIssuer, role: &str) -> Test<String> {
    let mut claims = jwt_claims(ISSUER, HOST_AUDIENCE, "org_demo", Some("dev"), 240);
    let (host_role, domain_roles) = match role {
        "viewer" | "admin" | "owner" => (role, json!([])),
        _ => ("member", json!([role])),
    };
    *claims.pointer_mut("/norn/role").ok_or("no role")? = json!(host_role);
    *claims
        .pointer_mut("/norn/domainRoles")
        .ok_or("no domain roles")? = domain_roles;
    *claims.get_mut("sub").ok_or("no subject")? = json!(role);
    Ok(format!("Bearer {}", issuer.sign_jwt(&claims)))
}

fn insert(index: u32) -> String {
    json!({
        "ids": {"entry": format!("entry-{index}")},
        "input": {
            "region": "west", "reference": format!("R{index}"),
            "hidden": format!("secret-{index}"), "position": index,
            "channel": (index > 0).then_some("opened"),
        },
        "idempotencyKey": format!("insert-{index}"),
    })
    .to_string()
}

fn run(check: impl FnOnce(&dyn Fn(&str, &str, &str, u16) -> Test<Value>) -> Test) -> Test {
    run_with(ARCHIVE, check)
}

fn run_with(
    source: &str,
    check: impl FnOnce(&dyn Fn(&str, &str, &str, u16) -> Test<Value>) -> Test,
) -> Test {
    let issuer = TestHostIssuer::from_seed([8_u8; 32], "lookup");
    let jwks = spawn_jwks_server(issuer.jwks_json())?;
    let host = HostTokens::new(jwks.url.clone(), ISSUER.into(), HOST_AUDIENCE.into())?
        .with_environment_scope();
    let state = ServeState::new(
        ServeAuth {
            token: None,
            host: Some(host),
        },
        "127.0.0.1:1".parse()?,
    );
    let scratch = TempWorkspace::new("view-lookup")?;
    let db = prepare_data_dir(&scratch.path().join("data"))?;
    let pack = PackInput::Source(scratch.write("archive.ts", source)?);
    let cell = boot_durable_cell(
        ("org_demo", "dev"),
        None,
        &db,
        &["foundation".into()],
        Some(&pack),
        None,
    )
    .map_err(boot_err)?;
    let call = |role: &str, path: &str, body: &str, status: u16| -> Test<Value> {
        let auth = signed(&issuer, role)?;
        let verb = if body.is_empty() { "GET" } else { "POST" };
        let request = make_request(verb, path, Q_DEV, &[("authorization", &auth)], body);
        let response = dispatch_serve(&cell, &state, &request);
        assert_eq!(response.status, status, "{role} {path}: {}", response.body);
        Ok(serde_json::from_str(&response.body)?)
    };
    for index in 0..=2 {
        call("clerk", "/v2/actions/archive.insert", &insert(index), 200)?;
    }
    check(&call)?;
    let bearer = signed(&issuer, "clerk")?;
    let wrong_scope = make_request(
        "POST",
        LOOKUP,
        "orgId=other&environmentId=dev",
        &[("authorization", &bearer)],
        KEY,
    );
    assert_eq!(dispatch_serve(&cell, &state, &wrong_scope).status, 403);
    Ok(())
}

#[test]
fn view_lookup_preserves_snapshot_projection_filter_and_clearance() -> Test {
    run(|call| {
        let list = call("clerk", "/v1/views/archive.located", "", 200)?;
        assert_eq!(list.pointer("/rows/0/reference"), Some(&json!("R1")));
        let found = call("clerk", LOOKUP, KEY, 200)?;
        assert_eq!(found.get("limit"), Some(&json!(1)));
        assert_eq!(
            found.get("rows"),
            Some(&json!([{"region":"west", "reference":"R2", "channel":"opened", "position":2}]))
        );
        assert!(found.get("receipt").is_none());
        assert!(found.get("snapshotVersion").is_some());
        assert_eq!(found.get("snapshotVersion"), list.get("snapshotVersion"));
        assert_eq!(found.get("fieldMarkings"), list.get("fieldMarkings"));
        for reference in ["R0", "absent", "R2' OR '1'='1"] {
            let query = json!({"key": {"region":"west","reference":reference}}).to_string();
            let missing = call("clerk", LOOKUP, &query, 200)?;
            assert_eq!(missing.get("rows"), Some(&json!([])));
            assert_eq!(missing.get("snapshotVersion"), found.get("snapshotVersion"));
            for role in ["assistant", "guest"] {
                let absent = call(role, LOOKUP, &query, 403)?;
                let existing = call(role, LOOKUP, KEY, 403)?;
                assert_eq!(absent.get("code"), existing.get("code"));
                assert!(existing.get("rows").is_none());
            }
        }
        Ok(())
    })
}

#[test]
fn view_lookup_refuses_non_keys_hidden_fields_and_aggregate_views() -> Test {
    run(|call| {
        for invalid in [
            r#"{"key":{}}"#,
            r#"{"key":{"region":"west"}}"#,
            r#"{"key":{"region":"west","reference":"R2","position":"2"}}"#,
            r#"{"key":{"region":"west","reference":"R2","reference":"R1"}}"#,
            r#"{"key":{"region":"east","region":"west","reference":"R2"}}"#,
            r#"{"key":{"region":"west","reference":null}}"#,
            r#"{"key":{"region":"west","reference":"R2"},"limit":1}"#,
            r#"{"key":{"hidden":"secret-2"}}"#,
            r#"{"key":{"region":"a-value-longer-than-thirty-two-bytes","reference":"R2"}}"#,
        ] {
            let response = call("clerk", LOOKUP, invalid, 400)?;
            assert!(response.get("rows").is_none());
        }
        call("clerk", "/v1/views/archive.groups/lookup", KEY, 400)?;
        Ok(())
    })
}

#[test]
fn signed_view_reads_intersect_the_selected_policy_with_row_and_marking_access() -> Test {
    run(|call| {
        let list = "/v1/views/archive.reviewed";
        let lookup = "/v1/views/archive.reviewed/lookup";
        let total = "/v1/views/archive.audited";
        let desk = "/v1/views/archive.located";
        let planning = "/v1/views/archive.audited/decision";
        let decision=json!({
            "population":"archive.Record","count":"count","period":"period","through":2,
            "historyBlocks":3,"horizon":1,"maxMae":0,"minCoverageBps":10_000,"capacityPerUnit":1,
            "unitCost":1,"changeCost":0,"maxCost":1,"current":[0],"committed":[null],"alternatives":[[0],[1]]
        }).to_string();
        for (role, allowed, blocked) in [
            ("clerk", desk, list),
            ("auditor", list, desk),
            ("clerk", desk, list),
        ] {
            let visible = call(role, allowed, "", 200)?;
            assert!(visible.pointer("/rows/0/reference").is_some());
            let denied = call(role, blocked, "", 403)?;
            assert_eq!(denied.get("code"), Some(&json!("authz.denied")));
            assert!(denied.get("rows").is_none());
        }
        let entry = call("auditor", lookup, KEY, 200)?;
        assert_eq!(entry.pointer("/rows/0/reference"), Some(&json!("R2")));
        let grouped = call("auditor", total, "", 200)?;
        assert_eq!(grouped.get("snapshotVersion"), entry.get("snapshotVersion"));
        let advice = call("auditor", planning, &decision, 200)?;
        let snapshot = grouped
            .get("snapshotVersion")
            .and_then(Value::as_u64)
            .ok_or("missing snapshot")?;
        assert_eq!(
            advice.get("snapshotVersion"),
            Some(&json!(snapshot.to_string()))
        );
        assert!(advice.get("certificateId").is_some());
        let missing = call("clerk", "/v1/views/archive.unknown", "", 403)?;
        assert_eq!(missing.get("code"), Some(&json!("authz.denied")));
        for (path, body) in [(lookup, KEY), (total, ""), (planning, decision.as_str())] {
            let denied = call("clerk", path, body, 403)?;
            assert_eq!(denied.get("code"), Some(&json!("authz.denied")));
            assert!(denied.get("snapshotVersion").is_none());
        }
        call("observer", desk, "", 200)?;
        for (path, body) in [
            (list, ""),
            (lookup, KEY),
            (total, ""),
            (planning, decision.as_str()),
        ] {
            let withheld = call("observer", path, body, 403)?;
            assert_eq!(withheld.get("code"), Some(&json!("view.withheld")));
            assert!(withheld.get("rows").is_none());
        }
        Ok(())
    })
}

#[test]
fn the_view_policy_limits_identity_evidence_before_filtering_or_counting() -> Test {
    let identity = ARCHIVE
        .replace("{ Agg, E, Norn, T }", "{ Agg, E, Norn, T, marking }")
        .replace(r#"markings: ["archive.private"],"#, "")
        .replace(
            "hidden: T.text({ maxBytes: 32 })",
            r#"hidden: marking("archive.private", T.text({ maxBytes: 32 }))"#,
        );
    assert!(!identity.contains("markings:"));
    assert!(identity.contains("hidden: marking("));
    run_with(&identity, |call| {
        let open = call("observer", LOOKUP, KEY, 200)?;
        assert_eq!(open.pointer("/rows/0/reference"), Some(&json!("R2")));
        for (path, body) in [
            ("/v1/views/archive.reviewed", ""),
            ("/v1/views/archive.reviewed/lookup", KEY),
            ("/v1/views/archive.audited", ""),
        ] {
            let full = call("auditor", path, body, 200)?;
            assert!(full.pointer("/rows/0").is_some());
            let hidden = call("observer", path, body, 200)?;
            assert_eq!(hidden.get("rows"), Some(&json!([])));
            assert_eq!(hidden.get("snapshotVersion"), full.get("snapshotVersion"));
            assert_eq!(full, call("auditor", path, body, 200)?);
        }
        Ok(())
    })
}

#[test]
fn signed_aggregate_uses_every_authorized_page_at_the_view_snapshot() -> Test {
    run(|call| {
        let path = "/v1/views/archive.regional";
        let initial = call("clerk", path, "", 200)?;
        assert_eq!(initial.pointer("/rows/0/total"), Some(&json!(3)));
        for index in 3..=257 {
            call("clerk", "/v2/actions/archive.insert", &insert(index), 200)?;
        }
        let total = call("clerk", path, "", 200)?;
        assert_eq!(
            total.get("rows"),
            Some(&json!([{"region":"west","count":257,"total":33153,"first":1,"last":257}]))
        );
        let key = call("clerk", LOOKUP, KEY, 200)?;
        assert_eq!(key.get("snapshotVersion"), total.get("snapshotVersion"));
        assert_ne!(initial.get("snapshotVersion"), total.get("snapshotVersion"));
        for role in ["assistant", "guest"] {
            let denied = call(role, path, "", 403)?;
            assert!(denied.get("rows").is_none());
        }
        Ok(())
    })
}

#[test]
fn signed_snapshots_consider_the_object_marking_even_without_property_marks() -> Test {
    run(|call| {
        let path = "/v2/actions/archive.inspect/snapshot";
        let input = r#"{"ids":{"entry":"entry-2"},"input":{},"idempotencyKey":"read"}"#;
        let granted = call("clerk", path, input, 200)?;
        assert_eq!(
            granted.pointer("/principal/clearance"),
            Some(&json!(["archive.private"]))
        );
        assert_eq!(granted.pointer("/rows/0/values/position"), Some(&json!(2)));
        let withheld = call("assistant", path, input, 200)?;
        assert_eq!(withheld.get("rows"), Some(&json!([])));
        assert_eq!(withheld.pointer("/principal/clearance"), Some(&json!([])));
        call("guest", path, input, 403)?;
        Ok(())
    })
}

#[test]
fn built_in_records_without_a_declared_rule_are_refused_on_every_public_read() -> Test {
    run(|call| {
        let recorded = "archive.insert%2Finsert-1";
        for role in ["viewer", "member", "clerk", "auditor", "admin", "owner"] {
            for kind in [
                "ActionCall",
                "OwnedRows",
                "FunctionCommand",
                "ObservedTombstone",
                "ObservedSource",
                "NamingSeriesCounter",
                "PendingLinks",
                "NeverDeclared",
            ] {
                let list = format!("/v1/objects/norn.{kind}");
                let mut answers = Vec::new();
                for path in [
                    list.clone(),
                    format!("{list}/{recorded}"),
                    format!("{list}/absent"),
                    format!("{list}/{recorded}/lineage"),
                    format!("{list}/absent/lineage"),
                ] {
                    let denied = call(role, &path, "", 403)?;
                    assert_eq!(denied.get("code"), Some(&json!("authz.denied")));
                    answers.push(denied);
                }
                assert!(answers.windows(2).all(|pair| pair.first() == pair.last()));
            }
            let definitions = call(role, "/v1/definitions", "", 200)?;
            let counts = definitions
                .get("objectCounts")
                .and_then(Value::as_object)
                .ok_or("no counts")?;
            assert!(counts.keys().all(|name| !name.starts_with("norn.")));
        }
        call("clerk", "/v2/actions/archive.insert", &insert(1), 200)?;
        let found = call("clerk", LOOKUP, KEY, 200)?;
        assert_eq!(found.pointer("/rows/0/reference"), Some(&json!("R2")));
        Ok(())
    })
}
