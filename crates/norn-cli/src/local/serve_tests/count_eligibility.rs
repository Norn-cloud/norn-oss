use super::{
    TempWorkspace,
    signed::{SignedCell, Test},
};
use serde_json::{Value, json};

const MODEL: &str = include_str!("../../../tests/fixtures/v2/count_eligibility.ts");
const BEGIN: &str = "/v2/actions/survey.begin_count";
const RECORD: &str = "/v2/actions/survey.record_count";
const ROLE: &[&str] = &["cashier"];
const USER: &str = "counter";
const AUDIT: &str = "/v1/views/authority.mandates";
const READING: &str = "/v1/objects/survey.Reading/evidence";
const VISIT: &str = "/v1/objects/survey.Visit/v";

fn seed(cell: &SignedCell, note: &str) -> Test {
    seed_as(cell, note, "issuer", &["registrar"], ROLE)
}

fn seed_as(
    cell: &SignedCell,
    note: &str,
    issuer: &str,
    grant_roles: &[&str],
    counter_roles: &[&str],
) -> Test {
    let drawer = json!({"ids":{"drawer":"d"},"idempotencyKey":"drawer",
        "input":{"code":"drawer","label":"Desk","company":"co","branch":"east"}});
    cell.call(
        "issuer",
        &["registrar"],
        "/v2/actions/survey.register_drawer",
        &drawer.to_string(),
        200,
    )?;
    for (id, person) in [("own", "user:counter"), ("other", "user:another")] {
        let permit = json!({"ids":{"auth":id},"idempotencyKey":id,"input":{
            "principal":person,"company":"co","branch":"east","role":"cashier",
            "grant_scope":"staff","valid_from":null,"valid_to":null,"governance_note":note
        }});
        cell.call(
            issuer,
            grant_roles,
            "/v2/actions/authority.grant_authority",
            &permit.to_string(),
            200,
        )?;
    }
    let open = json!({"ids":{"drawer":"d","visit":"v"},"idempotencyKey":"open","input":{"visit_ref":"ref"}});
    cell.call(
        USER,
        counter_roles,
        "/v2/actions/survey.open_visit",
        &open.to_string(),
        200,
    )?;
    Ok(())
}

fn count(path: &str, grant: &str) -> String {
    if path == BEGIN {
        json!({"ids":{"visit":"v","mandate":grant},"idempotencyKey":"begin","input":{}}).to_string()
    } else {
        json!({"ids":{"visit":"v","mandate":grant,"drawer":"d","reading":"evidence"},
            "idempotencyKey":"finish","input":{"amount":"97.00","payload_digest":"a".repeat(64)}})
        .to_string()
    }
}

fn protected(cell: &SignedCell, note: &str) -> Test {
    for path in [
        "/v1/objects/authority.Authorization",
        "/v1/objects/authority.Authorization/own",
        "/v1/objects/authority.Authorization/other",
        AUDIT,
    ] {
        let response = cell.call(USER, ROLE, path, "", 403)?;
        assert!(!response.to_string().contains(note));
    }
    for principal in ["user:counter", "user:another", "user:none"] {
        let key = json!({"key":{"principal":principal,"company":"co"}}).to_string();
        let path = format!("{AUDIT}/lookup");
        let denied = cell.call(USER, ROLE, &path, &key, 403)?;
        assert!(denied.get("rows").is_none());
        let allowed = cell.call("issuer", &["registrar"], &path, &key, 200)?;
        if principal == "user:none" {
            assert_eq!(allowed.get("rows"), Some(&json!([])));
        } else {
            assert_eq!(
                allowed.pointer("/rows/0/note").and_then(Value::as_str),
                Some(note)
            );
        }
    }
    Ok(())
}

fn withheld(cell: &SignedCell, path: &str, grant: &str) -> Test<Value> {
    let body = count(path, grant);
    let mut replies = Vec::new();
    for suffix in ["/preflight", ""] {
        let reply = cell.call(USER, ROLE, &format!("{path}{suffix}"), &body, 404)?;
        assert_eq!(
            reply.pointer("/refusal/code"),
            Some(&json!("action.target_not_found"))
        );
        assert!(reply.get("receiptHash").is_none() && reply.get("output").is_none());
        replies.push(reply);
    }
    Ok(Value::Array(replies))
}

