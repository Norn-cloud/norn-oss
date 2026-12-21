use serde_json::{Value, json};

use super::super::{WRITER, receipt_hash};
use super::assurance::assert_checked_object;
use super::{
    CLASSIFICATION, DISPATCH_TS, LAW, REQUEST, ROOT_ORDERS, Result, assert_not_full_grade,
    assert_sha256, check_entry, check_with_catalog, object_preservation, object_row, replace_once,
    str_at,
};

const PARTY: &str = "dispatch.Party";
const PARTY_LAW: &str = "dispatch.party_active";
const PARTY_LAWS: [&str; 1] = [PARTY_LAW];
const PARTY_WRITER: &str = "dispatch.create_party";
const PARTY_WRITERS: [&str; 1] = [PARTY_WRITER];
const PARTY_CODE_LAW: &str = "dispatch.party_code_matches";
const REQUEST_LAWS: [&str; 2] = [LAW, PARTY_CODE_LAW];
const REQUEST_WRITERS: [&str; 1] = [WRITER];
const CORRUPT_PARTY_WRITERS: [&str; 2] = ["dispatch.corrupt_party", PARTY_WRITER];
const CORRUPT_REQUEST_WRITERS: [&str; 2] = ["dispatch.corrupt_request", WRITER];

type ProofSummary = (String, String, String, Value);

fn distinct_dispatch() -> String {
    let party_decls = concat!(
        "export const Party = Norn.object(dispatch, { name: \"Party\", implements: [\"core.Agent\"], properties: { code: T.text({ maxBytes: 32 }), active: T.bool(), display_name: T.named(\"core.display_name\", T.text({ maxBytes: 128 })), kind: T.enum([\"person\", \"organization\", \"system\"]) } })\n",
        "export const partyActive = Norn.law(dispatch, { id: \"party_active\", on: Party, invariant: (row) => row.active })\n",
        "export const InactiveParty = Norn.refusal(dispatch, { code: \"inactive_party\" })\n",
        "export const createParty = Norn.action(dispatch, { id: \"create_party\", produces: { party: Party }, refusal: [InactiveParty], input: { code: Party.properties.code, active: Party.properties.active, display_name: Party.properties.display_name, kind: Party.properties.kind }, decide: (ctx) => ({ refuse: [Norn.refuseIf(!ctx.input.active, InactiveParty)], write: { party: { code: ctx.input.code, active: ctx.input.active, display_name: ctx.input.display_name, kind: ctx.input.kind } } }) })\n",
        "export const Request = ",
    );
    let party_code_law = "export const partyCodeMatches = Norn.law(dispatch, { id: \"party_code_matches\", on: Request, invariant: (row) => row.party_code === row.party.code })\nexport const InactiveCategory = ";
    let mut source = replace_once(DISPATCH_TS, "export const Request = ", party_decls);
    source = replace_once(
        &source,
        "category_code: T.text({ maxBytes: 64 })",
        "category_code: T.text({ maxBytes: 64 }), party_code: T.text({ maxBytes: 32 })",
    );
    source = replace_once(
        &source,
        r#"category: T.link("catalog.Classification", "one")"#,
        r#"category: T.link("catalog.Classification", "one"), party: T.link(Party, "one")"#,
    );
    source = replace_once(&source, "export const InactiveCategory = ", party_code_law);
    source = replace_once(
        &source,
        r#"pins: { category: "catalog.Classification" }"#,
        r#"pins: { account: Party, kind: "catalog.Classification" }"#,
    );
    source = replace_once(
        &source,
        "refusal: [InactiveCategory]",
        "refusal: [InactiveCategory, InactiveParty]",
    );
    source = replace_once(
        &source,
        "refuse: [Norn.refuseIf(!ctx.category.active, InactiveCategory)]",
        "refuse: [Norn.refuseIf(!ctx.kind.active, InactiveCategory), Norn.refuseIf(!ctx.account.active, InactiveParty)]",
    );
    source = replace_once(
        &source,
        "category_code: ctx.category.code, category: ctx.category",
        "category_code: ctx.kind.code, party_code: ctx.account.code, category: ctx.kind, party: ctx.account",
    );
    replace_once(&source, "[openRequest]", "[createParty, openRequest]")
}

fn with_nonblank_party_code() -> String {
    let source = replace_once(&distinct_dispatch(), "Norn, T", "E, Norn, T");
    replace_once(
        &source,
        "refuse: [Norn.refuseIf(!ctx.input.active, InactiveParty)]",
        "refuse: [Norn.refuseIf(!ctx.input.active, InactiveParty), Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, InactiveParty)]",
    )
}

fn with_corrupt_party() -> String {
    let corrupt = "export const corruptParty = Norn.action(dispatch, { id: \"corrupt_party\", pins: { party: Party }, input: { active: Party.properties.active }, decide: (ctx) => ({ write: { party: { active: ctx.input.active } } }) })\nexport const ops = ";
    let source = replace_once(&distinct_dispatch(), "export const ops = ", corrupt);
    replace_once(
        &source,
        "[createParty, openRequest]",
        "[createParty, corruptParty, openRequest]",
    )
}

fn with_corrupt_request() -> String {
    let corrupt = "export const corruptRequest = Norn.action(dispatch, { id: \"corrupt_request\", pins: { request: Request }, input: { party_code: Request.properties.party_code }, decide: (ctx) => ({ write: { request: { party_code: ctx.input.party_code } } }) })\nexport const ops = ";
    let source = replace_once(&distinct_dispatch(), "export const ops = ", corrupt);
    replace_once(
        &source,
        "[createParty, openRequest]",
        "[createParty, openRequest, corruptRequest]",
    )
}

