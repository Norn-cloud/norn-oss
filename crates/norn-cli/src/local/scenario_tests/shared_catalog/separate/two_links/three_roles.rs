use serde_json::{Value, json};

use super::super::{arr_at, receipt_hash, u64_at};
use super::{
    CLASSIFICATION, Claim, NOTE_BODY, REQUEST, ROOT_ORDERS, Result, WRITERS, assert_not_full_grade,
    assert_sha256, check_with_catalog, object_preservation, object_row, relink_body, replace_once,
    str_at,
};

const ROLE_LAW: &str = "dispatch.distinct_roles";
const ROLES: [&str; 3] = ["observer", "receiver", "sender"];
const OPEN_PINS: &str = r#"first: "catalog.Classification", second: "catalog.Classification", third: "catalog.Classification""#;
const GUARD_SR: &str = "Norn.refuseIf(ctx.first.code === ctx.second.code, SameRole)";
const GUARD_RO: &str = "Norn.refuseIf(ctx.second.code === ctx.third.code, SameRole)";
const OPEN_LINKS: &str = "sender: ctx.first, receiver: ctx.second, observer: ctx.third";
const CAPTURE_RELINK_BODY: &str = r#"pins: { request: Request, sender: "catalog.Classification", observer: "catalog.Classification", other: "catalog.Classification" }, refusal: [SameRole], decide: (ctx) => ({ refuse: [Norn.refuseIf(ctx.sender.code === ctx.other.code, SameRole), Norn.refuseIf(ctx.other.code === ctx.observer.code, SameRole)], write: { request: { note: ctx.other.scheme, receiver: ctx.other } } })"#;

fn three_roles_dispatch(note_body: &str) -> String {
    format!(
        r#"import {{ Norn, T }} from "@norn/authoring/v2"
export const dispatch = Norn.domain({{ namespace: "dispatch", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "dispatch.ops" }})
export const Request = Norn.object(dispatch, {{ name: "Request", implements: ["core.Process"], properties: {{ note: T.text({{ maxBytes: 64 }}) }}, links: {{ sender: T.link("catalog.Classification", "one"), receiver: T.link("catalog.Classification", "one"), observer: T.link("catalog.Classification", "one") }} }})
export const distinctRoles = Norn.law(dispatch, {{ id: "distinct_roles", on: Request, invariant: (row) => row.sender.code !== row.receiver.code && row.receiver.code !== row.observer.code }})
export const SameRole = Norn.refusal(dispatch, {{ code: "same_role" }})
export const openRequest = Norn.action(dispatch, {{ id: "open_request", pins: {{ {OPEN_PINS} }}, produces: {{ request: Request }}, refusal: [SameRole], decide: (ctx) => ({{ refuse: [{GUARD_SR}, {GUARD_RO}], write: {{ request: {{ note: ctx.first.scheme, {OPEN_LINKS} }} }} }}) }})
export const noteRequest = Norn.action(dispatch, {{ id: "note_request", {note_body} }})
export const ops = Norn.access(dispatch, {{ id: "ops", roles: ["dispatcher"], grants: {{ dispatcher: [openRequest, noteRequest] }} }})"#
    )
}

fn assert_three_roles(report: &Value, proved: bool) -> Result<Claim> {
    assert_eq!(report.get("admitted"), Some(&json!(true)), "{report}");
    let row = object_row(report, REQUEST)?;
    assert_eq!(row.get("laws"), Some(&json!([ROLE_LAW])), "{row}");
    assert_eq!(row.get("writers"), Some(&json!(WRITERS)), "{row}");
    let a = row.get("analysis").ok_or("analysis")?;
    assert!(a.get("linkedFields").is_none() && a.get("pinnedRecord").is_none());
    assert!(a.get("writerCertificates").is_none() && a.get("witnessedWriters").is_none());
    assert!(str_at(a, "/reason").is_some_and(|r| !r.trim().is_empty()));
    let preservation = object_preservation(report, REQUEST)?;
    assert_eq!(preservation.as_object().map(serde_json::Map::len), Some(1));
    let entry = preservation.get(ROLE_LAW).ok_or(ROLE_LAW)?;
    let status = if proved {
        "checked-implication"
    } else {
        "unknown"
    };
    assert_eq!(str_at(entry, "/status"), Some(status), "{entry}");
    assert!(
        str_at(entry, "/scope") == Some("typed_row_proposals")
            && str_at(entry, "/reachability") == Some("unknown")
    );
    assert_eq!(entry.get("writers"), Some(&json!(WRITERS)));
    assert_not_full_grade(report, ROLE_LAW)?;
    if !proved {
        assert!(entry.get("digest").is_none() && entry.get("writerCertificates").is_none());
        assert!(entry.get("linkedFields").is_none() && entry.get("pinnedRecord").is_none());
        assert!(str_at(entry, "/reason").is_some_and(|r| !r.trim().is_empty()));
        return Ok(None);
    }
    let digest = str_at(entry, "/digest").ok_or("preservation digest")?;
    assert_sha256(digest);
    let certs = entry.get("writerCertificates").and_then(Value::as_object);
    let certs = certs.ok_or("writerCertificates")?;
    assert!(certs.keys().map(String::as_str).eq(WRITERS));
    for writer in WRITERS {
        let cert = certs.get(writer).ok_or(writer)?;
        assert_sha256(str_at(cert, "/certificate").ok_or("certificate")?);
        assert!(u64_at(cert, "/branches").is_some_and(|n| n > 0), "{cert}");
        assert_eq!(cert.get("checkedFields"), Some(&json!([])), "{cert}");
        let bindings = arr_at(cert, "/bindings")?;
        assert!(!bindings.is_empty() && bindings.iter().all(Value::is_string));
    }
    let binding = assert_role_pins(entry)?;
    Ok(Some((digest.to_owned(), binding.to_owned())))
}