fn offline(cell: &SignedCell, path: &str) -> Test<Value> {
    let mut replies = Vec::new();
    for suffix in ["/capability", "/snapshot"] {
        let path_offline = format!("{path}{suffix}");
        let mut baseline = None;
        for grant in ["own", "other", "missing"] {
            let body = count(path, grant);
            let error = cell.call(USER, ROLE, &path_offline, &body, 400)?;
            assert_eq!(error.get("code"), Some(&json!("action.invalid")));
            assert!(error.get("rows").is_none() && error.get("claims").is_none());
            assert_eq!(&error, baseline.get_or_insert_with(|| error.clone()));
            replies.push(error);
        }
    }
    Ok(Value::Array(replies))
}

fn effects(cell: &SignedCell) -> Test<Value> {
    let mut values = Vec::new();
    for path in [VISIT, READING] {
        let reply = cell.call(USER, ROLE, path, "", 200)?;
        let mut row = reply.get("values").ok_or("missing count")?.clone();
        if path == VISIT {
            assert_eq!(row.get("status"), Some(&json!("closed")));
            assert_eq!(row.get("counted_by"), Some(&json!("user:counter")));
        } else {
            assert_eq!(row.get("band"), Some(&json!("minor")));
            assert_eq!(row.get("difference"), Some(&json!("•••")));
            let fields = row.as_object_mut().ok_or("reading")?;
            for field in ["observed_at", "occurred_at"] {
                fields.remove(field).ok_or("unstamped evidence")?;
            }
        }
        values.push(row);
    }
    Ok(Value::Array(values))
}

fn amend_private_note(cell: &SignedCell, note: &str) -> Test {
    let amended = format!("{note} amended");
    let payload = json!({"ids":{"auth":"own"},"idempotencyKey":"revise","input":{"note":amended}});
    cell.call(
        "editor",
        &["registrar"],
        "/v2/actions/authority.revise_note",
        &payload.to_string(),
        200,
    )?;
    let path = "/v1/objects/authority.Authorization/own";
    let edited = cell.call("issuer", &["registrar"], path, "", 200)?;
    assert_eq!(
        edited.pointer("/values/governance_note"),
        Some(&json!(amended))
    );
    let denied = cell.call(USER, ROLE, path, "", 403)?;
    assert!(!denied.to_string().contains(note));
    Ok(())
}

fn exercise(note: &str) -> Test<Vec<Value>> {
    let dir = TempWorkspace::new("count-owner")?;
    let cell = SignedCell::open(&dir, Some(MODEL))?;
    seed(&cell, note)?;
    protected(&cell, note)?;
    let mut visible = Vec::new();
    let mut receipts = Vec::new();
    for path in [BEGIN, RECORD] {
        let missing = withheld(&cell, path, "missing")?;
        assert_eq!(missing, withheld(&cell, path, "other")?);
        visible.push(missing);
        visible.push(offline(&cell, path)?);
        let body = count(path, "own");
        let preview = cell.call(USER, ROLE, &format!("{path}/preflight"), &body, 200)?;
        assert_eq!(preview, json!({"ok":true}));
        visible.push(preview);
        let cross = cell.send(USER, ROLE, path, "orgId=other&environmentId=dev", &body)?;
        assert_eq!(cross.status, 403);
        let result = cell.call(USER, ROLE, path, &body, 200)?;
        assert!(!result.to_string().contains(note));
        receipts.push((
            path,
            result
                .get("receiptHash")
                .and_then(Value::as_str)
                .ok_or("receipt")?
                .to_owned(),
        ));
    }
    let saved = effects(&cell)?;
    amend_private_note(&cell, note)?;
    drop(cell);
    let cell = SignedCell::open(&dir, None)?;
    assert_eq!(saved, effects(&cell)?);
    for (path, receipt) in &receipts {
        let body = count(path, "own");
        let preview = cell.call(USER, ROLE, &format!("{path}/preflight"), &body, 200)?;
        assert_eq!(preview, json!({"ok":true}));
        visible.push(preview);
        let replay = cell.call(USER, ROLE, path, &body, 200)?;
        assert!(!replay.to_string().contains(note));
        assert_eq!(
            replay.get("receiptHash").and_then(Value::as_str),
            Some(receipt.as_str())
        );
        let revoked = cell.call(USER, &[], path, &body, 403)?;
        assert!(revoked.get("receiptHash").is_none());
    }
    let suspend = json!({"ids":{"auth":"own"},"idempotencyKey":"suspend","input":{}});
    cell.call(
        "issuer",
        &["registrar"],
        "/v2/actions/authority.suspend_authority",
        &suspend.to_string(),
        200,
    )?;
    for path in [BEGIN, RECORD] {
        let hidden = withheld(&cell, path, "own")?;
        assert_eq!(hidden, withheld(&cell, path, "other")?);
        assert_eq!(hidden, withheld(&cell, path, "missing")?);
        visible.push(hidden);
        visible.push(offline(&cell, path)?);
    }
    assert_eq!(saved, effects(&cell)?);
    visible.push(saved);
    assert!(!json!(visible).to_string().contains(note));
    Ok(visible)
}

