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
            "issuer",
            &["registrar"],
            "/v2/actions/authority.grant_authority",
            &permit.to_string(),
            200,
        )?;
    }
    let open = json!({"ids":{"drawer":"d","visit":"v"},"idempotencyKey":"open","input":{"visit_ref":"ref"}});
    cell.call(
        USER,
        ROLE,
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

fn ordinary_authority() -> Test<String> {
    let extract = |start: &str, end: &str| -> Test<&'static str> {
        let (_, tail) = MODEL
            .split_once(start)
            .ok_or("start of authority declaration")?;
        Ok(tail
            .split_once(end)
            .ok_or("end of authority declaration")?
            .0)
    };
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
