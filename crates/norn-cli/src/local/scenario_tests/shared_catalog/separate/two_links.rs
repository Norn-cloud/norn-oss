mod assurance;
mod change;
mod distinct;
mod immutable;
mod joint;
mod mixed_roles;
mod three_roles;

use serde_json::{Value, json};

use super::{
    CLASSIFICATION, DISPATCH_TS, LAW, REQUEST, Result, assert_not_full_grade, assert_sha256,
    check_entry, check_with_catalog, object_preservation, object_row, replace_once, str_at,
};

const SECONDARY_LAW: &str = "dispatch.secondary_code_matches";
type Claim = Option<(String, String)>;
const LAWS: [&str; 2] = [LAW, SECONDARY_LAW];
const WRITERS: [&str; 2] = ["dispatch.note_request", "dispatch.open_request"];
const ROOT_ORDERS: [[&str; 2]; 2] = [["catalog", "dispatch"], ["dispatch", "catalog"]];
const NOTE_BODY: &str = "pins: { request: Request }, input: { note: Request.properties.note }, decide: (ctx) => ({ write: { request: { note: ctx.input.note } } })";

fn two_links_dispatch() -> String {
    let secondary_law = "export const secondaryCodeMatches = Norn.law(dispatch, { id: \"secondary_code_matches\", on: Request, invariant: (row) => row.secondary_code === row.secondary.code })\nexport const InactiveCategory = ";
    let note_decl = format!(
        "export const noteRequest = Norn.action(dispatch, {{ id: \"note_request\", {NOTE_BODY} }})\nexport const ops = "
    );
    let mut s = replace_once(
        DISPATCH_TS,
        "category_code: T.text({ maxBytes: 64 })",
        "category_code: T.text({ maxBytes: 64 }), secondary_code: T.text({ maxBytes: 64 }), note: T.text({ maxBytes: 64 })",
    );
    s = replace_once(
        &s,
        r#"category: T.link("catalog.Classification", "one")"#,
        r#"category: T.link("catalog.Classification", "one"), secondary: T.link("catalog.Classification", "one")"#,
    );
    s = replace_once(&s, "export const InactiveCategory = ", secondary_law);
    s = replace_once(
        &s,
        r#"pins: { category: "catalog.Classification" }"#,
        r#"pins: { first: "catalog.Classification", second: "catalog.Classification" }"#,
    );
    s = replace_once(
        &s,
        "refuse: [Norn.refuseIf(!ctx.category.active, InactiveCategory)]",
        "refuse: [Norn.refuseIf(!ctx.first.active, InactiveCategory), Norn.refuseIf(!ctx.second.active, InactiveCategory)]",
    );
    s = replace_once(
        &s,
        "category_code: ctx.category.code, category: ctx.category",
        "category_code: ctx.first.code, secondary_code: ctx.second.code, note: ctx.first.scheme, category: ctx.first, secondary: ctx.second",
    );
    s = replace_once(&s, "export const ops = ", &note_decl);
    replace_once(&s, "[openRequest]", "[openRequest, noteRequest]")
}

fn relink_body(link: &str) -> String {
    format!(
        r#"pins: {{ request: Request, other: "catalog.Classification" }}, decide: (ctx) => ({{ write: {{ request: {{ note: ctx.other.scheme, {link}: ctx.other }} }} }})"#
    )
}

fn copy_note_body(field: &str) -> String {
    format!(
        "pins: {{ request: Request, source: Request }}, decide: (ctx) => ({{ write: {{ request: {{ {field}: ctx.source.note }} }} }})"
    )
}

fn assert_law(
    report: &Value,
    preservation: &Value,
    law: &str,
    link: &str,
    proved: bool,
) -> Result<Claim> {
    let entry = preservation.get(law).ok_or(law)?;
    let digest = check_entry(entry, &WRITERS, proved)?;
    assert_not_full_grade(report, law)?;
    if !proved {
        assert!(entry.get("linkedFields").is_none() && entry.get("pinnedRecord").is_none());
        return Ok(None);
    }
    let digest = digest.ok_or("preservation digest")?;
    assert_sha256(&digest);
    assert_eq!(entry.get("linkedFields"), Some(&json!(["code"])), "{entry}");
    let pin = entry.get("pinnedRecord").ok_or("pinnedRecord")?;
    let binding = str_at(pin, "/bindingDigest").ok_or("bindingDigest")?;
    assert_sha256(binding);
    let want = json!({"objectType": CLASSIFICATION, "link": link, "bindingDigest": binding});
    assert_eq!(pin, &want, "{entry}");
    Ok(Some((digest, binding.to_owned())))
}

