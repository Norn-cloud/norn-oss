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
    drop(cell);
    let cell = SignedCell::open(&dir, None)?;
    assert_eq!(saved, effects(&cell)?);
    for (path, receipt) in &receipts {
        let body = count(path, "own");
        let replay = cell.call(USER, ROLE, path, &body, 200)?;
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