fn assert_party_proved(report: &Value) -> Result<Value> {
    let (row, analysis, summary) =
        assert_checked_object(report, PARTY, &PARTY_LAWS, &PARTY_WRITERS)?;
    assert!(
        analysis.get("linkedFields").is_none() && analysis.get("pinnedRecord").is_none(),
        "{row}"
    );
    Ok(summary)
}

fn assert_distinct_proved(report: &Value) -> Result<ProofSummary> {
    let party = assert_party_proved(report)?;
    let (row, analysis, request) =
        assert_checked_object(report, REQUEST, &REQUEST_LAWS, &REQUEST_WRITERS)?;
    assert_eq!(
        analysis.get("linkedFields"),
        Some(&json!({"category": ["code"], "party": ["code"]})),
        "{row}"
    );
    let pin = analysis.get("pinnedRecord").ok_or("pinnedRecord")?;
    let targets = pin
        .get("targets")
        .and_then(Value::as_array)
        .ok_or("pinnedRecord.targets")?;
    let [first, second] = targets.as_slice() else {
        return Err(format!("expected two pinned targets: {row}").into());
    };
    let cat_binding = str_at(first, "/bindingDigest").ok_or("category bindingDigest")?;
    let party_binding = str_at(second, "/bindingDigest").ok_or("party bindingDigest")?;
    assert_sha256(cat_binding);
    assert_sha256(party_binding);
    assert_ne!(cat_binding, party_binding, "{row}");
    let want_pin = json!({
        "targets": [
            {
                "link": "category",
                "objectType": CLASSIFICATION,
                "bindingDigest": cat_binding,
            },
            {
                "link": "party",
                "objectType": PARTY,
                "bindingDigest": party_binding,
            },
        ]
    });
    assert_eq!(pin, &want_pin, "{row}");
    let receipt = receipt_hash(report)?;
    Ok((
        receipt.to_owned(),
        cat_binding.to_owned(),
        party_binding.to_owned(),
        json!([party, request]),
    ))
}

fn check_proved_both_orders(source: &str) -> Result<ProofSummary> {
    let mut prior = None;
    for roots in ROOT_ORDERS {
        let rep = check_with_catalog(&roots, source)?;
        let cur = assert_distinct_proved(&rep)?;
        assert_eq!(prior.get_or_insert_with(|| cur.clone()), &cur);
    }
    prior.ok_or_else(|| "missing root order".into())
}

fn assert_unproved_request(report: &Value, writers: &[&str]) -> Result<()> {
    let row = object_row(report, REQUEST)?;
    assert_eq!(str_at(row, "/status"), Some("unknown"), "{row}");
    assert_eq!(row.get("laws"), Some(&json!(REQUEST_LAWS)), "{row}");
    assert_eq!(row.get("writers"), Some(&json!(writers)), "{row}");
    assert_eq!(row.get("modelDigests"), Some(&json!({})), "{row}");
    let analysis = row.get("analysis").ok_or("analysis")?;
    assert!(
        analysis.get("linkedFields").is_none() && analysis.get("pinnedRecord").is_none(),
        "{row}"
    );
    assert!(
        analysis.get("writerCertificates").is_none() && analysis.get("witnessedWriters").is_none(),
        "{row}"
    );
    assert!(
        str_at(analysis, "/reason").is_some_and(|r| !r.trim().is_empty()),
        "{row}"
    );
    for law in REQUEST_LAWS {
        assert_not_full_grade(report, law)?;
    }
    Ok(())
}

#[test]
fn distinct_immutable_links_prove_both_laws_in_both_orders() -> Result<()> {
    check_proved_both_orders(&distinct_dispatch())?;
    Ok(())
}

#[test]
fn upstream_party_change_rebinds_only_party_pin_in_both_orders() -> Result<()> {
    let (base_receipt, base_cat, base_party, _) = check_proved_both_orders(&distinct_dispatch())?;
    let (mut_receipt, mut_cat, mut_party, _) =
        check_proved_both_orders(&with_nonblank_party_code())?;
    assert_eq!(mut_cat, base_cat);
    assert_ne!(mut_party, base_party);
    assert_ne!(mut_receipt, base_receipt);
    Ok(())
}

#[test]
fn unguarded_corrupt_writers_refuse_grade() -> Result<()> {
    let [roots, _] = ROOT_ORDERS;
    let party_report = check_with_catalog(&roots, &with_corrupt_party())?;
    let party_pres = object_preservation(&party_report, PARTY)?;
    let party_entry = party_pres.get(PARTY_LAW).ok_or(PARTY_LAW)?;
    assert!(
        check_entry(party_entry, &CORRUPT_PARTY_WRITERS, false)?.is_none(),
        "{party_entry}"
    );
    assert_not_full_grade(&party_report, PARTY_LAW)?;
    assert_unproved_request(&party_report, &REQUEST_WRITERS)?;

    let request_report = check_with_catalog(&roots, &with_corrupt_request())?;
    assert_party_proved(&request_report)?;
    assert_unproved_request(&request_report, &CORRUPT_REQUEST_WRITERS)?;
    let request_pres = object_preservation(&request_report, REQUEST)?;
    let code_entry = request_pres.get(PARTY_CODE_LAW).ok_or(PARTY_CODE_LAW)?;
    assert!(
        check_entry(code_entry, &CORRUPT_REQUEST_WRITERS, false)?.is_none(),
        "{code_entry}"
    );
    assert!(
        code_entry.get("linkedFields").is_none() && code_entry.get("pinnedRecord").is_none(),
        "{code_entry}"
    );
    Ok(())
}