fn assert_role_pins(entry: &Value) -> Result<&str> {
    let want_fields = json!({"observer": ["code"], "receiver": ["code"], "sender": ["code"]});
    assert_eq!(entry.get("linkedFields"), Some(&want_fields), "{entry}");
    let pin = entry.get("pinnedRecord").ok_or("pinnedRecord")?;
    let [first, _, _] = arr_at(pin, "/targets")? else {
        return Err(format!("expected three pinned targets: {entry}").into());
    };
    let binding = str_at(first, "/bindingDigest").ok_or("bindingDigest")?;
    assert_sha256(binding);
    let want: Vec<Value> = ROLES
        .iter()
        .map(|link| json!({"link": link, "objectType": CLASSIFICATION, "bindingDigest": binding}))
        .collect();
    assert_eq!(pin, &json!({"targets": want}), "{entry}");
    Ok(binding)
}

#[test]
fn three_role_link_law_needs_a_witness_for_every_writer_in_both_orders() -> Result<()> {
    let source = three_roles_dispatch(NOTE_BODY);
    let mut prior = None;
    for roots in ROOT_ORDERS {
        let report = check_with_catalog(&roots, &source)?;
        let (_, analysis, summary) =
            super::assurance::assert_checked_object(&report, REQUEST, &[ROLE_LAW], &WRITERS)?;
        let binding = assert_role_pins(analysis)?;
        let claim = (
            receipt_hash(&report)?.to_owned(),
            binding.to_owned(),
            summary,
        );
        assert_eq!(prior.get_or_insert_with(|| claim.clone()), &claim);
    }
    Ok(())
}

#[test]
fn three_role_link_law_proves_preservation_in_both_orders() -> Result<()> {
    let source = three_roles_dispatch(&super::copy_note_body("note"));
    let mut prior = None;
    for roots in ROOT_ORDERS {
        let rep = check_with_catalog(&roots, &source)?;
        let cur = assert_three_roles(&rep, true)?.ok_or("three role claim")?;
        assert_eq!(prior.get_or_insert_with(|| cur.clone()), &cur);
    }
    Ok(())
}

#[test]
fn missing_guard_swap_or_role_name_capture_drops_three_role_claim() -> Result<()> {
    let base = three_roles_dispatch(NOTE_BODY);
    let extra = format!(r#"{OPEN_PINS}, sender: "catalog.Classification""#);
    let capture_open = replace_once(
        &replace_once(&base, OPEN_PINS, &extra),
        "ctx.first.code === ctx.second.code",
        "ctx.sender.code === ctx.second.code",
    );
    let swap_ro = "sender: ctx.first, receiver: ctx.third, observer: ctx.second";
    let swap_sr = "sender: ctx.second, receiver: ctx.first, observer: ctx.third";
    for source in [
        replace_once(&base, &format!("{GUARD_SR}, "), ""),
        replace_once(&base, &format!(", {GUARD_RO}"), ""),
        replace_once(&base, OPEN_LINKS, swap_ro),
        replace_once(&base, OPEN_LINKS, swap_sr),
        capture_open,
        three_roles_dispatch(CAPTURE_RELINK_BODY),
    ] {
        for roots in ROOT_ORDERS {
            assert!(assert_three_roles(&check_with_catalog(&roots, &source)?, false)?.is_none());
        }
    }
    Ok(())
}

#[test]
fn relinking_any_role_without_matching_guards_drops_three_role_claim() -> Result<()> {
    for role in ROLES {
        let source = three_roles_dispatch(&relink_body(role));
        for roots in ROOT_ORDERS {
            let rep = check_with_catalog(&roots, &source)?;
            assert!(assert_three_roles(&rep, false)?.is_none());
        }
    }
    Ok(())
}

fn relink_all_roles_body(refuse: &str) -> String {
    format!(
        "pins: {{ request: Request, {OPEN_PINS} }}, refusal: [SameRole], decide: (ctx) => ({{ refuse: [{refuse}], write: {{ request: {{ {OPEN_LINKS} }} }} }})"
    )
}

#[test]
fn relinking_all_three_roles_with_guards_proves_preservation_in_both_orders() -> Result<()> {
    let source = three_roles_dispatch(&relink_all_roles_body(&format!("{GUARD_SR}, {GUARD_RO}")));
    let mut prior = None;
    for roots in ROOT_ORDERS {
        let rep = check_with_catalog(&roots, &source)?;
        let cur = assert_three_roles(&rep, true)?.ok_or("three role relink claim")?;
        assert_eq!(prior.get_or_insert_with(|| cur.clone()), &cur);
    }
    Ok(())
}

#[test]
fn relinking_all_three_roles_with_missing_guard_drops_claim_in_both_orders() -> Result<()> {
    let wrong_ro =
        format!("{GUARD_SR}, Norn.refuseIf(ctx.first.code === ctx.third.code, SameRole)");
    for refuse in [GUARD_SR, GUARD_RO, wrong_ro.as_str()] {
        let source = three_roles_dispatch(&relink_all_roles_body(refuse));
        for roots in ROOT_ORDERS {
            let rep = check_with_catalog(&roots, &source)?;
            assert!(assert_three_roles(&rep, false)?.is_none());
        }
    }
    Ok(())
}