fn assert_two_links(
    report: &Value,
    category_proved: bool,
    secondary_proved: bool,
) -> Result<[Claim; 2]> {
    let row = object_row(report, REQUEST)?;
    assert_eq!(row.get("laws"), Some(&json!(LAWS)), "{row}");
    assert_eq!(row.get("writers"), Some(&json!(WRITERS)), "{row}");
    let a = row.get("analysis").ok_or("analysis")?;
    assert!(a.get("linkedFields").is_none() && a.get("pinnedRecord").is_none());
    assert!(a.get("writerCertificates").is_none() && a.get("witnessedWriters").is_none());
    assert!(str_at(a, "/reason").is_some_and(|r| !r.trim().is_empty()));
    let preservation = object_preservation(report, REQUEST)?;
    let entries = preservation.as_object().ok_or("preservation map")?;
    assert_eq!(entries.len(), LAWS.len(), "{preservation}");
    let primary = assert_law(report, preservation, LAW, "category", category_proved)?;
    let secondary = assert_law(
        report,
        preservation,
        SECONDARY_LAW,
        "secondary",
        secondary_proved,
    )?;
    if let (Some((cat_digest, cat_binding)), Some((sec_digest, sec_binding))) =
        (&primary, &secondary)
    {
        assert_ne!(cat_digest, sec_digest);
        assert_eq!(cat_binding, sec_binding);
    }
    Ok([primary, secondary])
}

#[test]
fn two_required_links_prove_each_law_preservation_in_both_orders() -> Result<()> {
    let source = replace_once(&two_links_dispatch(), NOTE_BODY, &copy_note_body("note"));
    let mut prior = None;
    for roots in ROOT_ORDERS {
        let rep = check_with_catalog(&roots, &source)?;
        let cur = assert_two_links(&rep, true, true)?;
        assert!(cur.iter().all(Option::is_some));
        assert_eq!(prior.get_or_insert_with(|| cur.clone()), &cur);
    }
    Ok(())
}

#[test]
fn swapping_linked_copy_removes_affected_proof_in_both_orders() -> Result<()> {
    let base = two_links_dispatch();
    let cases = [
        (
            "category_code: ctx.first.code",
            "category_code: ctx.second.code",
            false,
            true,
        ),
        (
            "secondary_code: ctx.second.code",
            "secondary_code: ctx.first.code",
            true,
            false,
        ),
        (
            "category_code: ctx.first.code, secondary_code: ctx.second.code",
            "category_code: ctx.second.code, secondary_code: ctx.first.code",
            false,
            false,
        ),
    ];
    for (from, to, cat_proved, sec_proved) in cases {
        let mutated = replace_once(&base, from, to);
        let mut prior = None;
        for roots in ROOT_ORDERS {
            let rep = check_with_catalog(&roots, &mutated)?;
            let cur = assert_two_links(&rep, cat_proved, sec_proved)?;
            assert_eq!(
                cur.each_ref().map(Option::is_some),
                [cat_proved, sec_proved]
            );
            assert_eq!(prior.get_or_insert_with(|| cur.clone()), &cur);
        }
    }
    Ok(())
}

#[test]
fn copying_an_unrelated_field_from_a_second_row_keeps_both_reference_claims() -> Result<()> {
    for (field, proved) in [("note", true), ("category_code", false)] {
        let source = replace_once(&two_links_dispatch(), NOTE_BODY, &copy_note_body(field));
        let report = check_with_catalog(&ROOT_ORDERS[0], &source)?;
        let claims = assert_two_links(&report, proved, true)?;
        assert_eq!(claims.each_ref().map(Option::is_some), [proved, true]);
    }
    Ok(())
}

#[test]
fn relinking_one_required_link_on_update_removes_only_affected_proof() -> Result<()> {
    let base = two_links_dispatch();
    for (link, cat_proved, sec_proved) in [("category", false, true), ("secondary", true, false)] {
        let mutated = replace_once(&base, NOTE_BODY, &relink_body(link));
        let rep = check_with_catalog(&ROOT_ORDERS[0], &mutated)?;
        let cur = assert_two_links(&rep, cat_proved, sec_proved)?;
        assert_eq!(
            cur.each_ref().map(Option::is_some),
            [cat_proved, sec_proved]
        );
    }
    Ok(())
}