#[test]
fn signed_counts_need_current_eligibility_without_grant_read_access() -> Test {
    let first = exercise("Private operating instructions")?;
    let second = exercise("An entirely different private annotation")?;
    assert_eq!(first, second);
    Ok(())
}

#[test]
fn owners_may_count_for_each_other_but_extra_roles_do_not_replace_an_issuer() -> Test {
    let approved = TempWorkspace::new("two-owners")?;
    let owner = &["owner"];
    let cell = SignedCell::open(&approved, Some(MODEL))?;
    seed_as(&cell, "issued independently", "issuer", owner, owner)?;
    for path in [BEGIN, RECORD] {
        let body = count(path, "own");
        let commit = cell.call(USER, owner, path, &body, 200)?;
        let replay = cell.call(USER, owner, path, &body, 200)?;
        let receipt = commit.get("receiptHash").ok_or("owner count receipt")?;
        assert_eq!(replay.get("receiptHash"), Some(receipt));
    }
    drop(cell);

    let isolated = TempWorkspace::new("multiple-roles")?;
    let permissive = MODEL.replace("ctx.input.principal === ctx.actor.id ||", "");
    assert_ne!(permissive, MODEL);
    let cell = SignedCell::open(&isolated, Some(&permissive))?;
    let roles = &["registrar", "cashier"];
    seed_as(&cell, "self-issued", USER, roles, roles)?;
    let own = cell.call(
        USER,
        roles,
        "/v1/objects/authority.Authorization/own",
        "",
        200,
    )?;
    for field in ["/values/issued_by", "/values/principal"] {
        assert_eq!(own.pointer(field), Some(&json!("user:counter")));
    }
    for path in [BEGIN, "/v2/actions/survey.begin_count/preflight"] {
        let absent = cell.call(USER, roles, path, &count(BEGIN, "missing"), 404)?;
        assert_eq!(
            absent.pointer("/refusal/code"),
            Some(&json!("action.target_not_found"))
        );
        let denied = cell.call(USER, roles, path, &count(BEGIN, "own"), 404)?;
        assert_eq!(denied, absent);
    }
    let visit = cell.call(USER, roles, VISIT, "", 200)?;
    assert_eq!(visit.get("version"), Some(&json!(1)));
    assert_eq!(visit.pointer("/values/status"), Some(&json!("open")));
    Ok(())
}

