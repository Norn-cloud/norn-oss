use super::{
    ACCESS, APP, AUDIT, Fixture, GRANTS, PackInput, TempWorkspace, Test, approve, binding,
    boot_err, now_secs,
};
use crate::local::load_boot_packs;
use serde_json::{Value, json};

const PREFLIGHT: &str = "/v1/guest/proposals:preflight";
const SUBMIT: &str = "/v1/guest/proposals";
const REVIEW: &str = "/v1/guest/proposals:review";
const PUBLISH: &str = "/v1/guest/proposals:publish";

fn scope() -> Value {
    json!({"kind":"proposal","artifactId":"archive.Record.entity","viewId":"archive.summary","version":2})
}

fn compiled(dir: &TempWorkspace, source: &str) -> Test<Value> {
    let source = PackInput::Source(dir.write("guest_review.ts", source)?);
    let packs = load_boot_packs(
        "org_demo",
        "staging",
        &["foundation".into()],
        Some(&source),
        None,
    )
    .map_err(boot_err)?;
    for artifact in packs.app_artifacts {
        let wire: Value = serde_json::from_str(artifact.get())?;
        if wire.get("artifactId") == Some(&json!("archive.Record.entity")) {
            return Ok(json!({"proposalId":"order-1","artifactJson":artifact.get()}));
        }
    }
    Err("compiled view missing".into())
}

fn draft(dir: &TempWorkspace) -> Test<Value> {
    compiled(dir, &APP.replace("default: 10", "default: 5"))
}

fn submission(f: &Fixture, guest: &Value, draft: &Value) -> Test<Value> {
    let plan = f.call(guest, PREFLIGHT, Some(draft), 200)?;
    Ok(json!({"draft":draft,"preflight":plan["preflight"]}))
}

fn publisher(f: &Fixture) -> Value {
    let mut claims = f.customer();
    claims["sub"] = json!("reviewer-subject");
    claims["norn"]["accountablePerson"] = json!("publisher");
    claims
}

fn revoke(f: &Fixture) -> Test {
    let change = json!({"operation":"revoke","grant":binding(1,1)});
    f.call(&f.customer(), GRANTS, Some(&change), 200)?;
    Ok(())
}

#[test]
fn only_an_exact_staging_view_change_can_be_submitted_under_a_live_preflight() -> Test {
    let dir = TempWorkspace::new("guest-preflight")?;
    let prod = Fixture::open(&dir, "org_demo", "prod", true)?;
    let expiry = now_secs().saturating_add(120);
    prod.call(
        &prod.customer(),
        GRANTS,
        Some(&approve(&scope(), expiry)),
        403,
    )?;
    let f = Fixture::open(&dir, "org_demo", "staging", true)?;
    let mut restricted = f.customer();
    restricted["norn"]["domainRoles"] = json!([]);
    f.call(&restricted, GRANTS, Some(&approve(&scope(), expiry)), 403)?;
    let mut absent = scope();
    absent["viewId"] = json!("archive.other");
    f.call(&f.customer(), GRANTS, Some(&approve(&absent, expiry)), 403)?;
    let guest = f.grant(&scope(), expiry)?;
    assert_eq!(f.call(&guest, ACCESS, None, 200)?["scope"], scope());
    let change = draft(&dir)?;
    let widened = compiled(&dir, &APP.replace("max: 25", "max: 50"))?;
    f.call(&guest, PREFLIGHT, Some(&widened), 422)?;
    let altered = compiled(&dir, &APP.replace("default: 10", "default: 6"))?;
    let pending = submission(&f, &guest, &change)?;
    let mut substituted = pending.clone();
    substituted["draft"] = altered;
    f.call(&guest, SUBMIT, Some(&substituted), 409)?;
    revoke(&f)?;
    f.call(&guest, SUBMIT, Some(&pending), 403)?;
    assert_eq!(
        f.call(&f.customer(), AUDIT, None, 200)?["activities"][0]["operation"],
        "revoked"
    );
    Ok(())
}

