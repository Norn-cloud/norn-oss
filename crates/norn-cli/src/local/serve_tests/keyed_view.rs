use super::{
    HOST_AUDIENCE, HostTokens, ISSUER, PackInput, Q_DEV, ServeAuth, ServeState, TempWorkspace,
    TestHostIssuer, boot_durable_cell, boot_err, dispatch_serve, jwt_claims, make_request,
    prepare_data_dir, spawn_jwks_server,
};
use crate::authoring::{CheckArtifactsRequest, ExplicitScope, execute_check_artifacts};
use crate::red_team::CheckPolicy;
use serde_json::{Value, json};
use std::path::PathBuf;

const LOOKUP: &str = "/v1/views/archive.located/lookup";
const KEY: &str = r#"{"key":{"reference":"R2","region":"west"}}"#;
const ARCHIVE: &str = include_str!("../../../tests/fixtures/v2/keyed_view.ts");

pub(super) type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn signed(issuer: &TestHostIssuer, role: &str, attributes: &Value) -> Test<String> {
    let mut claims = jwt_claims(ISSUER, HOST_AUDIENCE, "org_demo", Some("dev"), 240);
    let (host_role, domain_roles) = match role {
        "viewer" | "member" | "admin" | "owner" => (role, json!([])),
        _ => ("member", json!([role])),
    };
    *claims.pointer_mut("/norn/role").ok_or("no role")? = json!(host_role);
    *claims
        .pointer_mut("/norn/domainRoles")
        .ok_or("no domain roles")? = domain_roles;
    *claims.get_mut("sub").ok_or("no subject")? = json!(role);
    claims
        .pointer_mut("/norn")
        .and_then(Value::as_object_mut)
        .ok_or("no claims")?
        .insert("attributes".to_owned(), attributes.clone());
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

type Ask<'a> = &'a dyn Fn(&str, &str, &str, u16) -> Test<Value>;

fn open(call: Ask<'_>, role: &str, view: &Value, status: u16) -> Test<Value> {
    static KEYS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let key = KEYS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let body = json!({"views": [view], "purpose": "review", "idempotencyKey": key.to_string()});
    let answer = call(role, "/v1/views/reveal", &body.to_string(), status)?;
    if status != 200 {
        return Ok(answer);
    }
    let entry = answer.pointer("/receipt/commitSeq").and_then(Value::as_u64);
    let read = answer.get("snapshotVersion").and_then(Value::as_u64);
    assert!(read.is_some() && entry > read, "{answer}");
    let actor = format!("user:{role}");
    assert_eq!(answer.pointer("/receipt/actor"), Some(&json!(actor)));
    let view = answer.pointer("/views/0").cloned().ok_or("no view")?;
    assert_eq!(view.get("snapshotVersion"), answer.get("snapshotVersion"));
    Ok(view)
}

fn located(reference: &str) -> Value {
    json!({"viewId": "archive.located", "key": {"region": "west", "reference": reference}})
}

fn run(check: impl FnOnce(&dyn Fn(&str, &str, &str, u16) -> Test<Value>) -> Test) -> Test {
    run_with(ARCHIVE, check)
}

fn run_with(
    source: &str,
    check: impl FnOnce(&dyn Fn(&str, &str, &str, u16) -> Test<Value>) -> Test,
) -> Test {
    serve(source, &json!({}), |call| {
        for index in 0..=2 {
            call(
                "clerk",
                "/v2/actions/archive.insert",
                Q_DEV,
                &insert(index),
                200,
            )?;
        }
        check(&|role, path, body, status| call(role, path, Q_DEV, body, status))?;
        call("clerk", LOOKUP, "orgId=other&environmentId=dev", KEY, 403)?;
        Ok(())
    })
}

pub(super) fn serve(
    source: &str,
    attributes: &Value,
    check: impl FnOnce(&dyn Fn(&str, &str, &str, &str, u16) -> Test<Value>) -> Test,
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
    let call = |role: &str, path: &str, query: &str, body: &str, status: u16| -> Test<Value> {
        let auth = signed(&issuer, role, attributes)?;
        let verb = if body.is_empty() { "GET" } else { "POST" };
        let request = make_request(verb, path, query, &[("authorization", &auth)], body);
        let response = dispatch_serve(&cell, &state, &request);
        assert_eq!(response.status, status, "{role} {path}: {}", response.body);
        Ok(serde_json::from_str(&response.body)?)
    };
    check(&call)
}

#[test]
fn capability_and_snapshot_routes_enforce_the_mandate() -> Test {
    let source = format!(
        "{}{}",
        include_str!("../../../tests/fixtures/decision_basis.ts.txt"),
        r#"
export const issue = Norn.action(d, { id: "issue", produces: { mandate: Mandate }, decide: ctx => ({ write: { mandate: { company_id: "north", branch_id: "east", principal_id: ctx.actor.id, action_id: "ops.finish", grant_state: "active", valid_from: "2020-01-01", valid_until: "2099-01-01" } } }) })
export const regrade = Norn.action(d, { id: "regrade", pins: { mandate: Mandate }, input: { state: Mandate.properties.grant_state }, decide: ctx => ({ write: { mandate: { grant_state: ctx.input.state } } }) })
"#
    );
    let mut held = json!({
        "mandate_org": "org_demo", "mandate_env": "dev", "mandate_type": "ops.Mandate",
        "mandate_id": "held", "mandate_version": "1", "mandate_action": "ops.finish",
        "company_id": "north", "branch_id": "east",
    });
    serve(&source, &held, |call| {
        let run = |action: &str, body: &Value, status| {
            let path = format!("/v2/actions/ops.{action}");
            call("staff", &path, Q_DEV, &body.to_string(), status)
        };
        run(
            "create",
            &json!({"ids": {"entry": "e1"}, "input": {"company": "north", "branch": "east"}, "idempotencyKey": "e1"}),
            200,
        )?;
        for (mandate, decision, status) in [("held", "allow", 200), ("other", "deny", 403)] {
            run(
                "issue",
                &json!({"ids": {"mandate": mandate}, "input": {}, "idempotencyKey": mandate}),
                200,
            )?;
            let finish = json!({"ids": {"entry": "e1", "mandate": mandate}, "input": {}, "idempotencyKey": "finish"});
            let token = run("finish/capability", &finish, 200)?;
            assert_eq!(
                token.pointer("/claims/decision"),
                Some(&json!(decision)),
                "{mandate}"
            );
            run("finish/snapshot", &finish, status)?;
        }
        Ok(())
    })?;
    held["mandate_version"] = json!("2");
    for (state, decision, status) in [("active", "allow", 200), ("revoked", "deny", 403)] {
        serve(&source, &held, |call| {
            let run = |action: &str, input: &Value, status| {
                let path = format!("/v2/actions/ops.{action}");
                let body = json!({
                    "ids": match action {
                        "create" => json!({"entry": "e1"}),
                        "issue" | "regrade" => json!({"mandate": "held"}),
                        _ => json!({"entry": "e1", "mandate": "held"}),
                    },
                    "input": input, "idempotencyKey": action
                });
                call("staff", &path, Q_DEV, &body.to_string(), status)
            };
            run(
                "create",
                &json!({"company": "north", "branch": "east"}),
                200,
            )?;
            run("issue", &json!({}), 200)?;
            run("regrade", &json!({"state": state}), 200)?;
            let token = run("finish/capability", &json!({}), 200)?;
            assert_eq!(token.pointer("/claims/decision"), Some(&json!(decision)));
            run("finish/snapshot", &json!({}), status)?;
            Ok(())
        })?;
    }
    Ok(())
}

#[test]
fn view_lookup_preserves_snapshot_projection_filter_and_clearance() -> Test {
    run(|call| {
        for (path, body) in [("/v1/views/archive.located", ""), (LOOKUP, KEY)] {
            let closed = call("clerk", path, body, 403)?;
            assert_eq!(closed.get("code"), Some(&json!("view.reveal_required")));
        }
        let list = open(call, "clerk", &json!({"viewId": "archive.located"}), 200)?;
        assert_eq!(list.pointer("/rows/0/reference"), Some(&json!("R1")));
        let found = open(call, "clerk", &located("R2"), 200)?;
        assert_eq!(found.get("limit"), Some(&json!(1)));
        assert_eq!(
            found.get("rows"),
            Some(&json!([{"region":"west", "reference":"R2", "channel":"opened", "position":2}]))
        );
        assert_eq!(found.get("fieldMarkings"), list.get("fieldMarkings"));
        for reference in ["R0", "absent", "R2' OR '1'='1"] {
            let query = json!({"key": {"region":"west","reference":reference}}).to_string();
            let missing = open(call, "clerk", &located(reference), 200)?;
            assert_eq!(missing.get("rows"), Some(&json!([])));
            assert_eq!(missing.get("fieldMarkings"), found.get("fieldMarkings"));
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
            let fields = invalid.strip_prefix('{').ok_or("no key")?;
            for view in ["archive.located", "archive.groups"] {
                let body = format!(
                    r#"{{"views":[{{"viewId":"{view}",{fields}],"purpose":"p","idempotencyKey":"k"}}"#
                );
                let response = call("clerk", "/v1/views/reveal", &body, 400)?;
                assert!(response.get("views").is_none());
            }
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
            let closed = call(role, allowed, "", 403)?;
            assert_eq!(closed.get("code"), Some(&json!("view.reveal_required")));
            let id = |path: &str| json!({"viewId": path.trim_start_matches("/v1/views/")});
            let visible = open(call, role, &id(allowed), 200)?;
            assert!(visible.pointer("/rows/0/reference").is_some());
            let denied = open(call, role, &id(blocked), 403)?;
            assert_eq!(denied.get("code"), Some(&json!("authz.denied")));
            let denied = call(role, blocked, "", 403)?;
            assert_eq!(denied.get("code"), Some(&json!("authz.denied")));
            assert!(denied.get("rows").is_none());
        }
        let mut entry = located("R2");
        entry["viewId"] = json!("archive.reviewed");
        let asked = json!({
            "views": [entry, {"viewId": "archive.audited"}],
            "purpose": "review", "idempotencyKey": "both"
        });
        let both = call("auditor", "/v1/views/reveal", &asked.to_string(), 200)?;
        assert_eq!(
            both.pointer("/views/0/rows/0/reference"),
            Some(&json!("R2"))
        );
        assert_eq!(
            both.pointer("/views/0/snapshotVersion"),
            both.pointer("/views/1/snapshotVersion")
        );
        let planned = call("auditor", planning, &decision, 403)?;
        assert_eq!(planned.get("code"), Some(&json!("view.withheld")));
        for (views, status) in [
            (json!([entry, {"viewId": "archive.located"}]), 403),
            (json!([entry]), 409),
            (json!([]), 400),
            (json!([entry, entry]), 400),
        ] {
            let mut other = asked.clone();
            other["views"] = views;
            let refused = call("auditor", "/v1/views/reveal", &other.to_string(), status)?;
            assert!(refused.get("views").is_none());
        }
        let again = call("auditor", "/v1/views/reveal", &asked.to_string(), 200)?;
        assert_eq!(
            again.pointer("/views/0/rows"),
            both.pointer("/views/0/rows")
        );
        assert_ne!(
            again.pointer("/receipt/commitSeq"),
            both.pointer("/receipt/commitSeq")
        );
        let missing = call("clerk", "/v1/views/archive.unknown", "", 403)?;
        assert_eq!(missing.get("code"), Some(&json!("authz.denied")));
        for (path, body) in [(lookup, KEY), (total, ""), (planning, decision.as_str())] {
            let denied = call("clerk", path, body, 403)?;
            assert_eq!(denied.get("code"), Some(&json!("authz.denied")));
            assert!(denied.get("snapshotVersion").is_none());
        }
        let open_desk = open(call, "observer", &json!({"viewId": "archive.located"}), 200)?;
        assert!(open_desk.pointer("/rows/0").is_some());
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
        let closed = call("observer", LOOKUP, KEY, 403)?;
        assert_eq!(closed.get("code"), Some(&json!("view.reveal_required")));
        let desk = open(call, "observer", &located("R2"), 200)?;
        assert_eq!(desk.pointer("/rows/0/reference"), Some(&json!("R2")));
        let mut entry = located("R2");
        entry["viewId"] = json!("archive.reviewed");
        for (path, body, view) in [
            (
                "/v1/views/archive.reviewed",
                "",
                json!({"viewId": "archive.reviewed"}),
            ),
            ("/v1/views/archive.reviewed/lookup", KEY, entry),
            (
                "/v1/views/archive.audited",
                "",
                json!({"viewId": "archive.audited"}),
            ),
        ] {
            let closed = call("auditor", path, body, 403)?;
            assert_eq!(closed.get("code"), Some(&json!("view.reveal_required")));
            assert!(closed.get("rows").is_none());
            let full = open(call, "auditor", &view, 200)?;
            assert!(full.pointer("/rows/0").is_some());
            let again = open(call, "auditor", &view, 200)?;
            assert_eq!(again.get("rows"), full.get("rows"));
            for hidden in [
                call("observer", path, body, 403)?,
                open(call, "observer", &view, 403)?,
            ] {
                assert_eq!(hidden.get("code"), Some(&json!("view.withheld")));
                assert!(hidden.get("rows").is_none());
            }
        }
        Ok(())
    })
}

#[test]
fn signed_aggregate_uses_every_authorized_page_at_the_view_snapshot() -> Test {
    run(|call| {
        let path = "/v1/views/archive.regional";
        let regional = json!({"viewId": "archive.regional"});
        let initial = open(call, "clerk", &regional, 200)?;
        assert_eq!(initial.pointer("/rows/0/total"), Some(&json!(3)));
        for index in 3..=257 {
            call("clerk", "/v2/actions/archive.insert", &insert(index), 200)?;
        }
        let total = open(call, "clerk", &regional, 200)?;
        assert_eq!(
            total.get("rows"),
            Some(&json!([{"region":"west","count":257,"total":33153,"first":1,"last":257}]))
        );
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
fn built_in_records_are_refused_on_every_public_read() -> Test {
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
                let asked = json!({"property": "transition", "idempotencyKey": "once"});
                for id in [recorded, "absent"] {
                    let path = format!("{list}/{id}/reveal");
                    answers.push(call(role, &path, &asked.to_string(), 403)?);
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
        let found = open(call, "clerk", &located("R2"), 200)?;
        assert_eq!(found.pointer("/rows/0/reference"), Some(&json!("R2")));
        Ok(())
    })
}

#[test]
fn installed_definitions_pass_the_upgrade_check_with_the_foundation_they_hold() -> Test {
    run(|call| {
        let installed = call("admin", "/v1/definitions", "", 200)?;
        let project = TempWorkspace::new("upgrade-check")?;
        project.write("norn.json", r#"{"foundation":true}"#)?;
        let bare = TempWorkspace::new("upgrade-check-bare")?;
        let artifacts = installed.get("artifacts").ok_or("no artifacts")?;
        let check_with = |folder: &TempWorkspace,
                          content: &Value,
                          base: &[PathBuf],
                          policy: CheckPolicy|
         -> Test<String> {
            let file = folder.write("installed.json", &content.to_string())?;
            let run = execute_check_artifacts(
                &CheckArtifactsRequest {
                    artifacts: &file,
                    context: None,
                    base,
                    scope: ExplicitScope {
                        org: Some("org_demo"),
                        env: Some("dev"),
                    },
                    boundary_root: None,
                },
                policy,
                None,
            );
            Ok(run.output.stdout + &run.output.stderr)
        };
        let check = |folder: &TempWorkspace, content: &Value, base: &[PathBuf]| -> Test<String> {
            check_with(folder, content, base, CheckPolicy::default())
        };
        let expected = check(&bare, &installed, &[])?;
        let report: Value = serde_json::from_str(&expected)?;
        assert_eq!(report.get("admitted"), Some(&json!(true)), "{expected}");
        assert!(!expected.contains(r#""severity":"error""#), "{expected}");
        for folder in [&bare, &project] {
            for base in [&[][..], &[PathBuf::from("foundation")]] {
                assert_eq!(check(folder, &installed, base)?, expected);
            }
        }
        assert_eq!(check(&bare, artifacts, &[])?, expected);
        assert!(check(&project, artifacts, &[])?.contains("shadows_base"));

        let strict_project = TempWorkspace::new("upgrade-check-strict")?;
        strict_project.write("norn.json", r#"{"foundation":true,"strictAnchoring":true}"#)?;
        let strict_manifest = check(&strict_project, &installed, &[])?;
        let strict_report: Value = serde_json::from_str(&strict_manifest)?;
        assert_eq!(
            strict_report.get("admitted"),
            Some(&json!(false)),
            "{strict_manifest}"
        );
        assert!(
            strict_manifest.contains("anchoring.domain.unanchored_object"),
            "{strict_manifest}"
        );

        let opt_out_project = TempWorkspace::new("upgrade-check-opt-out")?;
        opt_out_project.write(
            "norn.json",
            r#"{"foundation":true,"strictAnchoring":false}"#,
        )?;
        let opted_out = check(&opt_out_project, &installed, &[])?;
        let opt_out_report: Value = serde_json::from_str(&opted_out)?;
        assert_eq!(
            opt_out_report.get("admitted"),
            Some(&json!(true)),
            "{opted_out}"
        );
        assert!(!opted_out.contains(r#""severity":"error""#), "{opted_out}");
        assert!(
            opted_out.contains("anchoring.policy.strict_opt_out"),
            "{opted_out}"
        );

        let strict_args = crate::CheckArgs {
            strict_anchoring: true,
            ..crate::CheckArgs::default()
        };
        for folder in [&bare, &project, &opt_out_project] {
            let flagged = check_with(folder, &installed, &[], CheckPolicy::from(&strict_args))?;
            assert_eq!(flagged, strict_manifest);
        }
        Ok(())
    })
}

#[test]
fn activity_lists_signed_changes_and_never_a_built_in_record() -> Test {
    run(|call| {
        let page = call("clerk", "/v1/activity", "", 200)?;
        let entries = page
            .get("entries")
            .and_then(Value::as_array)
            .ok_or("no entries")?;
        assert_eq!(entries.len(), 3);
        assert_eq!(
            entries
                .first()
                .and_then(|entry| entry.pointer("/change/actions/0/actor")),
            Some(&json!("user:clerk"))
        );
        assert_eq!(
            entries
                .first()
                .and_then(|entry| entry.pointer("/change/actions/0/actionId")),
            Some(&json!("archive.insert"))
        );
        assert!(entries.iter().all(|entry| {
            entry.get("objectType") == Some(&json!("archive.Record"))
                && entry.get("partial") == Some(&json!(false))
        }));
        for role in ["assistant", "guest", "viewer", "admin", "owner"] {
            let other = call(role, "/v1/activity", "", 200)?;
            assert!(!other.to_string().contains("secret-"), "{role}");
            assert!(!other.to_string().contains("archive.insert"), "{role}");
        }
        Ok(())
    })?;
    serve(ARCHIVE, &json!({}), |call| {
        for query in [
            "objectType=norn.ActionCall",
            "objectType=norn.ActionCall&id=archive.insert%2Finsert-1",
            "objectType=norn.NeverDeclared",
        ] {
            let query = format!("{Q_DEV}&{query}");
            for role in ["clerk", "admin", "owner"] {
                call(role, "/v1/activity", &query, "", 403)?;
            }
        }
        for query in [
            "limit=0",
            "limit=101",
            "id=entry-1",
            "from=now",
            "unknown=1",
            "cursor=x",
        ] {
            call(
                "clerk",
                "/v1/activity",
                &format!("{Q_DEV}&{query}"),
                "",
                400,
            )?;
        }
        call(
            "clerk",
            "/v1/activity",
            "orgId=other&environmentId=dev",
            "",
            403,
        )?;
        Ok(())
    })
}

#[test]
fn a_change_is_named_by_what_its_commit_left_and_by_what_is_there_now() -> Test {
    let source = include_str!("../../../tests/fixtures/v2/shelf_sales.ts");
    serve(source, &json!({"stores": ["harbour"]}), |call| {
        let act = |role: &str, action: &str, ids: Value, input: Value| {
            let key = format!("{action}{ids}{input}");
            let body = json!({"ids": ids, "input": input, "idempotencyKey": key});
            let path = format!("/v2/actions/store.{action}");
            call(role, &path, Q_DEV, &body.to_string(), 200)
        };
        let sold = |actions: &Value| !actions.to_string().contains("store.stock");
        let oldest = |kind: &str, id: &str| -> Test<Value> {
            let query = format!("{Q_DEV}&objectType=store.{kind}&id={id}");
            let page = call("sam", "/v1/activity", &query, "", 200)?;
            let entries = page.pointer("/entries").and_then(Value::as_array);
            let change = |entry: &Value| entry.pointer("/change/actions").cloned();
            Ok(entries
                .and_then(|entries| entries.iter().rev().filter_map(change).find(sold))
                .ok_or("no such entry")?)
        };
        let taken = |action: &str, by: &str| json!([{"actionId": format!("store.{action}"), "actor": format!("user:{by}")}]);
        for (case, from, to, seller) in [
            ("left", "harbour", "hill", "kim"),
            ("came", "hill", "harbour", "kim"),
            ("kept", "harbour", "harbour", "kim"),
            ("mine", "harbour", "hill", "sam"),
        ] {
            let (shelf, sale, note) = (
                format!("shelf-{case}"),
                format!("sale-{case}"),
                format!("note-{case}"),
            );
            act(
                "kim",
                "stock",
                json!({"shelf": shelf}),
                json!({"place": from}),
            )?;
            act(
                seller,
                "sell",
                json!({"shelf": shelf, "sale": sale}),
                json!({}),
            )?;
            let ids = json!({"place": shelf, "sale": sale, "note": note});
            act("kim", "note", ids, json!({}))?;
            let open = from == "harbour";
            let named = |action: &str, by: &str, shown: bool| {
                if shown { taken(action, by) } else { json!([]) }
            };
            assert_eq!(oldest("Note", &note)?, named("note", "kim", open), "{case}");
            assert_eq!(
                oldest("Shelf", &shelf)?,
                named("sell", seller, open),
                "{case}"
            );

            act("kim", "move", json!({"sale": sale}), json!({"place": to}))?;
            let kept = case == "kept";
            assert_eq!(oldest("Note", &note)?, named("note", "kim", kept), "{case}");
            let own = kept || seller == "sam";
            assert_eq!(
                oldest("Shelf", &shelf)?,
                named("sell", seller, own),
                "{case}"
            );
        }
        Ok(())
    })
}

#[test]
fn moving_a_link_keeps_the_names_of_both_commits() -> Test {
    let source = include_str!("../../../tests/fixtures/v2/shelf_sales.ts");
    serve(source, &json!({"stores": ["harbour"]}), |call| {
        for (action, ids, input) in [
            ("stock", json!({"shelf": "a"}), json!({"place": "harbour"})),
            ("sell", json!({"shelf": "a", "sale": "first"}), json!({})),
            ("sell", json!({"shelf": "a", "sale": "second"}), json!({})),
            (
                "note",
                json!({"place": "a", "sale": "first", "note": "n"}),
                json!({}),
            ),
            (
                "refile",
                json!({"note": "n", "sale": "second"}),
                json!({"place": "hill"}),
            ),
        ] {
            let key = format!("{action}{ids}");
            let body = json!({"ids": ids, "input": input, "idempotencyKey": key});
            let path = format!("/v2/actions/store.{action}");
            call("kim", &path, Q_DEV, &body.to_string(), 200)?;
        }
        let query = format!("{Q_DEV}&objectType=store.Note&id=n");
        let page = call("sam", "/v1/activity", &query, "", 200)?;
        for (place, action) in ["store.refile", "store.note"].into_iter().enumerate() {
            assert_eq!(
                page.pointer(&format!("/entries/{place}/change/actions")),
                Some(&json!([{"actionId": action, "actor": "user:kim"}])),
                "{page}"
            );
        }
        Ok(())
    })
}

#[test]
fn a_shelf_does_not_name_the_seller_of_a_sale_the_reader_cannot_open() -> Test {
    let source = include_str!("../../../tests/fixtures/v2/shelf_sales.ts");
    serve(source, &json!({"stores": ["harbour"]}), |call| {
        let act = |role: &str, action: &str, ids: Value, input: Value| {
            let body = json!({"ids": ids, "input": input, "idempotencyKey": ids.to_string()});
            let path = format!("/v2/actions/store.{action}");
            call(role, &path, Q_DEV, &body.to_string(), 200)
        };
        for place in ["harbour", "hill"] {
            act(
                "sam",
                "stock",
                json!({"shelf": place}),
                json!({"place": place}),
            )?;
            act(
                "kim",
                "sell",
                json!({"shelf": place, "sale": format!("sale-{place}")}),
                json!({}),
            )?;
        }
        call("sam", "/v1/objects/store.Sale/sale-harbour", Q_DEV, "", 200)?;
        let hidden = call("sam", "/v1/objects/store.Sale/sale-hill", Q_DEV, "", 404)?;
        let absent = call("sam", "/v1/objects/store.Sale/sale-none", Q_DEV, "", 404)?;
        assert_eq!(hidden.get("code"), absent.get("code"));

        let shelf = |place: &str, by: &str| {
            let query = format!("{Q_DEV}&objectType=store.Shelf&id={place}{by}");
            call("sam", "/v1/activity", &query, "", 200)
        };
        let named = json!([{"actionId": "store.sell", "actor": "user:kim"}]);
        let seen = shelf("harbour", "")?;
        assert_eq!(seen.pointer("/entries/0/change/actions"), Some(&named));
        let unseen = shelf("hill", "")?;
        let change = unseen.pointer("/entries/0/change").ok_or("no change")?;
        assert_eq!(change.get("attribution"), Some(&json!("unclear")));
        assert_eq!(change.get("actions"), Some(&json!([])));
        assert_eq!(
            change.get("fields"),
            Some(&json!([{"property": "units", "masked": false, "before": 10, "after": 9}]))
        );
        for by in ["&actor=user:kim", "&actionId=store.sell"] {
            assert_eq!(shelf("hill", by)?, json!({"entries": []}));
        }
        let whole = call("sam", "/v1/activity", Q_DEV, "", 200)?;
        let sales = whole.to_string().matches("user:kim").count();
        assert_eq!(sales, 2, "the open sale and its shelf: {whole}");
        let lineage = call(
            "sam",
            "/v1/objects/store.Shelf/hill/lineage",
            Q_DEV,
            "",
            200,
        )?;
        for text in [unseen.to_string(), lineage.to_string()] {
            for private in ["kim", "store.sell", "sale-hill"] {
                assert!(!text.contains(private), "{private}: {text}");
            }
        }
        Ok(())
    })
}