#[test]
fn the_persisted_day_applies_to_fresh_counts_preflight_and_retries() -> Test {
    use super::{LocalCell, PackInput, boot_durable_cell, boot_err, prepare_data_dir};
    use norn_api::{LocalActor, PolicyObjectAccess, actions::v2, policy::with_actor};
    const BEFORE: u64 = 1_768_521_599_999;
    const BASE_INSTALL: u64 = BEFORE.saturating_sub(1);
    const MIDNIGHT: u64 = 1_768_521_600_000;

    let dir = TempWorkspace::new("authority-day")?;
    let db = prepare_data_dir(&dir.path().join("data"))?;
    let open = |pack| {
        boot_durable_cell(
            ("org_demo", "dev"),
            Some(BASE_INSTALL),
            &db,
            &["foundation".into()],
            pack,
            None,
        )
        .map_err(boot_err)
    };
    let send = |cell: &LocalCell,
                actor: &LocalActor,
                path: &str,
                body: &str,
                now: u64,
                status: u16|
     -> Test<Value> {
        let (actual, reply) = with_actor(Some(actor), || {
            v2::serve(
                cell.host(),
                Some(&actor.user_id),
                &PolicyObjectAccess,
                ("POST", path, body),
                now,
            )
        })
        .ok_or("unhandled action")?;
        assert_eq!(actual.as_u16(), status, "{path}: {reply}");
        Ok(reply)
    };
    let issuer = LocalActor::new("issuer", vec!["registrar".into()]);
    let counter = LocalActor::new("counter", vec!["cashier".into()]);
    let pack = PackInput::Source(dir.write("model.ts", MODEL)?);
    let cell = open(Some(&pack))?;
    let drawer = json!({"ids":{"drawer":"d"},"idempotencyKey":"drawer",
        "input":{"code":"drawer","label":"Desk","company":"co","branch":"east"}});
    send(
        &cell,
        &issuer,
        "/v2/actions/survey.register_drawer",
        &drawer.to_string(),
        BEFORE,
        200,
    )?;
    let grant = json!({"ids":{"auth":"own"},"idempotencyKey":"permit","input":{
        "principal":"counter","company":"co","branch":"east","role":"cashier",
        "grant_scope":"staff","valid_from":null,"valid_to":"2026-01-15","governance_note":"private"
    }});
    send(
        &cell,
        &issuer,
        "/v2/actions/authority.grant_authority",
        &grant.to_string(),
        BEFORE,
        200,
    )?;
    let visit = |id| {
        json!({"ids":{"drawer":"d","visit":id},"idempotencyKey":id,"input":{"visit_ref":id}})
            .to_string()
    };
    let path = "/v2/actions/survey.open_visit";
    send(&cell, &counter, path, &visit("v"), BEFORE, 200)?;
    let body = count(BEGIN, "own");
    let accepted = send(&cell, &counter, BEGIN, &body, BEFORE, 200)?;
    assert!(accepted.get("receiptHash").is_some());
    send(&cell, &counter, path, &visit("next"), MIDNIGHT, 200)?;
    let fresh =
        json!({"ids":{"visit":"next","mandate":"own"},"idempotencyKey":"next-begin","input":{}})
            .to_string();
    let expired = |cell: &LocalCell| -> Test {
        for request in [&body, &fresh] {
            for endpoint in [BEGIN, "/v2/actions/survey.begin_count/preflight"] {
                let denied = send(cell, &counter, endpoint, request, BEFORE, 404)?;
                assert_eq!(
                    denied.pointer("/refusal/code"),
                    Some(&json!("action.target_not_found"))
                );
                assert!(denied.get("receiptHash").is_none());
            }
        }
        Ok(())
    };
    expired(&cell)?;
    drop(cell);
    let reopened = open(None)?;
    assert_eq!(reopened.clock_ms(), MIDNIGHT);
    expired(&reopened)
}

fn extract(start: &str, end: &str) -> Test<&'static str> {
    let (_, tail) = MODEL.split_once(start).ok_or("start of declaration")?;
    Ok(tail.split_once(end).ok_or("end of declaration")?.0)
}

fn ordinary_authority() -> Test<String> {
    let domain = extract("export const authority =", "const drawerCode =")?;
    let fields = extract("export const Authorization =", "  countEligibility: {")?;
    let refusal = extract(
        "export const invalidAuthority =",
        "export const registerDrawer =",
    )?;
    let actions = extract("export const grantAuthority =", "export const openVisit =")?;
    let roles = extract("export const mandates =", "export const desk =")?;
    let writer = actions
        .replace("principal: Authorization.properties.principal,", "principal: Authorization.properties.principal, issued_by: Authorization.properties.issued_by,")
        .replace("ctx.input.principal === ctx.actor.id ||","E.len(E.trim(ctx.input.issued_by)) === 0 ||")
        .replace("issued_by: ctx.actor.id,", "issued_by: ctx.input.issued_by,");
    assert!(writer.contains("issued_by: ctx.input.issued_by,"));
    Ok(format!(
        "import {{ E, Norn, T }} from \"@norn/authoring/v2\"\n\
        export const authority ={domain}export const Authorization ={fields}}})\n\n\
        export const invalidAuthority ={refusal}export const grantAuthority ={writer}export const mandates ={roles}"
    ))
}