#[test]
fn reviewed_staging_submission_replays_after_restart_and_publishes_only_as_the_reviewer() -> Test {
    let dir = TempWorkspace::new("guest-publication")?;
    let f = Fixture::open(&dir, "org_demo", "staging", true)?;
    let guest = f.grant(&scope(), now_secs().saturating_add(180))?;
    let change = draft(&dir)?;
    let pending = submission(&f, &guest, &change)?;
    let original = f.call(&guest, SUBMIT, Some(&pending), 200)?;
    assert_eq!(original["replayed"], false);
    let selection = &original["selection"];
    f.call(&guest, REVIEW, Some(selection), 403)?;
    drop(f);
    let f = Fixture::open(&dir, "org_demo", "staging", false)?;
    let retried = f.call(&guest, SUBMIT, Some(&pending), 200)?;
    assert_eq!(retried["commitSeq"], original["commitSeq"]);
    assert_eq!(retried["replayed"], true);
    let mut mismatched = pending.clone();
    mismatched["preflight"] = json!("stale");
    f.call(&guest, SUBMIT, Some(&mismatched), 409)?;
    let mut restricted = publisher(&f);
    restricted["norn"]["domainRoles"] = json!([]);
    f.call(&restricted, REVIEW, Some(selection), 403)?;
    let mut self_review = publisher(&f);
    self_review["norn"]["accountablePerson"] = json!("visitor");
    f.call(&self_review, REVIEW, Some(selection), 403)?;
    let reviewer = publisher(&f);
    let review = f.call(&reviewer, REVIEW, Some(selection), 200)?;
    assert_eq!(review["draft"], change);
    assert_eq!(review["before"]["defaultLimit"], 10);
    assert_eq!(review["after"]["defaultLimit"], 5);
    let request =
        json!({"selection":selection,"expectedSnapshot":review["plan"]["impactSnapshot"]});
    f.call(&guest, PUBLISH, Some(&request), 403)?;
    f.call(&restricted, PUBLISH, Some(&request), 403)?;
    f.call(&f.customer(), PUBLISH, Some(&request), 409)?;
    let mut wrong = request.clone();
    wrong["selection"]["digest"] = json!("0".repeat(64));
    f.call(&reviewer, PUBLISH, Some(&wrong), 409)?;
    let mut other = approve(&super::evidence(), now_secs().saturating_add(100));
    other["approval"]["grantId"] = json!("review-2");
    f.call(&f.customer(), GRANTS, Some(&other), 200)?;
    f.call(&reviewer, PUBLISH, Some(&request), 409)?;
    let reviewed = f.call(&reviewer, REVIEW, Some(selection), 200)?;
    let request =
        json!({"selection":selection,"expectedSnapshot":reviewed["plan"]["impactSnapshot"]});
    let applied = f.call(&reviewer, PUBLISH, Some(&request), 200)?;
    assert_eq!(applied["definitionsVersion"], 3);
    f.call(&guest, ACCESS, None, 403)?;
    revoke(&f)?;
    drop(f);
    let f = Fixture::open(&dir, "org_demo", "staging", false)?;
    f.call(&guest, SUBMIT, Some(&pending), 403)?;
    let audit = f.call(&f.customer(), AUDIT, None, 200)?;
    assert_eq!(audit["activities"][1]["personId"], "publisher");
    assert_eq!(audit["activities"][1]["proposal"], *selection);
    assert_eq!(audit["activities"][1]["commitSeq"], applied["commitSeq"]);
    let view = f.call(&f.customer(), "/v1/views/archive.summary", None, 200)?;
    assert_eq!(view["limit"], 5);
    assert_eq!(view["rows"][0]["reference"], "org_demo");
    Ok(())
}

#[test]
fn revoking_after_review_fences_customer_publication_and_the_persisted_guest_retry() -> Test {
    let dir = TempWorkspace::new("guest-review-revocation")?;
    let f = Fixture::open(&dir, "org_demo", "staging", true)?;
    let guest = f.grant(&scope(), now_secs().saturating_add(120))?;
    let pending = submission(&f, &guest, &draft(&dir)?)?;
    let receipt = f.call(&guest, SUBMIT, Some(&pending), 200)?;
    let selection = &receipt["selection"];
    let reviewer = publisher(&f);
    let review = f.call(&reviewer, REVIEW, Some(selection), 200)?;
    let request =
        json!({"selection":selection,"expectedSnapshot":review["plan"]["impactSnapshot"]});
    revoke(&f)?;
    drop(f);
    let f = Fixture::open(&dir, "org_demo", "staging", false)?;
    f.call(&guest, SUBMIT, Some(&pending), 403)?;
    f.call(&reviewer, PUBLISH, Some(&request), 409)?;
    let view = f.call(&f.customer(), "/v1/views/archive.summary", None, 200)?;
    assert_eq!(view["limit"], 10);
    Ok(())
}

#[test]
fn expiry_at_the_publication_receipt_rolls_back_both_install_and_audit() -> Test {
    let dir = TempWorkspace::new("guest-receipt-expiry")?;
    let f = Fixture::open(&dir, "org_demo", "staging", true)?;
    let until = now_secs().saturating_add(120);
    let guest = f.grant(&scope(), until)?;
    let pending = submission(&f, &guest, &draft(&dir)?)?;
    let receipt = f.call(&guest, SUBMIT, Some(&pending), 200)?;
    let selection = &receipt["selection"];
    let reviewer = publisher(&f);
    let review = f.call(&reviewer, REVIEW, Some(selection), 200)?;
    let body = json!({"selection":selection,"expectedSnapshot":review["plan"]["impactSnapshot"]});
    let request = f.request(&reviewer, PUBLISH, Some(&body));
    let keys = super::TokenVerifier::from_jwks(
        super::ISSUER,
        super::HOST_AUDIENCE,
        &f.issuer.jwks_json(),
        &super::STUDIO_ROLES,
    )
    .map_err(|error| format!("{error:?}"))?;
    let calls = std::cell::Cell::new(0_u8);
    let now = f.cell.clock_ms();
    let clock = || {
        calls.set(calls.get().saturating_add(1));
        Some(if calls.get() < 4 {
            now
        } else {
            until.saturating_mul(1000)
        })
    };
    let response = norn_api::guest::dispatch(&f.cell, &request, Some(&keys), &clock);
    assert_eq!(response.status, 403, "{}", response.body);
    assert_eq!(calls.get(), 4);
    drop(f);
    let f = Fixture::open(&dir, "org_demo", "staging", false)?;
    let audit = f.call(&f.customer(), AUDIT, None, 200)?;
    assert_eq!(audit["activities"][0]["operation"], "proposed");
    let view = f.call(&f.customer(), "/v1/views/archive.summary", None, 200)?;
    assert_eq!(view["limit"], 10);
    Ok(())
}