fn reject_upgrade(dir: &TempWorkspace, source: &str) -> Test {
    let Err(error) = SignedCell::open(dir, Some(source)) else {
        return Err("populated grants cannot be automatically trusted".into());
    };
    let message = error.to_string();
    assert!(message.contains("defs.migration_refused"), "{message}");
    assert!(message.contains("countEligibility"), "{message}");
    assert!(message.contains("empty authority type"), "{message}");
    Ok(())
}

#[test]
fn old_grant_text_cannot_attest_an_issuer_on_upgrade() -> Test {
    let dir = TempWorkspace::new("count-adopt")?;
    let old = ordinary_authority()?;
    let cell = SignedCell::open(&dir, Some(&old))?;
    let path = "/v2/actions/authority.grant_authority";
    let mut receipts = Vec::new();
    for (id, person, issuer) in [
        ("own", "user:counter", "user:issuer"),
        ("other", "user:another", "user:arbitrary"),
    ] {
        let body = json!({"ids":{"auth":id},"idempotencyKey":id,"input":{
            "principal":person,"issued_by":issuer,"company":"co","branch":"east","role":"cashier",
            "grant_scope":"staff","valid_from":null,"valid_to":null,"governance_note":"legacy"
        }})
        .to_string();
        let reply = cell.call("issuer", &["registrar"], path, &body, 200)?;
        receipts.push((
            body,
            reply.get("receiptHash").ok_or("legacy receipt")?.clone(),
        ));
    }
    protected(&cell, "legacy")?;
    drop(cell);
    reject_upgrade(&dir, MODEL)?;
    let cell = SignedCell::open(&dir, Some(&old))?;
    protected(&cell, "legacy")?;
    for (body, receipt) in receipts {
        let retry = cell.call("issuer", &["registrar"], path, &body, 200)?;
        assert_eq!(retry.get("receiptHash"), Some(&receipt));
    }
    Ok(())
}

#[test]
fn a_new_issuer_policy_needs_an_empty_type_but_allows_unrelated_upgrades() -> Test {
    let dir = TempWorkspace::new("count-policy")?;
    drop(SignedCell::open(&dir, Some(&ordinary_authority()?))?);
    let cell = SignedCell::open(&dir, Some(MODEL))?;
    seed(&cell, "active")?;
    let body = count(BEGIN, "own");
    let begun = cell.call(USER, ROLE, BEGIN, &body, 200)?;
    let receipt = begun.get("receiptHash").ok_or("begin receipt")?;
    drop(cell);
    let changed = MODEL.replace("branchRoles: [\"cashier\"]", "branchRoles: [\"workshop\"]");
    assert_ne!(changed, MODEL);
    reject_upgrade(&dir, &changed)?;
    let update = format!(
        "{MODEL}\nexport const companies = Norn.view(authority, {{
        id: \"companies\", from: Authorization, select: {{ company: a => a.company }},
        orderBy: [{{ column: \"company\" }}], limit: {{ default: 10, max: 10 }},
    }})\n"
    );
    let cell = SignedCell::open(&dir, Some(&update))?;
    let retry = cell.call(USER, ROLE, BEGIN, &body, 200)?;
    assert_eq!(retry.get("receiptHash"), Some(receipt));
    cell.call(USER, ROLE, RECORD, &count(RECORD, "own"), 200)?;
    protected(&cell, "active")?;
    Ok(())
}

fn sibling_models() -> Test<(String, String)> {
    let (head, policies) = MODEL
        .split_once("export const governance =")
        .ok_or("governance")?;
    let fields = extract(
        "export const Authorization =",
        "  },\n  lifecycle: { states: [\"active\"",
    )?;
    let fields = fields.replace("\"Authorization\"", "\"BackupAuthorization\"");
    let backup = format!(
        "export const BackupAuthorization ={fields}    status: T.enum([\"active\", \"suspended\", \"revoked\"]),\n  }},"
    );
    let owner = extract("  countEligibility: {", "export const Reading =")?;
    let visit = extract("export const Visit =", "export const Drawer =")?;
    let reading = extract("export const Reading =", "export const invalid =")?;
    let workflow = extract("export const openVisit =", "export const mandates =")?;
    let actions = format!(
        "  countEligibility: {{{owner}export const Visit ={visit}export const Reading ={reading}export const openVisit ={workflow}"
    ).replace("Visit", "BackupVisit")
        .replace("Reading", "BackupReading")
        .replace("eligibility: Authorization", "eligibility: BackupAuthorization")
        .replace("const beginCount =", "const beginBackupCount =")
        .replace("const recordCount =", "const recordBackupCount =")
        .replace("open_visit", "open_backup_visit")
        .replace("begin_count", "begin_backup_count")
        .replace("record_count", "record_backup_count");
    let grant = extract("export const grantAuthority =", "export const reviseNote =")?;
    let stamp = extract("        auth: {", "\n        },")?;
    let both = grant
        .replace("grant_authority", "grant_both")
        .replace(
            "produces: { auth: Authorization }",
            "produces: { auth: Authorization, backup: BackupAuthorization }",
        )
        .replace(
            "        auth: {",
            &format!("        backup: {{{stamp}\n        }},\n        auth: {{"),
        );
    assert_eq!(both.matches("issued_by: ctx.actor.id").count(), 2);
    let standby = backup.replace("BackupAuthorization", "StandbyAuthorization");
    let issue_standby = grant
        .replace("grant_authority", "grant_standby")
        .replace("Authorization", "StandbyAuthorization");
    let grants = policies
        .replace("[grantAuthority,", "[grantAuthority, grantBoth, grantStandby,")
        .replace(
            "openVisit, beginCount, recordCount]",
            "openVisit, beginCount, recordCount, openBackupVisit, beginBackupCount, recordBackupCount]",
        );
    assert_eq!(grants.matches("grantBoth").count(), 2);
    assert_eq!(grants.matches("grantStandby").count(), 2);
    assert_eq!(grants.matches("recordBackupCount").count(), 3);
    let writers = format!(
        "export const grantBoth ={both}export const grantStandby ={issue_standby}export const governance ={grants}"
    );
    let (declaration, workflow) = actions
        .split_once("export const BackupVisit =")
        .ok_or("sibling workflow")?;
    let combined = format!(
        "{head}{backup}\n{declaration}{standby}\n}})\n\nexport const BackupVisit ={workflow}{writers}"
    );
    let rebound = actions.replace(
        "eligibility: BackupAuthorization",
        "eligibility: StandbyAuthorization",
    );
    assert_eq!(
        rebound.matches("eligibility: StandbyAuthorization").count(),
        2
    );
    let retired = format!("{head}{backup}\n}})\n\n{standby}\n{rebound}{writers}");
    Ok((combined, retired))
}

fn change_source(cell: &SignedCell, dir: &TempWorkspace, source: &str) -> Test<Vec<Value>> {
    let pack = super::PackInput::Source(dir.write("change.ts", source)?);
    let packs =
        crate::local::load_boot_packs("org_demo", "dev", &["foundation".into()], Some(&pack), None)
            .map_err(super::boot_err)?;
    let owner = &["owner"];
    let mut submission = json!({"artifacts": packs.app_artifacts});
    let path = "/v1/cell/definitions:plan";
    let plan = cell.call("issuer", owner, path, &submission.to_string(), 200)?;
    let version = plan
        .get("baseVersion")
        .and_then(Value::as_u64)
        .ok_or("base version")?;
    let request = submission.as_object_mut().ok_or("request")?;
    request.insert("expectedVersion".to_owned(), json!(version));
    request.insert("impactContext".to_owned(), json!("a".repeat(64)));
    let impact = cell.call("issuer", owner, path, &submission.to_string(), 200)?;
    assert!(impact.get("checkedObjects").is_none());
    let snapshot = impact.get("impactSnapshot").ok_or("impact snapshot")?;
    submission
        .as_object_mut()
        .ok_or("apply")?
        .insert("expectedSnapshot".to_owned(), snapshot.clone());
    let applied = cell.call(
        "issuer",
        owner,
        "/v1/cell/definitions:apply",
        &submission.to_string(),
        200,
    )?;
    let warnings = |report: &Value| -> Test<Vec<Value>> {
        let entries = report
            .get("diagnostics")
            .and_then(Value::as_array)
            .ok_or("diagnostics")?;
        Ok(entries
            .iter()
            .filter(|entry| {
                entry.get("code").and_then(Value::as_str) == Some("defs.count_eligibility_retired")
            })
            .cloned()
            .collect())
    };
    let expected = warnings(&plan)?;
    assert_eq!(warnings(&impact)?, expected);
    assert_eq!(
        warnings(applied.get("plan").ok_or("applied plan")?)?,
        expected
    );
    Ok(expected)
}

const ISSUE_BOTH: &str = "/v2/actions/authority.grant_both";

fn check_issuer_retry(cell: &SignedCell, pair: &Value, original: &Value) -> Test {
    let body = pair.to_string();
    let registrar = &["registrar"];
    let preview = cell.call(
        "issuer",
        registrar,
        &format!("{ISSUE_BOTH}/preflight"),
        &body,
        200,
    )?;
    assert_eq!(preview, json!({"ok":true}));
    let ack = cell.call("issuer", registrar, ISSUE_BOTH, &body, 200)?;
    assert_eq!(ack.get("receiptHash"), Some(original));
    assert_eq!(ack.get("output"), Some(&json!({})));
    let denied = cell.call("issuer", &[], ISSUE_BOTH, &body, 403)?;
    assert!(denied.get("receiptHash").is_none());
    let other = cell.call("another-issuer", registrar, ISSUE_BOTH, &body, 409)?;
    assert!(other.get("receiptHash").is_none());
    for path in ["/input/governance_note", "/ids/backup"] {
        let mut changed = pair.clone();
        *changed.pointer_mut(path).ok_or("missing fixture field")? = json!("changed");
        let conflict = cell.call("issuer", registrar, ISSUE_BOTH, &changed.to_string(), 409)?;
        assert_eq!(
            conflict.pointer("/refusal/code"),
            Some(&json!("action.idempotency_conflict"))
        );
        assert!(conflict.get("receiptHash").is_none());
    }
    cell.call(
        "issuer",
        registrar,
        "/v1/objects/authority.BackupAuthorization/changed",
        "",
        404,
    )?;
    let retry = cell.call("issuer", registrar, ISSUE_BOTH, &body, 200)?;
    assert_eq!(retry, ack);
    Ok(())
}

fn retire_and_restore_empty(combined: &str, retired: &str) -> Test<Vec<Value>> {
    let dir = TempWorkspace::new("count-retire-empty")?;
    let cell = SignedCell::open(&dir, Some(combined))?;
    let warnings = change_source(&cell, &dir, retired)?;
    let reverse = change_source(&cell, &dir, combined)?;
    let [retirement] = reverse.as_slice() else {
        return Err("only standby should retire on empty rollback".into());
    };
    assert!(
        retirement
            .get("message")
            .and_then(Value::as_str)
            .is_some_and(|message| message.contains("authority.StandbyAuthorization"))
    );
    Ok(warnings)
}

#[test]
fn retiring_a_sibling_count_owner_preserves_an_unchanged_grant() -> Test {
    let (combined, retired) = sibling_models()?;
    let empty = retire_and_restore_empty(&combined, &retired)?;
    let dir = TempWorkspace::new("count-retire-sibling")?;
    let cell = SignedCell::open(&dir, Some(&combined))?;
    let drawer = json!({"ids":{"drawer":"d"},"idempotencyKey":"drawer",
        "input":{"code":"drawer","label":"Desk","company":"co","branch":"east"}});
    cell.call(
        "issuer",
        &["registrar"],
        "/v2/actions/survey.register_drawer",
        &drawer.to_string(),
        200,
    )?;
    let denied_pair = json!({"ids":{"auth":"own","backup":"spare"},"idempotencyKey":"pair-denied","input":{
        "principal":"user:another","company":"co","branch":"east","role":"cashier",
        "grant_scope":"staff","valid_from":null,"valid_to":null,"governance_note":"active"
    }});
    let denied = cell.call(USER, ROLE, ISSUE_BOTH, &denied_pair.to_string(), 403)?;
    assert!(denied.get("receiptHash").is_none());
    let pair = json!({"ids":{"auth":"own","backup":"spare"},"idempotencyKey":"pair","input":{
        "principal":"user:counter","company":"co","branch":"east","role":"cashier",
        "grant_scope":"staff","valid_from":null,"valid_to":null,"governance_note":"active"
    }});
    let issued = cell.call("issuer", &["registrar"], ISSUE_BOTH, &pair.to_string(), 200)?;
    let acknowledgment = issued.get("receiptHash").ok_or("missing issuer receipt")?;
    let other = json!({"ids":{"auth":"other"},"idempotencyKey":"other","input":{
        "principal":"user:another","company":"co","branch":"east","role":"cashier",
        "grant_scope":"staff","valid_from":null,"valid_to":null,"governance_note":"active"
    }});
    cell.call(
        "issuer",
        &["registrar"],
        "/v2/actions/authority.grant_authority",
        &other.to_string(),
        200,
    )?;
    let open = json!({"ids":{"drawer":"d","visit":"v"},"idempotencyKey":"open","input":{"visit_ref":"ref"}});
    cell.call(
        USER,
        ROLE,
        "/v2/actions/survey.open_visit",
        &open.to_string(),
        200,
    )?;
    let body = count(BEGIN, "own");
    let begun = cell.call(USER, ROLE, BEGIN, &body, 200)?;
    let receipt = begun.get("receiptHash").ok_or("begin receipt")?;
    let warnings = change_source(&cell, &dir, &retired)?;
    assert_eq!(warnings, empty);
    let [warning] = warnings.as_slice() else {
        return Err(format!("expected one retirement warning: {warnings:?}").into());
    };
    assert_eq!(warning.get("severity"), Some(&json!("warning")));
    let message = warning
        .get("message")
        .and_then(Value::as_str)
        .ok_or("retirement warning")?;
    assert!(
        message.contains("authority.BackupAuthorization") && message.contains("while rows exist")
    );
    assert!(warning.get("witness").is_none());
    drop(cell);

    let cell = SignedCell::open(&dir, None)?;
    check_issuer_retry(&cell, &pair, acknowledgment)?;
    let retry = cell.call(USER, ROLE, BEGIN, &body, 200)?;
    assert_eq!(retry.get("receiptHash"), Some(receipt));
    let revoked = cell.call(USER, &[], BEGIN, &body, 403)?;
    assert!(revoked.get("receiptHash").is_none());
    cell.call(USER, ROLE, RECORD, &count(RECORD, "own"), 200)?;
    effects(&cell)?;
    protected(&cell, "active")?;
    for path in [
        "/v1/objects/authority.BackupAuthorization",
        "/v1/objects/authority.BackupAuthorization/spare",
    ] {
        cell.call(USER, ROLE, path, "", 403)?;
    }
    amend_private_note(&cell, "active")?;
    let replay = cell.call(USER, ROLE, BEGIN, &body, 200)?;
    assert_eq!(replay.get("receiptHash"), Some(receipt));
    drop(cell);
    reject_upgrade(&dir, &combined)?;
    let cell = SignedCell::open(&dir, None)?;
    check_issuer_retry(&cell, &pair, acknowledgment)?;
    let original = cell.call(USER, ROLE, BEGIN, &body, 200)?;
    assert_eq!(original.get("receiptHash"), Some(receipt));
    effects(&cell)?;
    drop(cell);

    let changed = retired.replace("branchRoles: [\"cashier\"]", "branchRoles: [\"workshop\"]");
    assert_ne!(changed, retired);
    reject_upgrade(&dir, &changed)
}
